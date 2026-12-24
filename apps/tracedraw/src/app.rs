//! Application state. The UI modules under `ui/` draw it; `interaction.rs`
//! turns pointer and keyboard input into commands. Every document change
//! goes through `Engine::run`, so the UI stays thin and replayable.

use crate::theme;
use crate::tools::Tool;
use crate::view::View;
use egui::Pos2;
use std::path::PathBuf;
use tracedraw_core::{
    document::{paper, Shape, ShapeKind, TextSpan},
    geometry::{Affine, Point, Rect, Size, Vec2},
    Color, Command, Engine, Fill, LayerId, PageId, ShapeId, Stroke,
};

/// What a drag with the Free Transform tool does. Modifier keys override
/// the mode: Alt scales, Ctrl skews, Shift reflects.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FreeTransformMode {
    Rotation,
    Reflection,
    Scale,
    Skew,
}

impl FreeTransformMode {
    pub const ALL: [FreeTransformMode; 4] = [
        FreeTransformMode::Rotation,
        FreeTransformMode::Reflection,
        FreeTransformMode::Scale,
        FreeTransformMode::Skew,
    ];

    pub fn label_key(self) -> &'static str {
        match self {
            FreeTransformMode::Rotation => "toolbar.ft_rotation",
            FreeTransformMode::Reflection => "toolbar.ft_reflection",
            FreeTransformMode::Scale => "toolbar.ft_scale",
            FreeTransformMode::Skew => "toolbar.ft_skew",
        }
    }
}

/// How inserted page numbers look and where they go.
#[derive(Debug, Clone, PartialEq)]
pub struct PageNumberSettings {
    pub start_at: i64,
    /// The page (1-based) numbering begins on, showing `start_at`; the
    /// pages before it get no number (#2127).
    pub first_page: usize,
    pub prefix: String,
    pub suffix: String,
    /// 0 arabic, 1 upper roman, 2 lower roman, 3 upper alpha, 4 lower alpha.
    pub style: u8,
    /// 0 bottom centre, 1 bottom outer corner, 2 top centre, 3 top outer corner.
    pub position: u8,
    pub size_pt: f64,
    /// The last pages, this many, get no number (#3789).
    pub skip_last: usize,
    /// Pages ("5, 9-10") that get no number, not counted (#3789).
    pub skip: String,
}

impl Default for PageNumberSettings {
    fn default() -> Self {
        PageNumberSettings {
            start_at: 1,
            first_page: 1,
            prefix: String::new(),
            suffix: String::new(),
            style: 0,
            position: 0,
            size_pt: 12.0,
            skip_last: 0,
            skip: String::new(),
        }
    }
}

impl PageNumberSettings {
    /// The field these settings make: how the number is written.
    pub fn field(&self) -> tracedraw_core::document::PageNumberField {
        tracedraw_core::document::PageNumberField {
            start_at: self.start_at,
            first_page: self.first_page.max(1),
            style: self.style,
            prefix: self.prefix.clone(),
            suffix: self.suffix.clone(),
            skip_last: self.skip_last,
            skip: self.skip.clone(),
        }
    }

    /// Text for the page at `index` (0-based).
    pub fn label(&self, index: usize) -> String {
        self.field().label(index)
    }
}

thread_local! {
    /// Dots per inch of the pixel unit: the active drawing's resolution.
    static PIXEL_DPI: std::cell::Cell<f64> = const { std::cell::Cell::new(96.0) };
}

/// Set the resolution pixels are measured at (each frame, from the active
/// drawing; the Create a New Document dialog uses its own while drawn).
pub fn set_pixel_dpi(dpi: f64) {
    if dpi.is_finite() && dpi > 0.0 {
        PIXEL_DPI.with(|c| c.set(dpi));
    }
}

/// The resolution pixels are measured at.
pub fn pixel_dpi() -> f64 {
    PIXEL_DPI.with(|c| c.get())
}

thread_local! {
    /// World millimetres per page millimetre: the active drawing's scale
    /// (Document Setup > Rulers > Drawing scale), 1 at 1:1.
    static DRAWING_SCALE: std::cell::Cell<f64> = const { std::cell::Cell::new(1.0) };
}

/// Set the drawing scale distances are shown at (each frame, from the
/// active drawing). Values that are not positive and finite mean 1:1.
pub fn set_drawing_scale(world_per_page: f64) {
    let s = if world_per_page.is_finite() && world_per_page > 0.0 {
        world_per_page
    } else {
        1.0
    };
    DRAWING_SCALE.with(|c| c.set(s));
}

/// The drawing scale: world millimetres per page millimetre.
pub fn drawing_scale() -> f64 {
    DRAWING_SCALE.with(|c| c.get())
}

/// The inner shadow the Inner Shadow tool gives the next object dragged
/// on (#2473): black, half
/// opaque, feathered and multiplied with the object.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InnerShadowStyle {
    pub color: Color,
    /// 0..1
    pub opacity: f64,
    /// Feathering, millimetres.
    pub blur: f64,
    pub merge: tracedraw_core::live::MergeMode,
    /// 0..1, see `Effect::InnerShadow`.
    pub spread: f64,
}

impl Default for InnerShadowStyle {
    fn default() -> Self {
        Self {
            color: Color::BLACK,
            opacity: 0.5,
            blur: 2.0,
            merge: tracedraw_core::live::MergeMode::Multiply,
            spread: 0.0,
        }
    }
}

/// Units of measure, in the order the Units list shows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Units {
    Inches,
    #[default]
    Millimeters,
    Picas,
    Points,
    Pixels,
    Ciceros,
    Didots,
    Feet,
    Yards,
    Miles,
    Centimeters,
    Meters,
    Kilometers,
}

/// One didot point, mm.
const DIDOT_MM: f64 = 0.376_065;

impl Units {
    pub fn id(self) -> &'static str {
        match self {
            Units::Inches => "in",
            Units::Millimeters => "mm",
            Units::Picas => "pc",
            Units::Points => "pt",
            Units::Pixels => "px",
            Units::Ciceros => "cc",
            Units::Didots => "dd",
            Units::Feet => "ft",
            Units::Yards => "yd",
            Units::Miles => "mi",
            Units::Centimeters => "cm",
            Units::Meters => "m",
            Units::Kilometers => "km",
        }
    }
    pub fn from_id(id: &str) -> Self {
        Units::ALL
            .into_iter()
            .find(|u| u.id() == id)
            .unwrap_or(Units::Millimeters)
    }
    pub const ALL: [Units; 13] = [
        Units::Inches,
        Units::Millimeters,
        Units::Picas,
        Units::Points,
        Units::Pixels,
        Units::Ciceros,
        Units::Didots,
        Units::Feet,
        Units::Yards,
        Units::Miles,
        Units::Centimeters,
        Units::Meters,
        Units::Kilometers,
    ];
    pub fn label(self) -> String {
        crate::i18n::tr(match self {
            Units::Inches => "units.inches",
            Units::Millimeters => "units.millimeters",
            Units::Picas => "units.picas",
            Units::Points => "units.points",
            Units::Pixels => "units.pixels",
            Units::Ciceros => "units.ciceros",
            Units::Didots => "units.didots",
            Units::Feet => "units.feet",
            Units::Yards => "units.yards",
            Units::Miles => "units.miles",
            Units::Centimeters => "units.centimeters",
            Units::Meters => "units.meters",
            Units::Kilometers => "units.kilometers",
        })
    }
    pub fn short(self) -> &'static str {
        match self {
            Units::Inches => "\"",
            Units::Millimeters => "mm",
            Units::Picas => "pc",
            Units::Points => "pt",
            Units::Pixels => "px",
            Units::Ciceros => "c",
            Units::Didots => "dd",
            Units::Feet => "ft",
            Units::Yards => "yd",
            Units::Miles => "mi",
            Units::Centimeters => "cm",
            Units::Meters => "m",
            Units::Kilometers => "km",
        }
    }
    /// Millimetres per unit. A pixel is one dot at the active drawing's
    /// resolution (see [`set_pixel_dpi`]).
    pub fn mm(self) -> f64 {
        match self {
            Units::Inches => 25.4,
            Units::Millimeters => 1.0,
            Units::Picas => 25.4 / 6.0,
            Units::Points => 25.4 / 72.0,
            Units::Pixels => 25.4 / pixel_dpi(),
            Units::Ciceros => 12.0 * DIDOT_MM,
            Units::Didots => DIDOT_MM,
            Units::Feet => 304.8,
            Units::Yards => 914.4,
            Units::Miles => 1_609_344.0,
            Units::Centimeters => 10.0,
            Units::Meters => 1000.0,
            Units::Kilometers => 1_000_000.0,
        }
    }
    pub fn from_mm(self, v: f64) -> f64 {
        v / self.mm()
    }
    /// A font size in points shown in this unit (#529).
    pub fn from_pt(self, pt: f64) -> f64 {
        self.from_mm(pt * 25.4 / 72.0)
    }
    /// A font size typed in this unit, in points.
    pub fn to_pt(self, v: f64) -> f64 {
        self.to_mm(v) * 72.0 / 25.4
    }
    pub fn to_mm(self, v: f64) -> f64 {
        v * self.mm()
    }
    /// Page millimetres per unit of a distance in the drawing: [`mm`]
    /// through the drawing scale (a world metre at 1:100 is 10 page mm).
    ///
    /// [`mm`]: Units::mm
    pub fn world_mm(self) -> f64 {
        self.mm() / drawing_scale()
    }
    /// A distance in the drawing (a position, a size, an offset, a length)
    /// from page millimetres to this unit, through the drawing scale. Page
    /// sizes, outline widths and text sizes use [`from_mm`] instead: they
    /// are as printed.
    ///
    /// [`from_mm`]: Units::from_mm
    pub fn world_from_mm(self, v: f64) -> f64 {
        v / self.world_mm()
    }
    /// A distance in the drawing typed in this unit, as page millimetres.
    pub fn world_to_mm(self, v: f64) -> f64 {
        v * self.world_mm()
    }
}

/// What the modifier keys do while a handle of the selection is dragged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HandleMods {
    /// Shift: from the centre of the selection instead of the opposite
    /// side.
    pub from_center: bool,
    /// Ctrl: scales in whole steps of 100 % (so crossing the other side
    /// mirrors at the same size), skews in steps of the constrain angle.
    pub steps: bool,
    /// Alt: corner handles scale freely instead of keeping the
    /// proportions; side handles scale the letters of paragraph texts
    /// and tables with their frames (#1553).
    pub free: bool,
    /// Ctrl and Alt together on a corner handle: width and height grow
    /// or shrink by the same distance, an even border round the
    /// selection (with Shift on every side) instead of by the same
    /// ratio (#3330).
    pub even: bool,
}

impl HandleMods {
    pub fn of(mods: egui::Modifiers) -> Self {
        HandleMods {
            from_center: mods.shift,
            steps: mods.ctrl,
            free: mods.alt,
            even: mods.ctrl && mods.alt,
        }
    }
}

/// Which handle of the selection box the pointer grabbed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handle {
    N,
    S,
    E,
    W,
    NE,
    NW,
    SE,
    SW,
}

impl Handle {
    pub fn is_corner(self) -> bool {
        matches!(self, Handle::NE | Handle::NW | Handle::SE | Handle::SW)
    }
}

#[derive(Debug, Clone)]
pub enum Drag {
    None,
    /// Drawing a new box shape from `start` (page space); with Shift the
    /// box grows from `start` as its centre.
    Box {
        start: Point,
        current: Point,
        from_center: bool,
    },
    /// Base segment of a 3-point rectangle, ellipse or curve.
    ThreePointBase {
        start: Point,
        current: Point,
    },
    /// Sliding the selected fitted text along its path (and away from
    /// it) with the Pick tool.
    AlongPath {
        start: Point,
        current: Point,
    },
    /// Moving the selection.
    Move {
        /// Where the drag began.
        start: Point,
        last: Point,
        total: Vec2,
        start_bounds: Rect,
        /// The selection's snap point under the pointer when the move
        /// began: it snaps to other objects' points.
        source: Option<Point>,
        /// Where the selection's points and edges were when the move
        /// began, built once the pointer has gone further than the
        /// snapping radius from there: from then on the grabbed point
        /// snaps to them too (#1765).
        start_geometry: Option<std::rc::Rc<crate::snap::StillGeometry>>,
    },
    /// Scaling the selection with a handle; `anchor` stays fixed (the
    /// centre with Shift).
    Scale {
        handle: Handle,
        anchor: Point,
        start_bounds: Rect,
        /// Where the point of the selection box the handle stands for has
        /// been dragged to (the pointer less `grab`).
        current: Point,
        /// The pointer's offset from that point when the handle was
        /// grabbed: handles stand outside the box, so the box follows the
        /// pointer without a jump.
        grab: tracedraw_core::geometry::Vec2,
        mods: HandleMods,
        /// Whether snapping put `current` where it is on the x and on the
        /// y axis: a corner keeping the proportions then scales by the
        /// snapped axis alone, so the side stays on what it snapped to
        /// (#2004).
        snapped: (bool, bool),
        /// The axes, x and y, on which the selection has no size of its
        /// own (a perfectly vertical or horizontal line: its box is only
        /// as wide as its outline). They are kept at 100 %: scaled about
        /// the box's edge, the line was flung sideways ever faster (#4173).
        flat: (bool, bool),
        /// Where the selection stood when the handle was grabbed, built
        /// once the handle has left the snapping radius of its start: the
        /// handle then snaps to the selection's own nodes and edges as
        /// they were, as a move does (#3074, #1765).
        start_geometry: Option<std::rc::Rc<crate::snap::StillGeometry>>,
        /// One turned object scaled on its own turned box (#4535): the
        /// map from that box's space to the page. `anchor`,
        /// `start_bounds`, `current` and `grab` are then in the box's
        /// space, and the scale is carried back onto the page by it.
        frame: Option<Affine>,
    },
    /// Skewing the selection with a side handle in rotate mode: the
    /// opposite side stays (the centre line with Shift).
    Skew {
        handle: Handle,
        start_bounds: Rect,
        start: Point,
        current: Point,
        mods: HandleMods,
    },
    /// Moving the centre of rotation in rotate mode.
    Pivot,
    /// Rotating the selection about `center`. `grab` is the selection's
    /// own point (a node) the turn started from in rotate mode, which the
    /// turn carries onto other objects' points and edges (#933); `None`
    /// for a rotate handle. With Shift held the selection is also
    /// scaled, keeping its proportions, by how far the pointer is from
    /// `center` against `start_radius` (#3772); `scale` is that factor,
    /// 1 without Shift.
    Rotate {
        center: Point,
        start_angle: f64,
        current_angle: f64,
        grab: Option<Point>,
        start_radius: f64,
        scale: f64,
    },
    /// Rubber-band selection; with `touching` (Alt) objects it touches
    /// count too.
    Marquee {
        start: Point,
        current: Point,
        touching: bool,
        /// Shift at the press: the objects taken change state (selected
        /// ones are deselected, the others added).
        toggle: bool,
    },
    /// Freehand Pick lasso; with `touching` (Alt) objects it touches count
    /// too.
    Lasso {
        points: Vec<Point>,
        touching: bool,
        /// Shift at the press, as for the marquee.
        toggle: bool,
    },
    /// Freehand stroke being drawn.
    Freehand {
        points: Vec<Point>,
    },
    /// Dragging the selected nodes (Shape tool).
    Node {
        last: Point,
    },
    /// Dragging a corner widget (Shape tool): the corners round as it
    /// moves (#635).
    CornerWidget(Box<crate::corner_widgets::CornerDrag>),
    /// Dragging a handle of a live Fit Objects to Path (Pick tool): the
    /// spacing or the turn of all the objects.
    FitPathHandle(Box<crate::fit_live::HandleDrag>),
    /// Dragging a control handle (Shape tool).
    Handle {
        shape: ShapeId,
        index: usize,
        which: tracedraw_core::nodes::Which,
    },
    /// Dragging a node of a rectangle, ellipse or polygon (Shape tool):
    /// the object as it was when the drag began; `single` changes one
    /// rectangle corner only; `begun` once the first step is recorded.
    KindNode {
        shape: ShapeId,
        node: crate::kind_nodes::KindNode,
        start: Box<tracedraw_core::Shape>,
        single: bool,
        /// The rectangle corners the drag changes along with the one
        /// dragged (the chosen ones, when it is among them).
        chosen: [bool; 4],
        /// Other rectangles with chosen corners, as they were when the
        /// drag began: a chosen corner dragged changes theirs by the same
        /// amount (#6163).
        others: Vec<tracedraw_core::Shape>,
        begun: bool,
        /// Degrees an ellipse's node has turned through.
        turn: f64,
    },
    /// Moving the selected nodes (Shape tool): the curves as they were,
    /// where the drag began and the node it began on.
    NodeMove {
        start: Vec<crate::node_edit::StartCurve>,
        from: Point,
        grab: Point,
        begun: bool,
        /// What stays put of the curves being edited, which the node snaps
        /// to (#673): found at the first move, once a drag.
        still: Option<std::rc::Rc<crate::snap::StillGeometry>>,
    },
    /// Bending a segment (Shape tool): the curve as it was when the drag
    /// began (local path, closed flag), the segment (the element ending
    /// it), the parameter of the point grabbed, where the drag began
    /// (page); `begun` once the first step is recorded.
    SegmentBend {
        shape: ShapeId,
        path: tracedraw_core::BezPath,
        closed: bool,
        index: usize,
        t: f64,
        from: Point,
        begun: bool,
    },
    /// A press on an edge of a polygon or star (Shape tool, page point
    /// the press began at): a drag bends every side the same way, the
    /// shape staying a polygon (`start` its kind at the press, `to_local`
    /// from the page into its own space, #2451); a complex star becomes
    /// a curve on the first move and the edge grabbed bends. A plain
    /// click changes nothing.
    PolygonEdge {
        shape: ShapeId,
        from: Point,
        start: ShapeKind,
        to_local: Affine,
        begun: bool,
    },
    /// Dragging a node transform handle (Shape tool).
    NodeTransform {
        handle: Handle,
        start: Vec<crate::node_edit::StartCurve>,
        bounds: Rect,
        from: Point,
        begun: bool,
    },
    /// Moving chosen characters of a text (Shape tool): the text as it
    /// was, the characters, where the drag began.
    TextChars {
        start: Box<tracedraw_core::Shape>,
        chars: Vec<usize>,
        from: Point,
        begun: bool,
    },
    /// Dragging a text's spacing arrow (Shape tool): horizontal for
    /// character (or, with `word`, word) spacing, else line spacing.
    TextSpacing {
        start: Box<tracedraw_core::Shape>,
        horizontal: bool,
        word: bool,
        from: Point,
        begun: bool,
    },
    /// Freehand selection of nodes (Shape tool).
    NodeLasso {
        points: Vec<Point>,
    },
    /// Rubber-band selection of nodes (Shape tool).
    NodeMarquee {
        start: Point,
        current: Point,
    },
    /// Interactive fill: linear gradient from start to current.
    FillGradient {
        shape: ShapeId,
        start: Point,
        current: Point,
    },
    /// Moving a fountain handle of the selected object (Interactive Fill).
    FountainHandle {
        handle: crate::fill_tool::FountainHandle,
        /// The drag's undo step is recorded (the next moves join it).
        begun: bool,
    },
    /// Moving a node of a pattern fill's first tile (Interactive Fill,
    /// #3379).
    PatternHandle {
        handle: crate::pattern_fill_tool::PatternHandle,
        /// The drag's undo step is recorded (the next moves join it).
        begun: bool,
    },
    /// Moving the whole fill (or transparency) by its line: the press
    /// point and the start node's place then (Interactive Fill,
    /// Transparency).
    FountainLine {
        press: Point,
        origin: Point,
        /// The drag's undo step is recorded (the next moves join it).
        begun: bool,
    },
    /// Moving a drop shadow by its line: the press point and the shadow's
    /// end then (Drop Shadow).
    ShadowLine {
        press: Point,
        end: Point,
        begun: bool,
    },
    /// Zoom tool rubber band.
    ZoomBox {
        start: Point,
        current: Point,
    },
    /// Contour tool drag sets the offset.
    ContourDrag {
        start: Point,
    },
    /// Block Shadow or Inner Shadow tool: the selected shadow's end
    /// square, pressed at `press` with the shadow's offset `from` (#1280).
    OffsetShadow {
        press: Point,
        from: tracedraw_core::geometry::Vec2,
    },
    /// Connector tool drag from one object to another.
    Connector {
        from: ShapeId,
        start: Point,
        current: Point,
    },
    /// Moving a custom connector anchor (Anchor Editing tool).
    Anchor {
        shape: ShapeId,
        index: usize,
    },
    /// Dragging a drop shadow offset (Drop Shadow tool).
    Shadow {
        shape: ShapeId,
        start: Point,
    },
    /// Dragging a handle of the selected drop shadow (Drop Shadow tool),
    /// to the pointer plus `grab` (zero on a handle; from the press to
    /// the end handle when the shadow itself was taken).
    ShadowHandle {
        handle: crate::shadow_tool::ShadowHandle,
        grab: tracedraw_core::geometry::Vec2,
        /// The drag's undo step is recorded (the next moves replace it).
        begun: bool,
    },
    /// Dragging a selection across the text being edited (Text tool).
    TextSelect,
    /// Dragging the selected characters `range` of the text being edited
    /// to the place `to` in it (#5609); `moved` once the pointer left
    /// the press.
    TextMove {
        range: (usize, usize),
        to: usize,
        moved: bool,
    },
    /// Dragging a paragraph text frame (Text tool).
    TextFrame {
        start: Point,
        current: Point,
    },
    /// Dragging a new guideline out of a ruler.
    NewGuide {
        horizontal: bool,
        pos: Point,
    },
    /// The mirror lines of the symmetry being edited, dragged with the
    /// Pick tool: moved (the centre follows the pointer) or, from a
    /// turning handle, turned about the centre.
    /// One of the document grid's axis controls dragged with the Pick
    /// tool from `from` (page space), the grid as it was, an arrow
    /// spanning `cells` cells (#4395).
    GridAxis {
        part: crate::grid_axis::AxisPart,
        from: Point,
        start: tracedraw_core::document::GridSettings,
        cells: f64,
    },
    /// A handle of the selected object's Grid effect dragged with the
    /// Pick tool, from `from` (page space), the grid as it was.
    GridHandle {
        id: ShapeId,
        handle: crate::grid_handles::GridHandle,
        from: Point,
        start: tracedraw_core::live::Effect,
    },
    SymmetryLines {
        id: ShapeId,
        turn: bool,
        from: Point,
        start_center: Point,
        start_angle: f64,
    },
    /// Dragging an existing guideline: where the press was, the guideline
    /// as it was and as it is now (committed on release).
    MoveGuide {
        index: usize,
        press: Point,
        start: tracedraw_core::document::Guide,
        guide: tracedraw_core::document::Guide,
        /// How far the drag carries the other selected guidelines: the
        /// pressed one's snapped move, the pointer's along a free axis.
        delta: Vec2,
    },
    /// Turning a guideline about its pivot with a rotation handle.
    RotateGuide {
        index: usize,
        pivot: Point,
        guide: tracedraw_core::document::Guide,
        /// The guideline as the press found it, and the angle (degrees)
        /// of the pressed handle seen from the pivot.
        start: tracedraw_core::document::Guide,
        grab: f64,
    },
    /// Dragging the rotation centre of the guideline in rotate mode
    /// (#1850); the guideline stays where it is.
    GuidePivot,
    /// Dragging the ruler origin out of the corner between the rulers.
    RulerOrigin {
        pos: Point,
    },
}

/// Steps of the curve being drawn, for Ctrl+Z and Ctrl+Shift+Z while
/// drawing: how it was before each press that changed it (`None`: before
/// its first node), and the states undone. Cleared when the curve is
/// finished, closed or dropped.
#[derive(Debug, Clone, Default)]
pub struct CurveSteps {
    pub undo: Vec<Option<CurveInProgress>>,
    pub redo: Vec<Option<CurveInProgress>>,
}

impl CurveSteps {
    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }
}

/// Where a line drawn with the Pen or Bezier tool goes on from: a node
/// (page) and the handle the next segment leaves along.
pub type PenEnd = (Point, Option<Point>);

/// A step that made or changed a curve drawn with the Pen or Bezier tool
/// (#631): the curve, the tool, and where the line goes on from once the
/// step is undone (`undo_to`) or redone (`redo_to`; none when it closed
/// the curve).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PenStep {
    pub shape: ShapeId,
    pub tool: Tool,
    pub undo_to: Option<PenEnd>,
    pub redo_to: Option<PenEnd>,
}

/// Millimetres within which a B-Spline control point is the one before
/// it (the same pointer position, up to rounding).
const SAME_CONTROL_POINT: f64 = 1e-9;

/// Bezier / polyline tool in progress.
#[derive(Debug, Clone, Default)]
pub struct CurveInProgress {
    /// Taken up again by an undo or redo of a Pen or Bezier step (#631):
    /// another undo or redo replaces it.
    pub resumed: bool,
    /// Nodes placed so far with their outgoing handle (dragged with the
    /// Bezier/Pen tool); the incoming handle mirrors the previous node's.
    pub nodes: Vec<(Point, Option<Point>)>,
    /// Polyline tools make straight segments; curve tools make curves.
    pub smooth: bool,
    /// Pointer is being dragged to set the handle of the last node.
    pub dragging_handle: bool,
    /// B-Spline tool: the nodes are control points the curve runs near.
    pub bspline: bool,
    /// Curvature Pen (with `bspline`, whose clicks it shares): the curve
    /// runs through the points placed, smooth at each, with a corner at
    /// the fixed ones (placed with Alt, C or V held); it is made a plain
    /// curve, its points its nodes.
    pub curvature: bool,
    /// B-Spline tool: the control points placed with C or V held, which
    /// the curve passes through with a corner (fixed points, #2060); one
    /// flag a node, missing ones floating.
    pub spline_fixed: Vec<bool>,
    /// B-Spline tool: Ctrl+C or Ctrl+V pressed while Ctrl is held to
    /// keep a line straight. The window turns those keys into copy and
    /// paste, never a held C or V, so the press is kept here: the next
    /// point placed while Ctrl is still held is fixed (#2694).
    pub spline_fix_key: bool,
    /// Nodes made cusps (clicking the last node again, C while pulling a
    /// handle, a click after a dragged node): their incoming handle as it
    /// was frozen (`None`: the segment arrives straight), no longer the
    /// mirror of their outgoing one.
    pub in_handles: std::collections::BTreeMap<usize, Option<Point>>,
    /// Nodes made smooth (S while drawing, #2876): the length their
    /// incoming handle keeps; it lies opposite the outgoing handle, which
    /// can still be pulled longer or shorter on its own.
    pub in_lengths: std::collections::BTreeMap<usize, f64>,
    /// A press on the first node closes the curve: while it is dragged,
    /// where the pointer is (it pulls the closing segment's handle at the
    /// first node; the first node's own outgoing handle stays).
    pub closing: Option<Point>,
    /// Alt held while a handle is pulled moves the node instead: the last
    /// pointer position of that move.
    pub alt_from: Option<Point>,
    /// B-Spline tool: the open B-spline taken up again from one of its
    /// ends (#5332). The nodes are its control points (page space), the
    /// end clicked last; finished or closed, they become that curve's
    /// control points instead of a curve of their own.
    pub continues: Option<ShapeId>,
}

impl CurveInProgress {
    /// The incoming handle of node `i`: frozen for a cusp, else the mirror
    /// of its outgoing handle about the node.
    pub fn in_handle(&self, i: usize) -> Option<Point> {
        let (p, out) = *self.nodes.get(i)?;
        if let Some(h) = self.in_handles.get(&i) {
            return h.filter(|h| (*h - p).hypot() > 1e-9);
        }
        let out = out.filter(|o| (*o - p).hypot() > 1e-9);
        if let (Some(len), Some(o)) = (self.in_lengths.get(&i), out) {
            let d = o - p;
            let n = d.hypot();
            if n > 1e-12 && *len > 1e-9 {
                return Some(p - d * (len / n));
            }
            return None;
        }
        out.map(|o| p - (o - p))
    }

    /// The node keys while a curve is drawn (#2876), on the last node:
    /// C a cusp (its handles move apart), S smooth (the incoming handle
    /// keeps its length, opposite the outgoing one), Y symmetrical (the
    /// incoming handle mirrors the outgoing one).
    pub fn set_last_node_type(&mut self, ty: tracedraw_core::nodes::NodeType) {
        use tracedraw_core::nodes::NodeType;
        let Some(i) = self.nodes.len().checked_sub(1) else {
            return;
        };
        match ty {
            NodeType::Cusp => self.freeze_last_in(),
            NodeType::Smooth => {
                let p = self.nodes[i].0;
                let len = self.in_handle(i).map_or(0.0, |h| (h - p).hypot());
                self.in_handles.remove(&i);
                self.in_lengths.insert(i, len);
            }
            _ => {
                self.in_handles.remove(&i);
                self.in_lengths.remove(&i);
            }
        }
    }

    /// Make the last node a cusp: its incoming handle stays as it is now
    /// and it has no outgoing handle, so the next segment leaves it
    /// straight (unless a new handle is pulled).
    pub fn cusp_last(&mut self) {
        let Some(i) = self.nodes.len().checked_sub(1) else {
            return;
        };
        let incoming = self.in_handle(i);
        self.in_handles.insert(i, incoming);
        self.in_lengths.remove(&i);
        self.nodes[i].1 = None;
    }

    /// Freeze the last node's incoming handle where it is, so pulling its
    /// handle further moves the outgoing side only (C while dragging).
    pub fn freeze_last_in(&mut self) {
        let Some(i) = self.nodes.len().checked_sub(1) else {
            return;
        };
        let incoming = self.in_handle(i);
        self.in_handles.insert(i, incoming);
        self.in_lengths.remove(&i);
    }

    /// The handle the closing drag gives the first node for the closing
    /// segment: where the pointer is, so the segment arrives from the side
    /// the drag goes to (drag left, the handle lies left), and the first
    /// node's own outgoing handle stays (#358). `None` for a press
    /// without a drag: the segment arrives with no handle.
    pub fn closing_handle(&self) -> Option<Point> {
        let first = self.nodes.first()?.0;
        let p = self.closing?;
        ((p - first).hypot() > 1e-9).then_some(p)
    }

    /// A press on the first node closes the curve: from two nodes with
    /// the curve tools that pull handles (a leaf or a lens of two nodes,
    /// #356), from three with the others.
    pub fn closes_at_first(&self) -> bool {
        let needed = if self.smooth && !self.bspline { 2 } else { 3 };
        self.nodes.len() >= needed
    }

    /// Path through the nodes, optionally extended to a preview point.
    pub fn path(&self, preview: Option<Point>) -> tracedraw_core::BezPath {
        self.path_closed(preview, false)
    }

    /// [`Self::path`], closed onto the first node when `closed`.
    pub fn path_closed(&self, preview: Option<Point>, closed: bool) -> tracedraw_core::BezPath {
        if closed && self.bspline {
            let pts: Vec<Point> = self.nodes.iter().map(|n| n.0).collect();
            if self.curvature {
                return tracedraw_core::geometry::curvature_path(&pts, &self.spline_fixed, true);
            }
            return tracedraw_core::geometry::bspline_path_fixed(&pts, &self.spline_fixed, true);
        }
        let mut path = self.open_path(preview);
        if closed {
            // The closing segment: curved when the last node leaves with a
            // handle or the closing drag pulled one at the first node.
            let last = self.nodes.len().saturating_sub(1);
            if let (Some((first, _)), Some((end, end_out))) =
                (self.nodes.first().copied(), self.nodes.last().copied())
            {
                let end_out = end_out.filter(|o| (*o - end).hypot() > 1e-9);
                let into = self.closing_handle();
                if self.smooth && last > 0 && (end_out.is_some() || into.is_some()) {
                    path.curve_to(end_out.unwrap_or(end), into.unwrap_or(first), first);
                }
            }
            path.close_path();
        }
        path
    }

    /// B-Spline: the control points of the curve a click at `preview`
    /// would make, the pointer as a tentative next point. A pointer still
    /// on the last point (right after a click) adds nothing: a doubled end
    /// point would bend the curve's end, and the curve made has it once
    /// (#1506). A click there places no second point either.
    pub fn bspline_controls(&self, preview: Option<Point>) -> Vec<Point> {
        let mut pts: Vec<Point> = self.nodes.iter().map(|n| n.0).collect();
        if let Some(p) = preview.filter(|p| !self.on_last_control(*p)) {
            pts.push(p);
        }
        pts
    }

    /// The fixed-point flags to keep with the B-spline made: one a
    /// control point, `None` when none is fixed.
    pub fn spline_fixed_flags(&self) -> Option<Vec<bool>> {
        let mut flags = self.spline_fixed.clone();
        flags.resize(self.nodes.len(), false);
        flags.contains(&true).then_some(flags)
    }

    /// `p` is where the last control point already is.
    pub fn on_last_control(&self, p: Point) -> bool {
        self.nodes
            .last()
            .is_some_and(|n| (n.0 - p).hypot() <= SAME_CONTROL_POINT)
    }

    fn open_path(&self, preview: Option<Point>) -> tracedraw_core::BezPath {
        let mut path = tracedraw_core::BezPath::new();
        let mut nodes: Vec<(Point, Option<Point>)> = self.nodes.clone();
        if let Some(p) = preview {
            nodes.push((p, None));
        }
        if self.bspline {
            let pts = self.bspline_controls(preview);
            if self.curvature {
                return tracedraw_core::geometry::curvature_path(&pts, &self.spline_fixed, false);
            }
            return tracedraw_core::geometry::bspline_path_fixed(&pts, &self.spline_fixed, false);
        }
        for (i, (p, _)) in nodes.iter().enumerate() {
            if i == 0 {
                path.move_to(*p);
                continue;
            }
            let (prev, prev_out) = nodes[i - 1];
            let prev_out = prev_out.filter(|o| (*o - prev).hypot() > 1e-9);
            let cur_in = if i < self.nodes.len() {
                self.in_handle(i)
            } else {
                None
            };
            match (self.smooth, prev_out, cur_in) {
                (false, _, _) | (true, None, None) => path.line_to(*p),
                (true, po, ci) => path.curve_to(po.unwrap_or(prev), ci.unwrap_or(*p), *p),
            }
        }
        path
    }
}

/// Artistic text being typed.
pub use crate::text_editing::TextEdit;

#[derive(Debug, Clone, Default)]
pub struct Clipboard {
    pub shapes: Vec<Shape>,
    /// The object styles of the drawing copied from, so that pasted
    /// objects keep their links only to the same styles.
    pub styles: Vec<tracedraw_core::ObjectStyle>,
    /// The symbols of the drawing copied from, so that pasted instances
    /// show the same symbols in any drawing (#678).
    pub symbols: Vec<tracedraw_core::Symbol>,
    /// What the system clipboard held right after this copy (see
    /// `clipboard::Mark`).
    pub system: crate::clipboard::Mark,
    /// Guidelines copied with no objects selected: pasted where they were
    /// (#376).
    pub guides: Vec<tracedraw_core::document::Guide>,
    /// The centre of the page copied from: pasted on a page of another
    /// size, the objects keep their place from the page's centre (#4755).
    pub page_center: Option<Point>,
    /// Where the objects were copied from: the drawing, the layer of
    /// each object of `shapes`, and the layer made active in the Objects
    /// docker then. Pasted in the same drawing they go back to their own
    /// layers, not all to the topmost one (#5622).
    pub from: Option<CopiedFrom>,
}

/// See [`Clipboard::from`].
#[derive(Debug, Clone, Default)]
pub struct CopiedFrom {
    pub drawing: u64,
    pub layers: Vec<Option<LayerId>>,
    pub picked: Option<LayerId>,
}

/// Centres of rotation the user moved. One object's is kept in the
/// object's own space, so it travels with the object when it is moved,
/// scaled or turned; that of several objects together as a place within
/// their bounds (keyed by the objects, in id order). Both stay after the
/// selection changes, so selecting the same objects again finds them.
#[derive(Debug, Clone, Default)]
pub struct Pivots {
    pub single: std::collections::HashMap<ShapeId, Point>,
    pub several: std::collections::HashMap<Vec<ShapeId>, (f64, f64)>,
}

/// The extensions File > Open reads.
pub const OPEN_EXTENSIONS: &[&str] = &[
    "cdr", "cdt", "cdrt", "csl", "cmx", "tdraw", "svg", "svgz", "pdf", "ai", "eps", "ps", "prn",
    "dxf", "psd", "psb", "emf", "wmf", "plt", "hpgl", "hgl", "txt", "rtf", "docx", "xlsx", "csv",
    "tsv", "pmd", "pm6", "p65",
];

/// The picture files a drawing is made of when they are opened (#2600).
pub const PICTURE_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "bmp", "gif", "webp", "tif", "tiff", "jxl",
];

/// The extensions File > Import reads (besides those of installed script
/// filters).
pub const IMPORT_EXTENSIONS: &[&str] = &[
    "cdr", "cdt", "cdrt", "csl", "cmx", "tdraw", "svg", "svgz", "pdf", "ai", "eps", "ps", "prn",
    "dxf", "psd", "psb", "emf", "wmf", "plt", "hpgl", "hgl", "txt", "rtf", "docx", "xlsx", "csv",
    "tsv", "pmd", "pm6", "p65", "png", "jpg", "jpeg", "bmp", "gif", "webp", "tif", "tiff", "jxl",
];

/// The least memory the undo steps of one drawing may hold before the
/// oldest go (the newest always stays), next to Undo levels' step count.
#[cfg(not(target_arch = "wasm32"))]
pub const UNDO_MEMORY: usize = 1 << 30;
#[cfg(target_arch = "wasm32")]
pub const UNDO_MEMORY: usize = 256 << 20;

/// The memory the undo steps of one drawing may hold: a third of the
/// machine's memory, and never less than [`UNDO_MEMORY`]. Each step keeps
/// a copy of the drawing, so with 1 GB a drawing of half a million
/// objects (about 2 KB each) had room for its newest step only, and Undo
/// went back one step and no further (#4845).
pub fn undo_memory() -> usize {
    #[cfg(any(target_arch = "wasm32", target_pointer_width = "32"))]
    {
        UNDO_MEMORY
    }
    #[cfg(not(any(target_arch = "wasm32", target_pointer_width = "32")))]
    {
        static BYTES: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
        *BYTES.get_or_init(|| {
            let third = crate::opening::total_ram() / 3;
            usize::try_from(third).unwrap_or(usize::MAX).max(UNDO_MEMORY)
        })
    }
}

/// Auto-backups being written on a thread: the folder, and each file's
/// name and the drawing's state it holds with how its write went.
struct AutoBackupJob {
    dir: PathBuf,
    thread: std::thread::JoinHandle<Vec<BackupWritten>>,
}

/// An auto-backup's file name, the state of the drawing it holds (its
/// engine's instance and revision) and how its write went.
type BackupWritten = (String, (u64, u64), Result<(), String>);

/// Write one auto-backup (`files::write_creating_with`: a `.part` file
/// renamed when complete; the page's storage in a browser).
fn write_backup(path: &std::path::Path, doc: &tracedraw_core::Document) -> Result<(), String> {
    crate::files::write_creating_with(path, |w| {
        doc.write_tdraw_version(w, tracedraw_core::document::TDRAW_FORMAT_VERSION)
            .map_err(std::io::Error::other)
    })
    .map_err(|e| e.to_string())
}

/// What the page shows while nodes are dragged (see
/// [`App::node_drag_shown`]): the drawing's revision before the drag.
#[derive(Debug, Clone, Copy)]
pub struct NodeDragShown {
    pub revision: u64,
}

impl App {
    /// A step of a node, handle, segment or node transform drag is about
    /// to change the drawing: the page keeps showing the drawing as it
    /// was before the drag until the button is released (#1259).
    /// `begun`: a step of this drag was recorded before (its first step
    /// takes the revision to show).
    pub(crate) fn note_node_drag_step(&mut self, begun: bool) {
        if begun && self.node_drag_shown.is_some() {
            return;
        }
        self.node_drag_shown = Some(NodeDragShown {
            revision: self.engine.revision(),
        });
    }

    /// The revision of the drawing the page shows: during a node drag
    /// the one before the drag; `None` when no such drag is under way.
    pub fn node_drag_revision(&self) -> Option<u64> {
        let dragging = matches!(
            self.drag,
            Drag::NodeMove { begun: true, .. }
                | Drag::SegmentBend { begun: true, .. }
                | Drag::NodeTransform { begun: true, .. }
                | Drag::Handle { .. }
        );
        self.node_drag_shown
            .filter(|_| dragging)
            .map(|s| s.revision)
    }
}

/// The text fields of the property bar as read from a text object (see
/// [`App::text_shown`]). A field set to `None` was picked again by hand
/// (the font list, the size list), so it goes to every selected text even
/// when it equals what was shown.
#[derive(Debug, Clone, PartialEq)]
pub struct TextShown {
    pub shape: ShapeId,
    pub font: Option<String>,
    pub size_pt: Option<f64>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub strikethrough: Option<bool>,
}

pub struct App {
    pub engine: Engine,
    pub page: PageId,
    pub view: View,
    pub tool: Tool,
    pub previous_tool: Tool,
    /// How many times a tool was chosen (the toolbox, its flyouts, the
    /// standard bar, a tool's key), the same one again too: the Hints
    /// panel shows the chosen tool's page on each (#1321).
    pub tool_chosen: u64,
    /// The Zoom tool was picked with F2: after one zoom (a click, a
    /// right click or a marquee) the tool before it comes back (#1039).
    pub zoom_one_shot: bool,
    pub selection: Vec<ShapeId>,
    /// Focus mode: the object being edited on its own (see `focus.rs`).
    pub focus: Vec<ShapeId>,
    /// Second click on a selected object switches to rotate/skew handles.
    pub rotate_mode: bool,
    /// Where the user moved the centre of rotation (otherwise the
    /// selection's centre), kept for each object and each set of objects
    /// after the selection changes (see `Pivots`).
    pub pivots: Pivots,
    pub drag: Drag,
    /// A right click during a move, scale, rotation or skew: on release
    /// the change goes to copies and the originals stay.
    pub drag_copy: bool,
    /// Ctrl is held while the selection is moved with the Windows
    /// standard keys (Options > Tools > Pick): the drop leaves the
    /// original (#1436).
    pub ctrl_copy: bool,
    /// The scale being applied came from a side handle dragged with Alt:
    /// paragraph texts and tables keep their lines and take the scale in
    /// their letters (character width and size) as well as their frame
    /// (#1553).
    pub glyph_scale: bool,
    /// The clip frame under the pointer while the selection is moved
    /// over it: a release there with W adds the selection to it, with K
    /// replaces its contents (see `docs/behavior/clip-frame.md`).
    pub drop_frame: Option<ShapeId>,
    /// W and K held during that move.
    pub drop_keys: (bool, bool),
    /// The W key itself held during that move: a closed object under the
    /// pointer becomes a new clip frame holding the selection (#4227).
    pub drop_new_frame: bool,
    /// Alt (the fill) or Alt+Shift (the outline) held while the selection
    /// is moved with the left button: a release over another object
    /// copies that onto it, as the right-button drop menu does, and the
    /// selection stays (discussion #2066).
    pub drop_colour: Option<crate::drop_menu::DropAction>,
    /// The object under the pointer that would take it.
    pub drop_colour_target: Option<ShapeId>,
    /// The Pen or Bezier tool is dragging a node of the selected curve
    /// (as the Shape tool does), not drawing.
    pub pen_editing: bool,
    /// A paste event or paste shortcut press came and its key is still
    /// down (see `interaction::paste_without_text`).
    pub paste_seen: bool,
    /// A system clipboard read and picture preparation running in the background.
    pub clipboard_paste: Option<crate::clipboard::PendingPaste>,
    /// The clipboard's text being read off the window's thread for the
    /// text being edited, and that text (#4636).
    pub text_paste_read: Option<(std::sync::mpsc::Receiver<Option<String>>, ShapeId)>,
    pub curve: Option<CurveInProgress>,
    /// Undo and redo steps of `curve`, node by node.
    pub curve_steps: CurveSteps,
    /// The steps that made or changed a curve drawn with the Pen or
    /// Bezier tool, by (engine instance, step id). Undoing or redoing one
    /// takes the curve up again with that tool.
    pub pen_curve_steps: std::collections::HashMap<(u64, u64), PenStep>,
    pub text_edit: Option<TextEdit>,
    /// Text an input method is composing at the caret (Chinese, Japanese,
    /// Korean and other input methods), shown underlined until it is
    /// committed.
    pub ime_preedit: String,
    /// Characters copied while editing a text, with their formatting, for
    /// a paste into a text (#1378).
    pub text_clip: Option<crate::text_editing::TextClip>,
    /// The last trace made (its preset and settings), for Repeat Last
    /// Trace and Open Last Trace Settings (#452).
    pub last_trace: Option<(crate::trace::Preset, crate::trace::Settings)>,
    /// The Trace dialog's live preview: the trace of the selected bitmap
    /// worked out off the interface thread as the settings change.
    pub trace_live: crate::trace_preview::Live,
    /// The trace of the selected bitmaps running off the interface
    /// thread, shown in its progress window (`trace_job.rs`).
    pub trace_job: Option<crate::trace_job::TraceJob>,
    /// Text > Curves to Text reading off the interface thread.
    pub(crate) curves_job: Option<crate::curves_to_text::CurvesJob>,
    /// The Workflow window's steps, wires and results, kept while it is
    /// closed (`ui/workflow.rs`).
    pub workflow: Box<crate::ui::workflow::WorkflowState>,
    /// The digits typed with Alt held while editing text, for a character
    /// by its number (#447; the system does it on Windows).
    pub alt_code: String,
    /// The character the last Alt code typed, so the same character
    /// coming from the system as text right after is not typed twice.
    pub alt_composed: Option<char>,
    /// The last colours picked for a fill and for an outline (the
    /// palette's left and right clicks): the "current colours" the first
    /// built-in gradient runs between.
    pub current_colors: (Color, Color),
    /// A fill being dragged in a colour picker: the revision of the step it
    /// made and its colour (see `App::apply_fill_live`).
    pub live_fill: Option<(u64, Option<Color>)>,
    /// An outline being dragged in the outline editor: the revision of the
    /// step it made and its new colour (see
    /// `App::patch_selection_stroke_live`).
    pub live_stroke: Option<(u64, Option<Color>)>,
    /// A colour is being dragged in a picker: the colours it passes over
    /// do not join the document palette (see `App::remember_colors_of`).
    pub palette_hold: bool,
    pub file: Option<PathBuf>,
    /// The open drawings' files, kept from being deleted or renamed by
    /// another program while they are open (Windows, see `file_hold.rs`).
    pub file_holds: crate::file_hold::Holds,
    /// The file the drawing was read from, in any format (canonical), until
    /// it is saved under a name of its own: opening that file again shows
    /// this drawing instead of a second copy (#645).
    pub opened_from: Option<PathBuf>,
    /// The original CDR whose contents were simplified when opened.
    pub(crate) cdr_lossy_source: Option<PathBuf>,
    /// The drawing's file in a GitHub repository, when it came from one.
    pub remote: Option<crate::github::Remote>,
    /// The last vector object's picture without its bitmap effects, by its
    /// id and state (see `App::vector_base_cached`).
    #[allow(clippy::type_complexity)]
    pub vector_fx_base: std::cell::RefCell<
        Option<(
            (ShapeId, u64),
            (tracedraw_core::SharedBytes, u32, u32, tracedraw_core::Rect),
        )>,
    >,
    /// File > GitHub's session: the token, the request out, the history.
    pub github: crate::github::GithubSession,
    /// The `.cdr` version the active drawing is saved in: the version of
    /// the `.cdr` file it came from, or the one last chosen when saving
    /// it. `None`: the version of Options > Global > File Formats.
    pub cdr_version: Option<u16>,
    /// The `.cdr` version the active drawing was opened from, when it is
    /// one TraceDraw does not save in (older than the checked versions):
    /// Save asks for a version first.
    pub cdr_unsaved_version: Option<u16>,
    /// The `.tdraw` format version the active drawing is saved in: the
    /// version of the file it came from, or the one chosen in Save As.
    /// `None`: the current one.
    pub tdraw_version: Option<u32>,
    /// Save As's choice: the CMYK profile goes into `.cdr` files.
    pub cdr_embed_profile: bool,
    /// Save As's choice: the fonts the text uses go into `.cdr` files
    /// (version 16 and later, faces whose licence allows it).
    pub cdr_embed_fonts: bool,
    /// Save As's choice: the installed fonts the text uses go into
    /// `.tdraw` files (faces whose licence allows it).
    pub tdraw_embed_fonts: bool,
    pub status: String,
    /// The status message that opens the Options dialog at a page when
    /// clicked, while it is the one shown: the hint that hardware
    /// acceleration is off (General), the note of missing fonts when the
    /// Missing Fonts dialog is turned off (Warnings, #1243).
    pub status_opens_options: Option<(String, crate::ui::dialogs::OptionsPage)>,
    pub fit_pending: bool,
    /// The view each page of the drawing was last shown with in this
    /// window, so going back to a page shows it as it was left (#3434).
    pub page_views: std::collections::HashMap<PageId, crate::view::View>,
    /// A bitmap effect whose settings the Effects docker holds instead of
    /// its dialog (#4253), and the selection it was opened for.
    pub fx_panel: Option<crate::ui::effect_dialog::EffectState>,
    pub fx_panel_sel: Vec<ShapeId>,
    /// The values each Layer Effects entry was last given, so an effect
    /// taken away with its × (or a new object's) starts again from them
    /// instead of the defaults (#4242).
    pub layer_fx_last:
        std::collections::HashMap<crate::ui::layer_effects::Kind, tracedraw_core::live::Effect>,
    /// Set the view of Options > Display > View when a drawing opens
    /// with the next fit (a drawing just opened or made, #1134).
    pub open_view_pending: bool,
    pub units: Units,
    pub nudge_mm: f64,
    pub show_rulers: bool,
    pub show_grid: bool,
    /// The grid's axis controls on the canvas: its origin and the ends of
    /// its two axes drag with the Pick tool (Grid panel, #4395).
    pub grid_axis_controls: bool,
    /// The grid while its axis controls are dragged (#4395): drawn and
    /// snapped to in place of the document's, which takes it at the
    /// release in one step.
    pub grid_live: Option<tracedraw_core::document::GridSettings>,
    /// The Grid panel's name field for a new preset (#4395).
    pub grid_preset_name: String,
    pub show_status_bar: bool,
    pub show_dockers: bool,
    /// Shift, Ctrl and Alt held from the keys on the drawing, for a
    /// finger (#1499, #1996, touch_modifiers.rs).
    pub touch_mods: crate::touch_modifiers::TouchModifiers,
    /// The keys on the drawing as drawn this frame: each one's id and
    /// place (empty when they are not shown).
    pub touch_keys_shown: Vec<(&'static str, egui::Rect)>,
    /// A finger held down on one of those keys, and the finger drawing
    /// meanwhile (#2362, touch_modifiers.rs).
    pub key_fingers: crate::touch_modifiers::KeyFingers,
    /// The fingers on the drawing, for the taps of two and three fingers
    /// that undo and redo (touch_taps.rs).
    pub touch_tap: crate::touch_taps::TapGesture,
    /// The fingers on the window, for a second finger that leaves a copy
    /// of what the first one drags (#1691, touch_bars.rs).
    pub copy_fingers: crate::touch_bars::CopyFingers,
    /// The buttons of the touch bars as drawn this frame (empty when they
    /// are not shown).
    pub touch_bar_shown: Vec<(crate::touch_bars::BarCommand, egui::Rect)>,
    pub docker_tab: DockerTab,
    pub flyout_open: Option<usize>,
    /// The tool each toolbox group shows: the one last used from its flyout.
    pub toolbox_last: Vec<Tool>,
    /// The widest tool name among the toolbox's buttons, as measured when
    /// the toolbox was last drawn with captions (sizes its buttons).
    pub toolbox_caption_w: f32,
    pub clipboard: Option<Clipboard>,
    /// Files dropped where the windowing layer gave no place: whether
    /// they go into the drawing or open in tabs of their own is asked
    /// (#1142).
    pub drop_question: Vec<PathBuf>,
    /// The point the last files were dropped at and where the next file
    /// of that drop starts, when Options lines dropped files up (#5261).
    pub drop_row: Option<(Point, f64)>,
    /// Files dropped with one that asks a question first (how to read a
    /// PDF's text, which pages): each waits its turn, so the answer does
    /// not lose the others (#5883).
    pub drop_queue: std::collections::VecDeque<(PathBuf, crate::drop_files::DropOn, Option<Point>)>,
    /// A file drag over the window, to tell a drop or a leave that never
    /// reached the program on Windows (#2686).
    pub file_drag: crate::drop_files::FileDrag,
    pub duplicate_offset: Vec2,
    /// Q held down on its own: all snapping off while it is held (#3072).
    pub snap_held_off: bool,
    /// When the last press or repeat of Q held on its own came (input
    /// time, seconds); a hold whose release never reached the window
    /// ends when the repeats stop (#4466).
    pub snap_hold_seen: Option<f64>,
    /// The last Duplicate: each original and its copy. While the copies
    /// are the selection, the next Duplicate repeats what was done to
    /// them since (moved, scaled, turned), as the reference program's
    /// smart duplicate does (#559). Deselecting them ends it (#1494).
    pub last_duplicate: Vec<(ShapeId, ShapeId)>,
    /// [`last_duplicate`](Self::last_duplicate) was made in place (the
    /// + key): until the copies are moved, turned or scaled, the next
    /// Duplicate uses the duplicate offset; after, it repeats that step
    /// (#3520).
    pub last_duplicate_in_place: bool,
    /// The turn and the move each copy of the last Duplicate took, and the
    /// step that made it, when it was done as the two of them
    /// (see `moved_and_turned`).
    pub(crate) last_duplicate_turn: Option<(Option<u64>, Affine, Vec2)>,
    /// [`last_duplicate`](Self::last_duplicate) as it was when its copies
    /// were deselected, with the drawing's revision and the selection
    /// then: Undo with nothing changed since selects the copies again and
    /// brings the repeat back, for a deselect made by accident (#1494).
    pub forgotten_duplicate: Option<(Vec<(ShapeId, ShapeId)>, u64, Vec<ShapeId>)>,
    /// Invert Selection and Select Similar made with the drawing
    /// unchanged since: Undo and Redo take them back and make them again
    /// before the drawing's own steps (#2002).
    pub selection_steps: crate::select_similar::SelectionSteps,
    /// The last Duplicate of guidelines, which the next one repeats in
    /// the same way while the copies are the selection (#1494).
    pub last_guide_duplicate: Option<crate::guides::GuideDuplicate>,
    // Defaults for new objects (no fill, black hairline).
    pub polygon_points: u32,
    /// The box drag of a polygon or star is held to a square with Ctrl:
    /// the polygon is then regular, inscribed in that square's circle,
    /// not stretched to fill the square (#1929).
    pub box_regular: bool,
    pub star_sharpness: f64,
    /// Star tool: draw complex stars (sides crossing), their points and
    /// sharpness.
    pub star_complex: bool,
    pub complex_points: u32,
    pub complex_sharpness: u32,
    /// Corners of new rectangles (style, sizes, relative scaling).
    pub rect_corners: tracedraw_core::Corners,
    /// The property bar's lock: one corner size edits them all.
    pub corners_together: bool,
    /// The Shape tool's chosen rectangle corners (a click, Shift or Ctrl
    /// click, or a marquee): dragging one of them changes those corners
    /// only.
    pub rect_corners_selected: Vec<(tracedraw_core::ShapeId, usize)>,
    /// The selection as a marquee (or freehand region) left it. While the
    /// selection still equals it, shaping and joining take the bottom-most
    /// object as their target instead of the one selected last.
    pub marquee_selection: Option<Vec<tracedraw_core::ShapeId>>,
    /// Create Boundary keeps the holes inside the objects' outer edge
    /// (White Underbase: no white under a hole in the art); the command
    /// itself gives the outer edge alone (#6811).
    pub(crate) boundary_keeps_holes: bool,
    /// The object selected last (#5665): new objects take its fill and
    /// outline with Options > Edit > that option on.
    pub style_source: Option<tracedraw_core::ShapeId>,
    /// The engine revision clones were last brought up to date at (see
    /// `object_clone.rs`).
    pub clone_sync_revision: u64,
    pub ellipse_arc: Option<tracedraw_core::EllipseArc>,
    /// The 2-Point Line tool draws quarter arcs (`drag_copies.rs`), bowed
    /// the other way with `line_arc_flip`.
    pub line_arc: bool,
    pub line_arc_flip: bool,
    /// The copies a shape drag left with C held, until it ends.
    pub drag_copies: Option<crate::drag_copies::DragCopies>,
    /// The Contour tool's and panel's values and the tool's drag.
    pub contour: crate::contour_tool::ContourSettings,
    pub contour_drag: Option<crate::contour_tool::ContourDrag>,
    /// A contour handle being dragged, and whether it has moved yet (the
    /// first move starts the undo step).
    pub contour_handle_drag: Option<(crate::contour_tool::ContourHandle, bool)>,
    /// The Blend tool's control being dragged on the canvas, and the
    /// start or end square's drag of its object.
    pub blend_handle_drag: Option<crate::blend_tool::BlendHandle>,
    pub blend_end_drag: Option<crate::blend_tool::EndDrag>,
    pub spiral_revolutions: u32,
    pub spiral_logarithmic: bool,
    pub common_shape: crate::tools2::CommonShape,
    /// The Common Shapes tool's own set, My shapes (`my_shapes.rs`).
    pub my_shapes: crate::my_shapes::MyShapes,
    /// The shape of My shapes picked for the Common Shapes tool (`None`:
    /// `common_shape`).
    pub my_shape: Option<u64>,
    /// A shape of My shapes being named: its uid and the name typed so
    /// far (asked right after Add Selection as Common Shape and by
    /// Rename, #2360).
    pub my_shape_naming: Option<(u64, String)>,
    pub table_rows: u32,
    pub table_cols: u32,
    /// Create New Table's width and height in millimetres.
    pub table_size: (f64, f64),
    /// Cell fill and border of the next table drawn.
    pub table_fill: Fill,
    /// Block shadow colour and gap for the next drag.
    pub block_shadow_color: Color,
    pub block_shadow_gap: f64,
    /// How far the Block Shadow tool grows a new shadow all round (#4378).
    pub block_shadow_expand: f64,
    /// Inner shadow colour, opacity (0..1), feathering (mm) and merge
    /// mode for the next drag (#2473).
    pub inner_shadow: InnerShadowStyle,
    pub table_border: Option<Stroke>,
    pub graph_rows: u32,
    pub graph_cols: u32,
    /// Graph Paper as a radial grid: rings and spokes.
    pub graph_radial: bool,
    pub graph_rings: u32,
    pub graph_spokes: u32,
    /// The Action Lines tool's settings (#1617).
    pub action_lines: crate::action_lines::ActionLines,
    /// The Shape Generator panel's settings (#3412, #3413).
    pub shape_gen: crate::shape_gen::ShapeGenSettings,
    /// The Shape Generator's live differential growth.
    pub shape_gen_growth: Option<crate::shape_gen_growth::GrowthLive>,
    /// The Shape Generator tool's preview, kept between the frames of a
    /// drag.
    pub shape_gen_tool_cache: std::cell::RefCell<Option<crate::shape_gen_tool::ToolPreview>>,
    /// Pattern fills made in this session without becoming the default
    /// fill (the Shape Generator's Make Pattern Fill, #4901), newest
    /// last: the pattern lists offer them after the default fill.
    pub made_patterns: Vec<tracedraw_core::Fill>,
    /// Speech Balloon tool (#2179): the style, the tail's width (percent
    /// of the body's smaller side) and bend for new balloons, and the
    /// balloon whose tail tip is being dragged.
    pub balloon_style: crate::balloons::BalloonStyle,
    pub balloon_width: f64,
    pub balloon_bend: f64,
    pub balloon_tip_drag: Option<ShapeId>,
    /// 3-point tools: the base segment already dragged, waiting for the third click.
    pub three_point_base: Option<(Point, Point)>,
    /// 3-Point Curve by clicks (#6287): the chord's first click, waiting
    /// for the second.
    pub three_point_first: Option<Point>,
    /// The Objects panel was clicked after the drawing: with Options >
    /// Edit > Arrow keys in the Objects panel, the arrows move among its
    /// rows (#6239).
    pub objects_panel_focus: bool,
    /// Options > Tools > Type measures while drawing (#6290): what has
    /// been typed so far, and the corner a Rectangle or Ellipse tool
    /// click left for a typed size.
    pub typed_measure: String,
    pub measure_anchor: Option<Point>,
    /// The first line of the 3-Point Ellipse is being dragged with Ctrl
    /// held: it is the radius of a circle round the press point, drawn
    /// when the button is let go (#2550).
    pub three_point_circle: bool,
    pub media_width: f64,
    pub media_angle: f64,
    pub dimension_points: Vec<Point>,
    /// The end node the Join tool holds after a click (#2150).
    pub join_pending: Option<crate::join_tool::JoinEnd>,
    /// The formula settings used last, for the next new formula (#2183).
    pub last_formula: Option<crate::formula::FormulaSpec>,
    /// The Transform Each settings used last.
    pub last_transform_each: crate::ui::transform_each::TransformEach,
    /// The Light Flare settings used last.
    pub last_flare: crate::ui::flare::Flare,
    /// Object > Insert > Calendar's settings, for the next one (#4662).
    pub last_calendar: crate::ui::calendar::Calendar,
    /// Object > Insert > Impact Lines' settings (#4850).
    pub last_impact: crate::ui::impact::Impact,
    /// File > Import as Contact Sheet's settings (#4977).
    pub last_contact_sheet: crate::ui::contact_sheet::ContactSheet,
    /// Object > Clip Frame > Photo Collage's settings (#4903).
    pub last_collage: crate::ui::collage::Collage,
    /// The Serial Numbers settings used last.
    pub last_serials: crate::ui::serials::Serials,
    /// Text > Number in Sequence's last settings (D#4344).
    pub last_number_texts: crate::number_texts::NumberTexts,
    /// The settings of the chart inserted last.
    pub last_chart: Option<crate::chart::ChartSpec>,
    pub blend_steps: u32,
    /// The Blend docker's options for the next blend (and the shown one).
    pub blend_options: tracedraw_core::live::BlendOptions,
    /// The Blend docker's step mode: a fixed distance between steps along
    /// a path instead of a step count.
    pub blend_spacing_mm: f64,
    /// Blend docker: the colour acceleration follows the object one.
    pub blend_link_accel: bool,
    /// The Extrude docker's page (camera, rotation, lighting, colour,
    /// bevel).
    pub extrude_page: usize,
    /// Extrude docker: the vanishing point's X and Y are measured from the
    /// object's centre instead of the page origin.
    pub extrude_measure_object: bool,
    /// The Distort tool's values (its bar) and its drag under way.
    pub distort: crate::distort_tool::DistortSettings,
    pub distort_drag: Option<crate::distort_tool::DistortDrag>,
    /// Where each object's handle line was last dragged: its direction,
    /// and the Twister handle's length (page mm). The handles are free,
    /// they end where they were let go (#1263, #1442).
    pub distort_lines: std::collections::HashMap<ShapeId, crate::distort_tool::HandleLine>,
    pub brush_radius: f64,
    /// Eraser nib: thickness in mm and shape.
    pub eraser_width: f64,
    pub eraser_square: bool,
    /// The Eraser on pictures (#3043): hardness, the share of the nib's
    /// radius erased fully before the edge fades out (0 to 1), and
    /// strength, how much of a pixel it erases at most (0 to 1).
    pub eraser_hardness: f64,
    pub eraser_strength: f64,
    pub shadow_default: tracedraw_core::Shadow,
    pub text_font: String,
    pub text_size_pt: f64,
    /// The font and size of new text (Options > Text > Display): the
    /// fields above follow the text selected, these do not (#449).
    pub text_default_font: String,
    pub text_default_size: f64,
    /// Bold, italic and the alignment of new text. Bold, italic or an
    /// alignment given to a selected text change that text only; they
    /// stayed on the bar and every new text took them (#2346).
    pub text_default_bold: bool,
    pub text_default_italic: bool,
    pub text_default_align: tracedraw_core::TextAlign,
    pub text_bold: bool,
    pub text_italic: bool,
    pub text_underline: bool,
    /// The text bar's Strikethrough (#1022).
    pub text_strikethrough: bool,
    /// What the text fields above showed when they were last read from a
    /// text object: with several text objects selected, only the fields
    /// changed since then go to all of them (#1304).
    pub text_shown: Option<TextShown>,
    pub text_align: tracedraw_core::TextAlign,
    pub eyedropper_color: Option<Color>,
    pub eyedropper_attrs: Option<crate::eyedropper::SampledAttrs>,
    pub eyedropper_groups: crate::eyedropper::AttrGroups,
    /// Apply mode (after a sample) versus Select mode.
    pub eyedropper_apply: bool,
    /// Shift held alone with the Colour Eyedropper since it went down
    /// (no click or other key yet): let go, it switches Select and Apply
    /// (#4723). `None` while Shift is up.
    pub eyedropper_shift_tap: Option<bool>,
    /// Bitmap sample box side in pixels: 1, 2 or 5.
    pub eyedropper_sample: u32,
    /// Sample from Screen: the next click anywhere in the window samples
    /// the colour shown there (#3040).
    pub eyedropper_screen: bool,
    /// The One-Shot Color Eyedropper command (#6565) chose the tool: once
    /// a colour went onto the selection, the tool before it comes back.
    pub eyedropper_one_shot: bool,
    /// The colour eyedropper started from the status bar's outline part
    /// (#4671): the colour goes to the outline without Shift.
    pub eyedropper_to_outline: bool,
    /// The outline, not the fill, chosen with X for the Color
    /// Eyedropper's Shift+click (Options > Edit, #5666).
    pub color_target_outline: bool,
    /// The Shape tool's Bulge, percent: 100 bows a segment into a quarter
    /// circle, negative the other way (#3335).
    pub segment_bulge: f64,
    /// A sample of the window's pixels on its way (#3040).
    pub screen_sample: Option<crate::screen_sample::ScreenSample>,
    /// Frames waited for the window's read-back.
    pub screen_sample_frames: u32,
    /// The colour eyedroppers' readout beside the pointer (#990).
    pub eyedropper_hover: crate::eyedropper::HoverReadout,
    /// Whether the Color Eyedropper's pointer is on an outline, as last
    /// worked out (#5464).
    pub eyedropper_outline_hover:
        std::cell::Cell<Option<(crate::eyedropper::OutlineKey, bool)>>,
    pub canvas_rect: egui::Rect,
    pub pointer_page: Option<Point>,
    /// The palette shown in the bottom strip (the first visible one).
    pub palette: Vec<(String, Color)>,
    /// [`Self::palette`] as an RGB drawing shows it, worked out when the
    /// palette changes (#620).
    pub palette_rgb: Vec<(String, Color)>,
    /// First swatch shown in the bottom strip (its scroll position).
    pub palette_scroll: usize,
    /// The same for the document palette row.
    pub doc_palette_scroll: usize,
    /// The palettes shown after the first one (Window > Color Palettes),
    /// a strip each (#1164).
    pub extra_palettes: Vec<crate::ui::palette::ExtraRow>,
    /// What a strip no longer there scrolls (nothing reads it).
    pub palette_scroll_spare: usize,
    /// The length each palette strip had last (by its row key), for
    /// the rows "Fit" gives it.
    pub palette_lens: std::collections::HashMap<u8, f32>,
    /// A palette bar being dragged to a new place.
    pub palette_bar_drag: Option<crate::ui::palette_bars::PaletteBarDrag>,
    /// The palette being renamed: its id and the name typed so far.
    pub palette_rename: Option<(String, String)>,
    /// The Palette Manager's selection, filter and row being dragged.
    pub palette_manager: crate::ui::palette_manager::ManagerState,
    /// The document palette swatch clicked last (Delete color acts on it).
    pub doc_palette_current: Option<usize>,
    /// Pop-up of a palette colour's shades (click and hold a swatch): the
    /// colour and where the swatch is.
    pub palette_shades: Option<(Color, egui::Pos2)>,
    /// All colours of a palette at once (the expand button): which row.
    pub palette_expanded: Option<crate::ui::palette::Row>,
    pub raster: Box<std::cell::RefCell<crate::raster::Raster>>,
    /// The exposed parts of the page border, reused while the view zooms.
    pub(crate) zoom_page_border: std::cell::RefCell<crate::canvas::ZoomPageBorder>,
    /// The low-resolution picture of an object whose contour or shadow
    /// is dragged (D#4226).
    pub effect_preview: std::cell::RefCell<Option<crate::effect_drag_preview::EffectPreview>>,
    /// The page's picture while nodes or a segment are dragged with the
    /// Shape tool (#1259): the drawing as it was before the drag is
    /// what the page shows, the edited curve following the pointer as
    /// the thin line the Shape tool draws over it, so the outline (its
    /// width nodes, brush, arrowheads, effects) is not made again every
    /// frame; it is made once when the drag ends.
    pub node_drag_shown: Option<NodeDragShown>,
    /// The visual bounds of objects with live effects, for the document
    /// revision they were measured at (see [`App::visual_bounds`]);
    /// plain objects' geometric bounds measured once per change of the
    /// drawing share it (see [`App::plain_bounds_cached`], #3559).
    pub visual_cache: std::cell::RefCell<(u64, std::collections::HashMap<ShapeId, Rect>)>,
    /// The letters of each text clicked at, as curves in page space,
    /// for "Pick text only on its letters" (#4956); kept until the
    /// drawing changes.
    pub letters_cache:
        std::cell::RefCell<(u64, std::collections::HashMap<ShapeId, tracedraw_core::geometry::BezPath>)>,
    /// The Edit Fill dialog's fill is shown on the selection as an engine
    /// preview (#436).
    pub fill_preview: bool,
    /// The Outline Pen dialog's outline is shown on the selection as an
    /// engine preview (#741).
    pub outline_preview: bool,
    /// The Recolor dialog shows its change on the drawing.
    pub recolor_preview: bool,
    /// Bend with Pins shows its bend on the drawing (#5184).
    pub pins_preview: bool,
    /// A bitmap effect dialog's effect shown on the selection while it is
    /// open, made off the interface thread (see `fx::preview`).
    pub fx_preview: crate::fx::preview::FxPreview,
    /// The selected objects in page space, for the drawing, its revision
    /// and the selection they were gathered for (see
    /// [`App::selected_rc`]).
    pub selected_cache: std::cell::RefCell<Option<SelectedCache>>,
    /// Where the page's paragraph text frames and empty clip frames
    /// are, for the frames and marks drawn over the canvas, kept while
    /// the drawing and page stay the same.
    pub(crate) canvas_markers: std::cell::RefCell<crate::canvas::CanvasMarkers>,
    /// Mesh guides flattened at the current zoom, reused while panning
    /// and between frames; only changed edges need new subdivision.
    pub mesh_grid_cache: std::cell::RefCell<crate::canvas::MeshGridCache>,
    /// The selection's outlines flattened for Mask Outside Page, with the
    /// gathered selection and the zoom they were made for (see
    /// [`App::selected_outlines`]).
    #[allow(clippy::type_complexity)]
    pub outline_cache:
        std::cell::RefCell<Option<(std::rc::Rc<Vec<Shape>>, u32, std::rc::Rc<Vec<Vec<Point>>>)>>,
    /// Where the canvas began on screen when it was last drawn, so the
    /// drawing stays put in its window when the window moves (see
    /// `App::anchor_view`).
    pub view_anchor: Option<egui::Pos2>,
    /// How the drawings' windows are arranged (Window > Cascade, Tile
    /// Horizontally, Tile Vertically; tabs otherwise), and the
    /// arrangement and number of windows last laid out.
    pub window_layout: crate::ui::windows::WindowLayout,
    pub window_layout_seen: Option<(crate::ui::windows::WindowLayout, usize)>,
    /// Drawings in windows of their own (#2904), and the drawing the main
    /// window shows while the active one is in such a window.
    pub detached: Vec<crate::ui::detached::Detached>,
    pub main_window_doc: Option<(u64, u32)>,
    /// Whether each paragraph text overflows its frame, by document
    /// revision (laying text out every frame would be slow).
    pub overflow_cache: std::cell::RefCell<std::collections::HashMap<ShapeId, (u64, bool)>>,
    /// Paragraph texts flowed in the frames a drag gives them (#1327).
    pub live_reflow: std::cell::RefCell<crate::text_frames::LiveReflow>,
    /// The Shape Builder's parts crossed and the one under the pointer
    /// (#1149).
    pub builder: crate::shape_builder::Builder,
    /// The corners the Shape tool's corner widgets stand on.
    pub corner_cache: std::cell::RefCell<crate::corner_widgets::CornerCache>,
    pub wireframe: bool,
    /// Families the font lists show: installed, carried by drawings, and
    /// (browser build) offered by the page's font folder.
    pub font_families: Vec<String>,
    /// Font files being installed off the interface's thread: the Font
    /// Manager's fonts at the start and the fonts of a folder just added
    /// (a library of tens of thousands of fonts kept the window from
    /// opening for a minute, or froze it for hours, d#2166, d#3200).
    pub font_installs: Vec<std::sync::mpsc::Receiver<Vec<String>>>,
    /// Whether the window had the focus last frame, and whether the
    /// system's fonts are being read again (#5550).
    pub fonts_focus: (bool, bool),
    /// What the Font Manager loaded and drew.
    pub font_catalog: crate::ui::font_manager::Catalog,
    /// Free Font Gallery (#5454).
    pub font_gallery: crate::ui::font_gallery::Gallery,
    /// The font lists' pictures of family names in their own fonts.
    pub font_previews: crate::ui::font_list::FontPreviews,
    /// `tracedraw_text::fonts().generation()` when `font_families` was
    /// taken (see `App::sync_fonts`).
    pub font_generation: u64,
    /// The carried CMYK profile the colour engine was installed with
    /// (its data's address), see `App::sync_document_colors`.
    pub color_profile_key: Option<usize>,
    /// The grey dot gain installed with the colour settings (#4561).
    pub gray_gain_key: f32,
    /// The Transformations docker's page and fields.
    pub transform: crate::ui::transform_docker::TransformForm,
    /// Selected nodes: (shape, element index).
    pub node_selection: Vec<(ShapeId, usize)>,
    /// The Shape tool's spot on a segment (a click there): the curve, the
    /// segment (the element ending it) and where along it; Add Node puts
    /// the node there.
    pub segment_spot: Option<(ShapeId, usize, f64)>,
    /// The Shape tool's control handle chosen by a click or a drag on it,
    /// with the nodes chosen then: the arrow keys move the handle while
    /// those nodes stay chosen (#2819). See `App::chosen_handle`.
    pub chosen_handle: Option<(
        (ShapeId, usize, tracedraw_core::nodes::Which),
        Vec<(ShapeId, usize)>,
    )>,
    pub snap: crate::snap::SnapSettings,
    /// The Corners docker's operation and sizes.
    pub corners: crate::corners::CornersSettings,
    /// The kind of corner the Shape tool bar's corner radius makes:
    /// round, scalloped or chamfered (#1147).
    pub corner_bar_op: crate::corners::CornerOp,
    /// The Join Curves docker's joint, gap tolerance and radius.
    pub join_settings: crate::corners::JoinSettings,
    /// The Fit Objects to Path docker's spacing, offset and turning.
    pub fit_path: crate::ops2::FitPathSettings,
    /// The objects (the drawing and the selection, the path last) the
    /// Fit Objects to Path docker's values were set for, and whether a
    /// value was entered for them: other objects start from the defaults
    /// with no preview (#1136).
    pub fit_path_for: Option<(Option<u64>, Vec<ShapeId>)>,
    pub fit_path_edited: bool,
    /// Local state of the reusable sprayer preset controls.
    pub sprayer_preset_pick: Option<usize>,
    pub sprayer_preset_name: String,
    pub(crate) sprayer_library: crate::sprayer_presets::LibraryBrowser,
    pub(crate) sprayer_preset_pictures: Vec<Option<crate::sprayer_presets::Thumbnail>>,
    /// The Fit Objects to Path preview and what it was worked out for.
    pub fit_path_preview: Option<(crate::ops2::FitPreviewKey, Vec<tracedraw_core::BezPath>)>,
    /// Outlines a docker previews on the canvas this frame (page space).
    pub docker_preview: Vec<tracedraw_core::geometry::BezPath>,
    /// A point a docker marks on the drawing (the Coordinates docker's
    /// origin point), page space.
    pub docker_preview_point: Option<Point>,
    /// The point the pointer snapped to this frame, for its mark.
    pub snap_mark: std::cell::Cell<Option<crate::snap_points::Target>>,
    /// The outline points of the selection a move snaps to slanted
    /// guidelines with, for the drawing revision and selection they were
    /// taken at (#4383).
    pub snap_outline: std::cell::RefCell<Option<((u64, Vec<ShapeId>), std::rc::Rc<Vec<Point>>)>>,
    /// The alignment and dynamic guides to draw this frame.
    pub live_guides: std::cell::RefCell<crate::live_guides::Overlay>,
    /// The snap points the pointer acquired, newest first: dynamic guides
    /// come from them.
    pub guide_anchors: std::cell::RefCell<Vec<Point>>,
    /// The other objects' boxes for alignment guides, kept while the
    /// drawing, the page, the view and the objects left out stay the same.
    pub align_cache: std::cell::RefCell<Option<crate::snap::AlignCache>>,
    /// The snapping geometry of the page's objects in pieces with their
    /// boxes, kept for the drawing's revision (#4905).
    pub snap_pieces: std::cell::RefCell<crate::snap::SnapPieces>,
    pub dialog: crate::ui::dialogs::Dialog,
    /// The Help page of the dialog being drawn, for its "?" button
    /// (`help.rs`).
    pub dialog_help: &'static str,
    /// Page > Page Number Settings.
    pub page_numbers: PageNumberSettings,
    /// Last loaded print-merge data, for Edit / Perform without reloading.
    pub merge_state: Option<crate::ui::dialogs::PrintMergeState>,
    /// The Print Merge docker's choices.
    pub merge_docker: crate::ui::print_merge_docker::MergeDocker,
    pub show_welcome: bool,
    /// Object > Outline Offset: the distance last used, mm (#2622).
    pub outline_offset_mm: f64,
    /// The corners and the number of outlines Outline Offset made last.
    pub outline_offset_join: tracedraw_core::shaping::Join,
    pub outline_offset_steps: u32,
    /// Dialogs that change the drawing show their result on the page
    /// while they are open (their Preview box).
    pub dialog_preview: bool,
    /// Outline Offset's preview curves.
    pub offset_preview: crate::dialog_preview::OffsetCache,
    /// Object > Clip to Frame > Place Inside Frame is waiting for a click on the frame.
    pub pending_clip_frame: bool,
    /// A frame's flow tab was clicked: the next click says where its text
    /// flows on (#371).
    pub pending_text_link: Option<ShapeId>,
    /// A dialog to go back to when the one opened from it closes (Edit
    /// Line Style from the Outline Pen dialog).
    pub dialog_return: Option<Box<crate::ui::dialogs::Dialog>>,
    /// The Import PDF question was answered for the file about to be read.
    pub pdf_text_chosen: bool,
    /// Files picked together in File > Open still to open, each once the
    /// dialog the one before asked (a PDF's text question) is answered
    /// (#4954: the second PDF's question took the place of the first's,
    /// so only one of several PDFs opened).
    pub open_queue: std::collections::VecDeque<PathBuf>,
    /// The PDF about to be opened comes in as pictures (#2570).
    pub pdf_open_picture: Option<crate::ui::pdf_import_dialog::PdfOpenPicture>,
    /// The pictures of the PDF just opened that came in smaller than the
    /// file holds them, for the message after opening (#1835).
    pub pdf_shrunk: Vec<tracedraw_io::pdf_import::ShrunkPicture>,
    /// What the file just opened could not give, for the message after
    /// opening (a desktop publishing file's layout, #2822).
    pub open_limits: Option<String>,
    /// Where a drag for the new frame of a flow began.
    pub text_link_drag: Option<Point>,
    /// The pending link came from a frame's top tab: the frame clicked
    /// next flows into `pending_text_link` (not out of it).
    pub text_link_incoming: bool,
    /// The press that started the pending link is still held on its tab:
    /// releasing it says where the text flows (a drag from the tab).
    pub text_link_from_tab: bool,
    /// A tab stop dragged on the tab ruler of the frame being edited
    /// (#1852).
    pub tab_drag: Option<crate::tab_ruler::TabDrag>,
    /// Where the pointer was (page) when a selection box was last moved
    /// with the right button held during its drag (#2050).
    pub marquee_moved_from: Option<Point>,
    /// The right button went down while a node or handle was dragged
    /// (#4541): the drag then runs until the left button goes up.
    pub right_in_node_drag: bool,
    /// An indent marker of the tab ruler being dragged (#1993).
    pub indent_drag: Option<crate::tab_ruler::IndentDrag>,
    /// The right click that opened the context menu was on the tab ruler:
    /// the menu picks that stop's kind.
    pub tab_ruler_menu: Option<crate::tab_ruler::RulerHit>,
    /// Clip frame being edited in place: (frame id, the page's other
    /// objects when editing began; see `clip_edit_contents`).
    pub clip_frame_edit: Option<(ShapeId, std::collections::HashSet<ShapeId>)>,
    /// Symbol definition being edited on its own clean sheet.
    pub symbol_edit: Option<crate::ops2::SymbolEdit>,
    /// Draw Behind on the drawing tools' property bar: what they draw
    /// goes behind the selected objects of its layer, or to the back of
    /// the layer with nothing selected there. Off at first.
    pub draw_behind: bool,
    /// The undo steps that began and finished editing a clip frame's
    /// contents, so undo and redo across them leave or enter the edit
    /// (#851).
    pub clip_edit_marks: Vec<crate::ops2::ClipEditMark>,
    /// Object > Symmetry > Edit Symmetry: the object whose symmetry is
    /// being edited.
    pub symmetry_edit: Option<ShapeId>,
    /// The symmetry whose last change made the undo step "Edit Symmetry",
    /// so the next change joins it.
    pub symmetry_step: Option<ShapeId>,
    /// The grid whose last change made the undo step "Edit Grid", so the
    /// rest of the drag joins it.
    pub grid_step: Option<ShapeId>,
    /// The box of the selected Grid's cells (`grid_handles.rs`).
    pub grid_cell: crate::grid_handles::GridCellCache,
    /// A click on a mirror line shows round handles that turn the lines.
    pub symmetry_turning: bool,
    /// The drawing without the edited symmetry's copies (Show full
    /// preview off), kept for the revision it was made at.
    pub symmetry_doc:
        std::cell::RefCell<Option<(u64, ShapeId, std::rc::Rc<tracedraw_core::Document>)>>,
    /// The drawing with the symbol edited in place as its objects stand,
    /// kept for the revision it was made at (#5088).
    pub symbol_live_doc: std::cell::RefCell<Option<(u64, std::rc::Rc<tracedraw_core::Document>)>>,
    /// The drawing with the text being edited shown straight, its warps
    /// left out (Options > Text, #3010), kept for the revision and text
    /// it was made for.
    pub straight_text_doc:
        std::cell::RefCell<Option<(u64, ShapeId, std::rc::Rc<tracedraw_core::Document>)>>,
    /// The canvas background while an open B-spline is being extended.
    pub(crate) spline_preview_background:
        std::cell::RefCell<Option<crate::canvas::SplinePreviewBackground>>,
    /// Set by `constrain_held`: Shift alone holds the curve's next
    /// segment straight, so the step is 45 degrees (#5774).
    pub constrain_straight: std::cell::Cell<bool>,
    /// The misspelled-word underlines of every text on the page (#5822),
    /// kept for the drawing, revision, page, text being typed and fonts'
    /// generation.
    #[allow(clippy::type_complexity)]
    pub page_spelling_marks: std::cell::RefCell<
        Option<((u64, u64, tracedraw_core::PageId, Option<ShapeId>, u64), std::rc::Rc<Vec<(Point, Point, f64)>>)>,
    >,
    /// Bitmaps > Edit Inside: the picture whose pixels are being edited
    /// in place (see pixel_edit_app.rs).
    pub pixel_edit: Option<Box<crate::pixel_edit_app::PixelEdit>>,
    /// The brush settings of picture editing, kept between pictures.
    pub pixel_opts: crate::pixel_edit::BrushOpts,
    /// The layers of pictures edited inside, kept after Finish while the
    /// drawings are open (#4112).
    pub pixel_kept: crate::pixel_keep::KeptLayers,
    pub show_guides: bool,
    /// Selected guidelines of the active page (indices).
    pub selected_guides: Vec<usize>,
    /// The guidelines being edited are the master page's, which every
    /// page shows (#1928), not the active page's own: chosen in the
    /// Objects docker. New guidelines go there too. True at first, so
    /// guidelines dragged from the rulers are shared by every page; a
    /// page's own Guides row in the Objects docker makes them its own
    /// (#1775).
    pub edit_master_guides: bool,
    /// The guideline showing rotation handles (second click on it).
    pub guide_rotate: Option<usize>,
    /// Rotation centre of that guideline, where it was clicked.
    pub guide_pivot: Point,
    /// The rotation centre each guideline was last given, by its line:
    /// selected again later, it turns about the same point (#2335).
    pub guide_pivots: Vec<(tracedraw_core::document::GuideLine, Point)>,
    /// The Guidelines docker's entry fields.
    pub guide_form: crate::ui::layout_options::GuideForm,
    /// The guideline whose values the Guidelines panel's fields hold
    /// (`sync_guide_form`); `None` with none or several selected.
    pub guide_form_for: Option<usize>,
    /// The Guidelines panel's position field takes the focus, its value
    /// selected, on the next frame (a double click on a guideline, #2883).
    pub guide_focus_field: bool,
    /// The guideline the Guidelines panel's fields hold, as it was before
    /// a value typed there moved it: Add puts it back and adds the new
    /// one at the typed place (#3068).
    pub guide_form_from: Option<(usize, tracedraw_core::document::Guide)>,
    /// Document Setup > Guidelines presets section.
    pub guide_presets: crate::ui::layout_options::PresetForm,
    /// Document Setup > Grid shows lines per unit instead of spacing.
    pub grid_frequency: bool,
    // ----- added with the full menu structure -----
    pub settings: crate::settings::Settings,
    pub welcome_tab: WelcomeTab,
    pub fullscreen_preview: bool,
    pub preview_session: Option<crate::ui::preview::PreviewSession>,
    /// File > Print Preview, while it is open.
    pub print_preview: Option<crate::ui::print_preview::PrintPreview>,
    /// The Print dialog's own preview, while it shows (#4837).
    pub print_inline: Option<crate::ui::print_preview::InlinePreview>,
    /// The poster's tiles shown on the page, set in the Print dialog:
    /// the tiling and the print scale (#4562).
    pub print_tiles: Option<(crate::imposition::Tiling, f64)>,
    /// The printer list being read off the interface's thread for the
    /// Print dialog, and the last list read (#614).
    pub printer_fetch: Option<std::sync::mpsc::Receiver<Vec<crate::printers::Printer>>>,
    /// A print on its way to a printer, done off the interface's thread:
    /// a printer's spooler can take minutes and the window stays usable
    /// meanwhile (#810). The status it ends with.
    pub print_job: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
    /// Prints sent before the last one and still on their way, each to
    /// its own printer: how each ends still goes to the status bar
    /// (#6114).
    pub print_jobs_before: Vec<std::sync::mpsc::Receiver<Result<String, String>>>,
    /// How far the print on its way has come, for the status bar.
    pub print_progress: std::sync::Arc<crate::printers::PrintProgress>,
    /// A large `.tdraw` being read off the interface's thread, with its
    /// progress window (#2849).
    pub opening: Option<crate::opening::Opening>,
    /// More drawings to read that way after it, in their order (#4496).
    pub opening_next: Vec<(PathBuf, String)>,
    /// A large drawing being written off the interface's thread (#4011):
    /// while it is, nothing typed or clicked reaches the drawing.
    pub saving: Option<crate::saving::Saving>,
    /// Save, Save As and their shortcuts write a large drawing on a
    /// worker thread, and File > Export runs on one (never in a browser,
    /// nor in the tests unless one asks for it, which write at once).
    pub save_on_worker: bool,
    /// An export running off the interface's thread, with its progress
    /// window; nothing typed or clicked reaches the drawing meanwhile.
    pub exporting: Option<crate::exporting::Exporting>,
    /// A large file of another format about to be opened (its path, the
    /// password given and the frames its notice has been shown): the
    /// window says so before the reading stops it.
    pub open_notice: Option<(PathBuf, String, u8)>,
    /// More large files to open after that one, in their order.
    open_notice_next: Vec<(PathBuf, String)>,
    /// The file whose notice was shown, or that is read at once (Revert):
    /// it is read now.
    pub(crate) open_noticed: Option<PathBuf>,
    /// What that read gave, for the open it finishes.
    pub opened_read: Option<(PathBuf, crate::opening::OpenRead)>,
    /// The next `.cdr` file opened is read even where it is damaged: the
    /// user asked to open it anyway (#4332).
    pub open_damaged_anyway: bool,
    /// Manual two-sided printing: the settings of a print whose fronts
    /// went out, while the prompt to turn the stack over shows.
    pub duplex_backs: Option<crate::ui::dialogs::PrintState>,
    pub printers_seen: Vec<crate::printers::Printer>,
    /// The printer printed to last in this session, which the next Print
    /// dialog and Print Preview start on; not kept across runs, which
    /// start on the system's default again unless Printing remembers the
    /// last choices (#2056).
    pub printer_last: Option<String>,
    /// The Print dialog's range set when Apply was pressed (range, pages,
    /// odd or even, copies), which the next Print dialog of this session
    /// starts with; not kept across runs (#4531).
    pub print_range_applied: Option<(usize, String, usize, u32)>,
    pub preview_selected_only: bool,
    pub page_sorter: bool,
    /// Page Overview took the Multipage View's place when it opened, so
    /// closing it brings that view back (#6159).
    pub sorter_left_multipage: bool,
    /// Page Overview: the pages picked with Ctrl+click to move or copy
    /// together (#5721).
    pub overview_picked: Vec<tracedraw_core::PageId>,
    /// View > Multipage View: every page laid out beside the current one.
    pub multipage: bool,
    /// Objects of the facing page brought onto the current page to be
    /// selected with its own (#3488), each with the page and layer it came
    /// from, the page it went to and where its page lay in that page's
    /// coordinates: they go home once they leave the selection (#3817).
    pub spread_adopted: Vec<crate::multipage::Adopted>,
    /// The wheel zoom still gliding (#1648).
    pub zoom_glide: crate::view_motion::ZoomGlide,
    /// "Center mouse when zooming with the mouse wheel": where the pointer
    /// was and where it was sent, until the system has moved it (#5839).
    pub wheel_warp: Option<(Pos2, Pos2)>,
    /// Help > Benchmark: the run going on or just finished.
    pub benchmark: crate::ui::benchmark::Bench,
    /// The pan's slide after a flick (#831).
    pub pan_inertia: crate::view_motion::PanInertia,
    /// Where the view last panned to under a middle-button drag: the
    /// next move pans from there (#6394).
    pub middle_pan_at: Option<egui::Pos2>,
    /// The Font Sampler docker.
    pub font_sampler: crate::ui::font_sampler::FontSampler,
    /// View > Draw in Perspective.
    pub perspective: Option<crate::perspective_draw::Session>,
    /// Effects > Effect Picker.
    pub effect_picker: crate::ui::effect_picker::EffectPicker,
    /// The Comments docker's state.
    pub comments: crate::comments::CommentsState,
    /// The Painterly Brush tool's brush and size.
    pub painterly: crate::painterly_tool::PainterlySettings,
    /// The Variable Outline tool's picked node and drag.
    pub vo: crate::variable_outline::VariableOutlineState,
    /// Textures of the other pages in the Multipage View.
    pub page_rasters: std::cell::RefCell<std::collections::HashMap<PageId, crate::raster::Raster>>,
    /// The drawing at a revision, shared by the other pages' renders on
    /// their threads (one copy a change, not one a page) (#903).
    pub page_snapshot: std::cell::RefCell<Option<(u64, std::sync::Arc<tracedraw_core::Document>)>>,
    /// Small transparent overlay texture of the text shape currently being
    /// typed into, so the page beneath stays cached without re-rendering
    /// on each keystroke (#3904).
    pub text_edit_overlay: std::cell::RefCell<crate::text_editing::TextEditOverlay>,
    /// What the backdrop covers (see [`Self::backdrop_area`]), with the
    /// revision, page and page box it was worked out for.
    backdrop_area: std::cell::Cell<Option<(u64, PageId, Rect, Rect)>>,
    pub view_mode: ViewMode,
    pub proof_colors: bool,
    pub show_page_border: bool,
    /// View > Page > Page Shadow: the shadow under the page, apart from
    /// its border, so a white page on a white desktop can keep its edge
    /// without the shadow, or the other way round (#1906).
    pub show_page_shadow: bool,
    pub simulate_overprints: bool,
    /// View > Separations: the ink the drawing window shows alone, an
    /// index of [`App::separation_names`]; `None` shows every ink.
    pub view_plate: Option<usize>,
    /// The drawing as that ink shows it, kept for the drawing's revision
    /// and page (see [`App::separation_view_doc`]).
    pub view_plate_doc: std::cell::RefCell<
        Option<(
            u64,
            usize,
            tracedraw_core::PageId,
            std::rc::Rc<tracedraw_core::Document>,
        )>,
    >,
    pub rasterize_complex_effects: bool,
    pub show_bleed: bool,
    pub show_printable_area: bool,
    /// The printers' hard margins, read off the interface's thread: the
    /// printable area on the canvas and in Print Preview (#1924).
    pub printer_margins: crate::printers::MarginsCache,
    /// View > Mask Outside Page: an opaque colour is drawn over what
    /// lies outside the page, with the page border over the objects, so
    /// the page shows as it will print while every object stays editable
    /// (#615).
    pub mask_outside_page: bool,
    pub show_pixel_grid: bool,
    pub show_baseline_grid: bool,
    pub options_page: crate::ui::dialogs::OptionsPage,
    /// Options > Text's tab (Display, Paragraph Text, Fonts, Spelling,
    /// Autocorrect).
    pub options_text_tab: usize,
    /// A setting Help > Search Commands found, framed on its page.
    pub options_highlight: Option<crate::ui::options::SettingHighlight>,
    /// What an open options dialog may change, for its Cancel button.
    pub options_snapshot: Option<crate::ui::options::OptionsSnapshot>,
    /// Options > Customization > Commands: the commands listed and the one
    /// waiting for its keys.
    pub shortcut_editor: crate::ui::options::ShortcutEditor,
    /// A menu command to run this frame (its key), from a shortcut of the
    /// user's.
    pub pending_command: Option<String>,
    /// Help > Search Commands: its box (see `ui::command_search`).
    pub command_search: crate::ui::command_search::CommandSearch,
    /// When the last auto-backup ran (set on the first frame).
    pub last_auto_backup: Option<web_time::Instant>,
    /// The auto-backup being written on a thread of its own.
    auto_backup_job: Option<AutoBackupJob>,
    /// The drawing state (engine instance and revision) each auto-backup
    /// written holds, by file name: an unchanged drawing is not written
    /// again.
    backed_up: std::collections::HashMap<String, (u64, u64)>,
    /// Linked bitmaps' files as last seen (`watch_linked_bitmaps`): the
    /// modification time of each, and when they were last looked at.
    pub linked_mtimes: std::collections::HashMap<ShapeId, std::time::SystemTime>,
    pub linked_checked: Option<web_time::Instant>,
    /// Insert Object > Insert What It Saves (#3391): the blank pictures
    /// handed to programs, with their time stamps when handed over; one
    /// that is saved comes into the drawing.
    pub object_files: Vec<(std::path::PathBuf, Option<std::time::SystemTime>)>,
    /// Tables' workbooks open in the spreadsheet program (#4145): saved
    /// there, they give their tables the cells again.
    pub table_files: Vec<crate::table_external::TableFile>,
    /// Embedded files out for editing (#4491), watched with the linked
    /// pictures.
    pub embedded_out: Vec<crate::embed_file::EmbeddedOut>,
    /// Session recovery: this session's marker in the auto-backup folder
    /// (made on the first frame; in a browser once its storage is read).
    pub session: Option<crate::recovery::Session>,
    /// What a session that ended without closing left, waiting for the
    /// dialog open at the start (the browser's first notes, a tip) to
    /// close before it is offered.
    pub recovery_offer: Vec<crate::recovery::Found>,
    /// Help > Mark New Features: the menus mark what is new.
    pub highlight_whats_new: bool,
    /// Help > Updates and the daily check at start.
    pub updates: crate::updates::Checker,
    /// Help > Updates, Install: an AppImage replaced in place.
    pub installer: crate::updates::Installer,
    /// The update notice was closed with its cross, for this session.
    pub update_card_hidden: bool,
    /// The version whose finished download the card already came back
    /// for, after it was dismissed while the file was downloading.
    pub update_card_done: String,
    /// The property bar's object origin: (column, row) of the 3 x 3
    /// reference point selector, (1, 1) the centre.
    pub object_origin: (u8, u8),
    /// The property bar keeps width and height proportional.
    pub scale_locked: bool,
    pub pending_copy_properties: bool,
    /// What Copy Properties From copies (its dialog's boxes, kept).
    pub copy_properties_choice: crate::ops2::CopyProperties,
    /// Autofit Page's popup open: the margin shown and the frame it was
    /// drawn in, for the outline of the page it would make (#594).
    pub autofit_preview: Option<(f64, u64)>,
    /// The choices of the last File > Export of this session, which the
    /// next one starts with (#617).
    pub last_export: Option<crate::ui::dialogs::ExportState>,
    /// The settings of this session's last Remove Background (its list
    /// of colours too), which the next one starts with.
    pub last_bg_remove: Option<crate::bg_remove::BgSettings>,
    /// The choices of this session's last export of each format (#617).
    pub export_by_format: Vec<crate::prefs::ExportPreset>,
    /// Print Merge's Place Inside Frame waiting for a click on the shape
    /// that holds the picture (#577).
    pub pending_merge_frame: bool,
    /// File > Import's file waiting for its place on the drawing (#1936).
    pub import_placing: Option<crate::import_place::ImportPlacing>,
    /// A placement waiting for an import that asked a question first.
    pub import_place_waiting: Option<crate::import_place::WaitingPlacement>,
    /// The other files picked with File > Import at once (discussion
    /// #2695), brought in one after another once the one before came.
    pub import_queue: std::collections::VecDeque<std::path::PathBuf>,
    /// While several files come in: the objects the earlier ones brought
    /// and the selection before the latest one, so all of them end up
    /// selected together.
    pub import_batch: Option<crate::import_place::ImportBatch>,
    /// Columns and rows the drag placing several files lays them out in
    /// (the arrow keys change them while it lasts).
    pub import_grid: (u32, u32),
    /// The grid cells the files still to come in go to, in order.
    pub import_cells: std::collections::VecDeque<tracedraw_core::geometry::Rect>,
    /// Beside each of `import_cells`: its page and Rasterize (#5063).
    pub import_cell_jobs: std::collections::VecDeque<crate::import_place::CellJob>,
    /// The Rasterize of the cell being placed (#5063).
    pub import_rasterize: Option<crate::bitmap_modes::ConvertOptions>,
    /// The page of a PDF the contact sheet read that the next placed
    /// import brings, instead of reading the file (#5511).
    pub import_pdf_page: Option<(std::sync::Arc<tracedraw_io::pdf_import::ImportedPdf>, usize)>,
    /// Weld, Trim or Intersect waiting for a click on the target, with
    /// what it leaves of the source and the target (#562).
    pub pending_shaping: Option<(crate::ops::Shaping, bool, bool)>,
    pub pending_copy_effect: Option<crate::copy_effect::CopyKind>,
    /// Copy Envelope Properties waits for the object to copy from.
    pub pending_copy_envelope: bool,
    /// Replace with Object (false) or with Clones (true) waits for the
    /// object to replace the selection with (#4220).
    pub pending_replace: Option<bool>,
    /// Copy Contents From waits for the clip frame to copy from (D#4221).
    pub pending_copy_clip: bool,
    /// Scale to Known Size's last choices (#4215).
    pub scale_known: crate::scale_known::ScaleKnown,
    /// Copy Fill on the Interactive Fill bar: the next click picks the
    /// object whose fill the selection takes (#2471).
    pub pending_copy_fill: bool,
    /// The object whose fill is being dragged from the Interactive Fill
    /// bar's swatch onto another object (#2523).
    pub fill_swatch_drag: Option<tracedraw_core::document::Shape>,
    pub pending_clone_effect: Option<EffectKind>,
    /// Document Setup > Page Size state.
    pub options_labels: bool,
    /// Navigator pop-up (corner of the scrollbars).
    pub navigator_open: bool,
    /// View > Navigator opened the Navigator: it stays open until a click
    /// (on its picture: the view goes there) or Esc.
    pub navigator_pinned: bool,
    /// A right-button drag of the selection and the menu where it ended
    /// (see drop_menu.rs).
    pub right_drag: Option<crate::drop_menu::RightDrag>,
    /// The object a right-button drag started from, kept when the drag
    /// rested on another page's tab and that page opened: its fill (or
    /// outline, by the keys held) goes onto the object it is let go
    /// over there (#2704).
    pub right_drag_style: Option<tracedraw_core::document::Shape>,
    /// A bar being moved (see ui/bars.rs).
    pub bar_drag: Option<crate::ui::bars::BarDrag>,
    /// The rows of toolbars drawn this frame, for the drops of a dragged
    /// toolbar (see ui/bars.rs).
    pub bar_rows: Vec<crate::ui::bars::RowSpot>,
    /// The palette bars drawn among the toolbars along the top this
    /// frame: the row of toolbars each lies over and its band, for the
    /// drops of a dragged palette bar (`palette_bars::toolbar_target`).
    pub palette_bands: Vec<(u32, egui::Rect)>,
    /// The bars docked at the window's sides as this frame drew them, in
    /// order from each edge inwards, with the places palette bars can
    /// take between them: the drops of a dragged palette bar beside
    /// another bar (`palette_bars::side_target`).
    pub side_marks: Vec<crate::ui::palette_bars::SideMark>,
    /// A toolbar button being moved, and where the bars that take them
    /// were drawn this frame (see ui/bar_items.rs).
    pub bar_item_drag: Option<crate::ui::bar_items::ItemDrag>,
    pub bar_slots: Vec<crate::ui::bar_items::Slot>,
    /// The same, as the last frame left them.
    pub shown_bar_slots: Vec<crate::ui::bar_items::Slot>,
    /// The Time Tracker's clock (see time_tracker.rs).
    pub tracker: crate::time_tracker::Clock,
    pub drop_menu: Option<crate::drop_menu::DropMenu>,
    /// Objects docker: layers shown closed, groups shown open.
    pub objects_collapsed: std::collections::HashSet<tracedraw_core::LayerId>,
    /// The layers the Objects panel has listed, so a new one can start
    /// collapsed (#4640).
    pub objects_seen_layers: std::collections::HashSet<(u64, tracedraw_core::LayerId)>,
    pub objects_open_groups: std::collections::HashSet<ShapeId>,
    /// Objects docker: the pages and the Master Page nodes shown closed.
    pub objects_closed_pages: std::collections::HashSet<tracedraw_core::PageId>,
    pub objects_master_closed: bool,
    pub objects_ranges_closed: bool,
    /// Objects docker: the cached thumbnails of the objects.
    pub object_thumbs: crate::object_thumbs::ObjectThumbs,
    /// The frame the pointer was last over the Objects panel's list: F2
    /// there renames the selected row in place instead of zooming (#4472).
    pub objects_hover_frame: Option<u64>,
    /// Symbols docker: the cached pictures of the symbols (#3249).
    pub symbol_thumbs: crate::object_thumbs::ObjectThumbs,
    /// The last Symbolize Similar / Replace Symbol result, shown under
    /// the Symbols list.
    pub symbolize_report: Option<String>,
    /// The Replace Symbol pick: the source symbol whose instances will
    /// move; the next press on another symbol's Replace button merges.
    pub symbol_replace_source: Option<usize>,
    /// The symbol name being edited inline: (index, draft text).
    pub symbol_rename: Option<(usize, String)>,
    /// When `autosave_settings` last wrote the preferences, and the
    /// preferences as last saved or looked at (JSON), to save them only
    /// when they changed.
    pub settings_written: Option<web_time::Instant>,
    pub settings_saved: Option<Vec<u8>>,
    /// When `autosave_settings` last looked at the preferences (#616).
    pub settings_looked: Option<web_time::Instant>,
    /// A change waits to be written (see `autosave_settings`).
    pub settings_pending: bool,
    /// The layer made active in the Objects docker: new objects go there
    /// while it is one of the current page's layers or a master layer
    /// showing on it, visible and unlocked (see [`App::active_layer`]).
    pub picked_layer: Option<LayerId>,
    /// The layers picked in the Objects docker with Ctrl or Shift
    /// (#3966): the eye, printer, padlock, Delete and the layer menu
    /// then act on all of them together. Empty means only
    /// [`App::picked_layer`] is picked.
    pub selected_layers: Vec<LayerId>,
    /// Whole layers copied in the Objects docker (#5389), kept across the
    /// open drawings for Paste to bring in as new layers.
    pub layer_clipboard: Vec<tracedraw_core::document::Layer>,
    pub navigator_tex: Option<egui::TextureHandle>,
    pub options_label_index: usize,
    pub options_current_only: bool,
    /// Document Setup > Page Size: the name being typed for a page
    /// size to save (Some while the field is shown).
    pub options_page_size_name: Option<String>,
    /// Selected custom anchor index (Anchor Editing tool).
    pub anchor_sel: Option<usize>,
    /// Object > Order > In Front Of / Behind is waiting for a click: Some(in_front).
    pub pending_order: Option<bool>,
    /// What Edit > Repeat can repeat, newest last, each with the id of
    /// the undo step it made: Repeat takes the newest whose step is still
    /// in effect (an undone action is never repeated, #366), with the
    /// actions done right before it to the same selection (#1566).
    pub repeatables: Vec<(u64, RepeatEntry)>,
    /// The objects the command being run changes, as they were before it,
    /// taken by the next repeatable action noted ([`RepeatEntry::refs`]).
    pub repeat_refs: Vec<Shape>,
    pub show_non_printing: bool,
    pub text_hyphenation: bool,
    /// Macro recording in progress: the commands run since Record started.
    pub recording: Option<Vec<Command>>,
    /// Lines of the macro being recorded for steps that are not commands
    /// of the drawing (Zoom To Fit #4020, a dimension style #4026), each
    /// after the number of commands recorded before it.
    pub recorded_lines: Vec<(usize, String)>,
    /// The characters of a linked text's frames before the frame being
    /// edited, as they were before the edit's flow: the caret set next
    /// counts from the chain's start, so it follows its characters into
    /// the frame they flowed to (#5139).
    pub(crate) text_flow_prefix: Option<usize>,
    /// The pages of a PDF opened as pictures still being made pictures,
    /// a few each frame, with a window saying how far it got (#5126).
    pub(crate) page_pictures: Option<crate::ui::pdf_import_dialog::PagePictures>,
    pub workspace: Workspace,
    /// Window > Workspace > Custom: the layout kept and whether it is the
    /// one in use (kept here as well as in the settings, which Options
    /// replaces with its own copy on OK).
    pub custom_workspace: Option<crate::workspace_file::WorkspaceFile>,
    pub custom_workspace_on: bool,
    pub palettes: Vec<crate::palette::Palette>,
    pub visible_palettes: Vec<usize>,
    /// The palettes locked in the Palette Manager (indices into
    /// `palettes`): the Palette Editor does not change them (#1343).
    pub locked_palettes: Vec<usize>,
    pub show_standard_toolbar: bool,
    pub show_property_bar: bool,
    pub show_toolbox: bool,
    pub show_text_toolbar: bool,
    pub show_zoom_toolbar: bool,
    pub show_transform_toolbar: bool,
    /// Right-click context menu anchor (screen position, page position).
    pub context_menu: Option<(egui::Pos2, Point)>,
    /// The rulers' right-click menu, where it was opened (#1831).
    pub ruler_menu: Option<egui::Pos2>,
    /// A locked object right-clicked with a pick tool: the context menu
    /// offers to unlock it (it is not selected, so it cannot be edited).
    pub context_locked: Option<ShapeId>,
    /// The context menu was opened on this object's row of the Objects
    /// docker: the canvas object menu, with the docker's Rename and Move
    /// to Layer on top, whatever the tool (#2601).
    pub context_docker: Option<ShapeId>,
    pub scripts_output: Vec<String>,
    pub(crate) plugin_canvas_tool: Option<crate::plugins::CanvasTool>,
    pub script_source: String,
    /// Scripts panel debugger: the running script, the line it is paused
    /// at, the breakpoints (lines) and the expression to evaluate.
    pub script_debug: Option<crate::scripting::DebugRun>,
    pub debug_paused: Option<u32>,
    pub breakpoints: std::collections::BTreeSet<u32>,
    pub debug_expr: String,
    /// VBA macro projects, the running macro and its dialogs.
    pub macros: crate::macros::MacroState,
    /// AI Drawing: the request, the key in use, the conversation.
    pub ai: crate::ai::AiSession,
    /// AI Generate and Remove Background.
    pub ai_image: crate::ai_image::ImageSession,
    /// Vectorize with AI: the key typed and the request on its way.
    pub ai_vectorize: crate::ai_vectorize::VectorizeSession,
    /// AI agents editing the open drawing (MCP), while allowed.
    #[cfg(not(target_arch = "wasm32"))]
    pub mcp_link: Option<crate::mcp_link::Link>,
    pub find_state: crate::ui::dialogs::FindReplaceState,
    /// Combined criteria for the Select Same docker.
    pub select_same: crate::select_same::SelectSameState,
    pub step_repeat: crate::ops2::StepRepeat,
    /// Repeat Copies' preview of the copies (#1197): the cached
    /// outlines, whether the panel asked for it this frame, and whether
    /// the last click was in the panel.
    pub step_preview: Option<crate::step_repeat::StepPreview>,
    pub step_preview_shown: bool,
    pub step_repeat_working: bool,
    pub align_to: crate::ops2::AlignTo,
    /// Align and Distribute use the boxes with half the outline width.
    pub align_use_outline: bool,
    /// Align and Distribute docker: spread between the outermost objects
    /// or across the page.
    pub distribute_to: crate::ops::DistributeTo,
    /// Distribute with a set spacing: the distance, mm (#2005).
    pub distribute_gap: f64,
    /// The key object of the selection (Alt+click on a selected object
    /// with several selected, #5033): it stays put when the selection is
    /// aligned to the active object or distributed a set distance apart.
    pub key_object: Option<ShapeId>,
    /// Space by rows and columns: the gap between columns and between
    /// rows, mm, edge to edge (#5180).
    pub rows_columns_gap: [f64; 2],
    /// Space by rows and columns being previewed (#5437): the drawing's
    /// revision right after the step that shows it, so a change of gap
    /// takes that step back before making the new one, and Cancel takes
    /// it back for good.
    pub rows_columns_preview: Option<u64>,
    /// The last Distribute button used with a set spacing and the
    /// selection it spread: changing the spacing then spreads it again,
    /// live (`align_docker::GapLive`).
    pub distribute_last: Option<(crate::ops::Distribute, Vec<tracedraw_core::ShapeId>)>,
    /// The set spacing being changed with its slider or the wheel, shown
    /// on the drawing as a preview until it is kept or put back.
    pub gap_live: Option<crate::ui::align_docker::GapLive>,
    pub lens: crate::lens::LensSettings,
    /// How dragging an envelope node reshapes its sides.
    pub envelope_mode: tracedraw_core::envelope::Mode,
    /// The mapping new envelopes take.
    pub envelope_mapping: tracedraw_core::envelope::Mapping,
    /// The columns and rows a new mesh envelope takes.
    pub envelope_mesh: (u8, u8),
    /// Cut into Grid's window and settings.
    pub grid_cut: crate::cut_tools::GridCut,
    /// Divide into Sectors' window and settings (#4674).
    pub sector_cut: crate::cut_tools::SectorCut,
    /// An envelope node or handle being dragged.
    pub envelope_drag: Option<crate::envelope_edit::EnvelopeDrag>,
    /// The boxes of selected objects with no envelope yet, for the frame
    /// the Envelope tool shows on them, by document instance and revision
    /// (see `App::editable_envelope`, #2611).
    #[allow(clippy::type_complexity)]
    pub envelope_box_cache:
        std::cell::RefCell<(u64, u64, std::collections::HashMap<ShapeId, Rect>)>,
    pub bevel: crate::effects_ui::BevelSettings,
    /// The Extrude tool's and panel's values and the tool's drag.
    pub extrude: crate::extrude_tool::ExtrudeSettings,
    pub extrude_drag: Option<crate::extrude_tool::ExtrudeDrag>,
    /// The Crop tool's area waiting to be applied (page space) and its
    /// drag.
    pub crop_area: Option<Rect>,
    pub crop_drag: Option<crate::crop_tool::CropDrag>,
    /// Where the Crop and Clear buttons were drawn on the canvas this
    /// frame (screen space), for the tests (#1202).
    pub crop_button_rects: Option<(egui::Rect, egui::Rect)>,
    /// Where the OpenType button beside a text selection was drawn (#5127).
    pub opentype_button_rect: Option<egui::Rect>,
    pub transparency_default: crate::effects_ui::TransparencySettings,
    /// The Transparency tool's way of working, picked on its bar: a click
    /// makes the whole object evenly transparent (Uniform), or a drag
    /// lays a gradient across it (the default).
    pub transparency_uniform_mode: bool,
    /// A drag on the on-page transparency slider is under way (#6412).
    pub transparency_slider_drag: bool,
    /// The Glyphs docker's font and character range.
    pub glyph_font: String,
    pub glyph_range: usize,
    /// The Glyphs docker's search: characters or a code point (#375).
    pub glyph_search: String,
    /// The Glyphs docker's cell size (its zoom slider) and the glyph
    /// last clicked in its grid, which Copy puts on the clipboard (#1320).
    pub glyph_size: f32,
    pub glyph_picked: Option<char>,
    pub table_edit: Option<crate::table::TableEdit>,
    /// The clip frame whose contents are being edited as it was before
    /// they came out: its envelope and other effects, shadow, opacity and
    /// name go back onto it when the editing ends (#4070).
    pub clip_edit_shell: Option<tracedraw_core::Shape>,
    /// The clip frames being edited round the one edited now, outermost
    /// first, when a clip frame inside another is edited (#4110): each
    /// with what was outside it and its look kept aside. Finishing the
    /// inner one goes back to editing the one round it.
    pub clip_edit_outer: Vec<(
        ShapeId,
        std::collections::HashSet<ShapeId>,
        Option<tracedraw_core::Shape>,
    )>,
    /// The symbol being edited while a clip frame among its objects is
    /// edited (#6916); its editing comes back when that one finishes.
    pub symbol_edit_outer: Option<crate::ops2::SymbolEdit>,
    /// The Table tool's drag and bar choices.
    pub table_ui: crate::table_tool::TableUi,
    /// Pages chosen together in the Multipage View and the Pages panel
    /// (#4739).
    pub page_batch: crate::page_batch::PageBatch,
    pub missing_fonts: Vec<String>,
    /// Ask which font draws each missing family after a drawing opens
    /// (the Missing Fonts dialog, #936): the windowed application only;
    /// automated opens (tests, scripts, the MCP server) keep the note.
    pub ask_missing_fonts: bool,
    /// Thumbnails of recent drawings loaded for the Welcome Screen (none
    /// when a drawing has no thumbnail).
    pub recent_thumbs: std::collections::HashMap<PathBuf, Option<egui::TextureHandle>>,
    /// The Shelf docker's items, kept across drawings and sessions.
    pub shelf: crate::shelf::Shelf,
    /// The Export docker's assets.
    pub export_assets: crate::export_assets::ExportAssets,
    /// The compact Quick Export docker's choices.
    pub quick_export: crate::quick_export::QuickExportState,
    /// A colour dragged from a palette (`Some(None)`: No Color).
    pub palette_drag: Option<Option<Color>>,
    /// The fill being dragged from the status bar onto an object.
    pub fill_drag: Option<Fill>,
    /// Where the document palette is this frame (a drop target).
    pub doc_palette_rect: Option<egui::Rect>,
    /// Where the Color Styles docker is this frame, for objects let go
    /// on it (#2625).
    pub color_styles_rect: Option<egui::Rect>,
    /// The layer rows of the Objects docker this frame and where they
    /// are, for objects dragged from the drawing and let go on one
    /// (#4838).
    pub objects_layer_rows: Vec<(tracedraw_core::LayerId, egui::Rect)>,
    /// Where the Objects docker's list is this frame: objects dragged
    /// from the drawing over it are bound for a layer row, so the view
    /// does not scroll at the window's edge meanwhile (#4838).
    pub objects_docker_rect: Option<egui::Rect>,
    /// The styles picked in the Color Styles docker (#778).
    pub color_styles_sel: Vec<usize>,
    /// Where the bars of the user's own palettes were last drawn, by
    /// palette: a colour dropped there joins that palette (while its bar
    /// is still shown). Kept from frame to frame, since a drop is handled
    /// while the rows are drawn, before later bars say where they are.
    pub palette_drop_rects: Vec<(usize, egui::Rect)>,
    /// TraceCut > Cut Queue: the jobs lined up for the plotter (#5236),
    /// kept while the program runs.
    pub cut_queue: Vec<crate::tracecut_queue::QueueJob>,
    /// Where the default palette's swatches were drawn last, for a colour
    /// dropped among them (discussion #5217).
    pub main_palette_strip: Option<crate::ui::palette::StripGeom>,
    /// The drawings shown in windows other than the active one's, where
    /// they are on the desktop this frame and the frame before, for
    /// objects dragged there (discussion #5215).
    pub parked_spots: Vec<crate::window_drop::ParkedSpot>,
    pub parked_spots_prev: Vec<crate::window_drop::ParkedSpot>,
    /// The pointer on the desktop, and the active drawing's canvas there,
    /// as the active window saw them this frame.
    pub pointer_desktop: Option<egui::Pos2>,
    pub canvas_desktop: Option<egui::Rect>,
    /// Where each palette strip was drawn this frame, the one drawn last
    /// (over the others) last: a picture from the drawing let go there
    /// gives that palette its colours (#2137).
    pub palette_strip_rects: Vec<(crate::ui::palette::Row, egui::Rect)>,
    /// The New Palette window, open: the name typed.
    pub palette_new: Option<String>,
    /// The pointer on screen, wherever it is (drops outside the drawing).
    pub pointer_screen: Option<egui::Pos2>,
    /// The Shaping docker's operation, and what Weld, Trim and Intersect
    /// leave there: [source objects, target] each.
    pub shaping_op: crate::ops::Shaping,
    pub shaping_leave: [[bool; 2]; 3],
    pub color_model: usize,
    pub mixer_color: Color,
    /// The Color docker's views, hue and palette.
    pub color_docker: crate::ui::color_docker::ColorDockerState,
    pub lens_synced_to: Option<ShapeId>,
    /// The object whose bevel the Bevel panel last took its settings from.
    pub bevel_synced_to: Option<ShapeId>,
    pub pending_blend_path: bool,
    /// Text > Fit Text to Path waits for a click on the path.
    pub pending_text_path: bool,
    /// Rotate by Two Lines waits for its clicks: the points given so far,
    /// the base line's two ends then the target line's (#2870).
    pub pending_rotate_lines: Option<Vec<Point>>,
    /// The document palette's eyedropper waits for a click on the drawing.
    pub pending_palette_sample: bool,
    pub envelope_keep_lines: bool,
    pub media_mode: crate::media::MediaMode,
    pub media_preset: usize,
    pub media_spacing: f64,
    pub media_pressure: f64,
    pub media_smoothing: f64,
    /// The pen's pressure right now (0 to 1), from the stylus of a
    /// graphics tablet; `None` with the mouse, or where the platform
    /// gives no pressure (#850, see `pen.rs`).
    pub pen_pressure: Option<f32>,
    /// The pressures along the freehand drag in progress.
    pub pen_stroke: crate::pen::PenStroke,
    /// The Color Mask docker: its colour slots, the slot picked, hide or
    /// show the colours, and the eyedropper filling the picked slot.
    pub mask: crate::bitmap_fx::MaskSettings,
    pub font_filter: String,
    /// Envelope/perspective node being dragged with the Shape tool: (shape, index).
    pub effect_node_drag: Option<(ShapeId, usize)>,
    /// A step of the effect node drag under way is on the undo list.
    pub effect_node_stepped: bool,
    /// How far the dragged effect node (or mesh handle) lay from the
    /// press, on the page: it keeps that offset from the pointer and
    /// snaps where it lands (discussion #2073).
    pub effect_node_grab: tracedraw_core::geometry::Vec2,
    /// The dockers of the default column (at the right; `docker_tab` is
    /// the one in front, `show_dockers` whether the column is open).
    pub open_dockers: Vec<DockerTab>,
    /// The dockers of the column at the other side of the window (the
    /// left), the one in front and whether the column is open.
    pub left_dockers: Vec<DockerTab>,
    pub left_tab: DockerTab,
    pub show_left_dockers: bool,
    /// The second column on the default column's side, between it and the
    /// drawing, and the second column on the other side: each exists only
    /// while it holds a docker (see [`DockerPlace::RightInner`]).
    pub inner_dockers: DockerColumn,
    pub left_inner_dockers: DockerColumn,
    /// Dockers floating over the window, each in a window of its own.
    pub floating_dockers: Vec<FloatingDocker>,
    /// A floating docker chosen again in Window > Panels, brought in
    /// front of the others on the next frame (#4352).
    pub raise_docker: Option<DockerTab>,
    /// Panels whose window of their own was closed: opened again, each
    /// comes back in that window, where it was (#3950).
    pub closed_own_windows: Vec<FloatingDocker>,
    /// The column each panel was last docked in, where Dock Back puts a
    /// panel in a window of its own (#3950).
    pub docked_before: Vec<(DockerTab, DockerPlace)>,
    /// A second docker shown under the one in front in each column (by
    /// [`DockerPlace::column_index`]), the two stacked in the column's
    /// height (#2312).
    pub docker_stacks: [DockerStack; 4],
    /// Dockers locked in front of their column (#3953): a docker opened
    /// there goes under a locked one instead of taking its place.
    pub locked_dockers: Vec<DockerTab>,
    /// A docker being moved by its tab or its title (see ui/dockers.rs).
    pub docker_drag: Option<DockerDrag>,
    /// The default column's front tab and whether it was open, as the
    /// last frame left them: a docker of another place brought to the
    /// front through `docker_tab` is put in front there and the column
    /// goes back to this (see [`App::reconcile_dockers`]).
    pub docker_last: (DockerTab, bool),
    pub free_transform_last: Point,
    pub free_transform_mode: FreeTransformMode,
    pub free_transform_duplicate: bool,
    pub free_transform_reflected: bool,
    /// The undo group a Free Transform drag runs in (from
    /// `Engine::begin_group`): the drag's steps, and the copy Apply to
    /// Duplicate makes, are one undo step (#1342).
    pub free_transform_group: Option<Option<u64>>,
    /// The steps a number field made in a row, joined into one undo step
    /// (see `step_merge`).
    pub field_run: Option<crate::step_merge::FieldRun>,
    pub roughen_amount: f64,
    /// The shaping brushes' settings (see `ui::brush_bars`), 1 to 100 where
    /// a percentage: Smooth's rate, Smear's and Smudge's pressure, Twirl's
    /// speed and turn, Attract and Repel's speed and mode, Roughen's spikes
    /// per 10 mm.
    pub brush: crate::ui::brush_bars::BrushSettings,
    /// A step of the brush stroke under way is on the undo list.
    pub brush_stepped: bool,
    /// The shaping brushes' nib being sized by a Shift+drag (see
    /// `brushes.rs`).
    pub brush_resize: Option<crate::brushes::BrushResize>,
    /// What the brush stroke under way works from: the outlines Attract
    /// and Repel's hold or Roughen's stroke started from, the dose held
    /// so far and Roughen's way (see `brushes.rs`).
    pub brush_stroke: crate::brushes::StrokeBase,
    /// The style new dimensions take (the dimension tools' bar).
    pub dimension_style: crate::dimensions::DimensionStyle,
    /// The document revision dimensions were last checked at for moves
    /// to bake (see [`App::bake_dimensions`]).
    pub dimensions_checked: u64,
    /// How the labels of dimensions saved before labels were noted read
    /// when an edit of them in place began (see
    /// [`crate::dimensions::Dimension::read_back`]).
    pub dimension_labels_seen: std::collections::HashMap<ShapeId, crate::dimensions::DrawnLabel>,
    /// A linear dimension's first point was given by pressing to drag.
    pub dimension_dragging: bool,
    /// The style new 3-point callouts take (the callout tool's bar).
    pub callout_style: crate::callouts::CalloutStyle,
    /// The document revision callouts were last fitted at (see
    /// [`App::refresh_callouts`]).
    pub callouts_checked: u64,
    /// The document revision blends were last brought up to date with
    /// their end objects (see [`App::refresh_blends`]).
    pub blends_checked: u64,
    /// The drawing's revision when the patterns along paths last
    /// followed their pattern objects (see
    /// [`App::refresh_path_patterns`]), and the object and revision of the
    /// last settings change made in the panel (#4586).
    pub path_patterns_checked: u64,
    pub path_pattern_step: Option<(ShapeId, u64)>,
    /// The Palette Generator panel's palette (#4564).
    pub palette_gen: crate::palette_gen::Generator,
    /// The drawing's revision when the live fits last followed their
    /// paths and objects (see [`App::refresh_live_fits`]).
    pub live_fits_checked: u64,
    /// The selected live fit's handles, for the revision and selection
    /// they were worked out for.
    #[allow(clippy::type_complexity)]
    pub live_handle_cache:
        std::cell::RefCell<Option<((u64, Vec<ShapeId>), Option<crate::fit_live::LiveHandles>)>>,
    /// The document revision texts following their paths were last
    /// fitted at (see [`App::refresh_text_follow`]).
    pub text_follow_checked: u64,
    /// Rounded connectors' corner radius, mm.
    pub connector_radius: f64,
    /// The document revision connectors were last checked at (see
    /// [`App::refresh_connectors`]).
    pub connectors_checked: u64,
    /// The drawing state (engine instance, revision) whose bitmap effects
    /// on vector objects were last checked against their sources: the
    /// check walks every object, and ran on every frame (#5910).
    pub raster_fx_checked: (u64, u64),
    /// The revision and selection of the last connector radius change,
    /// so a drag of the field is one undo step.
    pub connector_radius_step: Option<(u64, Vec<ShapeId>)>,
    /// Shape Recognition's levels and Sketch's settings (their bars).
    pub recognize: crate::recognize::RecognizeSettings,
    pub sketch: crate::recognize::SketchSettings,
    /// The curve the Sketch tool drew last since it was chosen: only it is
    /// continued by a stroke started at its end (#4679).
    pub sketch_last: Option<ShapeId>,
    /// The revision, objects and effect kind of the last effect edit from
    /// a panel or bar, so a slider drag is one undo step.
    pub effect_edit_step: Option<(u64, Vec<ShapeId>, String)>,
    /// The undo step a drop shadow was last set in and the objects it
    /// went to: only that step is replaced by the next frame of a drag
    /// (#2890).
    pub shadow_step: Option<(u64, Vec<ShapeId>)>,
    /// Command shortcuts (Ctrl+K...) pressed while a field had the
    /// keyboard: the field gave it up and applied what was typed in it,
    /// and they run in the next frame, on what the field changed.
    pub deferred_keys: Vec<egui::Event>,
    /// What new blends take besides their steps: rotation (degrees) and
    /// the object and colour accelerations (-1 to 1).
    pub blend_rotation: f64,
    /// The colour node picked on the selected fill's line (Interactive
    /// Fill; an index into its stops), for the node bar and the property
    /// bar's node fields.
    pub fill_node: Option<usize>,
    /// A font shown in the drawing while a font list points at it.
    pub live_font: Option<crate::ui::font_list::LiveFont>,
    /// A transparency merge mode shown on the selection while the list
    /// points at it, and the one in use before (#4469).
    pub live_merge: Option<(tracedraw_core::live::MergeMode, tracedraw_core::live::MergeMode, egui::Id)>,
    /// What the Transparency part showed before that preview: the bars
    /// keep showing it while it lasts (#5181).
    pub live_merge_was: Option<crate::ui::toolbar::TransparencyState>,
    /// An arrowhead shown on the selection while the Properties list of
    /// arrowheads points at it (#5097): the end (true: the line's end),
    /// the head, and the frame that last asked for it.
    pub live_arrow: Option<(bool, tracedraw_core::Arrowhead, u64)>,
    /// A variable font axis slider is being dragged: the text shows its
    /// value as a preview the history does not keep (#870).
    pub live_axis: bool,
    pub blend_accel_objects: f64,
    pub blend_accel_colors: f64,
    /// The Knife's mode, gap and pieces (its bar).
    pub knife: crate::knife::KnifeSettings,
    /// Segment Delete drags a freehand stroke rather than a box (its
    /// bar; Alt at the press takes the other, #1150).
    pub segment_freehand: bool,
    /// Segment Delete closes the outlines it opens (its bar, #5301).
    pub segment_close: bool,
    /// The Segment Delete box drag started with Shift held: on release it
    /// joins the end nodes inside the box instead of deleting (#5029).
    pub segment_join_box: bool,
    /// Properties docker section to expand: 0 fill, 1 outline.
    /// A section of the Properties docker to expand on the next frame
    /// (0 fill, 1 outline), set by F11 and F12.
    pub properties_open: Option<usize>,
    pub area_fill_color: Color,
    /// Smart Fill: the fill of the objects it makes (0 the default fill,
    /// 1 `area_fill_color`, 2 none) and their outline (0 the default
    /// outline, 1 `area_outline_width` in `area_outline_color`, 2 none).
    pub area_fill_mode: u8,
    pub area_outline_mode: u8,
    pub area_outline_width: f64,
    pub area_outline_color: Color,
    /// Smart Fill stops at the edges of the outlines as they are drawn,
    /// their width, not at their middle line (#3321).
    pub area_fill_outline_edges: bool,
    /// Smart Fill with Live on: a click paints the area the lines of a
    /// group close off as a live fill of the group, which follows its
    /// lines when they move ([`tracedraw_core::live_paint`]).
    pub area_fill_live: bool,
    /// What the walls of the page's live area objects were the last time
    /// they were fitted (#5064): a hash, so a change that touches no
    /// outline does not look for the areas again.
    pub live_area_sig: Option<u64>,
    /// The drawing's revision live area objects were last refitted at:
    /// changes made outside [`App::run`] (the property bar's outline
    /// width, the Shape tool's nodes) refit them once a frame (#5435).
    pub live_areas_checked: u64,
    /// The cell, caret and state of the drawing the text fields were
    /// last read from while a table cell is edited (see
    /// [`App::sync_text_bar_from_cell`]).
    pub cell_bar_read: Option<(ShapeId, (u32, u32), usize, usize, u64)>,
    /// The live fill a Ctrl+click chose (#4300): its group and its index
    /// among the group's fills ([`crate::live_fill_pick`]).
    pub live_fill_pick: Option<(ShapeId, usize)>,
    /// Smart Fill with Use Guidelines on: the guidelines the page shows
    /// close off areas too, as in the Shape Builder (#3863).
    pub area_fill_guides: bool,
    pub mesh_rows: u32,
    pub mesh_cols: u32,
    /// Mesh Fill bar: the colours Shuffle draws from (an index into
    /// [`crate::mesh_tool::MESH_PALETTES`], past its end the document
    /// palette) and the next mix it makes.
    pub mesh_palette: usize,
    pub mesh_seed: u64,
    /// Shape tool elastic mode: dragging one node pulls its neighbours.
    pub elastic_mode: bool,
    /// Shape tool: the node transform mode on the property bar.
    pub node_transform: crate::node_edit::NodeTransformMode,
    /// Shape tool: Reflect Nodes horizontally, vertically.
    pub reflect_nodes: (bool, bool),
    /// Shape tool: the freehand marquee for nodes (else rectangular).
    pub node_lasso: bool,
    /// The Shape tool's marquee (rectangular or freehand) with Shift
    /// held adds to the nodes, corners and characters chosen already
    /// (#1341, #2331).
    pub node_lasso_keeps: bool,
    /// Shape tool: the last run of nodes Shift+click selected.
    pub node_run: Option<crate::node_edit::NodeRun>,
    /// The Coordinates docker's fields, the "Set ... interactively" pick
    /// it waits for and where that pick's drag began.
    pub coords: crate::coords::CoordsState,
    /// The Vector Mosaic docker's settings.
    pub vector_mosaic: crate::vector_mosaic::VectorMosaicSettings,
    /// The Symbol Scatter docker's settings (and picked symbols).
    pub symbol_scatter: crate::symbol_scatter::ScatterSettings,
    /// The symbol brush's stroke: where the nib was last, and whether the
    /// stroke has made its undo step yet.
    pub symbol_brush_last: Option<Point>,
    pub symbol_brush_stepped: bool,
    /// The Export docker's Add Slices grid: rows and columns each
    /// selected object's area is cut into.
    pub slice_grid: (u32, u32),
    /// Add Slices cuts by the guidelines instead (#6570): off unless
    /// ticked in the Export docker.
    pub slice_by_guides: bool,
    /// The Frame Generator docker's settings.
    pub frame_gen: crate::frame_gen::FrameSettings,
    /// The Mockup docker's settings (Effects > Mockup).
    pub mockup: crate::mockup::MockupSettings,
    /// The Math Shapes docker's settings (Window > Panels > Math Shapes).
    pub math: crate::math_shapes::MathSettings,
    /// The 3D Revolve and Inflate docker's settings (and picked art).
    pub shape_3d: crate::shape3d::Settings3d,
    /// The Picture Mosaic docker's settings and indexed library.
    pub picture_mosaic: crate::picture_mosaic::PictureMosaicSettings,
    /// A Picture Mosaic library being indexed in the background.
    pub picture_mosaic_job: Option<crate::picture_mosaic::IndexJob>,
    pub coord_pick: Option<crate::coords::CoordPick>,
    pub coord_drag: Option<Point>,
    /// Shape tool: the Curve smoothness slider and the curves it started from.
    pub curve_smoothness: f64,
    pub smoothing: Option<Vec<crate::node_edit::StartCurve>>,
    /// What was chosen and the drawing's revision right after the slider's
    /// last change: while they hold, the slider keeps its value and works
    /// on the same start curves (#1326).
    pub smoothing_mark: Option<crate::node_edit::SmoothingMark>,
    /// Last clicked effect/mesh node (palette clicks colour a mesh node).
    pub selected_effect_node: Option<(ShapeId, usize)>,
    /// The object whose drop shadow was clicked with the Pick tool: the
    /// shadow is chosen on its own (#2545). It counts only while that
    /// object alone is selected; see [`App::picked_shadow`].
    pub shadow_picked: Option<ShapeId>,
    /// More mesh nodes chosen with the one in `selected_effect_node`
    /// (Shift+click, a marquee; discussion #2387): the node they go with
    /// and their numbers in its mesh. They count only while that node is
    /// still the one chosen.
    pub mesh_more_nodes: Option<((ShapeId, usize), Vec<usize>)>,
    /// More envelope nodes chosen with the one in `selected_effect_node`
    /// (Shift+click, a marquee; #3001): they move with it. They count
    /// only while that node is still the one chosen.
    pub envelope_more_nodes: Option<((ShapeId, usize), Vec<usize>)>,
    /// The Mesh Fill bar's eyedropper is on: the next click samples a
    /// colour for the chosen mesh nodes (discussion #2387).
    pub mesh_eyedropper: bool,
    /// Open drawings, one tab each (see `documents.rs`); the active one's
    /// state lives in the fields above.
    pub docs: Vec<crate::documents::DocSlot>,
    pub active_doc: usize,
    /// Last "Untitled-N" number handed out this session.
    pub untitled_counter: u32,
    /// Window > Close All (or Exit) is going through the open drawings.
    pub closing_all: bool,
    /// Quit once every drawing is closed (File > Exit with unsaved work).
    pub quit_after_closing: bool,
    /// Close the window on the next frame.
    pub quit_now: bool,
    /// Share of the drawing window's bottom row given to the page tabs
    /// (the rest is the horizontal scrollbar); set with the splitter.
    pub page_tabs_fraction: f32,
    /// The first page tab shown in that row, and the page it last slid
    /// to show: the tabs slide so the current page's tab shows, and the
    /// mouse wheel over them slides them (#794).
    pub page_tabs_first: usize,
    /// The pages picked together on the page tabs with Shift or Ctrl
    /// (#5507, Options: `page_tabs_multi_select`); empty when only the
    /// current page is.
    pub picked_pages: Vec<PageId>,
    /// The Edit Text box holds the whole text of the chain of linked
    /// frames starting at this frame (#5497).
    pub edit_text_chain: Option<ShapeId>,
    /// An upscale running at Magnific (#5516).
    pub magnific_job: Option<crate::magnific::MagnificJob>,
    pub page_tabs_followed: Option<tracedraw_core::PageId>,
    /// Where each page tab was last drawn, by page index: a selection
    /// moved there goes to that page (#1346, `page_drop`).
    pub page_tab_rects: Vec<(usize, egui::Rect)>,
    /// The page tab a moved selection rests on, and since when (seconds).
    pub page_tab_hover: Option<(usize, f64)>,
    /// The undo group a move that went to another page opened, so the
    /// whole drag is one undo step.
    pub page_drag_group: Option<Option<u64>>,
    /// Ctrl (Cmd) held during that move: copies go to the page.
    pub page_drag_ctrl: bool,
    /// The Hints docker's page and history.
    pub hints: crate::ui::hints::HintsState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WelcomeTab {
    GetStarted,
    Workspace,
    News,
    Learn,
    Templates,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Wireframe,
    Normal,
    Enhanced,
    Pixels,
}

impl ViewMode {
    /// The name kept in the preferences.
    pub fn id(self) -> &'static str {
        match self {
            ViewMode::Wireframe => "wireframe",
            ViewMode::Normal => "normal",
            ViewMode::Enhanced => "enhanced",
            ViewMode::Pixels => "pixels",
        }
    }

    /// The mode a name from the preferences stands for (enhanced for an
    /// unknown name).
    pub fn from_id(id: &str) -> ViewMode {
        match id {
            "wireframe" => ViewMode::Wireframe,
            "normal" => ViewMode::Normal,
            "pixels" => ViewMode::Pixels,
            _ => ViewMode::Enhanced,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectKind {
    Shadow,
    Transparency,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Workspace {
    Default,
    Lite,
    /// The fewest things: no standard bar, panels or rulers, and the
    /// menus and toolbox of the Simple interface.
    Essential,
    Classic,
    Illustration,
    PageLayout,
    /// For touch screens: larger bars and buttons, no rulers, panels or
    /// status bar; two fingers pan and pinch zooms.
    Touch,
}

impl Workspace {
    /// Every built-in workspace, in the order the menus list them.
    pub const ALL: [Workspace; 7] = [
        Workspace::Default,
        Workspace::Lite,
        Workspace::Essential,
        Workspace::Classic,
        Workspace::Illustration,
        Workspace::PageLayout,
        Workspace::Touch,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Workspace::Default => "default",
            Workspace::Lite => "lite",
            Workspace::Essential => "essential",
            Workspace::Classic => "classic",
            Workspace::Illustration => "illustration",
            Workspace::PageLayout => "page_layout",
            Workspace::Touch => "touch",
        }
    }
    pub fn from_id(id: &str) -> Self {
        match id {
            "lite" => Workspace::Lite,
            "essential" => Workspace::Essential,
            "classic" => Workspace::Classic,
            "illustration" => Workspace::Illustration,
            "page_layout" => Workspace::PageLayout,
            "touch" => Workspace::Touch,
            _ => Workspace::Default,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockerTab {
    Properties,
    Objects,
    Hints,
    Transformations,
    Undo,
    AlignDistribute,
    Shaping,
    StepAndRepeat,
    Text,
    Glyphs,
    Color,
    ColorStyles,
    ObjectStyles,
    FindReplace,
    SelectSame,
    Scripts,
    Palettes,
    /// Fills kept for later (#4508).
    FillGallery,
    Lens,
    Blend,
    Contour,
    Envelope,
    Extrude,
    Bevel,
    BrushStrokes,
    BitmapMask,
    ObjectData,
    Links,
    Symbols,
    Pages,
    Guidelines,
    Grid,
    Fonts,
    FontSampler,
    Corners,
    JoinCurves,
    FitToPath,
    Coordinates,
    VectorMosaic,
    PictureMosaic,
    ShapeGenerator,
    /// Pattern Along Path (#4586).
    PathPattern,
    /// Palette Generator (#4564).
    PaletteGenerator,
    MathShapes,
    SymbolScatter,
    FrameGenerator,
    Mockup,
    Shape3d,
    Shelf,
    Export,
    QuickExport,
    Comments,
    AiGenerate,
    Effects,
    Macros,
    PrintMerge,
    /// The TraceCut tools, each opening its own window (#5823).
    TraceCut,
    /// The image editing mode's panels (Bitmaps > Edit Inside): kept out
    /// of [`DockerTab::ALL`], shown only in that mode.
    PixelLayers,
    PixelSelection,
    PixelRetouch,
    PixelDistort,
    PixelEffects,
    PixelImage,
    PixelHistogram,
    PixelHints,
    PixelNavigator,
    PixelHistory,
    PixelChannels,
    PixelColor,
    PixelInfo,
    /// A window of another program docked as a panel
    /// (external_panel.rs): kept out of [`DockerTab::ALL`] and the menus,
    /// opened only by that program.
    External,
}

impl DockerTab {
    /// The image editing mode's panels, in Window > Panels order there.
    pub const PIXEL: [DockerTab; 13] = [
        DockerTab::PixelHints,
        DockerTab::PixelNavigator,
        DockerTab::PixelColor,
        DockerTab::PixelInfo,
        DockerTab::PixelLayers,
        DockerTab::PixelEffects,
        DockerTab::PixelSelection,
        DockerTab::PixelRetouch,
        DockerTab::PixelDistort,
        DockerTab::PixelImage,
        DockerTab::PixelHistogram,
        DockerTab::PixelChannels,
        DockerTab::PixelHistory,
    ];

    pub const ALL: [DockerTab; 57] = [
        DockerTab::Properties,
        DockerTab::Objects,
        DockerTab::Hints,
        DockerTab::Transformations,
        DockerTab::Undo,
        DockerTab::AlignDistribute,
        DockerTab::Shaping,
        DockerTab::StepAndRepeat,
        DockerTab::Text,
        DockerTab::Glyphs,
        DockerTab::Color,
        DockerTab::ColorStyles,
        DockerTab::FillGallery,
        DockerTab::ObjectStyles,
        DockerTab::FindReplace,
        DockerTab::SelectSame,
        DockerTab::AiGenerate,
        DockerTab::Export,
        DockerTab::QuickExport,
        DockerTab::Comments,
        DockerTab::Scripts,
        DockerTab::Palettes,
        DockerTab::PaletteGenerator,
        DockerTab::Lens,
        DockerTab::Blend,
        DockerTab::Contour,
        DockerTab::PathPattern,
        DockerTab::Envelope,
        DockerTab::Extrude,
        DockerTab::Bevel,
        DockerTab::BrushStrokes,
        DockerTab::BitmapMask,
        DockerTab::ObjectData,
        DockerTab::Links,
        DockerTab::Symbols,
        DockerTab::Pages,
        DockerTab::Guidelines,
        DockerTab::Grid,
        DockerTab::Fonts,
        DockerTab::FontSampler,
        DockerTab::Corners,
        DockerTab::JoinCurves,
        DockerTab::FitToPath,
        DockerTab::Coordinates,
        DockerTab::VectorMosaic,
        DockerTab::PictureMosaic,
        DockerTab::ShapeGenerator,
        DockerTab::MathShapes,
        DockerTab::SymbolScatter,
        DockerTab::FrameGenerator,
        DockerTab::Mockup,
        DockerTab::Shape3d,
        DockerTab::Shelf,
        DockerTab::Effects,
        DockerTab::Macros,
        DockerTab::PrintMerge,
        DockerTab::TraceCut,
    ];

    /// Window > Panels, in groups divided by separators (the object
    /// panels first, then colour, text and the rest); the effect panels
    /// go in their own submenu (`EFFECTS_MENU`).
    pub const MENU_GROUPS: [&'static [DockerTab]; 9] = [
        &[
            DockerTab::Properties,
            DockerTab::Objects,
            DockerTab::Pages,
            DockerTab::Comments,
            DockerTab::ObjectData,
            DockerTab::ObjectStyles,
            DockerTab::Symbols,
            DockerTab::FindReplace,
            DockerTab::SelectSame,
            DockerTab::Export,
            DockerTab::QuickExport,
            DockerTab::PrintMerge,
            DockerTab::AiGenerate,
        ],
        &[DockerTab::Transformations, DockerTab::Coordinates],
        &[DockerTab::Guidelines, DockerTab::Grid],
        &[
            DockerTab::AlignDistribute,
            DockerTab::StepAndRepeat,
            DockerTab::FitToPath,
            DockerTab::ShapeGenerator,
            DockerTab::MathShapes,
        ],
        &[
            DockerTab::Shaping,
            DockerTab::Corners,
            DockerTab::JoinCurves,
        ],
        &[
            DockerTab::Text,
            DockerTab::FontSampler,
            DockerTab::Glyphs,
            DockerTab::Fonts,
        ],
        &[
            DockerTab::Color,
            DockerTab::Palettes,
            DockerTab::PaletteGenerator,
            DockerTab::ColorStyles,
            DockerTab::FillGallery,
        ],
        &[DockerTab::Shelf, DockerTab::Links, DockerTab::TraceCut],
        &[
            DockerTab::Undo,
            DockerTab::Hints,
            DockerTab::Scripts,
            DockerTab::Macros,
        ],
    ];

    /// Window > Panels > Effects.
    pub const EFFECTS_MENU: [DockerTab; 16] = [
        DockerTab::Effects,
        DockerTab::Blend,
        DockerTab::Contour,
        DockerTab::PathPattern,
        DockerTab::Envelope,
        DockerTab::Extrude,
        DockerTab::Bevel,
        DockerTab::Lens,
        DockerTab::BrushStrokes,
        DockerTab::BitmapMask,
        DockerTab::VectorMosaic,
        DockerTab::PictureMosaic,
        DockerTab::SymbolScatter,
        DockerTab::FrameGenerator,
        DockerTab::Mockup,
        DockerTab::Shape3d,
    ];

    /// i18n key of the docker's title.
    pub fn key(self) -> &'static str {
        match self {
            DockerTab::Properties => "docker.properties",
            DockerTab::Objects => "docker.objects",
            DockerTab::Hints => "docker.hints",
            DockerTab::Transformations => "docker.transformations",
            DockerTab::Undo => "docker.undo",
            DockerTab::AlignDistribute => "docker.align_distribute",
            DockerTab::Shaping => "docker.shaping",
            DockerTab::StepAndRepeat => "docker.step_and_repeat",
            DockerTab::Text => "docker.text",
            DockerTab::Glyphs => "docker.glyphs",
            DockerTab::Color => "docker.color",
            DockerTab::ColorStyles => "docker.color_styles",
            DockerTab::ObjectStyles => "docker.object_styles",
            DockerTab::FindReplace => "docker.find_replace",
            DockerTab::SelectSame => "docker.select_same",
            DockerTab::Scripts => "docker.scripts",
            DockerTab::Palettes => "docker.palettes",
            DockerTab::FillGallery => "docker.fill_gallery",
            DockerTab::Lens => "docker.lens",
            DockerTab::Blend => "docker.blend",
            DockerTab::Contour => "docker.contour",
            DockerTab::Envelope => "docker.envelope",
            DockerTab::Extrude => "docker.extrude",
            DockerTab::Bevel => "docker.bevel",
            DockerTab::BrushStrokes => "docker.brush_strokes",
            DockerTab::BitmapMask => "docker.bitmap_mask",
            DockerTab::ObjectData => "docker.object_data",
            DockerTab::Links => "docker.links",
            DockerTab::Symbols => "docker.symbols",
            DockerTab::Pages => "docker.pages",
            DockerTab::Guidelines => "docker.guidelines",
            DockerTab::Grid => "docker.grid",
            DockerTab::Fonts => "docker.fonts",
            DockerTab::FontSampler => "docker.font_sampler",
            DockerTab::Corners => "docker.corners_docker",
            DockerTab::JoinCurves => "docker.join_curves",
            DockerTab::FitToPath => "docker.fit_to_path",
            DockerTab::Coordinates => "docker.coordinates",
            DockerTab::VectorMosaic => "docker.vector_mosaic",
            DockerTab::PictureMosaic => "docker.picture_mosaic",
            DockerTab::ShapeGenerator => "docker.shape_generator",
            DockerTab::PathPattern => "docker.path_pattern",
            DockerTab::PaletteGenerator => "docker.palette_generator",
            DockerTab::MathShapes => "docker.math_shapes",
            DockerTab::SymbolScatter => "docker.symbol_scatter",
            DockerTab::FrameGenerator => "docker.frame_generator",
            DockerTab::Mockup => "docker.mockup",
            DockerTab::Shape3d => "docker.shape3d",
            DockerTab::Shelf => "docker.shelf",
            DockerTab::Export => "docker.export",
            DockerTab::QuickExport => "docker.quick_export",
            DockerTab::Comments => "docker.comments",
            DockerTab::AiGenerate => "docker.ai_generate",
            DockerTab::Macros => "docker.macros",
            DockerTab::Effects => "docker.effects",
            DockerTab::PrintMerge => "docker.print_merge",
            DockerTab::TraceCut => "docker.tracecut",
            DockerTab::PixelLayers => "pixel.section.layers",
            DockerTab::PixelSelection => "pixel.section.selection",
            DockerTab::PixelRetouch => "pixel.section.retouch",
            DockerTab::PixelDistort => "pixel.section.distort",
            DockerTab::PixelEffects => "pixel.section.effects",
            DockerTab::PixelImage => "pixel.section.picture",
            DockerTab::PixelHistogram => "pixel.section.histogram",
            DockerTab::PixelHints => "pixel.section.hints",
            DockerTab::PixelNavigator => "pixel.section.navigator",
            DockerTab::PixelHistory => "pixel.section.history",
            DockerTab::PixelChannels => "pixel.section.channels",
            DockerTab::PixelColor => "pixel.section.color",
            DockerTab::PixelInfo => "pixel.section.info",
            DockerTab::External => "docker.external_panel",
        }
    }

    pub fn shortcut(self) -> &'static str {
        match self {
            DockerTab::Properties => "Alt+Enter",
            DockerTab::Text => "Ctrl+T",
            DockerTab::Glyphs => "Ctrl+F11",
            DockerTab::Color => "Shift+F11",
            DockerTab::Contour => "Ctrl+F9",
            DockerTab::Envelope => "Ctrl+F7",
            DockerTab::Lens => "Alt+F3",
            DockerTab::Symbols => "Ctrl+F3",
            DockerTab::Blend => "Ctrl+F8",
            DockerTab::Extrude => "Ctrl+F10",
            DockerTab::Fonts => "Ctrl+F12",
            DockerTab::FindReplace => "Ctrl+F",
            DockerTab::StepAndRepeat => "Ctrl+Shift+D",
            DockerTab::Transformations => "Alt+F7",
            DockerTab::Undo => "",
            _ => "",
        }
    }

    /// Dockers shown in the tab strip by default (the rest open from menus).
    pub fn default_strip() -> Vec<DockerTab> {
        vec![DockerTab::Hints, DockerTab::Properties, DockerTab::Objects]
    }
}

/// The most outline points Mask Outside Page draws for the selection.
pub const SELECTED_OUTLINE_POINTS: usize = 200_000;

/// The selected objects as [`App::selected_rc`] gathered them: the
/// drawing's engine, its revision and the page, and the selection.
#[derive(Debug, Clone)]
pub struct SelectedCache {
    /// The drawing, its revision, the page and the symmetry edited (its
    /// copies are left out of the bounds while it is).
    key: (u64, u64, tracedraw_core::PageId, Option<ShapeId>),
    selection: Vec<ShapeId>,
    shapes: std::rc::Rc<Vec<Shape>>,
    /// Their visual bounds, once asked for.
    bounds: std::cell::RefCell<Option<std::rc::Rc<Vec<Rect>>>>,
    /// Answers worked out from them, by name, once asked for (see
    /// [`App::from_selection`]).
    derived:
        std::cell::RefCell<std::collections::HashMap<&'static str, std::rc::Rc<dyn std::any::Any>>>,
}

/// An action Edit > Repeat can repeat.
#[derive(Debug, Clone, PartialEq)]
pub enum Repeatable {
    /// A command, run again on the selection of the time.
    Command(Box<Command>),
    /// Copies of the selection transformed by the affine (a drag ended
    /// with a right click), made again from the selection of the time,
    /// about the same place of its box as `Transform` (a mirror copy made
    /// with a side handle mirrors the next copy over the same side of the
    /// copy it is repeated on, #1909).
    Copy { transform: Affine, before: Rect },
    /// A move, turn, resize or slant of objects whose box was `before`:
    /// repeated about the same place of the box of the selection of the
    /// time (its centre, a side, a corner), so a turn or a resize does not
    /// also move what it is repeated on (#1289).
    Transform { transform: Affine, before: Rect },
    /// Edit > Duplicate: the selection duplicated again.
    Duplicate,
    /// Several of these, one after another, as one step: a Repeat of a
    /// group (#1566).
    Group(Vec<Repeatable>),
}

/// A repeatable action with the selection before and after it, which
/// tells the actions done one after another to the same objects (a group
/// Repeat replays together) from those done to other objects.
#[derive(Debug, Clone, PartialEq)]
pub struct RepeatEntry {
    pub action: Repeatable,
    pub before: Vec<ShapeId>,
    pub after: Vec<ShapeId>,
    /// The objects it was done to as they were before it (their fill,
    /// outline, text and kind), for Edit > Repeat on Similar to find the
    /// objects like them; empty when the action did not change them (a
    /// copy), and the objects as they are now stand for themselves.
    pub refs: Vec<Shape>,
    /// It was itself made by a Repeat, so it is all there is to repeat:
    /// taken together with the action it repeats, each Repeat of a move
    /// went twice as far as the one before.
    pub repeated: bool,
}

/// What kind of change a transform makes, for [`App::repeat_group`]: the
/// newest move is repeated, not the moves before it as well.
fn transform_kind(action: &Repeatable) -> Option<u8> {
    let Repeatable::Transform { transform, .. } = action else {
        return None;
    };
    let [a, b, c, d, _, _] = transform.as_coeffs();
    let same = |x: f64, y: f64| (x - y).abs() < 1e-9;
    Some(match (same(b, 0.0) && same(c, 0.0), same(a, 1.0), same(d, 1.0)) {
        (true, true, true) => 0,
        (true, false, true) => 1,
        (true, true, false) => 2,
        (true, ..) => 3,
        _ => 4,
    })
}

/// Most actions one Repeat replays.
const REPEAT_GROUP_MAX: usize = 16;

/// How far beside the page, in page sizes, what is drawn there still
/// shows in the backdrop (see [`App::backdrop_area`]): farther, the page
/// would take too few of the backdrop's pixels.
pub const BACKDROP_REACH: f64 = 2.0;

/// Where a docker lies: the default column (the right side of the
/// window; the left in a right-to-left language), the column at the
/// other side, the second column on either side (between the column at
/// the window's edge and the drawing), or a window of its own over the
/// drawing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockerPlace {
    Right,
    Left,
    Floating,
    /// The second column on the default column's side: its own tab strip
    /// and docker, between the default column and the drawing. The
    /// palette can lie between the two columns.
    RightInner,
    /// The second column on the other side.
    LeftInner,
}

impl DockerPlace {
    /// The column at the window's edge on this place's side (floating
    /// stays floating).
    pub fn edge(self) -> DockerPlace {
        match self {
            DockerPlace::RightInner => DockerPlace::Right,
            DockerPlace::LeftInner => DockerPlace::Left,
            p => p,
        }
    }

    /// The second column on this place's side, nearer the drawing
    /// (floating stays floating).
    pub fn inner(self) -> DockerPlace {
        match self {
            DockerPlace::Right | DockerPlace::RightInner => DockerPlace::RightInner,
            DockerPlace::Left | DockerPlace::LeftInner => DockerPlace::LeftInner,
            DockerPlace::Floating => DockerPlace::Floating,
        }
    }

    /// One of the second columns.
    pub fn is_inner(self) -> bool {
        matches!(self, DockerPlace::RightInner | DockerPlace::LeftInner)
    }

    /// The column's place in [`App::docker_stacks`] (floating: none).
    pub fn column_index(self) -> Option<usize> {
        match self {
            DockerPlace::Right => Some(0),
            DockerPlace::Left => Some(1),
            DockerPlace::RightInner => Some(2),
            DockerPlace::LeftInner => Some(3),
            DockerPlace::Floating => None,
        }
    }

    /// The four columns, in [`DockerPlace::column_index`] order.
    pub const COLUMNS: [DockerPlace; 4] = [
        DockerPlace::Right,
        DockerPlace::Left,
        DockerPlace::RightInner,
        DockerPlace::LeftInner,
    ];
}

/// A docker shown in the lower part of a column, under the docker in
/// front, and the share of the column's height the upper docker takes
/// (#2312). The lower docker is one of the column's tabs. The lower part
/// holds a group of its own (#4372): `group` lists the column's tabs
/// that belong to it, in the order the strip shows them, and `below` is
/// the one in sight there; the other tabs make the upper group.
#[derive(Debug, Clone, PartialEq)]
pub struct DockerStack {
    pub below: Option<DockerTab>,
    pub split: f32,
    pub group: Vec<DockerTab>,
}

impl DockerStack {
    /// Show `tab` in the lower part, joining the lower group (#4372).
    pub fn show_in_lower(&mut self, tab: DockerTab) {
        if !self.group.contains(&tab) {
            self.group.push(tab);
        }
        self.below = Some(tab);
    }

    /// Take `tab` out of the lower group, the next one of the group in
    /// sight when it was (#4372).
    pub fn leave_lower(&mut self, tab: DockerTab) {
        let at = self.group.iter().position(|t| *t == tab);
        self.group.retain(|t| *t != tab);
        if self.below == Some(tab) {
            self.below = at
                .and_then(|i| self.group.get(i.min(self.group.len().saturating_sub(1))))
                .copied();
        }
    }

    /// The upper docker's share at first: 60 %.
    pub const DEFAULT_SPLIT: f32 = 0.6;
    /// The least share either docker keeps when the divider is dragged.
    pub const MIN_SHARE: f32 = 0.15;

    /// `split` kept within reach of both dockers.
    pub fn clamp_split(split: f32) -> f32 {
        if split.is_finite() {
            split.clamp(Self::MIN_SHARE, 1.0 - Self::MIN_SHARE)
        } else {
            Self::DEFAULT_SPLIT
        }
    }
}

impl Default for DockerStack {
    fn default() -> Self {
        DockerStack {
            below: None,
            split: Self::DEFAULT_SPLIT,
            group: Vec::new(),
        }
    }
}

/// A second docker column on a side: its dockers in order, the one in
/// front and whether the column is open.
#[derive(Debug, Clone, PartialEq)]
pub struct DockerColumn {
    pub tabs: Vec<DockerTab>,
    pub front: DockerTab,
    pub shown: bool,
}

impl Default for DockerColumn {
    fn default() -> Self {
        DockerColumn {
            tabs: Vec::new(),
            front: DockerTab::Hints,
            shown: false,
        }
    }
}

impl DockerColumn {
    /// Take `tab` out, the tab next to it coming to the front (the column
    /// closes when none is left).
    fn take(&mut self, tab: DockerTab) {
        let Some(i) = self.tabs.iter().position(|t| *t == tab) else {
            return;
        };
        self.tabs.remove(i);
        if self.front == tab {
            match self.tabs.get(i.min(self.tabs.len().saturating_sub(1))) {
                Some(t) => self.front = *t,
                None => self.shown = false,
            }
        }
        if self.tabs.is_empty() {
            self.shown = false;
        }
    }
}

/// A docker in a window of its own: its tab, where the window is and how
/// large (screen points).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FloatingDocker {
    pub tab: DockerTab,
    pub pos: Pos2,
    pub size: egui::Vec2,
    /// The window is put at `pos` on the next frame (it was just dropped
    /// or moved); otherwise it keeps where egui has it.
    pub place: bool,
    /// In a window of the system of its own, which can go to another
    /// monitor (#2884), instead of floating inside the main window.
    pub own_window: bool,
    /// Where that window was last seen on the desktop.
    pub desktop: Option<Pos2>,
}

impl FloatingDocker {
    /// The size a docker floats at when first dropped.
    pub const DEFAULT_SIZE: egui::Vec2 = egui::vec2(340.0, 480.0);
}

/// A docker being moved: its tab, where on the window (or the tab) it
/// was grabbed, and the last pointer position seen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DockerDrag {
    pub tab: DockerTab,
    pub grab: egui::Vec2,
    pub last: Option<Pos2>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransformTab {
    Position,
    Rotate,
    Scale,
    Size,
    Skew,
}

/// A column's name in the saved docker setup.
fn column_key(place: DockerPlace) -> &'static str {
    match place {
        DockerPlace::Right => "right",
        DockerPlace::Left => "left",
        DockerPlace::RightInner => "inner",
        DockerPlace::LeftInner => "left_inner",
        DockerPlace::Floating => "floating",
    }
}

/// The preferences' JSON, into a buffer of `hint` bytes so that it is
/// not grown on the way (#616).
fn settings_json(s: &crate::settings::Settings, hint: usize) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(hint);
    serde_json::to_writer(&mut out, s).ok()?;
    Some(out)
}

/// Whether this frame's input could have changed a preference: a key,
/// text, a click or a release, the clipboard or a dropped file. Pointer
/// moves, held buttons and the wheel cannot by themselves (a drag ends in
/// a release).
fn input_may_change_settings(i: &egui::InputState) -> bool {
    use egui::Event;
    !i.raw.dropped_files.is_empty()
        || i.events.iter().any(|e| {
            matches!(
                e,
                Event::Key { .. }
                    | Event::Text(_)
                    | Event::Paste(_)
                    | Event::Copy
                    | Event::Cut
                    | Event::Ime(_)
                    | Event::PointerButton { .. }
                    | Event::WindowFocused(_)
            )
        })
}

impl App {
    /// The editor in the window of `ctx`, whose fonts are already
    /// installed (see `theme::install_fonts` and the splash screen).
    pub fn new(ctx: &egui::Context, open: Option<PathBuf>) -> Self {
        // egui quits on Ctrl+Q by default; here Ctrl+Q is Convert to Curves
        // and the application closes through File > Exit (Alt+F4).
        // The Bitmap Effects lens runs the application's bitmap effects.
        tracedraw_render::set_pixel_effects(crate::fx::lens_effects);
        Self::setup_context(ctx);
        let mut app = Self::build(open);
        if !crate::files::WEB {
            app.keep_default_font_installed();
        }
        // The system's printers are read now, off the interface's thread,
        // so the first File > Print finds them: reading them took seconds
        // each time the dialog opened (#3337).
        if !crate::files::WEB && !crate::files::ANDROID {
            app.fetch_printers(crate::printers::system_printers);
        }
        // An update whose setup stopped says so, with its log (#3816).
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(note) = crate::updates::unfinished_update_note() {
            app.status = note;
        }
        app
    }

    /// The interface style every window context takes: options, visuals
    /// and text sizes (the headless Help screenshots use it too).
    pub(crate) fn setup_context(ctx: &egui::Context) {
        ctx.options_mut(|o| {
            o.quit_shortcuts.clear();
            // Ctrl+plus and Ctrl+minus zoom the drawing, not the interface;
            // the interface size is an option (see `ui_size`).
            o.zoom_with_keyboard = false;
        });
        // The theme is the one chosen in the options, whatever the
        // system's (the browser's dark mode): egui would otherwise switch
        // to its own dark style whenever the system reports dark.
        ctx.set_theme(egui::ThemePreference::Light);
        ctx.set_visuals_of(egui::Theme::Dark, theme::visuals());
        ctx.set_visuals(theme::visuals());
        ctx.all_styles_mut(|style| {
            // Menus, lists and dialogs appear at once, without fading in
            // (#4).
            style.animation_time = 0.0;
            style.spacing.item_spacing = egui::vec2(4.0, 3.0);
            style.spacing.button_padding = egui::vec2(5.0, 2.0);
            // Interface text at 13 px, the size labels, lists, menus and
            // the status bar use in this font;
            // headings in the bold face.
            use egui::{FontFamily, FontId, TextStyle};
            style.text_styles = [
                (
                    TextStyle::Small,
                    FontId::new(11.0, FontFamily::Proportional),
                ),
                (TextStyle::Body, FontId::new(13.0, FontFamily::Proportional)),
                (
                    TextStyle::Button,
                    FontId::new(13.0, FontFamily::Proportional),
                ),
                (
                    TextStyle::Monospace,
                    FontId::new(13.0, FontFamily::Monospace),
                ),
                (TextStyle::Heading, theme::bold(17.0)),
            ]
            .into();
        });
    }

    /// An app without a window, for tests, scripts and the MCP server.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    /// What Options > General > On start asks for when no file was given:
    /// the Welcome Screen, a new drawing, the last drawing edited, or
    /// nothing at all (#5514).
    pub(crate) fn open_on_start(&mut self) {
        match self.settings.startup {
            crate::settings::Startup::WelcomeScreen => self.show_welcome = true,
            crate::settings::Startup::NewDocument => self.new_document(),
            crate::settings::Startup::LastDocument => {
                match self.settings.recent_files.first().cloned() {
                    Some(p) if crate::files::exists(&p) => self.open_path(p),
                    _ => {}
                }
                if !self.has_document() {
                    self.show_welcome = true;
                }
            }
            crate::settings::Startup::Nothing => self.show_welcome = false,
        }
    }

    pub fn headless() -> Self {
        if std::env::var_os("TRACEDRAW_CONFIG_DIR").is_none() {
            std::env::set_var(
                "TRACEDRAW_CONFIG_DIR",
                std::env::temp_dir().join("tracedraw-headless"),
            );
        }
        let mut app = Self::build(None);
        if !app.has_document() {
            app.new_document();
        }
        app.show_welcome = false;
        // Tests read PDFs without the question in between.
        app.settings.formats.pdf_ask_text = false;
        // The window tests place their clicks for a property bar of one
        // row; the tests of the wrapping bar turn it back on (#4566).
        #[cfg(test)]
        {
            app.settings.bars.property_scroll = true;
        }
        // Nor the fonts: automated opens are never stopped by a question.
        app.ask_missing_fonts = false;
        app
    }

    fn build(open: Option<PathBuf>) -> Self {
        let engine = Engine::default();
        let page = engine.document().pages[0].id;
        let mut app = App {
            engine,
            page,
            view: View::default(),
            tool: Tool::Pick,
            previous_tool: Tool::Pick,
            tool_chosen: 0,
            zoom_one_shot: false,
            selection: Vec::new(),
            focus: Vec::new(),
            rotate_mode: false,
            pivots: Pivots::default(),
            drag: Drag::None,
            drag_copy: false,
            ctrl_copy: false,
            glyph_scale: false,
            drop_frame: None,
            drop_new_frame: false,
            drop_keys: (false, false),
            drop_colour: None,
            drop_colour_target: None,
            pen_editing: false,
            paste_seen: false,
            clipboard_paste: None,
            text_paste_read: None,
            curve: None,
            text_edit: None,
            ime_preedit: String::new(),
            text_clip: None,
            last_trace: None,
            trace_live: Default::default(),
            trace_job: None,
            curves_job: None,
            workflow: Default::default(),
            alt_code: String::new(),
            alt_composed: None,
            current_colors: (Color::BLACK, Color::WHITE),
            live_fill: None,
            palette_hold: false,
            live_stroke: None,
            file: None,
            file_holds: Default::default(),
            opened_from: None,
            cdr_lossy_source: None,
            remote: None,
            vector_fx_base: Default::default(),
            github: Default::default(),
            cdr_version: None,
            cdr_unsaved_version: None,
            tdraw_version: None,
            cdr_embed_profile: true,
            cdr_embed_fonts: false,
            tdraw_embed_fonts: false,
            status: String::new(),
            status_opens_options: None,
            fit_pending: true,
            page_views: Default::default(),
            fx_panel: None,
            fx_panel_sel: Vec::new(),
            layer_fx_last: Default::default(),
            open_view_pending: true,
            units: Units::Millimeters,
            nudge_mm: 2.54,
            show_rulers: true,
            show_grid: false,
            grid_axis_controls: false,
            grid_live: None,
            grid_preset_name: String::new(),
            show_status_bar: true,
            show_dockers: true,
            touch_mods: Default::default(),
            touch_keys_shown: Vec::new(),
            key_fingers: Default::default(),
            touch_tap: Default::default(),
            copy_fingers: Default::default(),
            touch_bar_shown: Vec::new(),
            docker_tab: DockerTab::Hints,
            flyout_open: None,
            toolbox_last: crate::tools::GROUPS.iter().map(|g| g.tools[0]).collect(),
            toolbox_caption_w: 0.0,
            clipboard: None,
            drop_question: Vec::new(),
            drop_row: None,
            drop_queue: std::collections::VecDeque::new(),
            file_drag: Default::default(),
            // Duplicate leaves the copy in place, ready to be moved,
            // scaled or turned; the next one repeats that (#1494).
            duplicate_offset: Vec2::ZERO,
            last_duplicate: Vec::new(),
            last_duplicate_in_place: false,
            last_duplicate_turn: None,
            snap_held_off: false,
            snap_hold_seen: None,
            forgotten_duplicate: None,
            selection_steps: Default::default(),
            last_guide_duplicate: None,
            polygon_points: 5,
            box_regular: false,
            star_sharpness: 0.5,
            star_complex: false,
            complex_points: 9,
            complex_sharpness: 2,
            rect_corners: tracedraw_core::Corners::tool_default(),
            corners_together: true,
            rect_corners_selected: Vec::new(),
            marquee_selection: None,
            boundary_keeps_holes: false,
            style_source: None,
            clone_sync_revision: 0,
            ellipse_arc: None,
            line_arc: false,
            line_arc_flip: false,
            drag_copies: None,
            contour: Default::default(),
            contour_drag: None,
            contour_handle_drag: None,
            blend_handle_drag: None,
            blend_end_drag: None,
            spiral_revolutions: 4,
            spiral_logarithmic: false,
            common_shape: crate::tools2::CommonShape::RightArrow,
            my_shapes: Default::default(),
            my_shape: None,
            my_shape_naming: None,
            table_rows: 3,
            table_cols: 4,
            table_size: (75.0, 100.0),
            table_fill: Fill::None,
            block_shadow_color: Color::cmyk_pct(0.0, 0.0, 0.0, 60.0),
            block_shadow_gap: 0.0,
            block_shadow_expand: 0.0,
            inner_shadow: InnerShadowStyle::default(),
            table_border: Some(Stroke::hairline(Color::BLACK)),
            graph_rows: 4,
            graph_cols: 3,
            graph_radial: false,
            graph_rings: 5,
            graph_spokes: 8,
            action_lines: Default::default(),
            shape_gen: Default::default(),
            shape_gen_growth: None,
            shape_gen_tool_cache: Default::default(),
            made_patterns: Vec::new(),
            balloon_style: Default::default(),
            balloon_width: 30.0,
            balloon_bend: 0.0,
            balloon_tip_drag: None,
            three_point_base: None,
            three_point_first: None,
            objects_panel_focus: false,
            typed_measure: String::new(),
            measure_anchor: None,
            three_point_circle: false,
            media_width: 3.0,
            media_angle: 45.0,
            dimension_points: Vec::new(),
            join_pending: None,
            last_formula: None,
            last_transform_each: Default::default(),
            last_flare: Default::default(),
            last_calendar: Default::default(),
            last_impact: Default::default(),
            last_contact_sheet: Default::default(),
            last_collage: Default::default(),
            last_serials: Default::default(),
            last_number_texts: Default::default(),
            last_chart: None,
            blend_steps: 20,
            blend_options: Default::default(),
            blend_spacing_mm: 5.0,
            blend_link_accel: false,
            extrude_page: 0,
            extrude_measure_object: false,
            distort: Default::default(),
            distort_drag: None,
            distort_lines: std::collections::HashMap::new(),
            brush_radius: 10.0,
            eraser_width: 6.35,
            eraser_square: false,
            eraser_hardness: 0.5,
            eraser_strength: 1.0,
            shadow_default: tracedraw_core::Shadow::default(),
            text_font: "Arial".into(),
            text_size_pt: 24.0,
            text_default_font: "Arial".into(),
            text_default_size: 24.0,
            text_default_bold: false,
            text_default_italic: false,
            text_default_align: tracedraw_core::TextAlign::Left,
            text_bold: false,
            text_italic: false,
            text_underline: false,
            text_strikethrough: false,
            text_shown: None,
            text_align: tracedraw_core::TextAlign::Left,
            eyedropper_color: None,
            eyedropper_attrs: None,
            eyedropper_groups: Default::default(),
            eyedropper_apply: false,
            eyedropper_shift_tap: None,
            eyedropper_sample: 1,
            eyedropper_screen: false,
            eyedropper_one_shot: false,
            eyedropper_to_outline: false,
            color_target_outline: false,
            segment_bulge: 50.0,
            screen_sample: None,
            screen_sample_frames: 0,
            eyedropper_hover: Default::default(),
            eyedropper_outline_hover: Default::default(),
            canvas_rect: egui::Rect::NOTHING,
            pointer_page: None,
            palette: crate::palette::default_cmyk(),
            palette_rgb: crate::ui::palette::as_rgb(&crate::palette::default_cmyk()),
            palette_scroll: 0,
            doc_palette_scroll: 0,
            extra_palettes: Vec::new(),
            palette_scroll_spare: 0,
            palette_lens: Default::default(),
            palette_bar_drag: None,
            palette_rename: None,
            palette_manager: Default::default(),
            doc_palette_current: None,
            palette_shades: None,
            palette_expanded: None,
            raster: Default::default(),
            zoom_page_border: Default::default(),
            effect_preview: Default::default(),
            node_drag_shown: None,
            visual_cache: std::cell::RefCell::new((u64::MAX, Default::default())),
            letters_cache: std::cell::RefCell::new((u64::MAX, Default::default())),
            fill_preview: false,
            outline_preview: false,
            recolor_preview: false,
            pins_preview: false,
            fx_preview: Default::default(),
            selected_cache: std::cell::RefCell::new(None),
            canvas_markers: Default::default(),
            mesh_grid_cache: Default::default(),
            outline_cache: std::cell::RefCell::new(None),
            view_anchor: None,
            window_layout: Default::default(),
            window_layout_seen: None,
            detached: Vec::new(),
            main_window_doc: None,
            overflow_cache: Default::default(),
            live_reflow: Default::default(),
            builder: Default::default(),
            corner_cache: Default::default(),
            wireframe: false,
            font_families: tracedraw_text::fonts().available_families(),
            font_installs: Vec::new(),
            fonts_focus: (true, false),
            font_catalog: Default::default(),
            font_gallery: Default::default(),
            font_previews: Default::default(),
            font_generation: tracedraw_text::fonts().generation(),
            color_profile_key: None,
            gray_gain_key: 0.0,
            transform: Default::default(),
            node_selection: Vec::new(),
            segment_spot: None,
            chosen_handle: None,
            curve_steps: CurveSteps::default(),
            pen_curve_steps: std::collections::HashMap::new(),
            snap: crate::snap::SnapSettings::default(),
            snap_mark: std::cell::Cell::new(None),
            snap_outline: Default::default(),
            live_guides: Default::default(),
            guide_anchors: Default::default(),
            align_cache: Default::default(),
            snap_pieces: Default::default(),
            corners: Default::default(),
            corner_bar_op: Default::default(),
            join_settings: Default::default(),
            fit_path: Default::default(),
            fit_path_for: None,
            fit_path_edited: false,
            sprayer_preset_pick: None,
            sprayer_preset_name: String::new(),
            sprayer_library: Default::default(),
            sprayer_preset_pictures: Vec::new(),
            fit_path_preview: None,
            docker_preview: Vec::new(),
            docker_preview_point: None,
            dialog: crate::ui::dialogs::Dialog::None,
            dialog_help: crate::help::HOME,
            merge_state: None,
            merge_docker: Default::default(),
            page_numbers: PageNumberSettings::default(),
            show_welcome: false,
            outline_offset_mm: 2.0,
            outline_offset_join: Default::default(),
            outline_offset_steps: 1,
            dialog_preview: true,
            offset_preview: Default::default(),
            pending_clip_frame: false,
            pending_text_link: None,
            dialog_return: None,
            pdf_text_chosen: false,
            open_queue: Default::default(),
            pdf_open_picture: None,
            pdf_shrunk: Vec::new(),
            open_limits: None,
            text_link_drag: None,
            text_link_incoming: false,
            text_link_from_tab: false,
            tab_drag: None,
            indent_drag: None,
            marquee_moved_from: None,
            right_in_node_drag: false,
            tab_ruler_menu: None,
            clip_frame_edit: None,
            symbol_edit: None,
            draw_behind: false,
            clip_edit_marks: Vec::new(),
            symmetry_edit: None,
            symmetry_step: None,
            grid_step: None,
            grid_cell: Default::default(),
            symmetry_turning: false,
            symmetry_doc: Default::default(),
            symbol_live_doc: Default::default(),
            straight_text_doc: Default::default(),
            spline_preview_background: Default::default(),
            constrain_straight: Default::default(),
            page_spelling_marks: Default::default(),
            pixel_edit: None,
            pixel_opts: Default::default(),
            pixel_kept: Default::default(),
            show_guides: true,
            selected_guides: Vec::new(),
            edit_master_guides: true,
            guide_rotate: None,
            guide_pivot: Point::ZERO,
            guide_pivots: Vec::new(),
            guide_form: Default::default(),
            guide_form_for: None,
            guide_focus_field: false,
            guide_form_from: None,
            guide_presets: Default::default(),
            grid_frequency: false,
            settings: crate::settings::Settings::default(),
            welcome_tab: WelcomeTab::GetStarted,
            fullscreen_preview: false,
            preview_session: None,
            print_preview: None,
            print_inline: None,
            print_tiles: None,
            printer_fetch: None,
            print_job: None,
            print_jobs_before: Vec::new(),
            print_progress: Default::default(),
            opening: None,
            opening_next: Vec::new(),
            saving: None,
            save_on_worker: !crate::files::WEB && !cfg!(test),
            exporting: None,
            open_notice: None,
            open_notice_next: Vec::new(),
            open_noticed: None,
            opened_read: None,
            open_damaged_anyway: false,
            duplex_backs: None,
            printers_seen: Vec::new(),
            printer_last: None,
            print_range_applied: None,
            preview_selected_only: false,
            page_sorter: false,
            sorter_left_multipage: false,
            overview_picked: Vec::new(),
            multipage: false,
            spread_adopted: Vec::new(),
            zoom_glide: Default::default(),
            wheel_warp: None,
            benchmark: Default::default(),
            pan_inertia: Default::default(),
            middle_pan_at: None,
            font_sampler: Default::default(),
            perspective: None,
            effect_picker: Default::default(),
            comments: Default::default(),
            painterly: Default::default(),
            vo: Default::default(),
            page_rasters: Default::default(),
            page_snapshot: Default::default(),
            text_edit_overlay: Default::default(),
            backdrop_area: Default::default(),
            view_mode: ViewMode::Enhanced,
            proof_colors: false,
            show_page_border: true,
            show_page_shadow: true,
            simulate_overprints: false,
            view_plate: None,
            view_plate_doc: std::cell::RefCell::new(None),
            rasterize_complex_effects: true,
            show_bleed: false,
            show_printable_area: false,
            printer_margins: Default::default(),
            mask_outside_page: false,
            show_pixel_grid: true,
            show_baseline_grid: false,
            options_page: crate::ui::dialogs::OptionsPage::General,
            options_text_tab: 0,
            options_highlight: None,
            options_snapshot: None,
            shortcut_editor: Default::default(),
            pending_command: None,
            command_search: Default::default(),
            last_auto_backup: None,
            auto_backup_job: None,
            backed_up: Default::default(),
            linked_mtimes: Default::default(),
            linked_checked: None,
            object_files: Vec::new(),
            table_files: Vec::new(),
            embedded_out: Vec::new(),
            session: None,
            recovery_offer: Vec::new(),
            highlight_whats_new: false,
            updates: Default::default(),
            installer: Default::default(),
            update_card_hidden: false,
            update_card_done: String::new(),
            recent_thumbs: Default::default(),
            shelf: Default::default(),
            export_assets: crate::export_assets::ExportAssets::new(),
            quick_export: Default::default(),
            palette_drag: None,
            fill_drag: None,
            doc_palette_rect: None,
            color_styles_rect: None,
            objects_layer_rows: Vec::new(),
            objects_docker_rect: None,
            color_styles_sel: Vec::new(),
            palette_drop_rects: Vec::new(),
            cut_queue: Vec::new(),
            main_palette_strip: None,
            parked_spots: Vec::new(),
            parked_spots_prev: Vec::new(),
            pointer_desktop: None,
            canvas_desktop: None,
            palette_strip_rects: Vec::new(),
            palette_new: None,
            pointer_screen: None,
            object_origin: (1, 1),
            scale_locked: false,
            pending_copy_properties: false,
            copy_properties_choice: Default::default(),
            pending_shaping: None,
            pending_merge_frame: false,
            import_placing: None,
            import_place_waiting: None,
            import_queue: Default::default(),
            import_batch: None,
            import_grid: (1, 1),
            import_cells: Default::default(),
            import_cell_jobs: Default::default(),
            import_rasterize: None,
            import_pdf_page: None,
            autofit_preview: None,
            last_export: None,
            last_bg_remove: None,
            export_by_format: Vec::new(),
            pending_copy_effect: None,
            pending_copy_envelope: false,
            pending_replace: None,
            pending_copy_clip: false,
            scale_known: Default::default(),
            pending_copy_fill: false,
            fill_swatch_drag: None,
            pending_clone_effect: None,
            options_labels: false,
            navigator_open: false,
            navigator_pinned: false,
            right_drag: None,
            right_drag_style: None,
            bar_drag: None,
            bar_rows: Vec::new(),
            palette_bands: Vec::new(),
            side_marks: Vec::new(),
            bar_item_drag: None,
            bar_slots: Vec::new(),
            shown_bar_slots: Vec::new(),
            tracker: Default::default(),
            drop_menu: None,
            objects_collapsed: Default::default(),
            objects_seen_layers: Default::default(),
            objects_open_groups: Default::default(),
            settings_written: None,
            settings_saved: None,
            settings_looked: None,
            settings_pending: false,
            objects_closed_pages: Default::default(),
            object_thumbs: Default::default(),
            objects_hover_frame: None,
            symbol_thumbs: Default::default(),
            symbolize_report: None,
            symbol_replace_source: None,
            symbol_rename: None,
            objects_master_closed: false,
            objects_ranges_closed: false,
            picked_layer: None,
            selected_layers: Vec::new(),
            layer_clipboard: Vec::new(),
            navigator_tex: None,
            options_label_index: 0,
            options_current_only: false,
            options_page_size_name: None,
            anchor_sel: None,
            pending_order: None,
            repeatables: Vec::new(),
            repeat_refs: Vec::new(),
            show_non_printing: false,
            text_hyphenation: false,
            recording: None,
            recorded_lines: Vec::new(),
            text_flow_prefix: None,
            page_pictures: None,
            workspace: Workspace::Default,
            custom_workspace: None,
            custom_workspace_on: false,
            palettes: crate::palette::builtin_palettes(),
            visible_palettes: vec![0],
            locked_palettes: Vec::new(),
            show_standard_toolbar: true,
            show_property_bar: true,
            show_toolbox: true,
            show_text_toolbar: false,
            show_zoom_toolbar: false,
            show_transform_toolbar: false,
            context_menu: None,
            ruler_menu: None,
            context_locked: None,
            context_docker: None,
            scripts_output: Vec::new(),
            plugin_canvas_tool: None,
            script_source: String::new(),
            script_debug: None,
            macros: Default::default(),
            debug_paused: None,
            breakpoints: Default::default(),
            debug_expr: String::new(),
            ai: Default::default(),
            ai_image: Default::default(),
            ai_vectorize: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            mcp_link: None,
            find_state: Default::default(),
            select_same: Default::default(),
            step_repeat: Default::default(),
            step_preview: None,
            step_preview_shown: false,
            step_repeat_working: false,
            align_to: Default::default(),
            align_use_outline: false,
            distribute_to: Default::default(),
            distribute_gap: 1.0,
            key_object: None,
            rows_columns_gap: [5.0, 5.0],
            rows_columns_preview: None,
            distribute_last: None,
            gap_live: None,
            lens: Default::default(),
            envelope_mode: Default::default(),
            envelope_mapping: Default::default(),
            envelope_mesh: (3, 3),
            grid_cut: crate::cut_tools::GridCut::default(),
            sector_cut: crate::cut_tools::SectorCut::default(),
            envelope_drag: None,
            envelope_box_cache: std::cell::RefCell::new((u64::MAX, u64::MAX, Default::default())),
            bevel: Default::default(),
            extrude: Default::default(),
            extrude_drag: None,
            crop_area: None,
            crop_button_rects: None,
            opentype_button_rect: None,
            crop_drag: None,
            transparency_default: Default::default(),
            transparency_uniform_mode: false,
            transparency_slider_drag: false,
            glyph_font: String::new(),
            glyph_range: 0,
            glyph_search: String::new(),
            glyph_size: crate::ui::glyphs_docker::CELL,
            glyph_picked: None,
            table_edit: None,
            clip_edit_shell: None,
            clip_edit_outer: Vec::new(),
            symbol_edit_outer: None,
            table_ui: Default::default(),
            page_batch: Default::default(),
            missing_fonts: Vec::new(),
            ask_missing_fonts: true,
            shaping_op: crate::ops::Shaping::Weld,
            shaping_leave: crate::settings::PanelPrefs::default().shaping_leave,
            color_model: 1,
            mixer_color: Color::cmyk_pct(0.0, 0.0, 0.0, 100.0),
            color_docker: Default::default(),
            lens_synced_to: None,
            bevel_synced_to: None,
            pending_blend_path: false,
            pending_text_path: false,
            pending_rotate_lines: None,
            pending_palette_sample: false,
            envelope_keep_lines: false,
            media_mode: crate::media::MediaMode::Calligraphic,
            media_preset: 0,
            media_spacing: 8.0,
            media_pressure: 0.5,
            pen_pressure: None,
            pen_stroke: crate::pen::PenStroke::default(),
            media_smoothing: 25.0,
            mask: Default::default(),
            font_filter: String::new(),
            effect_node_drag: None,
            effect_node_stepped: false,
            effect_node_grab: tracedraw_core::geometry::Vec2::ZERO,
            open_dockers: DockerTab::default_strip(),
            left_dockers: Vec::new(),
            left_tab: DockerTab::Hints,
            show_left_dockers: false,
            inner_dockers: DockerColumn::default(),
            left_inner_dockers: DockerColumn::default(),
            floating_dockers: Vec::new(),
            raise_docker: None,
            closed_own_windows: Vec::new(),
            docked_before: Vec::new(),
            docker_stacks: Default::default(),
            locked_dockers: Vec::new(),
            docker_drag: None,
            docker_last: (DockerTab::Hints, true),
            free_transform_last: Point::ZERO,
            free_transform_mode: FreeTransformMode::Rotation,
            free_transform_duplicate: false,
            free_transform_reflected: false,
            free_transform_group: None,
            field_run: None,
            roughen_amount: 2.0,
            brush: Default::default(),
            brush_stepped: false,
            brush_resize: None,
            brush_stroke: Default::default(),
            dimension_style: Default::default(),
            dimensions_checked: u64::MAX,
            dimension_labels_seen: Default::default(),
            dimension_dragging: false,
            callout_style: Default::default(),
            callouts_checked: 0,
            blends_checked: 0,
            path_patterns_checked: 0,
            path_pattern_step: None,
            palette_gen: crate::palette_gen::Generator::default(),
            live_fits_checked: 0,
            live_handle_cache: Default::default(),
            text_follow_checked: 0,
            connector_radius: 3.0,
            connectors_checked: u64::MAX,
            raster_fx_checked: (u64::MAX, u64::MAX),
            connector_radius_step: None,
            recognize: Default::default(),
            sketch: Default::default(),
            sketch_last: None,
            effect_edit_step: None,
            shadow_step: None,
            deferred_keys: Vec::new(),
            blend_rotation: 0.0,
            fill_node: None,
            live_font: None,
            live_merge: None,
            live_merge_was: None,
            live_arrow: None,
            live_axis: false,
            blend_accel_objects: 0.0,
            blend_accel_colors: 0.0,
            knife: Default::default(),
            segment_freehand: false,
            segment_close: false,
            segment_join_box: false,
            properties_open: None,
            area_fill_color: Color::cmyk_pct(0.0, 0.0, 100.0, 0.0),
            area_fill_mode: 0,
            area_outline_mode: 0,
            area_outline_width: 0.2,
            area_outline_color: Color::BLACK,
            area_fill_outline_edges: false,
            area_fill_live: false,
            live_area_sig: None,
            live_areas_checked: 0,
            cell_bar_read: None,
            live_fill_pick: None,
            area_fill_guides: false,
            mesh_rows: 2,
            mesh_cols: 2,
            mesh_palette: 0,
            mesh_seed: 1,
            elastic_mode: false,
            node_transform: Default::default(),
            reflect_nodes: (false, false),
            node_lasso: false,
            node_lasso_keeps: false,
            node_run: None,
            coords: Default::default(),
            vector_mosaic: Default::default(),
            symbol_scatter: Default::default(),
            symbol_brush_last: None,
            symbol_brush_stepped: false,
            slice_grid: (1, 1),
            slice_by_guides: false,
            frame_gen: Default::default(),
            mockup: Default::default(),
            math: Default::default(),
            shape_3d: Default::default(),
            picture_mosaic: Default::default(),
            picture_mosaic_job: None,
            coord_pick: None,
            coord_drag: None,
            curve_smoothness: 0.0,
            smoothing: None,
            smoothing_mark: None,
            selected_effect_node: None,
            shadow_picked: None,
            mesh_more_nodes: None,
            envelope_more_nodes: None,
            mesh_eyedropper: false,
            docs: Vec::new(),
            active_doc: 0,
            untitled_counter: 0,
            closing_all: false,
            quit_after_closing: false,
            quit_now: false,
            page_tabs_fraction: 0.45,
            page_tabs_first: 0,
            picked_pages: Vec::new(),
            edit_text_chain: None,
            magnific_job: None,
            page_tabs_followed: None,
            page_tab_rects: Vec::new(),
            page_tab_hover: None,
            page_drag_group: None,
            page_drag_ctrl: false,
            hints: Default::default(),
        };
        app.load_settings();
        app.apply_runtime_settings();
        if app.settings.github.remember_token {
            app.github.token = app.settings.github.token.clone();
        }
        // Start-up: the file given on the command line, else what Options >
        // General asks for: the Welcome Screen alone (no drawing open), a
        // new drawing, or the last drawing edited.
        if let Some(p) = open {
            app.open_path(p);
        }
        if !app.has_document() {
            app.open_on_start();
        }
        app.after_update_start();
        if crate::files::WEB {
            app.show_web_notice();
        }
        app
    }

    /// Help > Mark New Features is kept across starts and updates
    /// (#4325): with it on, the first start of a new version marks the
    /// new menu rows and opens What's New, with the release's changes and
    /// a link to all of them. The version is noted at every start.
    fn after_update_start(&mut self) {
        let version = env!("CARGO_PKG_VERSION");
        self.highlight_whats_new = self.settings.mark_new_features;
        let updated = whats_new_after(&self.settings.last_run_version, version);
        if updated && self.settings.mark_new_features {
            crate::ui::menus::open_whats_new(self);
        }
        if self.settings.last_run_version != version {
            self.settings.last_run_version = version.to_string();
            self.settings.save();
        }
    }

    /// Tell the user, once per kind and session, that the browser did not
    /// keep the shelf, the settings or an auto-backup (#1414): a message
    /// when no other dialog is open, and the status bar.
    pub fn tell_storage_refusals(&mut self) {
        if !crate::storage_full::pending()
            || !matches!(self.dialog, crate::ui::dialogs::Dialog::None)
        {
            return;
        }
        if let Some(r) = crate::storage_full::take_new() {
            let message = crate::storage_full::message(r);
            self.status = message.split("\n\n").next().unwrap_or("").to_string();
            self.dialog = crate::ui::dialogs::Dialog::StorageRefused(r);
        }
    }

    /// Each time the browser version opens: a message that it is the same
    /// Rust program compiled for the browser, what is slower or missing
    /// there, and the way to the desktop app.
    pub fn show_web_notice(&mut self) {
        self.dialog = crate::ui::dialogs::Dialog::WebNotice;
    }

    /// A new document with localised default page and layer names.
    /// A command adding a page of `size` at the end, named in the
    /// interface's language as the first page is, with its layer (#1127).
    pub fn localized_page(&self, size: Size) -> Command {
        let n = self.doc().pages.len() + 1;
        Command::AddPage {
            name: Some(crate::i18n::trf("doc.page_n", &[("n", &n.to_string())])),
            size,
            layer: Some(crate::i18n::trf("docker.layer_n", &[("n", "1")])),
        }
    }

    pub fn localized_document(title: impl Into<String>, size: Size) -> tracedraw_core::Document {
        let mut doc = tracedraw_core::Document::new(title, size);
        for (i, p) in doc.pages.iter_mut().enumerate() {
            p.name = crate::i18n::trf("doc.page_n", &[("n", &(i + 1).to_string())]);
            for (k, l) in p.layers.iter_mut().enumerate() {
                l.name = crate::i18n::trf("docker.layer_n", &[("n", &(k + 1).to_string())]);
            }
        }
        doc
    }

    /// F11, and a double click on the status bar's fill: the fill
    /// settings (the Properties docker's Fill section).
    pub fn open_fill_editor(&mut self) {
        self.show_dockers = true;
        self.docker_tab = DockerTab::Properties;
        self.properties_open = Some(0);
    }

    /// F12, and a double click on the status bar's outline: the outline
    /// settings (the Properties docker's Outline section).
    pub fn open_outline_editor(&mut self) {
        self.show_dockers = true;
        self.docker_tab = DockerTab::Properties;
        self.properties_open = Some(1);
    }

    /// The resolution of the active drawing, for the pixel unit.
    pub fn document_dpi(&self) -> f64 {
        let dpi = self.doc().metadata.resolution_dpi;
        if dpi > 0.0 {
            dpi
        } else {
            self.settings.default_dpi.max(1.0)
        }
    }

    /// The Options dialog at `page` (General for the hardware
    /// acceleration note, Warnings for the missing fonts one).
    pub fn open_options_page(&mut self, page: crate::ui::dialogs::OptionsPage) {
        self.options_page = page;
        self.dialog = crate::ui::dialogs::Dialog::Options;
    }

    /// Page > Page Setup and a double click on the page border or
    /// shadow: the Options dialog at the page size page.
    pub fn open_page_options(&mut self) {
        self.options_page = crate::ui::dialogs::OptionsPage::PageSize;
        self.dialog = crate::ui::dialogs::Dialog::Options;
    }

    /// Settings that act on the editor directly (undo levels), applied
    /// after loading the preferences and when an options dialog closes.
    pub fn apply_runtime_settings(&mut self) {
        // The Shelf's file in the folder chosen for it (#1987).
        let shelf_dir = Some(self.settings.shelf_folder.trim())
            .filter(|f| !f.is_empty())
            .map(PathBuf::from);
        if self.shelf.dir != shelf_dir {
            self.shelf.use_folder(shelf_dir);
        }
        crate::ui::writing_tools::install_custom_hyphens(self);
        tracedraw_core::set_default_tab_step(self.settings.default_tab_mm);
        crate::spell::configure(self.settings.spelling.config());
        let sp = &self.settings.spelling;
        let had = sp.hyphenation_patterns.clone();
        if !crate::spell::use_hyphenation(&had, sp.dictionary_folder.as_deref()) {
            self.status = crate::i18n::trf("status.hyphenation_missing", &[("name", &had)]);
        }
        self.raster.borrow_mut().invalidate();
        let levels = self.settings.undo_levels.max(1);
        let bytes = undo_memory();
        self.engine.set_max_history(levels);
        self.engine.set_max_history_bytes(bytes);
        for slot in &mut self.docs {
            slot.engine.set_max_history(levels);
            slot.engine.set_max_history_bytes(bytes);
        }
    }

    /// Shares one Undo memory budget ([`undo_memory`]) between all the
    /// open drawings (#5006): before, each had the whole of it, so a few
    /// large drawings open at once could each hold a third of the
    /// machine. Past the budget, the drawings in the background lose
    /// their oldest steps first (each keeps its newest), and the drawing
    /// in front has the room they leave; its own newest step always
    /// stays. Run once a frame: it only adds up the steps' sizes.
    pub fn share_undo_budget(&mut self) {
        self.share_undo_budget_of(undo_memory());
    }

    /// [`Self::share_undo_budget`] with `budget` bytes for all.
    pub(crate) fn share_undo_budget_of(&mut self, budget: usize) {
        let active = self.docs.get(self.active_doc).map(|d| d.drawing);
        let mut back: Vec<(usize, usize)> = self
            .docs
            .iter()
            .enumerate()
            .filter(|(_, d)| d.holds && Some(d.drawing) != active)
            .map(|(i, d)| (i, d.engine.history_bytes()))
            .collect();
        let front = self.engine.history_bytes();
        let mut excess = (front + back.iter().map(|b| b.1).sum::<usize>()).saturating_sub(budget);
        // The largest background histories give up their room first.
        back.sort_by_key(|b| std::cmp::Reverse(b.1));
        for (i, bytes) in &mut back {
            if excess == 0 {
                break;
            }
            let engine = &mut self.docs[*i].engine;
            engine.set_max_history_bytes(bytes.saturating_sub(excess));
            let now = engine.history_bytes();
            excess = excess.saturating_sub(*bytes - now.min(*bytes));
            *bytes = now;
        }
        let room = budget.saturating_sub(back.iter().map(|b| b.1).sum::<usize>());
        if self.engine.max_history_bytes() != room {
            self.engine.set_max_history_bytes(room);
        }
    }

    /// Where auto-backups go unless Options > Save names a folder: a
    /// `TraceDraw` folder in the temporary folder, or in a portable copy's
    /// own folder (#3908) (none in a browser,
    /// which keeps them in the page's storage, see `auto_backup_dir`).
    pub fn auto_backup_dir_default() -> Option<PathBuf> {
        if crate::files::WEB {
            return None;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            Some(crate::settings::work_dir("TraceDraw"))
        }
        #[cfg(target_arch = "wasm32")]
        {
            None
        }
    }

    /// Double-click on a ruler: Document Setup at the Rulers page.
    pub fn open_ruler_options(&mut self) {
        self.options_page = crate::ui::dialogs::OptionsPage::Rulers;
        self.dialog = crate::ui::dialogs::Dialog::Options;
    }

    /// Open the grid settings (Options, Document, Grid).
    pub fn open_grid_options(&mut self) {
        self.options_page = crate::ui::dialogs::OptionsPage::Grid;
        self.dialog = crate::ui::dialogs::Dialog::Options;
    }

    /// Open the guideline settings (Options, Document, Guidelines).
    pub fn open_guidelines_options(&mut self) {
        self.options_page = crate::ui::dialogs::OptionsPage::Guidelines;
        self.dialog = crate::ui::dialogs::Dialog::Options;
    }

    /// The ruler origin, page coordinates in mm.
    pub fn ruler_origin(&self) -> Point {
        let r = self.doc().metadata.rulers.clone();
        Point::new(r.origin_x, r.origin_y)
    }

    /// A page position as the rulers count it (mm from the ruler origin).
    pub fn to_ruler(&self, p: Point) -> Point {
        let o = self.ruler_origin();
        Point::new(p.x - o.x, p.y - o.y)
    }

    /// A position counted from the ruler origin, back to page coordinates.
    pub fn from_ruler(&self, p: Point) -> Point {
        let o = self.ruler_origin();
        Point::new(p.x + o.x, p.y + o.y)
    }

    /// Move the ruler origin (undoable, saved with the drawing).
    pub fn set_ruler_origin(&mut self, origin: Point) {
        let mut metadata = self.doc().metadata.clone();
        if metadata.rulers.origin_x == origin.x && metadata.rulers.origin_y == origin.y {
            return;
        }
        metadata.rulers.origin_x = origin.x;
        metadata.rulers.origin_y = origin.y;
        if let Err(e) = self
            .engine
            .run_with_label(&Command::SetMetadata { metadata }, "Ruler Origin")
        {
            self.status = format!("Ruler Origin: {e}");
        }
    }

    /// True while the ruler origin is being dragged out of the corner.
    pub fn drag_is_origin(&self) -> bool {
        matches!(self.drag, Drag::RulerOrigin { .. })
    }

    /// The colour around the page (Options > Customization): the theme's
    /// until one is picked (white included, #530).
    /// The colour round the page in the full-screen preview (F9): the
    /// one picked in Options, or, while none is, the drawing window's
    /// colour round the page, so a dark theme's grey stays (#4027).
    pub fn preview_background_color(&self) -> egui::Color32 {
        if !self.settings.preview_background_custom && self.settings.preview_background == [255, 255, 255] {
            return self.desktop_color();
        }
        let [r, g, b] = self.settings.preview_background;
        egui::Color32::from_rgb(r, g, b)
    }

    pub fn desktop_color(&self) -> egui::Color32 {
        // The default white desktop follows the theme.
        if !self.settings.desktop_custom && self.settings.desktop_rgb == [255, 255, 255] {
            return crate::theme::Tokens::desktop();
        }
        let [r, g, b] = self.settings.desktop_rgb;
        egui::Color32::from_rgb(r, g, b)
    }

    /// A fallback title (a file without a usable name).
    pub fn untitled_name() -> String {
        crate::i18n::trf("doc.untitled_n", &[("n", "1")])
    }

    /// The name the next new drawing will get (without using it up).
    pub fn peek_untitled_name(&self) -> String {
        crate::i18n::trf(
            "doc.untitled_n",
            &[("n", &(self.untitled_counter + 1).to_string())],
        )
    }

    /// Apply persisted settings (language, workspace, snapping, units).
    pub fn load_settings(&mut self) {
        self.apply_settings(crate::settings::Settings::load());
        // Fonts installed for TraceDraw in the Font Manager, read off the
        // interface's thread: the window opens meanwhile (d#3200).
        if let Some(job) =
            crate::ui::font_manager::install_saved_in_background(&self.settings.font_manager)
        {
            self.font_installs.push(job);
        }
    }

    /// Take the fonts installed off the interface's thread once they are
    /// in: the font lists name them, and the open drawing's missing fonts
    /// and the font for new text are checked again. Whether some are
    /// still being installed.
    pub fn poll_font_installs(&mut self) -> bool {
        if self.font_installs.is_empty() {
            return false;
        }
        let before = self.font_installs.len();
        self.font_installs
            .retain(|rx| matches!(rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)));
        if self.font_installs.len() == before {
            return true;
        }
        self.font_families = tracedraw_text::fonts().available_families();
        if self.font_installs.is_empty() {
            self.fonts_focus.1 = false;
            if !crate::files::WEB {
                self.keep_default_font_installed();
            }
            self.check_missing_fonts();
        }
        !self.font_installs.is_empty()
    }

    /// Options > Text > Fonts, "Find fonts installed while open" (#5550):
    /// when the window gets the focus back (the user comes back from
    /// installing a font), the system's font folders are read again off
    /// the interface's thread, and the font lists then name the fonts
    /// installed meanwhile and drop the ones removed. Whether a reading
    /// was started.
    pub fn watch_installed_fonts(&mut self, focused: bool) -> bool {
        let came_back = focused && !self.fonts_focus.0;
        self.fonts_focus.0 = focused;
        if !came_back
            || !self.settings.watch_fonts
            || self.fonts_focus.1
            || crate::files::WEB
            || !tracedraw_text::fonts_loaded()
        {
            return false;
        }
        self.refresh_system_fonts()
    }

    /// Read the system's font folders again on a worker thread (#5550);
    /// [`App::poll_font_installs`] takes the result. False when no thread
    /// could be made.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn refresh_system_fonts(&mut self) -> bool {
        let (tx, rx) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("tracedraw-font-refresh".into())
            .spawn(move || {
                let (added, _) = tracedraw_text::fonts().refresh_system_fonts();
                let _ = tx.send(added);
            })
            .is_ok();
        if spawned {
            self.fonts_focus.1 = true;
            self.font_installs.push(rx);
        }
        spawned
    }

    #[cfg(target_arch = "wasm32")]
    pub fn refresh_system_fonts(&mut self) -> bool {
        false
    }

    /// A font for new text that is no longer installed gives way to Arial,
    /// or the first font there is: text typed in it was drawn with a
    /// stand-in while the bars named the missing font (#504).
    pub fn keep_default_font_installed(&mut self) {
        // The fonts of the Font Manager are still coming in.
        if !self.font_installs.is_empty() {
            return;
        }
        let installed = |f: &str| self.font_families.iter().any(|g| g.eq_ignore_ascii_case(f));
        if self.font_families.is_empty() || installed(&self.text_default_font) {
            return;
        }
        let Some(font) = ["Arial", "Liberation Sans", "DejaVu Sans", "Selawik"]
            .iter()
            .find(|f| installed(f))
            .map(|f| f.to_string())
            .or_else(|| self.font_families.first().cloned())
        else {
            return;
        };
        log::info!(
            "the font for new text, {}, is not installed: {font} instead",
            self.text_default_font
        );
        if self.text_font == self.text_default_font {
            self.text_font = font.clone();
        }
        self.text_default_font = font;
    }

    /// Apply a set of preferences to the running editor.
    pub fn apply_settings(&mut self, mut s: crate::settings::Settings) {
        s.bars.migrate();
        s.migrate_ai();
        self.ai.key = crate::ai::remembered_key(&s.ai);
        self.ai_vectorize.key = if s.ai_vectorize.remember_key {
            s.ai_vectorize.key.clone()
        } else {
            String::new()
        };
        crate::i18n::set_language(crate::i18n::startup_language_here(&s.language));
        crate::i18n::set_terms(&s.interface_terms);
        self.workspace = Workspace::from_id(&s.workspace);
        self.set_workspace(self.workspace);
        self.custom_workspace = s.custom_workspace.clone();
        self.custom_workspace_on = s.custom_workspace_on && self.custom_workspace.is_some();
        // The bars as they were left, over the workspace's own.
        if let Some(shown) = s.shown_bars {
            self.set_shown_bars(shown);
        }
        // The dockers as they were left: a docker closed stays closed.
        if let Some(setup) = &s.dockers {
            self.set_docker_setup(setup);
        }
        self.snap.grid = s.snap.grid;
        self.snap.guides = s.snap.guides;
        self.snap.objects = s.snap.objects;
        self.snap.page = s.snap.page;
        self.snap.pixels = s.snap.pixels;
        self.snap.baseline_grid = s.snap.baseline_grid;
        self.snap.alignment_guides = s.snap.alignment_guides;
        self.snap.dynamic_guides = s.snap.dynamic_guides;
        self.snap.off = s.snap.off;
        self.apply_tool_prefs(&s.tools);
        self.apply_view_prefs(&s.view);
        self.apply_panel_prefs(&s.panels);
        self.nudge_mm = s.nudge_mm;
        self.apply_toolbox_picks(&s.toolbox);
        self.duplicate_offset = Vec2::new(s.duplicate_offset_mm[0], s.duplicate_offset_mm[1]);
        self.units = Units::from_id(&s.units);
        self.sprayer_preset_pictures.clear();
        self.settings = s;
        self.apply_color_settings();
        // The palettes made in TraceDraw and those of the palette folder,
        // then the bars as they were left.
        self.restore_library_palettes();
        self.restore_user_palettes();
        self.rebuild_palette();
    }

    /// Install the colour engine from the settings: ICC profiles loaded from
    /// disk when paths are set, the built-in sRGB and generic CMYK model
    /// otherwise. Errors fall back to the built-in model with a status line.
    pub fn apply_color_settings(&mut self) {
        use tracedraw_core::color::{engine, IccEngine};
        use tracedraw_core::icc::{Intent, Profile};
        let c = &self.settings.color;
        let load = |path: &str| -> Option<Profile> {
            if path.is_empty() {
                return None;
            }
            match crate::files::read(std::path::Path::new(path)).map_err(|e| e.to_string()) {
                Ok(bytes) => Profile::parse(&bytes).map_err(|e| e.to_string()).ok(),
                Err(_) => None,
            }
        };
        let rgb = load(&c.rgb_profile_path);
        // A drawing that carries its CMYK profile (a `.cdr` file's) shows
        // its CMYK colours through it; others through the settings' one.
        let carried = self.doc().cmyk_profile.clone();
        // The open policy "assign the default profile" ignores the
        // drawing's own one.
        let cmyk = carried_cmyk_profile(self.doc())
            .filter(|_| c.open_cmyk == 0)
            .or_else(|| load(&c.cmyk_profile_path));
        let intent = Intent::from_name(&c.intent).unwrap_or_default();
        let bpc = c.black_point_compensation;
        // CMYK pictures of a `.cdr` file that carries no profile are read
        // through the settings' one too, as its CMYK colours show (#5450).
        let fallback = (!c.builtin_engine && !c.cmyk_profile_path.is_empty())
            .then(|| crate::files::read(std::path::Path::new(&c.cmyk_profile_path)).ok())
            .flatten();
        tracedraw_cdr::set_fallback_cmyk_profile(fallback);
        tracedraw_cdr::set_cmyk_picture_intent(intent, bpc);
        self.color_profile_key = carried.map(|p| std::sync::Arc::as_ptr(&p.data) as usize);
        tracedraw_core::color::engine::set_map_gray_to_black(c.map_gray_to_black);
        self.gray_gain_key = self.gray_dot_gain();
        tracedraw_core::color::engine::set_gray_dot_gain(self.gray_gain_key);
        // The built-in formulas, when chosen as the colour engine.
        if c.builtin_engine || (rgb.is_none() && cmyk.is_none()) {
            engine::clear();
            self.raster.borrow_mut().invalidate();
            return;
        }
        engine::install(IccEngine::new(rgb, cmyk, intent, bpc));
        self.raster.borrow_mut().invalidate();
    }

    /// Show the active drawing through the CMYK profile it carries, or the
    /// settings' one when it carries none: called every frame, it installs
    /// the colour engine again only when the drawing's profile changed
    /// (another tab, a drawing opened or reverted).
    pub fn sync_document_colors(&mut self) {
        let key = self
            .doc()
            .cmyk_profile
            .as_ref()
            .map(|p| std::sync::Arc::as_ptr(&p.data) as usize);
        if key != self.color_profile_key || self.gray_dot_gain() != self.gray_gain_key {
            self.apply_color_settings();
        }
    }

    /// The midtone dot gain grey colours show with, in percent: that of
    /// the drawing's grayscale profile (the default one when the drawing
    /// names none) while Colour Management applies it, else 0 (#4561).
    pub fn gray_dot_gain(&self) -> f32 {
        let c = &self.settings.color;
        if !c.apply_gray_profile {
            return 0.0;
        }
        let md = &self.doc().metadata.gray_profile;
        let name = if md.trim().is_empty() { &c.gray_profile } else { md };
        tracedraw_core::color::dot_gain_of_profile(name).unwrap_or(0.0)
    }

    /// The CMYK profile Colour Management loaded from a file, as a
    /// drawing would carry it (`None` for the built-in model).
    pub fn settings_cmyk_profile(&self) -> Option<tracedraw_core::DocumentProfile> {
        let c = &self.settings.color;
        if c.cmyk_profile_path.is_empty() {
            return None;
        }
        let data = crate::files::read(std::path::Path::new(&c.cmyk_profile_path)).ok()?;
        tracedraw_core::icc::Profile::parse(&data).ok()?;
        Some(tracedraw_core::DocumentProfile::new(
            c.cmyk_profile.clone(),
            data,
        ))
    }

    /// Pick an `.icc`/`.icm` file for the default grayscale profile.
    pub fn load_gray_profile(&mut self) {
        crate::files::Dialog::new()
            .add_filter("ICC", &["icc", "icm"])
            .pick_file(self, move |app, path| {
                let path = crate::files::keep(&path);
                match crate::files::read(&path)
                    .ok()
                    .and_then(|b| tracedraw_core::icc::Profile::parse(&b).ok())
                {
                    Some(p) => {
                        let name = p
                            .description()
                            .map(str::to_string)
                            .unwrap_or_else(|| path.display().to_string());
                        app.settings.color.gray_profile = name.clone();
                        app.settings.color.gray_profile_path = path.display().to_string();
                        app.status = crate::i18n::trf("status.icc_loaded", &[("name", &name)]);
                    }
                    None => {
                        app.status = crate::i18n::trf("status.icc_failed", &[("e", "ICC")]);
                    }
                }
            });
    }

    /// Pick an `.icc`/`.icm` file for the RGB or CMYK slot.
    pub fn load_icc_profile(&mut self, cmyk: bool) {
        crate::files::Dialog::new()
            .add_filter("ICC", &["icc", "icm"])
            .pick_file(self, move |app, path| {
                let path = crate::files::keep(&path);
                app.use_icc_profile(cmyk, path);
            });
    }

    fn use_icc_profile(&mut self, cmyk: bool, path: PathBuf) {
        let bytes = match crate::files::read(&path) {
            Ok(b) => b,
            Err(e) => {
                self.status = crate::i18n::trf("status.icc_failed", &[("e", &e.to_string())]);
                return;
            }
        };
        match tracedraw_core::icc::Profile::parse(&bytes) {
            Ok(p) => {
                let name = p
                    .description()
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| path.display().to_string());
                let c = &mut self.settings.color;
                if cmyk {
                    c.cmyk_profile = name.clone();
                    c.cmyk_profile_path = path.display().to_string();
                } else {
                    c.rgb_profile = name.clone();
                    c.rgb_profile_path = path.display().to_string();
                }
                self.apply_color_settings();
                self.status = crate::i18n::trf("status.icc_loaded", &[("name", &name)]);
            }
            Err(e) => {
                self.status = crate::i18n::trf("status.icc_failed", &[("e", &e.to_string())]);
            }
        }
    }

    /// Every preference back to how TraceDraw comes (history kept: see
    /// `Settings::reset_keeping_history`), applied and saved: shortcuts,
    /// bars, toolbox, palette options, interface size and the rest.
    /// Drawings are not touched.
    pub fn reset_settings(&mut self) {
        let fresh = self.settings.reset_keeping_history();
        self.toolbox_last = crate::tools::GROUPS.iter().map(|g| g.tools[0]).collect();
        self.apply_settings(fresh);
        self.show_page_border = true;
        self.show_page_shadow = true;
        self.shortcut_editor = Default::default();
        self.recent_thumbs.clear();
        self.apply_runtime_settings();
        self.save_settings();
        self.status = crate::i18n::tr("status.settings_reset");
    }

    pub fn save_settings(&mut self) {
        self.sync_settings();
        self.settings.save();
        let hint = self.settings_saved.as_ref().map_or(0, Vec::len);
        self.settings_saved = settings_json(&self.settings, hint);
        self.settings_pending = false;
    }

    /// Copy the editor's state (workspace, snapping, toolbox, units...)
    /// into the preferences, without writing them.
    pub fn sync_settings(&mut self) {
        self.store_user_palettes();
        self.settings.workspace = self.workspace.id().into();
        self.settings.custom_workspace = self.custom_workspace.clone();
        self.settings.custom_workspace_on = self.custom_workspace_on;
        self.settings.snap.grid = self.snap.grid;
        self.settings.snap.guides = self.snap.guides;
        self.settings.snap.objects = self.snap.objects;
        self.settings.snap.page = self.snap.page;
        self.settings.snap.pixels = self.snap.pixels;
        self.settings.snap.baseline_grid = self.snap.baseline_grid;
        self.settings.snap.alignment_guides = self.snap.alignment_guides;
        self.settings.snap.dynamic_guides = self.snap.dynamic_guides;
        self.settings.snap.off = self.snap.off;
        self.settings.tools = self.tool_prefs();
        self.settings.view = self.view_prefs();
        self.settings.panels = self.panel_prefs();
        self.settings.nudge_mm = self.nudge_mm;
        self.settings.toolbox = self
            .toolbox_last
            .iter()
            .map(|t| t.id().to_string())
            .collect();
        self.settings.duplicate_offset_mm = [self.duplicate_offset.x, self.duplicate_offset.y];
        self.settings.units = self.units.id().into();
        // `settings.language` is what the user picked (empty for nothing
        // yet, `system` for System language), not the language shown: a
        // language that came from the installer or the system stays
        // free to follow them (docs/behavior/language.md).
        self.settings.shown_bars = Some(self.shown_bars());
        self.settings.dockers = Some(self.main_docker_setup());
    }

    /// The tool settings now (see [`crate::settings::ToolPrefs`]).
    pub fn tool_prefs(&self) -> crate::settings::ToolPrefs {
        crate::settings::ToolPrefs {
            common_shape: self.common_shape.key().to_string(),
            my_shape: self.my_shape,
            eyedropper_groups: self.eyedropper_groups,
            eyedropper_sample: self.eyedropper_sample,
            free_transform_mode: self.free_transform_mode,
            node_lasso: self.node_lasso,
            node_lasso_keeps: self.node_lasso_keeps,
            blend_rotation: self.blend_rotation,
            blend_accel_objects: self.blend_accel_objects,
            blend_accel_colors: self.blend_accel_colors,
            polygon_points: self.polygon_points,
            star_sharpness: self.star_sharpness,
            star_complex: self.star_complex,
            builder_keep: self.builder.keep_originals,
            builder_guides: self.builder.use_guides,
            builder_grid: self.builder.use_grid,
            builder_page: self.builder.use_page,
            builder_leftovers: self.builder.remove_leftovers,
            builder_segments: self.builder.segment_mode,
            complex_points: self.complex_points,
            complex_sharpness: self.complex_sharpness,
            rect_corners: self.rect_corners,
            corners_together: self.corners_together,
            ellipse_arc: self.ellipse_arc,
            spiral_revolutions: self.spiral_revolutions,
            spiral_logarithmic: self.spiral_logarithmic,
            table_rows: self.table_rows,
            table_cols: self.table_cols,
            graph_rows: self.graph_rows,
            graph_cols: self.graph_cols,
            graph_radial: self.graph_radial,
            graph_rings: self.graph_rings,
            graph_spokes: self.graph_spokes,
            blend_steps: self.blend_steps,
            contour: self.contour,
            eraser_width: self.eraser_width,
            eraser_square: self.eraser_square,
            eraser_hardness: self.eraser_hardness,
            eraser_strength: self.eraser_strength,
            text_font: self.text_default_font.clone(),
            text_size_pt: self.text_default_size,
            text_hyphenation: self.text_hyphenation,
            envelope_mode: self.envelope_mode.id().into(),
            envelope_mapping: self.envelope_mapping.id().into(),
            envelope_keep_lines: self.envelope_keep_lines,
            mesh_rows: self.mesh_rows,
            mesh_cols: self.mesh_cols,
            smart_fill_mode: self.area_fill_mode,
            smart_fill_color: self.area_fill_color,
            smart_outline_mode: self.area_outline_mode,
            smart_outline_width: self.area_outline_width,
            smart_outline_color: self.area_outline_color,
            smart_outline_edges: self.area_fill_outline_edges,
            smart_fill_live: self.area_fill_live,
            brush_radius: self.brush_radius,
            roughen_amount: self.roughen_amount,
            brush: self.brush,
            dimension_style: self.dimension_style.clone(),
            callout_style: self.callout_style.clone(),
            distort: self.distort,
            extrude: self.extrude,
            connector_radius: self.connector_radius,
            recognize: self.recognize,
            sketch: self.sketch,
            knife: self.knife,
            segment_freehand: self.segment_freehand,
            segment_close: self.segment_close,
            media: crate::settings::MediaPrefs {
                mode: self.media_mode,
                preset: self.media_preset,
                width: self.media_width,
                angle: self.media_angle,
                spacing: self.media_spacing,
                pressure: self.media_pressure,
                smoothing: self.media_smoothing,
            },
            balloon: crate::settings::BalloonPrefs {
                style: self.balloon_style,
                width: self.balloon_width,
                bend: self.balloon_bend,
            },
            action_lines: self.action_lines,
            shape_gen: self.shape_gen.clone(),
            painterly: self.painterly,
        }
    }

    /// Take the tool settings of `t`, each brought into its range (a
    /// preferences file edited by hand cannot ask for a 0-sided polygon).
    pub fn apply_tool_prefs(&mut self, t: &crate::settings::ToolPrefs) {
        let finite = |v: f64, lo: f64, hi: f64, or: f64| {
            if v.is_finite() {
                v.clamp(lo, hi)
            } else {
                or
            }
        };
        // A shape key this version does not know keeps the current one.
        if let Some(s) = crate::tools2::CommonShape::ALL
            .iter()
            .find(|s| s.key() == t.common_shape)
        {
            self.common_shape = *s;
        }
        self.my_shape = t.my_shape;
        self.eyedropper_groups = t.eyedropper_groups;
        self.eyedropper_sample = match t.eyedropper_sample {
            2 | 5 => t.eyedropper_sample,
            _ => 1,
        };
        self.free_transform_mode = t.free_transform_mode;
        self.node_lasso = t.node_lasso;
        self.node_lasso_keeps = t.node_lasso_keeps;
        self.blend_rotation = finite(t.blend_rotation, -3600.0, 3600.0, 0.0);
        self.blend_accel_objects = finite(t.blend_accel_objects, -1.0, 1.0, 0.0);
        self.blend_accel_colors = finite(t.blend_accel_colors, -1.0, 1.0, 0.0);
        self.polygon_points = t.polygon_points.clamp(3, 500);
        // Negative: inverted stars (#1331).
        self.star_sharpness = finite(t.star_sharpness, -1.0, 1.0, 0.5);
        // A 0 saved by an older version drew polygons with the Star tool.
        if !tracedraw_core::geometry::is_star_sharpness(self.star_sharpness) {
            self.star_sharpness = 0.5;
        }
        self.star_complex = t.star_complex;
        // The Shape Builder's options stay as they were left (#4684).
        self.builder.keep_originals = t.builder_keep;
        self.builder.use_guides = t.builder_guides;
        self.builder.use_grid = t.builder_grid;
        self.builder.use_page = t.builder_page;
        self.builder.remove_leftovers = t.builder_leftovers;
        self.builder.segment_mode = t.builder_segments;
        use tracedraw_core::geometry::{complex_star_max_sharpness, COMPLEX_STAR_MIN_POINTS};
        self.complex_points = t.complex_points.clamp(COMPLEX_STAR_MIN_POINTS, 500);
        self.complex_sharpness = t
            .complex_sharpness
            .clamp(1, complex_star_max_sharpness(self.complex_points));
        self.rect_corners = t.rect_corners;
        self.corners_together = t.corners_together;
        // A ring keeps its whole turn.
        self.ellipse_arc = t
            .ellipse_arc
            .filter(|a| !is_whole_turn(a) || (a.pie && a.inner > 0.0));
        self.spiral_revolutions = t.spiral_revolutions.clamp(1, 100);
        self.spiral_logarithmic = t.spiral_logarithmic;
        self.table_rows = t.table_rows.clamp(1, 1000);
        self.table_cols = t.table_cols.clamp(1, 1000);
        self.graph_rows = t.graph_rows.clamp(1, 1000);
        self.graph_cols = t.graph_cols.clamp(1, 1000);
        self.graph_radial = t.graph_radial;
        self.graph_rings = t.graph_rings.clamp(1, 1000);
        self.graph_spokes = t.graph_spokes.clamp(0, 1000);
        self.blend_steps = t.blend_steps.clamp(1, 999);
        self.contour = t.contour.clamped();
        self.eraser_width = finite(t.eraser_width, 0.025, 2540.0, 6.35);
        self.eraser_square = t.eraser_square;
        self.eraser_hardness = finite(t.eraser_hardness, 0.0, 1.0, 0.5);
        self.eraser_strength = finite(t.eraser_strength, 0.0, 1.0, 1.0);
        if !t.text_font.trim().is_empty() {
            self.text_font = t.text_font.clone();
        }
        self.text_size_pt = finite(t.text_size_pt, 0.5, 3000.0, 24.0);
        self.text_default_font = self.text_font.clone();
        self.text_default_size = self.text_size_pt;
        self.text_hyphenation = t.text_hyphenation;
        self.envelope_mode = tracedraw_core::envelope::Mode::from_id(&t.envelope_mode);
        self.envelope_mapping = tracedraw_core::envelope::Mapping::from_id(&t.envelope_mapping);
        self.envelope_keep_lines = t.envelope_keep_lines;
        self.mesh_rows = t.mesh_rows.clamp(1, 50);
        self.mesh_cols = t.mesh_cols.clamp(1, 50);
        self.area_fill_mode = t.smart_fill_mode.min(2);
        self.area_fill_color = t.smart_fill_color;
        self.area_outline_mode = t.smart_outline_mode.min(2);
        self.area_outline_width = finite(t.smart_outline_width, 0.0, 1000.0, 0.2);
        self.area_outline_color = t.smart_outline_color;
        self.area_fill_outline_edges = t.smart_outline_edges;
        self.area_fill_live = t.smart_fill_live;
        self.brush_radius = finite(t.brush_radius, 0.5, 500.0, 10.0);
        self.roughen_amount = finite(t.roughen_amount, 0.05, 50.0, 2.0);
        self.brush = t.brush.clamped();
        self.dimension_style = crate::dimensions::DimensionStyle {
            precision: t.dimension_style.precision.min(6),
            text_size: finite(t.dimension_style.text_size, 1.0, 500.0, 10.0),
            ..t.dimension_style.clone()
        };
        self.connector_radius = finite(t.connector_radius, 0.0, 1000.0, 3.0);
        self.callout_style = t.callout_style.clamped();
        self.distort = t.distort.clamped();
        self.extrude = t.extrude.clamped();
        self.recognize = crate::recognize::RecognizeSettings {
            recognition: t.recognize.recognition.min(5),
            smoothing: t.recognize.smoothing.min(5),
            scribble_erases: t.recognize.scribble_erases,
        };
        self.knife = crate::knife::KnifeSettings {
            gap: finite(t.knife.gap, 0.0, 1000.0, 0.0),
            ..t.knife
        };
        self.segment_freehand = t.segment_freehand;
        self.segment_close = t.segment_close;
        // The ranges of their bars.
        let m = &t.media;
        self.media_mode = m.mode;
        self.media_preset = m.preset.min(64);
        self.media_width = finite(m.width, 0.2, 50.0, 3.0);
        self.media_angle = finite(m.angle, 0.0, 180.0, 45.0);
        self.media_spacing = finite(m.spacing, 1.0, 50.0, 8.0);
        self.media_pressure = finite(m.pressure, 0.0, 1.0, 0.5);
        self.media_smoothing = finite(m.smoothing, 0.0, 100.0, 25.0);
        self.balloon_style = t.balloon.style;
        self.balloon_width = finite(t.balloon.width, 5.0, 100.0, 30.0);
        self.balloon_bend = finite(t.balloon.bend, -100.0, 100.0, 0.0);
        let a = t.action_lines;
        self.action_lines = crate::action_lines::ActionLines {
            count: a.count.clamp(2, 500),
            length_var: finite(a.length_var, 0.0, 100.0, 70.0),
            inner: finite(a.inner, 0.0, 90.0, 30.0),
            width: finite(a.width, 0.0, 1000.0, 0.0),
            width_var: finite(a.width_var, 0.0, 100.0, 50.0),
            spacing_var: finite(a.spacing_var, 0.0, 100.0, 0.0),
            angle: finite(a.angle, -360.0, 360.0, 0.0),
            ..a
        };
        self.shape_gen = t.shape_gen.sanitized();
        self.painterly = crate::painterly_tool::PainterlySettings {
            size: finite(t.painterly.size, 0.1, 200.0, 5.0),
            ..t.painterly
        };
        self.sketch = crate::recognize::SketchSettings {
            join_distance: finite(t.sketch.join_distance, 0.0, 1000.0, 5.0),
            smoothing: t.sketch.smoothing.min(5),
            ..t.sketch
        };
    }

    /// What the drawing window shows now (see
    /// [`crate::settings::ViewPrefs`]).
    pub fn view_prefs(&self) -> crate::settings::ViewPrefs {
        crate::settings::ViewPrefs {
            grid: self.show_grid,
            guides: self.show_guides,
            page_border: self.show_page_border,
            page_shadow: self.show_page_shadow,
            bleed: self.show_bleed,
            printable_area: self.show_printable_area,
            mask_outside_page: self.mask_outside_page,
            pixel_grid: self.show_pixel_grid,
            baseline_grid: self.show_baseline_grid,
            non_printing: self.show_non_printing,
            proof_colors: self.proof_colors,
            simulate_overprints: self.simulate_overprints,
            rasterize_complex_effects: self.rasterize_complex_effects,
            mode: self.view_mode.id().into(),
            grid_frequency: self.grid_frequency,
            multipage: self.multipage,
        }
    }

    pub fn apply_view_prefs(&mut self, v: &crate::settings::ViewPrefs) {
        self.show_grid = v.grid;
        self.show_guides = v.guides;
        self.show_page_border = v.page_border;
        self.show_page_shadow = v.page_shadow;
        self.show_bleed = v.bleed;
        self.show_printable_area = v.printable_area;
        self.mask_outside_page = v.mask_outside_page;
        self.show_pixel_grid = v.pixel_grid;
        self.show_baseline_grid = v.baseline_grid;
        self.show_non_printing = v.non_printing;
        self.proof_colors = v.proof_colors;
        self.simulate_overprints = v.simulate_overprints;
        self.rasterize_complex_effects = v.rasterize_complex_effects;
        self.view_mode = ViewMode::from_id(&v.mode);
        self.grid_frequency = v.grid_frequency;
        self.multipage = v.multipage;
        if v.multipage {
            self.page_sorter = false;
        }
    }

    /// Dockers' own choices now (see [`crate::settings::PanelPrefs`]).
    pub fn panel_prefs(&self) -> crate::settings::PanelPrefs {
        crate::settings::PanelPrefs {
            color_model: if crate::ui::color_docker::hex_view(self) {
                crate::ui::color_picker::HEX
            } else {
                crate::ui::color_docker::MODELS
                    .get(self.color_model)
                    .copied()
                    .unwrap_or("CMYK")
            }
            .into(),
            color_views: self.color_docker.shown,
            color_lock: self.color_docker.lock,
            color_live: self.color_docker.live,
            color_wheel: self.color_docker.wheel,
            color_harmonies: self.color_docker.harmonies,
            color_harmony: self.color_docker.harmony_rule,
            align_to: self.align_to.id().into(),
            align_use_outline: self.align_use_outline,
            distribute_to: self.distribute_to.id().into(),
            distribute_gap: self.distribute_gap,
            rows_columns_gap: self.rows_columns_gap,
            shaping_op: self.shaping_op.id().into(),
            shaping_leave: self.shaping_leave,
        }
    }

    pub fn apply_panel_prefs(&mut self, p: &crate::settings::PanelPrefs) {
        // HEX is RGB shown by its code (#2606).
        let hex = p.color_model == crate::ui::color_picker::HEX;
        let model = if hex { "RGB" } else { p.color_model.as_str() };
        if let Some(i) = crate::ui::color_docker::MODELS
            .iter()
            .position(|m| *m == model)
        {
            self.color_docker.hex = hex;
            if i != self.color_model {
                self.color_model = i;
                self.mixer_color = self.mixer_color.convert_to(model);
            }
        }
        self.color_docker.shown = p.color_views;
        self.color_docker.lock = p.color_lock;
        self.color_docker.live = p.color_live;
        self.color_docker.wheel = p.color_wheel;
        self.color_docker.harmonies = p.color_harmonies;
        self.color_docker.harmony_rule = p.color_harmony;
        self.align_to = crate::ops2::AlignTo::from_id(&p.align_to);
        self.align_use_outline = p.align_use_outline;
        self.distribute_to = crate::ops::DistributeTo::from_id(&p.distribute_to);
        if p.distribute_gap.is_finite() {
            self.distribute_gap = p.distribute_gap;
        }
        if p.rows_columns_gap.iter().all(|g| g.is_finite()) {
            self.rows_columns_gap = p.rows_columns_gap;
        }
        self.shaping_op = crate::ops::Shaping::from_id(&p.shaping_op);
        self.shaping_leave = p.shaping_leave;
    }

    /// Save the preferences when they changed: looked at every frame, so a
    /// change in Options, the menus, the bars or the dockers lasts even
    /// when TraceDraw does not close normally (and in the browser, where
    /// closing the tab saves nothing); written at most once a second (a
    /// window being resized changes them every frame), with a frame asked
    /// for when a write has to wait. Not while Options is open: its Cancel
    /// puts them back. Looked at on the frames whose input could change
    /// them (a key, a click, text, a dropped file) and at most once a
    /// second otherwise, not on every pointer move or animation frame,
    /// which cost a full serialization each on slow computers (#616); a
    /// frame that does not look asks for one when the second is up.
    pub fn autosave_settings(&mut self, ctx: Option<&egui::Context>) {
        if self.options_snapshot.is_some() {
            return;
        }
        let now = web_time::Instant::now();
        let input = ctx.is_none_or(|c| c.input(input_may_change_settings));
        let second = std::time::Duration::from_secs(1);
        let since = self.settings_looked.map(|t| now.duration_since(t));
        if input || since.is_none_or(|d| d >= second) {
            self.settings_looked = Some(now);
            if self.settings_changed() {
                self.settings_pending = true;
            }
        } else if let (Some(ctx), Some(d)) = (ctx, since) {
            // A change this frame made (a maximized window, a worker's
            // result) is looked at when the second is up, even if no
            // frame comes by itself: one frame after a burst, none idle.
            ctx.request_repaint_after(second.saturating_sub(d));
        }
        if !self.settings_pending {
            return;
        }
        let gap = std::time::Duration::from_secs(1);
        let wait = self
            .settings_written
            .map(|t| gap.saturating_sub(now.duration_since(t)))
            .unwrap_or_default();
        if wait.is_zero() {
            self.settings.save();
            self.settings_written = Some(now);
            self.settings_pending = false;
        } else if let Some(ctx) = ctx {
            ctx.request_repaint_after(wait);
        }
    }

    /// Copy the editor's state into the preferences; true when they differ
    /// from the ones last saved or looked at, which are then remembered.
    pub fn settings_changed(&mut self) -> bool {
        self.sync_settings();
        let hint = self.settings_saved.as_ref().map_or(0, Vec::len);
        let Some(now) = settings_json(&self.settings, hint + 64) else {
            return false;
        };
        if self.settings_saved.as_ref() == Some(&now) {
            return false;
        }
        self.settings_saved = Some(now);
        true
    }

    /// The dockers as they are now: the default column, the other column
    /// and the floating ones (see [`crate::settings::DockerSetup`]).
    pub fn docker_setup(&self) -> crate::settings::DockerSetup {
        let keys = |tabs: &[DockerTab]| tabs.iter().map(|t| t.key().to_string()).collect();
        // A second column that holds nothing writes nothing.
        let front_key = |c: &DockerColumn| {
            if c.tabs.is_empty() {
                String::new()
            } else {
                c.front.key().to_string()
            }
        };
        crate::settings::DockerSetup {
            open: keys(&self.open_dockers),
            front: self.docker_tab.key().to_string(),
            left: keys(&self.left_dockers),
            left_front: self.left_tab.key().to_string(),
            left_shown: self.show_left_dockers,
            inner: keys(&self.inner_dockers.tabs),
            inner_front: front_key(&self.inner_dockers),
            inner_shown: self.inner_dockers.shown,
            left_inner: keys(&self.left_inner_dockers.tabs),
            left_inner_front: front_key(&self.left_inner_dockers),
            left_inner_shown: self.left_inner_dockers.shown,
            stacks: DockerPlace::COLUMNS
                .iter()
                .zip(&self.docker_stacks)
                .filter_map(|(place, st)| {
                    Some(crate::settings::StackSetup {
                        column: column_key(*place).to_string(),
                        tab: st.below?.key().to_string(),
                        split: st.split,
                        group: if st.group.len() > 1 {
                            keys(&st.group)
                        } else {
                            Vec::new()
                        },
                    })
                })
                .collect(),
            locked: keys(&self.locked_dockers),
            floating: self
                .floating_dockers
                .iter()
                .map(|f| crate::settings::FloatingSetup {
                    tab: f.tab.key().to_string(),
                    pos: [f.pos.x, f.pos.y],
                    size: [f.size.x, f.size.y],
                    own_window: f.own_window,
                    desktop: f.desktop.map(|p| [p.x, p.y]),
                })
                .collect(),
        }
    }

    /// The drawing's dockers: as they are now, or as they were left when
    /// the image editing mode put its own in their place.
    pub fn main_docker_setup(&self) -> crate::settings::DockerSetup {
        self.pixel_edit
            .as_ref()
            .and_then(|pe| pe.main_dockers.as_ref())
            .map(|m| m.0.clone())
            .unwrap_or_else(|| self.docker_setup())
    }

    /// Put the dockers back as `setup` says; names of no docker are
    /// skipped, and a docker named in two places keeps the first.
    pub fn set_docker_setup(&mut self, setup: &crate::settings::DockerSetup) {
        // AI Drawing is a mode of AI Generate now.
        let by_key = |k: &str| {
            let k = if k == "docker.ai_drawing" {
                "docker.ai_generate"
            } else {
                k
            };
            DockerTab::ALL
                .iter()
                .chain(DockerTab::PIXEL.iter())
                .copied()
                .find(|t| t.key() == k)
        };
        let mut seen: Vec<DockerTab> = Vec::new();
        let mut take = |keys: &[String]| -> Vec<DockerTab> {
            let mut out = Vec::new();
            for t in keys.iter().filter_map(|k| by_key(k)) {
                if !seen.contains(&t) {
                    seen.push(t);
                    out.push(t);
                }
            }
            out
        };
        self.open_dockers = take(&setup.open);
        self.left_dockers = take(&setup.left);
        let mut column = |keys: &[String], front: &str, shown: bool| {
            let tabs = take(keys);
            let front = by_key(front)
                .filter(|t| tabs.contains(t))
                .or(tabs.first().copied())
                .unwrap_or(DockerTab::Hints);
            DockerColumn {
                shown: shown && !tabs.is_empty(),
                tabs,
                front,
            }
        };
        self.inner_dockers = column(&setup.inner, &setup.inner_front, setup.inner_shown);
        self.left_inner_dockers = column(
            &setup.left_inner,
            &setup.left_inner_front,
            setup.left_inner_shown,
        );
        self.floating_dockers = setup
            .floating
            .iter()
            .filter_map(|f| {
                let tab = by_key(&f.tab)?;
                if seen.contains(&tab) {
                    return None;
                }
                seen.push(tab);
                let finite = f.pos.iter().chain(&f.size).all(|v| v.is_finite());
                let size = if finite && f.size[0] >= 120.0 && f.size[1] >= 120.0 {
                    egui::vec2(f.size[0], f.size[1])
                } else {
                    FloatingDocker::DEFAULT_SIZE
                };
                Some(FloatingDocker {
                    tab,
                    pos: if finite {
                        Pos2::new(f.pos[0].max(0.0), f.pos[1].max(0.0))
                    } else {
                        Pos2::new(200.0, 100.0)
                    },
                    size,
                    place: true,
                    own_window: f.own_window,
                    desktop: f
                        .desktop
                        .filter(|p| p.iter().all(|v| v.is_finite()))
                        .map(|p| Pos2::new(p[0], p[1])),
                })
            })
            .collect();
        if let Some(t) = by_key(&setup.front) {
            self.docker_tab = t;
        }
        if self.open_dockers.is_empty() {
            self.show_dockers = false;
        } else if !self.open_dockers.contains(&self.docker_tab) {
            self.docker_tab = self.open_dockers[0];
        }
        if let Some(t) = by_key(&setup.left_front) {
            self.left_tab = t;
        }
        if self.left_dockers.is_empty() {
            self.show_left_dockers = false;
        } else {
            if !self.left_dockers.contains(&self.left_tab) {
                self.left_tab = self.left_dockers[0];
            }
            self.show_left_dockers = setup.left_shown;
        }
        self.docker_stacks = Default::default();
        for st in &setup.stacks {
            let place = DockerPlace::COLUMNS
                .into_iter()
                .find(|p| column_key(*p) == st.column);
            if let (Some(place), Some(tab)) = (place, by_key(&st.tab)) {
                if let Some(i) = place.column_index() {
                    let mut group: Vec<DockerTab> =
                        st.group.iter().filter_map(|k| by_key(k)).collect();
                    group.dedup();
                    if !group.contains(&tab) {
                        group.push(tab);
                    }
                    self.docker_stacks[i] = DockerStack {
                        below: Some(tab),
                        split: DockerStack::clamp_split(st.split),
                        group,
                    };
                }
            }
        }
        self.locked_dockers = setup.locked.iter().filter_map(|k| by_key(k)).collect();
        self.locked_dockers.dedup();
        self.settle_columns();
        self.docker_last = (self.docker_tab, self.show_dockers);
    }

    /// Whether `tab` is locked in front of its column (#3953).
    pub fn docker_locked(&self, tab: DockerTab) -> bool {
        self.locked_dockers.contains(&tab)
    }

    /// Lock or unlock `tab` (#3953). A locked docker stays where it is
    /// when another docker opens: that one goes under it.
    pub fn set_docker_locked(&mut self, tab: DockerTab, locked: bool) {
        self.locked_dockers.retain(|t| *t != tab);
        if locked {
            self.locked_dockers.push(tab);
        }
    }

    /// Open `tab` in the column at `place` without moving a locked docker
    /// (#3953): with a locked docker in front, `tab` goes under it; when
    /// the docker under it is locked too, `tab` goes to the side's second
    /// column (floating when that is full of locked dockers as well).
    /// False when the front docker there is not locked, so `tab` opens
    /// the usual way.
    pub fn open_beside_locked(&mut self, tab: DockerTab, place: DockerPlace) -> bool {
        let Some(i) = place.column_index() else {
            return false;
        };
        let (tabs, front, shown) = self.docker_column(place);
        if tabs.is_empty() || front == tab || !self.docker_locked(front) {
            return false;
        }
        let below = self.docker_stacks[i].below;
        if below == Some(tab) {
            self.set_docker_column(place, true, None);
            return true;
        }
        if below.is_none_or(|b| !self.docker_locked(b)) {
            if self.docker_place(tab) != Some(place) {
                self.take_docker(tab);
                // Taking it may have moved the column (a side's second
                // column becomes the edge one when that empties).
                let Some(dest) = self.docker_place(front) else {
                    return false;
                };
                if let Some(tabs) = self.column_tabs_mut(dest) {
                    let at = tabs
                        .iter()
                        .position(|t| *t == front)
                        .map_or(tabs.len(), |i| i + 1);
                    tabs.insert(at, tab);
                }
                return self.stack_under_front(tab, dest);
            }
            if !shown {
                self.set_docker_column(place, true, None);
            }
            return self.stack_under_front(tab, place);
        }
        // Both dockers of the column are locked: the side's second column.
        let inner = match place {
            DockerPlace::Right => Some(DockerPlace::RightInner),
            DockerPlace::Left => Some(DockerPlace::LeftInner),
            _ => None,
        };
        match inner {
            Some(inner) if self.open_beside_locked(tab, inner) => {}
            Some(inner) if self.docker_place(tab) == Some(inner) => {
                self.set_docker_column(inner, true, Some(tab));
            }
            Some(inner) => self.move_docker(tab, inner, None),
            None => self.move_docker(tab, DockerPlace::Floating, None),
        }
        true
    }

    /// Show `tab`, one of the column's tabs, under the column's front
    /// docker, the column open.
    fn stack_under_front(&mut self, tab: DockerTab, place: DockerPlace) -> bool {
        let Some(i) = place.column_index() else {
            return false;
        };
        self.docker_stacks[i].show_in_lower(tab);
        self.set_docker_column(place, true, None);
        true
    }

    /// The docker shown under the one in front of the column at `place`
    /// (#2312).
    pub fn docker_below(&self, place: DockerPlace) -> Option<DockerTab> {
        place
            .column_index()
            .and_then(|i| self.docker_stacks[i].below)
    }

    /// The tabs of the lower group of the column at `place`, in order
    /// (#4372): empty while the column shows one docker.
    pub fn docker_lower_group(&self, place: DockerPlace) -> &[DockerTab] {
        place
            .column_index()
            .map_or(&[][..], |i| &self.docker_stacks[i].group[..])
    }

    /// `tab` belongs to the lower group of the column at `place` (#4372).
    pub fn docker_in_lower(&self, place: DockerPlace, tab: DockerTab) -> bool {
        self.docker_lower_group(place).contains(&tab)
    }

    /// Show `tab`, one of the lower group of the column at `place`, in
    /// the lower part, the column open (#4372).
    pub fn show_lower_docker(&mut self, place: DockerPlace, tab: DockerTab) {
        if let Some(i) = place.column_index() {
            if self.docker_stacks[i].group.contains(&tab) {
                self.docker_stacks[i].below = Some(tab);
            }
        }
        self.set_docker_column(place, true, None);
    }

    /// Put `tab` in the lower group of the column at `place` at `at`
    /// among its tabs, shown there (#4372): a tab dropped between two
    /// tabs of the lower group in the column's strip.
    pub fn stack_docker_at(&mut self, tab: DockerTab, place: DockerPlace, at: usize) {
        self.stack_docker(tab, place);
        let Some(place) = self.docker_place(tab) else {
            return;
        };
        if let Some(i) = place.column_index() {
            let g = &mut self.docker_stacks[i].group;
            if let Some(from) = g.iter().position(|t| *t == tab) {
                g.remove(from);
                g.insert(at.min(g.len()), tab);
            }
        }
    }

    /// Put `tab` in the upper group of the column at `place`, before the
    /// upper tab `before` (at the end of the upper group when none)
    /// (#4372): a tab dropped among the upper tabs of the strip.
    pub fn insert_docker_upper(
        &mut self,
        tab: DockerTab,
        place: DockerPlace,
        before: Option<DockerTab>,
    ) {
        if let Some(i) = place.column_index() {
            self.docker_stacks[i].leave_lower(tab);
        }
        let (tabs, _, _) = self.docker_column(place);
        let lower = self.docker_lower_group(place).to_vec();
        let rest: Vec<DockerTab> = tabs.iter().copied().filter(|t| *t != tab).collect();
        let at = match before {
            Some(b) => rest.iter().position(|t| *t == b),
            None => rest.iter().rposition(|t| !lower.contains(t)).map(|i| i + 1),
        }
        .unwrap_or(rest.len());
        self.insert_docker(tab, place, at);
        self.settle_stacks();
    }

    /// Show `tab` in the lower part of the column at `place`, under the
    /// docker in front there (#2312). From another place it joins the
    /// column's tabs after the front one; a column closed or empty takes
    /// it in front instead, as a move would.
    pub fn stack_docker(&mut self, tab: DockerTab, place: DockerPlace) {
        if place == DockerPlace::Floating {
            self.move_docker(tab, place, None);
            return;
        }
        let (tabs, front, shown) = self.docker_column(place);
        if tabs.is_empty() || !shown || (front == tab && tabs.len() < 2) {
            if self.docker_place(tab) != Some(place) {
                self.move_docker(tab, place, None);
            }
            return;
        }
        let mut place = place;
        let mut front = front;
        if front == tab {
            // The front docker goes below: the tab next to it comes up,
            // one of the upper group where there is one (#4372).
            let lower = self.docker_lower_group(place);
            let next = tabs
                .iter()
                .copied()
                .find(|t| *t != tab && !lower.contains(t))
                .or_else(|| tabs.iter().copied().find(|t| *t != tab));
            if let Some(n) = next {
                front = n;
            }
        } else if self.docker_place(tab) != Some(place) {
            self.take_docker(tab);
            let Some(dest) = self.docker_place(front) else {
                return;
            };
            place = dest;
            if let Some(tabs) = self.column_tabs_mut(place) {
                let at = tabs
                    .iter()
                    .position(|t| *t == front)
                    .map_or(tabs.len(), |i| i + 1);
                tabs.insert(at, tab);
            }
        }
        if let Some(i) = place.column_index() {
            self.docker_stacks[i].show_in_lower(tab);
        }
        self.set_docker_column(place, true, Some(front));
        if let Some(i) = place.column_index() {
            self.docker_stacks[i].show_in_lower(tab);
        }
    }

    /// Take the lower docker of the column at `place` out of the lower
    /// part: it stays among the column's tabs (#2312), the next tab of
    /// the lower group shown there instead (#4372).
    pub fn unstack_docker(&mut self, place: DockerPlace) {
        if let Some(i) = place.column_index() {
            if let Some(b) = self.docker_stacks[i].below {
                self.docker_stacks[i].leave_lower(b);
            }
        }
    }

    /// Take `tab` out of the lower group of the column at `place`
    /// (#4372); it stays among the column's tabs.
    pub fn unstack_tab(&mut self, place: DockerPlace, tab: DockerTab) {
        if let Some(i) = place.column_index() {
            self.docker_stacks[i].leave_lower(tab);
        }
    }

    /// Each column's lower docker is one of its tabs other than the one
    /// in front; otherwise the column shows one docker again.
    fn settle_stacks(&mut self) {
        for place in DockerPlace::COLUMNS {
            let Some(i) = place.column_index() else {
                continue;
            };
            let (tabs, front, _) = self.docker_column(place);
            let tabs = tabs.to_vec();
            let st = &mut self.docker_stacks[i];
            // The lower group keeps the column's tabs other than the one
            // in front (#4372); a docker brought to the front leaves it.
            if let Some(b) = st.below {
                if !st.group.contains(&b) {
                    st.group.push(b);
                }
            }
            st.group.retain(|t| *t != front && tabs.contains(t));
            let mut seen = Vec::with_capacity(st.group.len());
            st.group.retain(|t| {
                let new = !seen.contains(t);
                seen.push(*t);
                new
            });
            if st.below.is_none_or(|b| !st.group.contains(&b)) {
                st.below = st.group.first().copied();
            }

        }
    }

    /// A side's second column never stands alone: when the column at the
    /// window's edge has no docker left, the second column's dockers
    /// become its own (in front and open as they were).
    fn settle_columns(&mut self) {
        if self.open_dockers.is_empty() && !self.inner_dockers.tabs.is_empty() {
            let c = std::mem::take(&mut self.inner_dockers);
            self.docker_stacks[0] = std::mem::take(&mut self.docker_stacks[2]);
            self.open_dockers = c.tabs;
            self.docker_tab = c.front;
            self.show_dockers = c.shown;
            self.docker_last = (self.docker_tab, self.show_dockers);
        }
        if self.left_dockers.is_empty() && !self.left_inner_dockers.tabs.is_empty() {
            let c = std::mem::take(&mut self.left_inner_dockers);
            self.docker_stacks[1] = std::mem::take(&mut self.docker_stacks[3]);
            self.left_dockers = c.tabs;
            self.left_tab = c.front;
            self.show_left_dockers = c.shown;
        }
        self.settle_stacks();
    }

    /// The second column at `place` (one of the inner places).
    fn inner_column_mut(&mut self, place: DockerPlace) -> Option<&mut DockerColumn> {
        match place {
            DockerPlace::RightInner => Some(&mut self.inner_dockers),
            DockerPlace::LeftInner => Some(&mut self.left_inner_dockers),
            _ => None,
        }
    }

    /// Where `tab` lies, if it is open anywhere.
    pub fn docker_place(&self, tab: DockerTab) -> Option<DockerPlace> {
        if self.open_dockers.contains(&tab) {
            Some(DockerPlace::Right)
        } else if self.left_dockers.contains(&tab) {
            Some(DockerPlace::Left)
        } else if self.inner_dockers.tabs.contains(&tab) {
            Some(DockerPlace::RightInner)
        } else if self.left_inner_dockers.tabs.contains(&tab) {
            Some(DockerPlace::LeftInner)
        } else if self.floating_dockers.iter().any(|f| f.tab == tab) {
            Some(DockerPlace::Floating)
        } else {
            None
        }
    }

    /// Give the panel `tab` a window of the system of its own, to put it
    /// on another monitor (#2884), or bring it back to float inside the
    /// main window (`on` false). A panel in a column floats first.
    pub fn set_docker_own_window(&mut self, tab: DockerTab, on: bool) {
        if on && self.docker_place(tab) != Some(DockerPlace::Floating) {
            self.move_docker(tab, DockerPlace::Floating, None);
        }
        if let Some(f) = self.floating_dockers.iter_mut().find(|f| f.tab == tab) {
            f.own_window = on;
            f.place = true;
        }
    }

    /// Whether the panel `tab` is in a window of its own.
    pub fn docker_in_own_window(&self, tab: DockerTab) -> bool {
        self.floating_dockers
            .iter()
            .any(|f| f.tab == tab && f.own_window)
    }

    /// `tab` is open somewhere (in a column, in front or behind, or
    /// floating).
    pub fn docker_open(&self, tab: DockerTab) -> bool {
        self.docker_place(tab).is_some()
    }

    /// `tab` is on screen: in front of an open column, or floating.
    pub fn docker_shown(&self, tab: DockerTab) -> bool {
        if let Some(place) = self.docker_place(tab) {
            if self.docker_in_lower(place, tab) && self.docker_below(place) != Some(tab) {
                return false;
            }
        }
        if let Some(place) = self.docker_place(tab) {
            if self.docker_below(place) == Some(tab) {
                return self.docker_column(place).2;
            }
        }
        match self.docker_place(tab) {
            Some(DockerPlace::Right) => self.show_dockers && self.docker_tab == tab,
            Some(DockerPlace::Left) => self.show_left_dockers && self.left_tab == tab,
            Some(DockerPlace::RightInner) => {
                self.inner_dockers.shown && self.inner_dockers.front == tab
            }
            Some(DockerPlace::LeftInner) => {
                self.left_inner_dockers.shown && self.left_inner_dockers.front == tab
            }
            Some(DockerPlace::Floating) => true,
            None => false,
        }
    }

    /// The tabs of a column, the one in front and whether it is open.
    pub fn docker_column(&self, place: DockerPlace) -> (&[DockerTab], DockerTab, bool) {
        match place {
            DockerPlace::Left => (&self.left_dockers, self.left_tab, self.show_left_dockers),
            DockerPlace::RightInner => {
                let c = &self.inner_dockers;
                (&c.tabs, c.front, c.shown)
            }
            DockerPlace::LeftInner => {
                let c = &self.left_inner_dockers;
                (&c.tabs, c.front, c.shown)
            }
            _ => (&self.open_dockers, self.docker_tab, self.show_dockers),
        }
    }

    /// Open or close a column, and put `front` in front of it when given.
    pub fn set_docker_column(&mut self, place: DockerPlace, shown: bool, front: Option<DockerTab>) {
        match place {
            DockerPlace::Left => {
                self.show_left_dockers = shown;
                if let Some(t) = front {
                    self.left_tab = t;
                }
            }
            DockerPlace::RightInner | DockerPlace::LeftInner => {
                if let Some(c) = self.inner_column_mut(place) {
                    c.shown = shown;
                    if let Some(t) = front {
                        c.front = t;
                    }
                }
            }
            _ => {
                self.show_dockers = shown;
                if let Some(t) = front {
                    self.docker_tab = t;
                }
                self.docker_last = (self.docker_tab, self.show_dockers);
            }
        }
        self.settle_stacks();
    }

    /// Bring `tab` to the front where it lies; a docker open nowhere
    /// joins the default column.
    pub fn open_docker(&mut self, tab: DockerTab) {
        // Shown under the front docker: its column opens, both stay; one
        // of the lower group comes into sight there (#4372).
        if let Some(place) = self.docker_place(tab) {
            if self.docker_in_lower(place, tab) {
                self.show_lower_docker(place, tab);
                return;
            }
        }
        // A locked docker in front of the column it opens in stays (#3953).
        let place = match self.docker_place(tab) {
            Some(DockerPlace::Floating) => None,
            Some(p) => Some(p),
            None if self.closed_own_windows.iter().any(|f| f.tab == tab) => None,
            None => Some(DockerPlace::Right),
        };
        if place.is_some_and(|p| self.open_beside_locked(tab, p)) {
            return;
        }
        match self.docker_place(tab) {
            Some(DockerPlace::Left) => {
                self.left_tab = tab;
                self.show_left_dockers = true;
            }
            Some(p @ (DockerPlace::RightInner | DockerPlace::LeftInner)) => {
                self.set_docker_column(p, true, Some(tab));
            }
            // Already floating: its window comes to the front (#4352).
            Some(DockerPlace::Floating) => self.raise_docker = Some(tab),
            None if self.closed_own_windows.iter().any(|f| f.tab == tab) => {
                // Its window was closed: it opens there again.
                if let Some(i) = self.closed_own_windows.iter().position(|f| f.tab == tab) {
                    let mut f = self.closed_own_windows.remove(i);
                    f.place = true;
                    self.floating_dockers.push(f);
                }
            }
            Some(DockerPlace::Right) | None => {
                if !self.open_dockers.contains(&tab) {
                    self.open_dockers.push(tab);
                }
                self.docker_tab = tab;
                self.show_dockers = true;
                self.docker_last = (tab, true);
            }
        }
    }

    /// Put `tab` at `place`: at the front of that column (opening it), or
    /// floating with its top left corner at `at` (where it last floated,
    /// or a stock place, when `None`). It leaves where it was.
    pub fn move_docker(&mut self, tab: DockerTab, place: DockerPlace, at: Option<Pos2>) {
        let was = self
            .floating_dockers
            .iter()
            .find(|f| f.tab == tab)
            .map(|f| (f.pos, f.size));
        let own = self
            .floating_dockers
            .iter()
            .find(|f| f.tab == tab)
            .map(|f| (f.own_window, f.desktop))
            .unwrap_or_default();
        if let Some(p) = self.docker_place(tab).filter(|p| *p != DockerPlace::Floating) {
            self.docked_before.retain(|(t, _)| *t != tab);
            self.docked_before.push((tab, p));
        }
        self.closed_own_windows.retain(|f| f.tab != tab);
        self.take_docker(tab);
        match place {
            DockerPlace::Right => {
                self.open_dockers.push(tab);
                self.docker_tab = tab;
                self.show_dockers = true;
                self.docker_last = (tab, true);
            }
            DockerPlace::Left => {
                self.left_dockers.push(tab);
                self.left_tab = tab;
                self.show_left_dockers = true;
            }
            DockerPlace::RightInner | DockerPlace::LeftInner => {
                if let Some(c) = self.inner_column_mut(place) {
                    c.tabs.push(tab);
                    c.front = tab;
                    c.shown = true;
                }
            }
            DockerPlace::Floating => {
                let (pos, size) =
                    was.unwrap_or((Pos2::new(200.0, 100.0), FloatingDocker::DEFAULT_SIZE));
                let pos = at.filter(|p| p.is_finite()).unwrap_or(pos);
                self.floating_dockers.push(FloatingDocker {
                    tab,
                    pos: Pos2::new(pos.x.max(0.0), pos.y.max(0.0)),
                    size,
                    place: true,
                    own_window: own.0,
                    desktop: own.1,
                });
            }
        }
        self.settle_columns();
    }

    /// Put `tab` in the column at `place` at `index` among the column's
    /// other tabs (#1051). Moved within its own column it keeps the
    /// column's front tab and whether it is open; from elsewhere it comes
    /// to the front of the column, as with [`App::move_docker`]. A docker
    /// that was alone in a side's edge column and goes to the side's
    /// second column joins that column's tabs, which then become the edge
    /// column's (`settle_columns`).
    pub fn insert_docker(&mut self, tab: DockerTab, place: DockerPlace, index: usize) {
        if place == DockerPlace::Floating {
            self.move_docker(tab, place, None);
            return;
        }
        if self.docker_place(tab) == Some(place) {
            if let Some(tabs) = self.column_tabs_mut(place) {
                tabs.retain(|t| *t != tab);
                tabs.insert(index.min(tabs.len()), tab);
            }
            return;
        }
        // The tabs it goes among; leaving its own column may move them
        // to the side's edge column.
        let among: Vec<DockerTab> = self.docker_column(place).0.to_vec();
        self.take_docker(tab);
        let Some(dest) = among.first().and_then(|t| self.docker_place(*t)) else {
            self.move_docker(tab, place, None);
            return;
        };
        if let Some(tabs) = self.column_tabs_mut(dest) {
            tabs.insert(index.min(tabs.len()), tab);
        }
        self.set_docker_column(dest, true, Some(tab));
    }

    /// The tabs of the column at `place`, in order (none for floating).
    fn column_tabs_mut(&mut self, place: DockerPlace) -> Option<&mut Vec<DockerTab>> {
        match place {
            DockerPlace::Right => Some(&mut self.open_dockers),
            DockerPlace::Left => Some(&mut self.left_dockers),
            DockerPlace::RightInner | DockerPlace::LeftInner => {
                self.inner_column_mut(place).map(|c| &mut c.tabs)
            }
            DockerPlace::Floating => None,
        }
    }

    /// Take `tab` out of wherever it is, the column it leaves showing the
    /// tab next to it (or closing when none is left).
    fn take_docker(&mut self, tab: DockerTab) {
        let at = self.open_dockers.iter().position(|t| *t == tab);
        self.open_dockers.retain(|t| *t != tab);
        if let Some(i) = at {
            if self.docker_tab == tab {
                match self
                    .open_dockers
                    .get(i.min(self.open_dockers.len().saturating_sub(1)))
                {
                    Some(t) => self.docker_tab = *t,
                    None => self.show_dockers = false,
                }
            }
            if self.open_dockers.is_empty() {
                self.show_dockers = false;
            }
            self.docker_last = (self.docker_tab, self.show_dockers);
        }
        let at = self.left_dockers.iter().position(|t| *t == tab);
        self.left_dockers.retain(|t| *t != tab);
        if let Some(i) = at {
            if self.left_tab == tab {
                match self
                    .left_dockers
                    .get(i.min(self.left_dockers.len().saturating_sub(1)))
                {
                    Some(t) => self.left_tab = *t,
                    None => self.show_left_dockers = false,
                }
            }
            if self.left_dockers.is_empty() {
                self.show_left_dockers = false;
            }
        }
        self.inner_dockers.take(tab);
        self.left_inner_dockers.take(tab);
        self.floating_dockers.retain(|f| f.tab != tab);
        self.settle_columns();
    }

    /// Every open panel, wherever it lies: right and left columns, the
    /// inner columns and the floating ones.
    pub fn open_docker_list(&self) -> Vec<DockerTab> {
        let mut tabs: Vec<DockerTab> = Vec::new();
        for t in self
            .open_dockers
            .iter()
            .chain(self.left_dockers.iter())
            .chain(self.inner_dockers.tabs.iter())
            .chain(self.left_inner_dockers.tabs.iter())
            .copied()
            .chain(self.floating_dockers.iter().map(|f| f.tab))
        {
            if !tabs.contains(&t) {
                tabs.push(t);
            }
        }
        tabs
    }

    /// Close every open panel at once; a locked one keeps its place
    /// (#4436, #3953).
    pub fn close_all_dockers(&mut self) {
        for tab in self.open_docker_list() {
            if !self.docker_locked(tab) {
                self.close_docker(tab);
            }
        }
    }

    /// Close a docker wherever it is: its tab leaves its column and the
    /// next one comes to the front (with none left the column closes), or
    /// its window closes.
    pub fn close_docker(&mut self, tab: DockerTab) {
        // A panel in a window of its own is opened there again (#3950).
        self.closed_own_windows.retain(|f| f.tab != tab);
        if let Some(f) = self
            .floating_dockers
            .iter()
            .find(|f| f.tab == tab && f.own_window)
        {
            self.closed_own_windows.push(*f);
        }
        self.take_docker(tab);
    }

    /// Dock the panel `tab` back in the column it was last docked in (the
    /// right one when it never was), out of its window of its own or from
    /// floating (#3950).
    pub fn dock_back(&mut self, tab: DockerTab) {
        let place = self
            .docked_before
            .iter()
            .find(|(t, _)| *t == tab)
            .map(|(_, p)| *p)
            .filter(|p| !p.is_inner() || self.docker_column(*p).0.iter().any(|t| *t != tab))
            .unwrap_or(DockerPlace::Right);
        self.move_docker(tab, place, None);
    }

    /// Once a frame, before the dockers draw: a docker brought to the
    /// front the old way (`docker_tab` set and `show_dockers` on) that
    /// lies in the other column or floats is put in front there, and the
    /// default column goes back to how the last frame left it; one open
    /// nowhere joins the default column.
    pub fn reconcile_dockers(&mut self) {
        // A docker brought to the front of the default column over a
        // locked one goes under it instead (#3953).
        let (last, last_shown) = self.docker_last;
        if self.show_dockers
            && last_shown
            && self.docker_tab != last
            && self.docker_locked(last)
            && self.open_dockers.contains(&last)
        {
            let tab = self.docker_tab;
            self.docker_tab = last;
            self.open_docker(tab);
        }
        if self.show_dockers && !self.open_dockers.contains(&self.docker_tab) {
            let tab = self.docker_tab;
            match self.docker_place(tab) {
                Some(
                    p @ (DockerPlace::Left | DockerPlace::RightInner | DockerPlace::LeftInner),
                ) => {
                    self.set_docker_column(p, true, Some(tab));
                    (self.docker_tab, self.show_dockers) = self.docker_last;
                }
                Some(DockerPlace::Floating) => {
                    (self.docker_tab, self.show_dockers) = self.docker_last;
                }
                _ => self.open_dockers.push(tab),
            }
            // The column's front must be one of its tabs.
            if !self.open_dockers.contains(&self.docker_tab) {
                match self.open_dockers.first() {
                    Some(t) => self.docker_tab = *t,
                    None => self.show_dockers = false,
                }
            }
        }
        self.docker_last = (self.docker_tab, self.show_dockers);
        self.settle_stacks();
    }

    /// The tool each toolbox group shows, from tool ids (saved one per
    /// group, in group order). Each id goes to the group that holds its
    /// tool, wherever it sits in the list, so a list saved by an earlier
    /// version with the groups in another order (the Variable Outline
    /// button was at the bottom before it moved under the brush tools)
    /// still shows the right tools; ids that name no tool are skipped.
    pub fn apply_toolbox_picks(&mut self, ids: &[String]) {
        for id in ids {
            let Some(tool) = Tool::ALL.iter().copied().find(|t| t.id() == id) else {
                continue;
            };
            let Some(gi) = crate::tools::GROUPS
                .iter()
                .position(|g| g.tools.contains(&tool))
            else {
                continue;
            };
            if let Some(slot) = self.toolbox_last.get_mut(gi) {
                *slot = tool;
            }
        }
    }

    /// The bars shown now (the palette's visibility is a palette option).
    pub fn shown_bars(&self) -> crate::settings::ShownBars {
        crate::settings::ShownBars {
            standard_toolbar: self.show_standard_toolbar,
            property_bar: self.show_property_bar,
            toolbox: self.show_toolbox,
            status_bar: self.show_status_bar,
            dockers: self.show_dockers,
            rulers: self.show_rulers,
            text_toolbar: self.show_text_toolbar,
            zoom_toolbar: self.show_zoom_toolbar,
            transform_toolbar: self.show_transform_toolbar,
        }
    }

    /// Show and hide the bars as `shown` says.
    pub fn set_shown_bars(&mut self, shown: crate::settings::ShownBars) {
        self.show_standard_toolbar = shown.standard_toolbar;
        self.show_property_bar = shown.property_bar;
        self.show_toolbox = shown.toolbox;
        self.show_status_bar = shown.status_bar;
        self.show_dockers = shown.dockers;
        self.show_rulers = shown.rulers;
        self.show_text_toolbar = shown.text_toolbar;
        self.show_zoom_toolbar = shown.zoom_toolbar;
        self.show_transform_toolbar = shown.transform_toolbar;
    }

    /// Tools > Save Settings as Default: persist current tool defaults.
    pub fn save_defaults(&mut self) {
        // New drawings start with this drawing's grid, rulers and
        // guideline settings.
        if self.has_document() {
            self.settings.document_defaults =
                crate::settings::DocumentDefaults::of_page(self.doc(), Some(self.page));
        }
        self.save_settings();
        self.status = crate::i18n::tr("status.settings_saved");
    }

    pub fn set_workspace(&mut self, ws: Workspace) {
        self.workspace = ws;
        // The interface size follows at once (the Touch workspace draws it
        // larger).
        self.settings.workspace = ws.id().into();
        match ws {
            Workspace::Default => {
                self.show_standard_toolbar = true;
                self.show_property_bar = true;
                self.show_toolbox = true;
                self.show_status_bar = true;
                self.show_dockers = true;
                self.show_rulers = true;
            }
            // Compact: the panels stay, the standard toolbar and the rulers
            // go, so the drawing gets their room (#4572); Standard shows
            // them all and Minimal hides the panels as well.
            Workspace::Classic => {
                self.show_standard_toolbar = false;
                self.show_property_bar = true;
                self.show_toolbox = true;
                self.show_status_bar = true;
                self.show_dockers = true;
                self.show_rulers = false;
            }
            Workspace::Lite => {
                self.show_standard_toolbar = true;
                self.show_property_bar = true;
                self.show_toolbox = true;
                self.show_status_bar = true;
                self.show_dockers = false;
                self.show_rulers = false;
            }
            Workspace::Essential => {
                self.show_standard_toolbar = false;
                self.show_property_bar = true;
                self.show_toolbox = true;
                self.show_status_bar = true;
                self.show_dockers = false;
                self.show_rulers = false;
            }
            Workspace::Illustration => {
                self.show_standard_toolbar = true;
                self.show_property_bar = true;
                self.show_toolbox = true;
                self.show_status_bar = true;
                self.show_dockers = true;
                self.docker_tab = DockerTab::Properties;
                self.show_rulers = true;
            }
            Workspace::PageLayout => {
                self.show_standard_toolbar = true;
                self.show_property_bar = true;
                self.show_toolbox = true;
                self.show_status_bar = true;
                self.show_dockers = true;
                self.docker_tab = DockerTab::Pages;
                self.show_rulers = true;
                self.show_guides = true;
            }
            Workspace::Touch => {
                self.show_standard_toolbar = true;
                self.show_property_bar = true;
                self.show_toolbox = true;
                self.show_status_bar = false;
                self.show_dockers = false;
                self.show_rulers = false;
            }
        }
    }

    pub fn document_title(&self) -> String {
        let name = self.document_name();
        if self.engine.is_dirty() {
            format!("{name}*")
        } else {
            name
        }
    }

    /// The active drawing's name: its file's name without the extension,
    /// else the document title (an Untitled name for a new drawing).
    /// The name an export of the drawing starts with (its extension
    /// added): the drawing's file, else the file it was read from (a
    /// `.cdr`, a PDF), else its name as its tab shows it (#3254, #3208;
    /// #5519: a new drawing's own name in the interface's language, where
    /// a fixed English "Graphic1" was offered). A drawing opened from a
    /// `.cdr` has no file of its own until it is saved as `.tdraw`.
    pub fn export_stem(&self) -> String {
        let stem_of = |p: &std::path::Path| {
            crate::files::plain_path(p)
                .file_stem()
                .map(|s| s.to_string_lossy().trim().to_string())
                .filter(|s| !s.is_empty())
        };
        self.file
            .as_deref()
            .and_then(stem_of)
            .or_else(|| self.opened_from.as_deref().and_then(stem_of))
            .unwrap_or_else(|| self.document_name().trim().to_string())
    }

    pub fn document_name(&self) -> String {
        // Imported files (.cdr, .svg, a PDF) have no native path yet: they
        // go by the name of the file they were read from, not by a title
        // stored inside it, which a PDF keeps from the drawing it was made
        // from (#6614); a drawing read from no file goes by its title.
        self.file
            .as_ref()
            .or(self.opened_from.as_ref())
            .and_then(|p| {
                crate::files::plain_path(p)
                    .file_stem()
                    .map(|s| s.to_string_lossy().trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_else(|| {
                let t = self.doc().title.trim();
                if t.is_empty() || t == "Untitled" {
                    App::untitled_name()
                } else {
                    t.to_string()
                }
            })
    }

    /// File > Close: close the active drawing, asking to save unsaved
    /// changes first.
    pub fn close_document(&mut self) {
        if !self.has_document() {
            return;
        }
        // The drawing stays open in its other windows: nothing to ask.
        if self.engine.is_dirty() && !self.has_twin(self.active_doc) {
            self.dialog = crate::ui::dialogs::Dialog::ConfirmClose;
            return;
        }
        self.close_active_document();
    }

    /// Tools > AI Generate: the AI Generate docker in front.
    /// The AI Generate docker in its Draw with words mode.
    pub fn open_ai_drawing(&mut self) {
        self.ai_image.mode = crate::ai_image::Mode::Draw;
        self.ai_image.info = false;
        self.open_ai_generate();
    }

    pub fn open_ai_generate(&mut self) {
        self.open_docker(DockerTab::AiGenerate);
    }

    /// File > New From Template.
    pub fn open_template_dialog(&mut self) {
        self.dialog = crate::ui::dialogs::Dialog::NewFromTemplate(Box::default());
    }

    pub fn save_as_template(&mut self) {
        let mut dialog = crate::files::Dialog::new()
            .add_filter(crate::i18n::tr("file.template"), &["tdt"])
            .set_file_name("Template1.tdt");
        // The save starts in the folder My Templates lists, so a template
        // saved with the name and folder offered shows there; it started
        // in the last folder used, and a template saved there was never
        // listed (#4625).
        if let Some(dir) = crate::ui::template_dialog::templates_folder() {
            dialog = dialog.set_directory(dir);
        }
        dialog.save_file(self, |app, path| app.save_template_to(path));
    }

    fn save_template_to(&mut self, path: PathBuf) {
        let written = tracedraw_text::fonts()
            .with_carried_fonts(self.engine.document())
            .to_json()
            .map_err(|e| e.to_string())
            .and_then(|json| crate::files::write(&path, json).map_err(|e| e.to_string()));
        match written {
            Ok(()) => {
                self.status = crate::i18n::trf(
                    "status.saved_template",
                    &[("p", &path.display().to_string())],
                )
            }
            Err(e) => {
                self.status = crate::i18n::trf("status.save_failed", &[("e", &e.to_string())])
            }
        }
    }

    /// The action Edit > Repeat repeats: the newest one whose undo step is
    /// still in effect.
    /// What Edit > Repeat repeats, named as Edit > Undo names its steps
    /// ("Repeat Fill", #4570); `None` when nothing can be repeated.
    pub fn repeat_label(&self) -> Option<String> {
        self.repeatables
            .iter()
            .rev()
            .find(|(id, _)| self.engine.step_in_effect(*id))
            .and_then(|(id, _)| self.engine.step_label(*id))
            .map(str::to_string)
    }

    pub fn last_repeatable(&self) -> Option<&Repeatable> {
        self.repeatables
            .iter()
            .rev()
            .find(|(id, _)| self.engine.step_in_effect(*id))
            .map(|(_, r)| &r.action)
    }

    /// What Edit > Repeat replays, oldest first: the newest action whose
    /// undo step is in effect, with the actions of the steps right under
    /// it that were done to the same selection, with no other step and
    /// no change of selection in between (a move and a fill change of
    /// the same objects, #1566).
    pub fn repeat_group(&self) -> Vec<Repeatable> {
        self.repeat_group_entries()
            .into_iter()
            .map(|e| e.action.clone())
            .collect()
    }

    /// [`repeat_group`](Self::repeat_group) as the entries noted, oldest
    /// first.
    pub fn repeat_group_entries(&self) -> Vec<&RepeatEntry> {
        let find = |id: u64| self.repeatables.iter().rev().find(|(i, _)| *i == id);
        let Some((mut id, mut entry)) = self
            .repeatables
            .iter()
            .rev()
            .find(|(id, _)| self.engine.step_in_effect(*id))
            .map(|(id, e)| (*id, e))
        else {
            return Vec::new();
        };
        let mut group = vec![entry];
        // A Repeat of a group holds the actions before it already.
        while group.len() < REPEAT_GROUP_MAX
            && !entry.repeated
            && !matches!(entry.action, Repeatable::Group(_))
        {
            let Some((below, prev)) = self.engine.step_below(id).and_then(find) else {
                break;
            };
            // Moved twice, the last move is what is repeated; and what was
            // done to the copies of a Duplicate repeats without another
            // Duplicate, which takes the same step by itself.
            let kind = transform_kind(&prev.action);
            if matches!(prev.action, Repeatable::Duplicate)
                || (kind.is_some() && group.iter().any(|e| transform_kind(&e.action) == kind))
            {
                break;
            }
            // An action that left other objects selected than it was done
            // to (a copy, which selects the copy) was not done to the
            // objects of the action before it, although the selection
            // that one left is the one it began with: a Repeat of a
            // mirror copy joined the copy before it and made two copies,
            // and a move done before the first copy was replayed on
            // every Repeat, pushing the copies apart (#2173). What was
            // done to the copy afterwards still repeats with it.
            if !same_objects(&prev.after, &entry.before)
                || !same_objects(&entry.before, &entry.after)
            {
                break;
            }
            group.push(prev);
            (id, entry) = (*below, prev);
        }
        group.reverse();
        group
    }

    /// Remember `r` as the action of the undo step just recorded.
    pub(crate) fn note_repeatable(&mut self, r: Repeatable) {
        let sel = self.selection.clone();
        self.note_repeatable_from(r, sel);
    }

    /// [`note_repeatable`](Self::note_repeatable) of an action done to
    /// `before`, which left the selection as it is now.
    pub(crate) fn note_repeatable_from(&mut self, r: Repeatable, before: Vec<ShapeId>) {
        let Some(id) = self.engine.last_step_id() else {
            return;
        };
        let entry = RepeatEntry {
            action: r,
            before,
            after: self.selection.clone(),
            refs: std::mem::take(&mut self.repeat_refs),
            repeated: false,
        };
        self.repeatables.retain(|(i, _)| *i != id);
        self.repeatables.push((id, entry));
        // Only the newest few matter; the ones undone and replaced by
        // other steps never come back.
        if self.repeatables.len() > 64 {
            let engine = &self.engine;
            self.repeatables.retain(|(i, _)| engine.step_in_effect(*i));
            let extra = self.repeatables.len().saturating_sub(64);
            self.repeatables.drain(..extra);
        }
    }

    /// Copies of the selection, moved (scaled, turned) by `t`, become the
    /// selection: the end of a drag with a right click, and its Repeat.
    pub(crate) fn copy_selection_by(&mut self, t: Affine) {
        if self.selection.is_empty() {
            return;
        }
        let Some(before) = self.selection_bounds() else {
            return;
        };
        let originals = self.selection.clone();
        let pivot = self.moved_rotation_center();
        let rotating = self.rotate_mode;
        // One step: the copies and their move (#471).
        let mark = self.engine.begin_group();
        let saved = self.duplicate_offset;
        self.duplicate_offset = Vec2::ZERO;
        self.last_duplicate.clear();
        self.duplicate();
        self.duplicate_offset = saved;
        let pairs = std::mem::take(&mut self.last_duplicate);
        self.transform_selection(t);
        self.engine.end_group(mark, "Duplicate");
        // The copies are a Duplicate moved (turned, scaled) by `t`: while
        // they stay selected, Ctrl+D makes the next copy by the same step,
        // as after a Duplicate moved by hand. A copy left by a drag or a
        // turn about a centre, then Ctrl+D, put each new copy on top of
        // the last one (#3272).
        self.last_duplicate = pairs;
        // A copy turned in rotate mode stays in it, its centre of rotation
        // in sight for the next turn (#2353).
        self.rotate_mode = rotating;
        // The copies turn about the centre of rotation the originals had,
        // carried with them, so a turned copy and its Repeat go on round
        // the same point (#2353).
        if let Some(p) = pivot {
            self.set_pivot(t * p);
        }
        self.note_repeatable_from(
            Repeatable::Copy {
                transform: t,
                before,
            },
            originals,
        );
    }

    /// Edit > Repeat: the last action still in effect again, on the
    /// current selection (a copy with a right click during a drag makes
    /// another copy, moved as far again, #363), together with the actions
    /// done right before it to the same objects, as one undo step
    /// (#1566).
    pub fn repeat_last(&mut self) {
        let mut group = Vec::new();
        for action in self.repeat_group() {
            match action {
                Repeatable::Group(actions) => group.extend(actions),
                a => group.push(a),
            }
        }
        match group.len() {
            0 => {
                self.status = crate::i18n::trf(
                    "status.command_unavailable",
                    &[("name", &crate::i18n::tr("menu.edit.repeat"))],
                );
            }
            1 => {
                let last = self.engine.last_step_id();
                self.repeat_action(group[0].clone());
                // The next Repeat does the same again, not this one and
                // the action it repeated together.
                let now = self.engine.last_step_id();
                if now != last {
                    if let Some((id, entry)) = self.repeatables.last_mut() {
                        entry.repeated = Some(*id) == now;
                    }
                }
            }
            _ => {
                let before = self.selection.clone();
                let mark = self.engine.begin_group();
                for action in &group {
                    self.repeat_action(action.clone());
                }
                self.engine.end_group(mark, "Repeat");
                // The joined step repeats as the whole group again.
                if self.engine.last_step_id() != mark {
                    self.note_repeatable_from(Repeatable::Group(group), before);
                }
            }
        }
    }

    /// One repeatable action again, on the current selection (Repeat on
    /// Similar).
    pub(crate) fn replay(&mut self, action: Repeatable) {
        self.repeat_action(action);
    }

    /// One repeatable action again, on the current selection.
    fn repeat_action(&mut self, action: Repeatable) {
        let cmd = match action {
            Repeatable::Command(cmd) => *cmd,
            Repeatable::Copy { transform, before } => {
                let Some(t) = self.repeat_transform_now(transform, before) else {
                    return;
                };
                self.copy_selection_by(t);
                return;
            }
            Repeatable::Transform { transform, before } => {
                let Some(t) = self.repeat_transform_now(transform, before) else {
                    return;
                };
                let pivot = self.moved_rotation_center();
                let shapes = self.selection.clone();
                self.run(Command::TransformShapes {
                    shapes,
                    transform: t,
                });
                if let Some(p) = pivot {
                    self.set_pivot(t * p);
                }
                return;
            }
            Repeatable::Duplicate => {
                self.duplicate_again();
                return;
            }
            Repeatable::Group(actions) => {
                for a in actions {
                    self.repeat_action(a);
                }
                return;
            }
        };
        let shapes = self.selection.clone();
        let cmd = match cmd {
            Command::TransformShapes { transform, .. } => {
                Command::TransformShapes { shapes, transform }
            }
            Command::SetFill { fill, .. } => Command::SetFill { shapes, fill },
            Command::SetStroke { stroke, .. } => Command::SetStroke { shapes, stroke },
            Command::PatchStroke { stroke, fields, .. } => Command::PatchStroke {
                shapes,
                stroke,
                fields,
            },
            Command::PatchFill { fill, fields, .. } => Command::PatchFill {
                shapes,
                fill,
                fields,
            },
            Command::SetOpacity { opacity, .. } => Command::SetOpacity { shapes, opacity },
            Command::Recolor { recolor, .. } => Command::Recolor { shapes, recolor },
            other => other,
        };
        self.run(cmd);
    }

    /// The move, turn or resize `t` of a box `before` as a Repeat does
    /// it to the selection now: a turn goes about the centre of rotation
    /// the selection has (moved in rotate mode, or carried to a turned
    /// copy), so a copy turned about a point and repeated goes on round
    /// that point (#2353); anything else, and a turn of a selection whose
    /// centre was not moved, about the same place of the selection's box
    /// (#1289).
    fn repeat_transform_now(&self, t: Affine, before: Rect) -> Option<Affine> {
        let now = self.selection_bounds()?;
        if let Some(c) = self.moved_rotation_center() {
            if let Some(turn) = rotation_about(t, c) {
                return Some(turn);
            }
        }
        Some(repeated_transform(t, before, now))
    }

    /// Edit > Paste in View: what Edit > Paste pastes (the copy here or
    /// what another program copied), centred on the visible area.
    pub fn paste_in_view(&mut self) {
        let at = self.view_center();
        self.paste_any_at(Some(at));
    }

    /// Paste at Pointer in the page's right-click menu: what Edit > Paste
    /// pastes, centred where the menu was opened (`at`, page space).
    pub fn paste_at_pointer(&mut self, at: Point) {
        self.paste_any_at(Some(at));
    }

    /// Edit > Paste at Pointer: centred on the last place the pointer was
    /// over the drawing, or on the visible area before it has been there.
    pub fn paste_at_last_pointer(&mut self) {
        let at = self.paste_pointer();
        self.paste_any_at(Some(at));
    }

    /// Where Paste at Pointer centres what it pastes.
    pub fn paste_pointer(&self) -> Point {
        self.pointer_page.unwrap_or_else(|| self.view_center())
    }

    pub fn select_all_of(&mut self, pred: impl Fn(&Shape) -> bool) {
        let ids: Vec<ShapeId> = self
            .doc()
            .page(self.page)
            .map(|p| {
                p.layers
                    .iter()
                    .filter(|l| l.visible && !l.locked)
                    .flat_map(|l| &l.shapes)
                    .filter(|s| !s.locked && s.visible && !self.outside_clip_edit(s.id) && pred(s))
                    .map(|s| s.id)
                    .collect()
            })
            .unwrap_or_default();
        self.select(ids);
    }

    pub fn zoom_step(&mut self, zoom_in: bool) {
        // Options > Tools > Zoom/Pan: by a fixed percent each time (#5886).
        if let Some(f) = self.settings.key_zoom_factor() {
            let cur = self.zoom_percent();
            self.set_zoom_percent(if zoom_in { cur * f } else { cur / f });
            return;
        }
        let levels = [
            10.0, 25.0, 50.0, 75.0, 100.0, 150.0, 200.0, 300.0, 400.0, 800.0, 1600.0,
        ];
        let cur = self.zoom_percent();
        let next = if zoom_in {
            levels
                .iter()
                .cloned()
                .find(|l| *l > cur + 0.5)
                .unwrap_or(cur * 2.0)
        } else {
            levels
                .iter()
                .rev()
                .cloned()
                .find(|l| *l < cur - 0.5)
                .unwrap_or(cur / 2.0)
        };
        self.set_zoom_percent(next);
    }

    // ----- document helpers --------------------------------------------------

    pub fn doc(&self) -> &tracedraw_core::Document {
        self.engine.document()
    }

    /// Keep the drawing where it was in its window when the canvas begins
    /// at `at` on screen: the view moves with the canvas (a window tiled,
    /// cascaded or moved, a bar docked elsewhere, the rulers shown).
    pub fn anchor_view(&mut self, at: egui::Pos2) {
        if let Some(before) = self.view_anchor {
            self.view.origin += at - before;
        }
        self.view_anchor = Some(at);
    }

    pub fn page_size(&self) -> Size {
        self.doc()
            .page(self.page)
            .map(|p| p.size)
            .unwrap_or(paper::A4)
    }

    /// The point the document grid's lines pass through: the ruler
    /// origin, and while the origin is at its place on the page's bottom
    /// edge, the page's top edge for the horizontal lines, so the grid
    /// starts square at the top-left corner as in the reference program
    /// and the part row falls at the bottom (#2990).
    pub fn grid_origin(&self) -> Point {
        let r = &self.doc().metadata.rulers;
        let y = if r.origin_y == 0.0 {
            self.page_size().height
        } else {
            r.origin_y
        };
        Point::new(r.origin_x, y)
    }

    pub fn page_rect(&self) -> Rect {
        Rect::from_origin_size((0.0, 0.0), self.page_size())
    }

    /// The document grid's settings in use: the ones being dragged on
    /// the canvas, else the document's (#4395).
    pub fn grid_settings(&self) -> tracedraw_core::document::GridSettings {
        match self.grid_live {
            Some(g) if matches!(self.drag, Drag::GridAxis { .. }) => g,
            _ => self.doc().metadata.grid,
        }
    }

    /// The document grid laid out at the current zoom (#4395).
    pub fn grid_geom(&self) -> crate::grid_geom::GridGeom {
        crate::grid_geom::GridGeom::of(
            &self.grid_settings(),
            self.grid_origin(),
            f64::from(self.view.zoom),
            self.units.world_mm(),
        )
    }

    /// What the drawing drawn small behind the view covers while it
    /// moves (#2048): the page and what is drawn beside it, up to
    /// [`BACKDROP_REACH`] page sizes away. With the page alone, a
    /// drawing laid out around a small page came back piece by piece at
    /// every zoom out, the desktop bare around the page meanwhile
    /// (#2354). Shadows and glows count where they reach: one cast past
    /// the page was cut off at its edge while the view moved (#2891).
    /// Worked out once a change of the drawing, at `revision`.
    pub fn backdrop_area(&self, revision: u64) -> Rect {
        let page = self.page_rect();
        if let Some((r, p, b, area)) = self.backdrop_area.get() {
            if r == revision && p == self.page && b == page {
                return area;
            }
        }
        let reach = page.inflate(
            page.width() * BACKDROP_REACH,
            page.height() * BACKDROP_REACH,
        );
        let area = self
            .drawing_reach_bounds()
            .map(|b| {
                Rect::new(
                    b.x0.max(reach.x0),
                    b.y0.max(reach.y0),
                    b.x1.min(reach.x1),
                    b.y1.min(reach.y1),
                )
            })
            .filter(|b| {
                [b.x0, b.y0, b.x1, b.y1].iter().all(|v| v.is_finite()) && b.x1 > b.x0 && b.y1 > b.y0
            })
            .map_or(page, |b| page.union(b));
        self.backdrop_area
            .set(Some((revision, self.page, page, area)));
        area
    }

    /// The layer new objects go to: the one made active in the Objects
    /// docker while it shows on the current page, visible and unlocked;
    /// else the page's topmost visible, unlocked layer (hidden layers
    /// cannot take new objects); with none visible, the topmost unlocked
    /// one.
    /// Whether a click, a marquee or Select All may take the objects of
    /// `layer`: any layer with Edit Across Layers on, else the active
    /// layer alone (#3276).
    pub fn layer_in_reach(&self, layer: LayerId) -> bool {
        self.settings.edit_across_layers || self.active_layer() == Some(layer)
    }

    pub fn active_layer(&self) -> Option<LayerId> {
        if let Some(id) = self.picked_layer {
            if self
                .page_layers()
                .iter()
                .any(|l| l.id == id && l.visible && !l.locked)
            {
                return Some(id);
            }
        }
        let page = self.doc().page(self.page).ok()?;
        page.layers
            .iter()
            .rev()
            .find(|l| !l.locked && l.visible)
            .or_else(|| page.layers.iter().rev().find(|l| !l.locked))
            .map(|l| l.id)
    }

    /// The layers drawn on the current page, bottom to top: the master
    /// layers showing on it, then its own. Clicks, marquees, snapping and
    /// Select All take objects from these.
    pub fn page_layers(&self) -> Vec<&tracedraw_core::Layer> {
        self.doc().layers_for_page(self.page).unwrap_or_default()
    }

    /// The selected objects, each in page space (an object inside a group
    /// with its group's transform taken in).
    pub fn selected_shapes(&self) -> Vec<Shape> {
        if self.selection.len() > 8 {
            return (*self.selected_rc()).clone();
        }
        self.gather_selected()
    }

    /// [`Self::selected_shapes`] shared, without a copy: gathered once for
    /// a drawing, its revision and the selection, so the bars, the canvas
    /// and the status bar asking for it in one frame cost one pass (a few
    /// thousand selected objects made a frame take a fifth of a second,
    /// #367).
    pub fn selected_rc(&self) -> std::rc::Rc<Vec<Shape>> {
        let key = (
            self.engine.instance(),
            self.engine.revision(),
            self.page,
            self.symmetry_edit,
        );
        if let Ok(cache) = self.selected_cache.try_borrow() {
            if let Some(c) = cache.as_ref() {
                if c.key == key && c.selection == self.selection {
                    return c.shapes.clone();
                }
            }
        }
        let shapes = std::rc::Rc::new(self.gather_selected());
        if let Ok(mut cache) = self.selected_cache.try_borrow_mut() {
            *cache = Some(SelectedCache {
                key,
                selection: self.selection.clone(),
                shapes: shapes.clone(),
                bounds: Default::default(),
                derived: Default::default(),
            });
        }
        shapes
    }

    fn gather_selected(&self) -> Vec<Shape> {
        let doc = self.doc();
        if self.selection.len() <= 8 {
            return self
                .selection
                .iter()
                .filter_map(|id| doc.shape_on_page(*id))
                .collect();
        }
        // Many objects (Select All): one pass over the drawing finds them
        // all, those inside groups and clip frames with their groups'
        // transforms, instead of a search of the whole drawing for each,
        // which made a frame take a fifth of a second with a few thousand
        // objects selected (#367, #5007).
        doc.shapes_on_page(&self.selection)
            .into_iter()
            .flatten()
            .collect()
    }

    /// The selected objects with the target of Trim, Weld, Intersect,
    /// Join Curves and the like last. Objects picked one by one keep
    /// their order (the one selected last is the target); a selection
    /// made with a marquee, while unchanged, puts the bottom-most object
    /// last.
    pub fn selected_shapes_target_last(&self) -> Vec<Shape> {
        let mut shapes = self.selected_shapes();
        if self.marquee_selection.as_ref() == Some(&self.selection) {
            let doc = self.doc();
            let layers: Vec<tracedraw_core::LayerId> =
                self.page_layers().iter().map(|l| l.id).collect();
            let key = |s: &Shape| {
                let id = doc.ancestors(s.id).first().copied().unwrap_or(s.id);
                doc.locate(id)
                    .map(|(l, i)| (layers.iter().position(|x| *x == l).unwrap_or(0), i))
                    .unwrap_or((0, 0))
            };
            // Topmost first, bottom-most last.
            shapes.sort_by_key(|s| std::cmp::Reverse(key(s)));
        }
        shapes
    }

    /// Some selected object lies inside a group (chosen with Ctrl+click or
    /// in the Objects docker).
    pub fn selection_nested(&self) -> bool {
        let doc = self.doc();
        if self.selection.len() <= 8 {
            return self.selection.iter().any(|id| doc.is_nested(*id));
        }
        // One pass over the layers rather than a search per object (#367),
        // and only once for the selection: the canvas asks every frame.
        *self.from_selection("nested", |_| {
            let on_layer: std::collections::HashSet<ShapeId> = doc
                .all_layers()
                .flat_map(|l| l.shapes.iter().map(|s| s.id))
                .collect();
            self.selection
                .iter()
                .any(|id| !on_layer.contains(id) && doc.find_shape(*id).is_some())
        })
    }

    /// Turn the rotate and skew handles on or off (a moved centre of
    /// rotation stays where it was put).
    pub fn toggle_rotate_mode(&mut self) {
        self.rotate_mode = !self.rotate_mode;
    }

    /// The selection's bounds as drawn: live effects (an envelope, a
    /// contour...) included, a blend's steps not (they lie between its
    /// start and end objects, see [`Self::own_visual_bounds`]).
    pub fn selection_bounds(&self) -> Option<Rect> {
        self.selected_bounds()
            .iter()
            .copied()
            .reduce(|a, b| a.union(b))
    }

    /// The boxes ([`Self::own_visual_bounds`]) of each of
    /// [`Self::selected_rc`], in its order: kept with the gathered selection, since the bars, the canvas, the
    /// cursor and the status bar ask for them many times a frame and
    /// thousands of selected objects made each answer slow (#345).
    pub fn selected_bounds(&self) -> std::rc::Rc<Vec<Rect>> {
        let shapes = self.selected_rc();
        let cached = |c: &SelectedCache| {
            std::rc::Rc::ptr_eq(&c.shapes, &shapes)
                .then(|| c.bounds.borrow().clone())
                .flatten()
        };
        if let Ok(cache) = self.selected_cache.try_borrow() {
            if let Some(b) = cache.as_ref().and_then(cached) {
                return b;
            }
        }
        let b = std::rc::Rc::new(
            shapes
                .iter()
                .map(|s| self.own_visual_bounds(s))
                .collect::<Vec<_>>(),
        );
        if let Ok(cache) = self.selected_cache.try_borrow() {
            if let Some(c) = cache
                .as_ref()
                .filter(|c| std::rc::Rc::ptr_eq(&c.shapes, &shapes))
            {
                *c.bounds.borrow_mut() = Some(b.clone());
            }
        }
        b
    }

    /// `f` of [`Self::selected_rc`], worked out once for the gathered
    /// selection and kept with it under `name`: what the bars show of the
    /// selection is asked for every frame, and going through each of
    /// 50,000 selected objects for it made each frame take a fifth of a
    /// second. `f` may read the app only as the selection and the drawing
    /// it is kept for (a new revision or selection works it out anew).
    pub fn from_selection<T: 'static>(
        &self,
        name: &'static str,
        f: impl FnOnce(&[Shape]) -> T,
    ) -> std::rc::Rc<T> {
        let shapes = self.selected_rc();
        let kept = |c: &SelectedCache| {
            std::rc::Rc::ptr_eq(&c.shapes, &shapes)
                .then(|| c.derived.borrow().get(name).cloned())
                .flatten()
                .and_then(|v| v.downcast::<T>().ok())
        };
        if let Ok(cache) = self.selected_cache.try_borrow() {
            if let Some(v) = cache.as_ref().and_then(kept) {
                return v;
            }
        }
        let v = std::rc::Rc::new(f(&shapes));
        if let Ok(cache) = self.selected_cache.try_borrow() {
            if let Some(c) = cache
                .as_ref()
                .filter(|c| std::rc::Rc::ptr_eq(&c.shapes, &shapes))
            {
                c.derived
                    .borrow_mut()
                    .insert(name, v.clone() as std::rc::Rc<dyn std::any::Any>);
            }
        }
        v
    }

    /// The outlines of the selected objects in page space, flattened
    /// finely enough for the current zoom: what Mask Outside Page draws
    /// over the mask (#615). Kept with the gathered selection and the
    /// zoom, so a frame only maps the points to the screen; at most
    /// [`SELECTED_OUTLINE_POINTS`] points.
    pub fn selected_outlines(&self) -> std::rc::Rc<Vec<Vec<Point>>> {
        let shapes = self.selected_rc();
        let zoom = self.view.zoom.to_bits();
        if let Ok(cache) = self.outline_cache.try_borrow() {
            if let Some((s, z, lines)) = cache.as_ref() {
                if *z == zoom && std::rc::Rc::ptr_eq(s, &shapes) {
                    return lines.clone();
                }
            }
        }
        // A quarter of a screen pixel.
        let tolerance = 0.25 / f64::from(self.view.zoom.max(1e-6));
        let mut lines: Vec<Vec<Point>> = Vec::new();
        let mut count = 0usize;
        'shapes: for s in shapes.iter() {
            let mut line: Vec<Point> = Vec::new();
            let mut start = None;
            let mut done = Vec::new();
            // A symbol instance: the symbol's outline, not its
            // placeholder box (#3437).
            let path = match self.with_symbols_drawn(s) {
                Some(d) => d.page_path(),
                None => s.page_path(),
            };
            tracedraw_core::geometry::flatten(&path, tolerance, &mut |el| {
                use tracedraw_core::geometry::PathEl;
                match el {
                    PathEl::MoveTo(p) => {
                        if line.len() > 1 {
                            done.push(std::mem::take(&mut line));
                        }
                        line.clear();
                        line.push(p);
                        start = Some(p);
                    }
                    PathEl::LineTo(p) => line.push(p),
                    PathEl::ClosePath => {
                        if let Some(p) = start {
                            line.push(p);
                        }
                    }
                    _ => {}
                }
            });
            if line.len() > 1 {
                done.push(line);
            }
            for l in done {
                count += l.len();
                lines.push(l);
                if count >= SELECTED_OUTLINE_POINTS {
                    break 'shapes;
                }
            }
        }
        let lines = std::rc::Rc::new(lines);
        if let Ok(mut cache) = self.outline_cache.try_borrow_mut() {
            *cache = Some((shapes, zoom, lines.clone()));
        }
        lines
    }

    /// `s` is or holds (in groups and clip frames) a symbol instance;
    /// what [`App::with_symbols_drawn`] answers for, without building
    /// the drawn shape. Deepest eight levels, as there.
    pub(crate) fn holds_symbol_instance(s: &Shape) -> bool {
        s.holds_symbol_instance()
    }

    /// `s` with every symbol instance it is or holds (in groups and clip
    /// frames) replaced by its symbol's objects, placed as the instance
    /// places them: what the outlines drawn over a selection follow. A
    /// bare instance only knows a 10 x 10 placeholder box, which the
    /// selection outline and the Shape tool's frame showed instead of
    /// the symbol (#3437). `None` when `s` holds no instance.
    pub fn with_symbols_drawn(&self, s: &Shape) -> Option<Shape> {
        s.with_symbols_drawn(&self.doc().symbols)
    }

    /// The geometric bounds of `s`, a top-level object of the current
    /// page straight from `page_layers`, measured once per change of the
    /// drawing (#3559): hit testing and snapping ask for the box of
    /// every object of the page on every pointer move. `None` when the
    /// box is not the object's own — live effects and symbol instances
    /// draw something else (see [`Self::visual_bounds`]) — so callers
    /// fall back to asking it. Never call with a shape that is not in
    /// the drawing: an effect's preview part carries its source's id,
    /// and the cache would answer with the source's box.
    pub(crate) fn plain_bounds_cached(&self, s: &Shape) -> Option<Rect> {
        if s.has_live_effects() || Self::holds_symbol_instance(s) {
            return None;
        }
        let revision = self.engine.revision();
        let mut cache = self.visual_cache.try_borrow_mut().ok()?;
        if cache.0 != revision {
            cache.0 = revision;
            cache.1.clear();
        }
        Some(*cache.1.entry(s.id).or_insert_with(|| s.bounds()))
    }

    /// The bounds of what `s` (in page space) draws, its live effects
    /// included; measured once per change of the drawing.
    pub fn visual_bounds(&self, s: &Shape) -> Rect {
        // A symbol instance, or a group or clip frame holding one: the box
        // of what it draws, placed by the transforms above it (#1939, #3437).
        if let Some(drawn) = self.with_symbols_drawn(s) {
            return drawn.visual_bounds();
        }
        if !s.has_live_effects() {
            return s.bounds();
        }
        // The symmetry being edited: the object's own box, as picked.
        if let Some(own) = self.without_edited_symmetry(s) {
            return own.visual_bounds();
        }
        let revision = self.engine.revision();
        let Ok(mut cache) = self.visual_cache.try_borrow_mut() else {
            return s.visual_bounds();
        };
        if cache.0 != revision {
            cache.0 = revision;
            cache.1.clear();
        }
        if let Some(b) = cache.1.get(&s.id) {
            return *b;
        }
        let b = s.visual_bounds();
        cache.1.insert(s.id, b);
        b
    }

    /// The box `s` (in page space) is selected and transformed by: its
    /// visual bounds, less the steps of a blend it starts, which lie
    /// between it and the blend's end object (#1540).
    pub fn own_visual_bounds(&self, s: &Shape) -> Rect {
        if !s.starts_linked_blend() {
            return self.visual_bounds(s);
        }
        match self.without_edited_symmetry(s) {
            Some(own) => own.own_visual_bounds(),
            None => s.own_visual_bounds(),
        }
    }

    pub fn run(&mut self, cmd: Command) {
        let range_layer = match &cmd {
            Command::SetLayerScope { layer, .. } => Some(*layer),
            Command::SetLayerPageRange { layer, page_range }
                if page_range.as_ref().is_none_or(|range| !range.is_empty()) =>
            {
                Some(*layer)
            }
            _ => None,
        };
        if let Some(layer) = range_layer {
            if self
                .doc()
                .master
                .iter()
                .any(|master| master.id == layer && !master.desktop)
            {
                self.prepare_layer_range_change(layer);
            }
        }
        if crate::page_names::changes_page_order(&cmd) {
            self.prepare_shared_layer_editing();
        }
        // The box a move, turn or resize starts from, for its Repeat.
        let before = match &cmd {
            Command::TransformShapes { shapes, .. } if *shapes == self.selection => {
                self.selection_bounds()
            }
            Command::TransformShapes { shapes, .. } => shapes
                .iter()
                .filter_map(|id| self.doc().find_shape(*id))
                .map(|s| self.own_visual_bounds(s))
                .reduce(|a, b| a.union(b)),
            _ => None,
        };
        // The objects as they were, for Repeat on Similar.
        self.repeat_refs = match &cmd {
            Command::TransformShapes { shapes, .. }
            | Command::SetFill { shapes, .. }
            | Command::SetStroke { shapes, .. }
            | Command::PatchStroke { shapes, .. }
            | Command::PatchFill { shapes, .. }
            | Command::SetOpacity { shapes, .. }
            | Command::Recolor { shapes, .. } => shapes
                .iter()
                .filter_map(|id| self.doc().find_shape(*id).cloned())
                .collect(),
            _ => Vec::new(),
        };
        self.break_clone_links_for(&cmd);
        let keep = self.edited_lines_kept(std::slice::from_ref(&cmd));
        let live_groups = self.live_groups_moved_in(&cmd);
        if let Err(e) = self.engine.run(&cmd) {
            self.status = format!("{}: {e}", cmd.label());
            self.repeat_refs.clear();
            return;
        }
        if let Some(k) = keep {
            if let Err(e) = self.engine.amend(&k) {
                self.status = e.to_string();
            }
        }
        self.scale_effects_after(std::slice::from_ref(&cmd));
        if let Some(k) = self.drawn_behind(&cmd) {
            if let Err(e) = self.engine.amend(&k) {
                self.status = e.to_string();
            }
        }
        for k in self.reseat_live_fills(live_groups) {
            if let Err(e) = self.engine.amend(&k) {
                self.status = e.to_string();
            }
        }
        // A live area object moved, turned or resized away from its area
        // stays where it was put as an ordinary object (#6526).
        if let Some(k) = self.unlive_moved_areas(&cmd) {
            if let Err(e) = self.engine.amend(&k) {
                self.status = e.to_string();
            }
        }
        // Live area objects take the new shape of their areas (#5064).
        if let Some(k) = self.refit_live_areas() {
            if let Err(e) = self.engine.amend(&k) {
                self.status = e.to_string();
            }
        }
        self.remember_colors_of(std::slice::from_ref(&cmd));
        // Default page names follow the pages' order (#2374).
        if crate::page_names::changes_page_order(&cmd) {
            self.renumber_default_pages();
            self.sync_layer_ranges(None);
        }
        self.sync_effect_clones_for(&cmd);
        self.sync_object_clones();
        if let Command::SetLayerScope { layer, .. } | Command::SetLayerPageRange { layer, .. } =
            &cmd
        {
            self.sync_layer_range(*layer);
        }
        if let (Command::TransformShapes { transform, .. }, Some(before)) = (&cmd, before) {
            self.note_repeatable(Repeatable::Transform {
                transform: *transform,
                before,
            });
        } else if matches!(
            cmd,
            Command::TransformShapes { .. }
                | Command::SetFill { .. }
                | Command::SetStroke { .. }
                | Command::PatchStroke { .. }
                | Command::PatchFill { .. }
                | Command::SetOpacity { .. }
                | Command::Recolor { .. }
        ) {
            self.note_repeatable(Repeatable::Command(Box::new(cmd.clone())));
        }
        self.repeat_refs.clear();
        if let Some(rec) = &mut self.recording {
            rec.push(cmd);
        }
    }

    /// The groups with a live fill (and their lines as they are) holding
    /// an object `cmd` moves, turns or resizes, for
    /// [`Self::reseat_live_fills`] once it has run (#5165).
    fn live_groups_moved_in(&self, cmd: &Command) -> Vec<Shape> {
        let Command::TransformShapes { shapes, .. } = cmd else {
            return Vec::new();
        };
        let mut out: Vec<Shape> = Vec::new();
        for id in shapes {
            for g in self.doc().ancestors(*id) {
                if out.iter().any(|s| s.id == g) {
                    continue;
                }
                let Some(s) = self.doc().find_shape(g) else {
                    continue;
                };
                if s.effects.iter().any(|e| matches!(e, tracedraw_core::live::Effect::LivePaint { .. })) {
                    out.push(s.clone());
                }
            }
        }
        out
    }

    /// A line of a group with a live fill moved past the point the fill
    /// was clicked at: the fill dropped though its area was still closed
    /// (#5165). Each fill's point moves into what is left of its area;
    /// the commands to amend the step with.
    fn reseat_live_fills(&self, before: Vec<Shape>) -> Vec<Command> {
        let mut out = Vec::new();
        for old in before {
            let Some(now) = self.doc().find_shape(old.id).cloned() else {
                continue;
            };
            let mut effects = now.effects.clone();
            let Some(tracedraw_core::live::Effect::LivePaint { fills, edges, .. }) = effects
                .iter_mut()
                .find(|e| matches!(e, tracedraw_core::live::Effect::LivePaint { .. }))
            else {
                continue;
            };
            let (was, is) = (self.symbols_drawn(&old), self.symbols_drawn(&now));
            if tracedraw_core::live_paint::reseat_fills(&was, &is, fills, *edges) {
                out.push(Command::SetEffects {
                    shape: now.id,
                    effects,
                });
            }
        }
        out
    }

    /// Clear editing state for a shared layer excluded from the current page.
    pub(crate) fn sync_layer_range(&mut self, id: LayerId) {
        self.sync_layer_ranges(Some(id));
    }

    /// Finish editor modes before moving their objects into a restricted layer.
    pub(crate) fn prepare_shapes_for_range_move(&mut self, ids: &[ShapeId]) -> bool {
        let moving = |id: ShapeId| {
            ids.contains(&id) || self.doc().ancestors(id).iter().any(|id| ids.contains(id))
        };
        let clip = self
            .clip_frame_edit
            .as_ref()
            .is_some_and(|(frame, _)| moving(*frame));
        let text = self
            .text_edit
            .as_ref()
            .is_some_and(|edit| moving(edit.shape));
        let table = self
            .table_edit
            .as_ref()
            .is_some_and(|edit| clip || moving(edit.shape));
        let symmetry = self.symmetry_edit.is_some_and(|id| clip || moving(id));
        let crop = self.crop_area.is_some() && (clip || self.selection.iter().copied().any(moving));
        let curve = self.curve.is_some() && (clip || self.selection.iter().copied().any(moving));
        let focused = (clip && !self.focus.is_empty()) || self.focus.iter().copied().any(moving);
        if curve {
            self.finish_curve();
        }
        if text || clip {
            self.finish_text();
        }
        if clip {
            self.finish_clip_frame_edit();
        }
        if table {
            self.table_edit = None;
            self.ime_preedit.clear();
        }
        if symmetry {
            self.finish_symmetry_edit();
        }
        if focused {
            self.exit_focus();
        }
        if crop {
            self.crop_area = None;
            self.crop_drag = None;
        }
        text || clip || curve || table || symmetry || crop || focused
    }

    pub(crate) fn prepare_layer_range_change(&mut self, id: LayerId) {
        if self.curve.is_some() && self.active_layer() == Some(id) {
            self.finish_curve();
        }
        if self.text_edit.is_none()
            && self.clip_frame_edit.is_none()
            && self.curve.is_none()
            && self.table_edit.is_none()
            && self.symmetry_edit.is_none()
            && self.crop_area.is_none()
        {
            return;
        }
        let Ok(layer) = self.doc().layer(id) else {
            return;
        };
        let ids: Vec<_> = layer.shapes.iter().map(|shape| shape.id).collect();
        self.prepare_shapes_for_range_move(&ids);
    }

    /// Commit editor modes on range layers before leaving their applicable pages.
    pub(crate) fn prepare_range_page_change(&mut self, index: usize) -> bool {
        let layers: Vec<_> = self
            .doc()
            .master
            .iter()
            .filter(|layer| self.doc().layer_hidden_on(layer, index))
            .map(|layer| layer.id)
            .collect();
        let restricted = !layers.is_empty();
        for layer in layers {
            self.prepare_layer_range_change(layer);
        }
        restricted
    }

    fn prepare_shared_layer_editing(&mut self) {
        if self.curve.is_some()
            && self
                .active_layer()
                .is_some_and(|id| self.doc().master.iter().any(|layer| layer.id == id))
        {
            self.finish_curve();
        }
        let text = self.text_edit.as_ref().map(|edit| edit.shape);
        let clip = self.clip_frame_edit.as_ref().map(|(frame, _)| *frame);
        let table = self.table_edit.as_ref().map(|edit| edit.shape);
        let mut layers: Vec<_> = text
            .into_iter()
            .chain(clip)
            .chain(table)
            .chain(self.symmetry_edit)
            .chain(
                self.selection
                    .iter()
                    .copied()
                    .filter(|_| self.curve.is_some() || self.crop_area.is_some()),
            )
            .filter_map(|id| self.doc().top_level_of(id))
            .filter_map(|id| self.doc().locate(id).ok().map(|(layer, _)| layer))
            .filter(|id| self.doc().master.iter().any(|layer| layer.id == *id))
            .collect();
        layers.dedup();
        for id in layers {
            self.prepare_layer_range_change(id);
        }
    }

    pub(crate) fn sync_layer_ranges(&mut self, only: Option<LayerId>) {
        fn collect(shape: &Shape, out: &mut std::collections::HashSet<ShapeId>) {
            out.insert(shape.id);
            match &shape.kind {
                ShapeKind::Group { children } => {
                    for child in children {
                        collect(child, out);
                    }
                }
                ShapeKind::ClipFrame { frame, contents } => {
                    collect(frame, out);
                    for child in contents {
                        collect(child, out);
                    }
                }
                _ => {}
            }
        }
        if self.selection.is_empty()
            && self.picked_layer.is_none()
            && self.text_edit.is_none()
            && self.table_edit.is_none()
            && self.symmetry_edit.is_none()
            && self.focus.is_empty()
        {
            return;
        }
        let mut layers = std::collections::HashSet::new();
        let mut shapes = std::collections::HashSet::new();
        let index = self.page_index();
        for layer in &self.doc().master {
            if only.is_none_or(|id| id == layer.id) && !self.doc().layer_shows_on(layer, index) {
                layers.insert(layer.id);
                for shape in &layer.shapes {
                    collect(shape, &mut shapes);
                }
            }
        }
        let picked = self
            .picked_layer
            .is_some_and(|id| layers.contains(&id) || self.doc().layer(id).is_err());
        let text = self
            .text_edit
            .as_ref()
            .is_some_and(|edit| shapes.contains(&edit.shape));
        let table = self
            .table_edit
            .as_ref()
            .is_some_and(|edit| shapes.contains(&edit.shape));
        let symmetry = self.symmetry_edit.is_some_and(|id| shapes.contains(&id));
        let focused = self.focus.iter().any(|id| shapes.contains(id));
        if symmetry {
            self.finish_symmetry_edit();
        }
        let selection = self
            .selection
            .iter()
            .copied()
            .filter(|id| !shapes.contains(id))
            .collect::<Vec<_>>();
        let changed = selection.len() != self.selection.len();
        if !(picked || text || table || symmetry || focused || changed) {
            return;
        }
        if changed {
            self.select(selection);
        }
        if picked {
            self.picked_layer = None;
        }
        if text {
            self.text_edit = None;
            self.ime_preedit.clear();
        }
        if table {
            self.table_edit = None;
            self.ime_preedit.clear();
        }
        self.crop_area = None;
        self.crop_drag = None;
        if focused {
            self.exit_focus();
        }
        if only.is_some() {
            self.status = crate::i18n::tr("docker.range_no_current_page");
        }
    }

    /// Commands run straight on the engine as one undo step, kept by a
    /// macro being recorded too, as [`Self::run`] keeps its command.
    pub(crate) fn note_recorded(&mut self, cmds: &[Command]) {
        if let Some(rec) = &mut self.recording {
            rec.extend(cmds.iter().cloned());
        }
    }

    /// Open the docker (or hide the column when it is already the active
    /// tab), as the docker shortcuts do.
    pub fn toggle_docker(&mut self, tab: DockerTab) {
        // The lower docker of a column leaves the lower part alone.
        if let Some(place) = self.docker_place(tab) {
            if self.docker_below(place) == Some(tab) && self.docker_shown(tab) {
                self.unstack_docker(place);
                return;
            }
        }
        if self.docker_shown(tab) {
            match self.docker_place(tab) {
                Some(
                    p @ (DockerPlace::Left | DockerPlace::RightInner | DockerPlace::LeftInner),
                ) => self.set_docker_column(p, false, None),
                Some(DockerPlace::Floating) => self.close_docker(tab),
                _ => self.set_docker_column(DockerPlace::Right, false, None),
            }
        } else {
            self.open_docker(tab);
        }
    }

    /// The user chose `tool` (a click on its button, its key): the tool
    /// becomes the active one and the Hints panel shows its page, even
    /// when it was already active (#1321).
    /// The Transparency tool's way: Uniform (`true`, a click makes the
    /// whole object evenly transparent) or Gradient (a drag lays a
    /// gradient); the toolbox's Transparency button shows it.
    pub fn set_transparency_way(&mut self, uniform: bool) {
        self.transparency_uniform_mode = uniform;
        let shown = if uniform {
            Tool::UniformTransparency
        } else {
            Tool::Transparency
        };
        if let Some(gi) = crate::tools::GROUPS
            .iter()
            .position(|g| g.tools.contains(&shown))
        {
            if let Some(slot) = self.toolbox_last.get_mut(gi) {
                *slot = shown;
            }
        }
    }

    /// The tool the toolbox shows as active: the Transparency tool in its
    /// Uniform way shows as Uniform Transparency.
    pub fn toolbox_tool(&self) -> Tool {
        if self.tool == Tool::Transparency && self.transparency_uniform_mode {
            Tool::UniformTransparency
        } else {
            self.tool
        }
    }

    pub fn choose_tool(&mut self, tool: Tool) {
        // A tool chosen in the toolbox or by its key ends choosing pages
        // in the Multipage View, so clicks reach objects again (#6324).
        if self.page_batch.picking {
            self.set_page_picking(false);
        }
        // An eyedropper chosen again (toolbox, its key, Space back to it)
        // starts out sampling, with the pipette: it stayed in Apply mode
        // with the colour taken last, so a new colour needed Ctrl+click
        // (#2701). The colour is kept for the Color docker's Use.
        if self.tool != tool && matches!(tool, Tool::ColorEyedropper | Tool::AttributesEyedropper) {
            self.eyedropper_apply = false;
        }
        self.set_tool(tool);
        self.tool_chosen = self.tool_chosen.wrapping_add(1);
    }

    pub fn set_tool(&mut self, tool: Tool) {
        self.plugin_canvas_tool = None;
        // Uniform Transparency is the Transparency tool in its Uniform way
        // (a click makes the whole object evenly transparent); its flyout
        // in the toolbox keeps the way last chosen.
        let tool = if matches!(tool, Tool::Transparency | Tool::UniformTransparency) {
            self.set_transparency_way(tool == Tool::UniformTransparency);
            Tool::Transparency
        } else {
            tool
        };
        if tool != Tool::ColorEyedropper {
            self.eyedropper_to_outline = false;
        }
        if self.tool != tool {
            self.zoom_one_shot = false;
            self.eyedropper_one_shot = false;
            self.end_free_transform_group();
            self.finish_curve();
            self.finish_text();
            self.table_edit = None;
            self.three_point_base = None;
            self.three_point_first = None;
            self.measure_anchor = None;
            self.typed_measure.clear();
            // A shape being drawn never outlives its tool (#1923).
            if matches!(self.drag, Drag::Box { .. }) {
                self.drag = Drag::None;
            }
            self.crop_area = None;
            self.crop_drag = None;
            self.dimension_points.clear();
            self.sketch_last = None;
            self.previous_tool = self.tool;
            self.tool = tool;
            // Cancel undoes only what the Shape Builder made since it was
            // chosen (#3220).
            if tool == Tool::ShapeBuilder {
                self.builder_forget_session();
            }
            // Another tool ends a pick of Image > Color Mask (#2479).
            if tool != Tool::ColorEyedropper {
                self.mask.picking = false;
            }
            self.rotate_mode = false;
            self.flyout_open = None;
            if let Some(gi) = crate::tools::GROUPS
                .iter()
                .position(|g| g.tools.contains(&tool))
            {
                if let Some(slot) = self.toolbox_last.get_mut(gi) {
                    *slot = tool;
                }
            }
            if !tool.implemented() {
                self.status =
                    crate::i18n::trf("status.tool_not_implemented", &[("t", &tool.name())]);
            }
        }
    }

    pub fn select(&mut self, mut ids: Vec<ShapeId>) {
        // A locked object (or one inside a locked group, or a group or
        // clip frame holding one, #2901) is never selected: neither by a
        // click nor by the Objects docker nor by Select All nor when a
        // file is imported. Imported objects locked in a .cdr came in
        // selected and could then be moved and edited (#2347).
        if !ids.is_empty() {
            let locked = self.locked_ids();
            if !locked.is_empty() {
                ids.retain(|id| !locked.contains(id));
            }
            // Objects picked on the canvas: a layer selection is let go.
            self.selected_layers.clear();
        }
        self.selection = ids;
        if let [id] = self.selection.as_slice() {
            self.style_source = Some(*id);
        }
        self.shadow_picked = None;
        self.marquee_selection = None;
        self.rotate_mode = false;
        self.node_selection.clear();
        self.segment_spot = None;
        self.rect_corners_selected.clear();
    }

    /// The locked objects of the drawing, every object inside them, and
    /// every group or clip frame holding one, which a move or a change
    /// would carry along (#2901): none of them is ever selected.
    pub fn locked_ids(&self) -> std::collections::HashSet<ShapeId> {
        fn all(s: &Shape, out: &mut std::collections::HashSet<ShapeId>) {
            out.insert(s.id);
            match &s.kind {
                ShapeKind::Group { children } => children.iter().for_each(|c| all(c, out)),
                ShapeKind::ClipFrame { frame, contents } => {
                    all(frame, out);
                    contents.iter().for_each(|c| all(c, out));
                }
                _ => {}
            }
        }
        // Whether `s` holds a locked object; it then joins `out` too.
        fn walk(s: &Shape, out: &mut std::collections::HashSet<ShapeId>) -> bool {
            if s.locked {
                all(s, out);
                return true;
            }
            let holds = match &s.kind {
                // Every child walked, not only up to the first locked one.
                ShapeKind::Group { children } => children
                    .iter()
                    .fold(false, |held, c| walk(c, out) | held),
                ShapeKind::ClipFrame { frame, contents } => contents
                    .iter()
                    .fold(walk(frame, out), |held, c| walk(c, out) | held),
                _ => false,
            };
            if holds {
                out.insert(s.id);
            }
            holds
        }
        let mut out = std::collections::HashSet::new();
        for s in self.doc().all_layers().flat_map(|l| &l.shapes) {
            walk(s, &mut out);
        }
        out
    }

    // ----- object creation ---------------------------------------------------

    pub fn new_shape(&mut self, kind: ShapeKind) -> Option<ShapeId> {
        self.new_shape_styled(kind, |_| {})
    }

    /// `new_shape`, with `style` applied to the shape after its default
    /// fill and outline, before it is added (one undo step).
    pub fn new_shape_styled(
        &mut self,
        kind: ShapeKind,
        style: impl FnOnce(&mut Shape),
    ) -> Option<ShapeId> {
        let layer = self.active_layer()?;
        let id = self.engine.new_shape_id();
        let mut shape = Shape::new(id, kind);
        // The fill and outline of its kind (Default Properties).
        self.apply_defaults(&mut shape);
        self.take_last_style(&mut shape);
        style(&mut shape);
        self.run(Command::AddShape { layer, shape });
        // Drawn while a symmetry is edited: part of it.
        if self.symmetry_edit.is_some() {
            self.join_symmetry(&[id]);
        }
        Some(id)
    }

    /// The rectangle of a box drag: corner to corner, or centred on the
    /// start point when drawn with Shift.
    pub fn box_rect(start: Point, current: Point, from_center: bool) -> Rect {
        if from_center {
            let d = current - start;
            Rect::from_points(start - d, start + d)
        } else {
            Rect::from_points(start, current)
        }
    }

    /// The ellipse rectangle of a polygon or star drawn in `bounds`: the
    /// one whose polygon fills `bounds`, or, when the drag was held to a
    /// square with Ctrl, `bounds` itself, so the polygon is regular, its
    /// vertices on the square's circle (#1929).
    pub fn polygon_model_rect(&self, bounds: Rect, points: u32, sharpness: f64) -> Rect {
        if self.box_regular {
            bounds
        } else {
            tracedraw_core::geometry::polygon_rect_for_bounds(bounds, points, sharpness)
        }
    }

    pub fn create_box_shape(&mut self, a: Point, b: Point) {
        let rect = Rect::from_points(a, b);
        if rect.width() < 0.05 || rect.height() < 0.05 {
            return;
        }
        let kind = match self.tool {
            Tool::Rectangle | Tool::ThreePointRectangle => {
                ShapeKind::rect_with_corners(rect, self.rect_corners)
            }
            Tool::Ellipse | Tool::ThreePointEllipse => ShapeKind::Ellipse {
                rect,
                arc: self.ellipse_arc,
            },
            // The dragged box is the polygon's own bounding box.
            Tool::Polygon => ShapeKind::Polygon {
                rect: self.polygon_model_rect(rect, self.polygon_points, 0.0),
                points: self.polygon_points,
                sharpness: 0.0,
                complex: None,
                twist: 0.0,
                bend: 0.0,
            },
            // A complex star's vertices are those of a polygon.
            Tool::Star if self.star_complex => ShapeKind::Polygon {
                rect: self.polygon_model_rect(rect, self.complex_points, 0.0),
                points: self.complex_points,
                sharpness: 0.0,
                complex: Some(self.complex_sharpness),
                twist: 0.0,
                bend: 0.0,
            },
            Tool::Star => ShapeKind::Polygon {
                rect: self.polygon_model_rect(rect, self.polygon_points, self.star_sharpness),
                points: self.polygon_points,
                sharpness: self.star_sharpness,
                complex: None,
                twist: 0.0,
                bend: 0.0,
            },
            Tool::GraphPaper => {
                self.create_graph_paper(rect);
                return;
            }
            Tool::ShapeGenerator => {
                self.create_shape_gen_in(rect);
                return;
            }
            Tool::ActionLines => {
                self.create_action_lines(rect);
                return;
            }
            Tool::Balloon => {
                self.create_balloon(rect);
                return;
            }
            _ => return,
        };
        if let Some(id) = self.new_shape(kind) {
            self.select(vec![id]);
        }
    }

    /// Graph Paper: a grid of `graph_rows` x `graph_cols` rectangles, grouped;
    /// or, set to radial, `graph_rings` rings and `graph_spokes` spokes.
    pub fn create_graph_paper(&mut self, rect: Rect) {
        if self.graph_radial {
            self.create_radial_grid(rect);
            return;
        }
        let (rows, cols) = (self.graph_rows.max(1), self.graph_cols.max(1));
        let Some(layer) = self.active_layer() else {
            return;
        };
        let cw = rect.width() / cols as f64;
        let ch = rect.height() / rows as f64;
        let mut cmds = Vec::new();
        let mut ids = Vec::new();
        for r in 0..rows {
            for c in 0..cols {
                let cell = Rect::new(
                    rect.x0 + cw * c as f64,
                    rect.y0 + ch * r as f64,
                    rect.x0 + cw * (c + 1) as f64,
                    rect.y0 + ch * (r + 1) as f64,
                );
                let id = self.engine.new_shape_id();
                let mut s = Shape::new(
                    id,
                    ShapeKind::Rect {
                        rect: cell,
                        radius: 0.0,
                        corners: None,
                    },
                );
                s.fill = self.default_fill();
                s.stroke = self
                    .default_stroke()
                    .or_else(|| Some(Stroke::hairline(Color::BLACK)));
                ids.push(id);
                cmds.push(Command::AddShape { layer, shape: s });
            }
        }
        cmds.push(Command::Group { shapes: ids });
        let _ = self.engine.run_batch("Graph Paper", &cmds);
        if let Some(id) = self
            .doc()
            .page(self.page)
            .ok()
            .and_then(|p| p.layers.iter().find(|l| l.id == layer))
            .and_then(|l| l.shapes.last())
            .map(|s| s.id)
        {
            self.select(vec![id]);
        }
    }

    /// Graph Paper set to radial: `graph_rings` ellipses evenly spaced from
    /// the middle of `rect` to its edge, the outer one at the back, and
    /// `graph_spokes` lines from the middle to the outer ring, the first
    /// pointing up; grouped, one undo step.
    pub fn create_radial_grid(&mut self, rect: Rect) {
        let Some(layer) = self.active_layer() else {
            return;
        };
        let stroke = self
            .default_stroke()
            .or_else(|| Some(Stroke::hairline(Color::BLACK)));
        let mut cmds = Vec::new();
        let mut ids = Vec::new();
        let mut add = |app: &mut Self, kind: ShapeKind, fill: Fill| {
            let id = app.engine.new_shape_id();
            let mut s = Shape::new(id, kind);
            s.fill = fill;
            s.stroke = stroke.clone();
            ids.push(id);
            cmds.push(Command::AddShape { layer, shape: s });
        };
        let fill = self.default_fill();
        for r in crate::tools2::radial_rings(rect, self.graph_rings) {
            add(
                self,
                ShapeKind::Ellipse { rect: r, arc: None },
                fill.clone(),
            );
        }
        for (a, b) in crate::tools2::radial_spokes(rect, self.graph_spokes) {
            let mut path = tracedraw_core::geometry::BezPath::new();
            path.move_to(a);
            path.line_to(b);
            add(
                self,
                ShapeKind::Path {
                    path,
                    closed: false,
                },
                Fill::None,
            );
        }
        cmds.push(Command::Group { shapes: ids });
        let _ = self.engine.run_batch("Graph Paper", &cmds);
        if let Some(id) = self
            .doc()
            .page(self.page)
            .ok()
            .and_then(|p| p.layers.iter().find(|l| l.id == layer))
            .and_then(|l| l.shapes.last())
            .map(|s| s.id)
        {
            self.select(vec![id]);
        }
    }

    /// Action lines: speed lines across `rect` as the tool's settings
    /// make them (#1617); one curve object: thin lines in the default
    /// outline, or filled strokes in its colour.
    pub fn create_action_lines(&mut self, rect: Rect) {
        let settings = self.action_lines;
        let path = settings.path(rect);
        let filled = settings.filled();
        if let Some(id) = self.new_shape(ShapeKind::Path {
            path,
            closed: filled,
        }) {
            let stroke = self
                .default_stroke()
                .unwrap_or_else(|| Stroke::hairline(Color::BLACK));
            let (fill, stroke) = if filled {
                (Fill::Solid(stroke.color), None)
            } else {
                (Fill::None, Some(stroke))
            };
            self.run(Command::SetStroke {
                shapes: vec![id],
                stroke,
            });
            self.run(Command::SetFill {
                shapes: vec![id],
                fill,
            });
            self.select(vec![id]);
        }
    }

    /// [`Self::finish_three_point`] for a circle round `center` through
    /// `edge`: the first line of the 3-Point Ellipse dragged with Ctrl
    /// held is the circle's radius, and the circle is drawn at once,
    /// with no third click (#2550).
    pub fn finish_three_point_circle(&mut self, center: Point, edge: Point) {
        let radius = edge - center;
        let r = radius.hypot();
        if r < 0.05 {
            return;
        }
        // The circle as a 3-point ellipse: its centre line a diameter
        // through the edge point, and as high as it is long.
        let normal = Vec2::new(-radius.y, radius.x);
        self.finish_three_point(center - radius, edge, center + normal, false);
    }

    /// 3-point tools: the base segment `a -> b` was dragged, `c` is the third
    /// click. The rectangle takes the base as one side and `c` as the
    /// height; the ellipse takes the base as its centre line (an axis)
    /// and grows to `c` on both sides of it (#1511); the curve passes
    /// through `c`, a bow (an arc of a circle) with `arc` (the constrain
    /// key held at the click, #934).
    pub fn finish_three_point(&mut self, a: Point, b: Point, c: Point, arc: bool) {
        let base = b - a;
        let len = base.hypot();
        if len < 0.05 {
            return;
        }
        let angle = base.atan2();
        let dir = base / len;
        let normal = Vec2::new(-dir.y, dir.x);
        let mut height = (c - a).dot(normal);
        // Ctrl held at the third point of the 3-Point Ellipse: a circle
        // with the base as its diameter, wherever the point is (#4086).
        if self.tool == Tool::ThreePointEllipse && arc {
            height = circle_on_base_height(len, height);
        }
        match self.tool {
            Tool::ThreePointRectangle | Tool::ThreePointEllipse => {
                if height.abs() < 0.05 {
                    return;
                }
                let local = three_point_box(self.tool, len, height);
                let kind = if self.tool == Tool::ThreePointRectangle {
                    ShapeKind::rect_with_corners(local, self.rect_corners)
                } else {
                    ShapeKind::Ellipse {
                        rect: local,
                        arc: self.ellipse_arc,
                    }
                };
                if let Some(id) = self.new_shape(kind) {
                    let t = Affine::translate(a.to_vec2()) * Affine::rotate(angle);
                    self.run(Command::TransformShapes {
                        shapes: vec![id],
                        transform: t,
                    });
                    self.select(vec![id]);
                }
            }
            Tool::ThreePointCurve => {
                let path = three_point_curve(a, b, c, arc, self.settings.curves.three_point_round);
                // The curve continues the selected curve when it starts
                // or ends on one of its end nodes (closing it when it
                // joins both ends), else it is a curve of its own.
                // A chord kept the selection for a join at its far end
                // (#5342): when it does not reach one, the curve stands
                // alone.
                if self.settings.curves.three_point_join_any_end && !self.would_join(&path) {
                    self.select(Vec::new());
                }
                let joined = self.join_candidate().map(|c| c.id);
                if let Some(id) = self.add_drawn_line(path) {
                    if joined != Some(id) {
                        self.run(Command::SetFill {
                            shapes: vec![id],
                            fill: Fill::None,
                        });
                    }
                    self.select(vec![id]);
                    if joined != Some(id) {
                        self.add_parallel_lines(id);
                    }
                }
            }
            _ => {}
        }
    }

    /// The pointer as the next node of the curve being drawn would take
    /// it (`ctrl`, the constrain key: in steps of the constrain angle);
    /// `None` while a handle is pulled. The preview runs the curve to it.
    /// A 2-point line dragged from its first node pulls no handle: its
    /// second node follows the pen or finger to where it is let go. The
    /// line showed nothing until the release, so on a touch screen the
    /// second node could not be placed by eye (#2594).
    pub fn curve_preview_point(&self, ctrl: bool) -> Option<Point> {
        let c = self.curve.as_ref()?;
        let line_drag = self.tool == Tool::TwoPointLine && c.nodes.len() == 1;
        if c.dragging_handle && !line_drag {
            return None;
        }
        self.pointer_page
            .map(|p| self.curve_point(self.snap_point(p), ctrl))
    }

    /// The curve being drawn is done: it continues the selected curve
    /// when it starts or ends on one of its end nodes, otherwise it becomes
    /// a curve of its own (see `curve_join.rs`).
    pub fn finish_curve(&mut self) {
        self.finish_curve_as(false);
    }

    /// [`Self::finish_curve`]; `closes`: the last node is the other end
    /// of the curve the line goes on from, so the curve is closed and a
    /// redo of this step ends it, as a close by hand does (#1846).
    pub(crate) fn finish_curve_as(&mut self, closes: bool) {
        // A curve whose last node lies on its first (placed there by a
        // snap, or a click just outside the reach that closes it) is
        // closed: finished open, its two ends met with the line's caps
        // and that corner came out cut off where the others came to a
        // point (#3219).
        if !closes {
            if let Some(c) = self.curve.as_ref().filter(|c| !c.bspline) {
                let ends_on_first = c.nodes.len() >= 4
                    && c.nodes
                        .first()
                        .zip(c.nodes.last())
                        .is_some_and(|(a, b)| (a.0 - b.0).hypot() < 1e-6 && b.1.is_none());
                if ends_on_first {
                    let line = c.path(None);
                    if !self.would_join(&line) {
                        if let Some(mut c) = self.curve.take() {
                            c.nodes.pop();
                            c.closing = None;
                            self.close_curve(c);
                        }
                        return;
                    }
                }
            }
        }
        let history = std::mem::take(&mut self.curve_steps.undo);
        self.curve_steps.clear();
        let Some(c) = self.curve.take() else { return };
        if c.nodes.len() < 2 {
            return;
        }
        if let Some(id) = c.continues {
            self.end_continued_spline(id, &c, false);
            return;
        }
        let line = c.path(None);
        // A curve of its own keeps its anchors in the history (#360): undo
        // takes them back one by one, as while it was drawn.
        if !c.bspline && !self.would_join(&line) {
            let prior = Self::anchor_paths(&history, None);
            if let Some(id) = self.new_curve_in_steps(
                prior,
                c.nodes.first().copied(),
                c.nodes.last().copied(),
                ShapeKind::Path {
                    path: line,
                    closed: false,
                },
            ) {
                self.select(vec![id]);
                self.add_parallel_lines(id);
            }
            return;
        }
        let id = self.add_drawn_line(line.clone());
        if let Some(id) = id {
            let redo_to = c.nodes.last().copied().filter(|_| !closes);
            self.note_pen_curve_step(id, c.nodes.first().copied(), redo_to);
        }
        if c.bspline && !c.curvature {
            // A B-spline of its own keeps its control points (one that
            // went on from another curve is a curve like that one).
            if let Some(id) = id {
                let points = c.nodes.iter().map(|n| n.0).collect();
                self.keep_spline(id, &line, points, c.spline_fixed_flags());
            }
        }
    }

    /// The B-spline `id` taken up again (#5332) gets the control points
    /// of `c` (page space), closed when `closed`: one undo step, the
    /// curve keeping its own outline, fill and effects.
    pub(crate) fn end_continued_spline(&mut self, id: ShapeId, c: &CurveInProgress, closed: bool) {
        let Some(s) = self.doc().find_shape(id).cloned() else {
            return;
        };
        let to_page = self
            .doc()
            .parent_transform(id)
            .unwrap_or(tracedraw_core::geometry::Affine::IDENTITY)
            * s.transform;
        if to_page.determinant().abs() <= 1e-12 {
            return;
        }
        let inv = to_page.inverse();
        let points: Vec<Point> = c.nodes.iter().map(|n| inv * n.0).collect();
        let mut fixed = c.spline_fixed.clone();
        fixed.resize(points.len(), false);
        let mut cmds = Vec::new();
        if closed {
            cmds.push(Command::SetShapeKind {
                shape: id,
                kind: ShapeKind::Path {
                    path: tracedraw_core::geometry::bspline_path_fixed(&points, &fixed, true),
                    closed: true,
                },
            });
        }
        cmds.push(Command::SetSpline {
            shape: id,
            points,
            fixed: Some(fixed),
        });
        let label = if closed { "Close Curve" } else { "Extend Curve" };
        if self.run_batch_keeping_lines(label, &cmds).is_ok() {
            self.select(vec![id]);
        }
    }

    /// The open outlines a curve had while it was drawn (`history`, the
    /// Pen and Bezier tools' steps), from two nodes on, then `last` (the
    /// curve as it was just before it closed), with repeats left out;
    /// each with its last node and that node's handle, where drawing went
    /// on from.
    pub(crate) fn anchor_paths(
        history: &[Option<CurveInProgress>],
        last: Option<&CurveInProgress>,
    ) -> Vec<(tracedraw_core::BezPath, PenEnd)> {
        let mut out: Vec<(tracedraw_core::BezPath, PenEnd)> = Vec::new();
        for c in history.iter().flatten().chain(last) {
            if c.nodes.len() < 2 || c.bspline {
                continue;
            }
            let p = c.path(None);
            let Some(end) = c.nodes.last().copied() else {
                continue;
            };
            match out.last_mut() {
                Some(prev) if prev.0 == p => prev.1 = end,
                _ => out.push((p, end)),
            }
        }
        out
    }

    /// A new curve that ends as `last`, made in steps: it appears as the
    /// first of `prior`, then takes each next one and at last `last`, each
    /// an undo step of its own, so Ctrl+Z goes back through them. Its fill
    /// and outline are those `last` takes from the default properties.
    /// One step when there is nothing before, or while a symmetry is
    /// edited. `first` is the curve's first node, where drawing goes on
    /// from once the first step is undone, and `last_end` where it goes
    /// on from after the last step (none for a closed curve).
    pub(crate) fn new_curve_in_steps(
        &mut self,
        prior: Vec<(tracedraw_core::BezPath, PenEnd)>,
        first: Option<PenEnd>,
        last_end: Option<PenEnd>,
        last: ShapeKind,
    ) -> Option<ShapeId> {
        let prior: Vec<_> = prior
            .into_iter()
            .filter(|(p, _)| !matches!(&last, ShapeKind::Path { path, .. } if path == p))
            .collect();
        if prior.is_empty() || self.symmetry_edit.is_some() {
            let id = self.new_shape(last);
            if let Some(id) = id {
                self.note_pen_curve_step(id, first, last_end);
            }
            return id;
        }
        // Where drawing goes on from before and after each step.
        let ends: Vec<Option<PenEnd>> = std::iter::once(first)
            .chain(prior.iter().map(|(_, e)| Some(*e)))
            .chain(std::iter::once(last_end))
            .collect();
        let (prior, _): (Vec<_>, Vec<_>) = prior.into_iter().unzip();
        let layer = self.active_layer()?;
        let id = self.engine.new_shape_id();
        let mut shape = Shape::new(id, last.clone());
        self.apply_defaults(&mut shape);
        self.take_last_style(&mut shape);
        let mut kinds = prior.into_iter().map(|path| ShapeKind::Path {
            path,
            closed: false,
        });
        let first = kinds.next()?;
        self.run(Command::AddShape {
            layer,
            shape: Shape {
                kind: first,
                ..shape
            },
        });
        self.note_pen_curve_step(id, ends[0], ends[1]);
        for (k, kind) in kinds.chain(std::iter::once(last)).enumerate() {
            if self
                .engine
                .run_with_label(&Command::SetShapeKind { shape: id, kind }, "Curve Node")
                .is_err()
            {
                break;
            }
            let (undo_to, redo_to) = (ends.get(k + 1), ends.get(k + 2));
            self.note_pen_curve_step(id, undo_to.copied().flatten(), redo_to.copied().flatten());
        }
        Some(id)
    }

    /// The step just run made or changed curve `id` drawn with the Pen or
    /// Bezier tool: undoing or redoing it takes the curve up again (#631).
    fn note_pen_curve_step(
        &mut self,
        id: ShapeId,
        undo_to: Option<PenEnd>,
        redo_to: Option<PenEnd>,
    ) {
        if !matches!(self.tool, Tool::Pen | Tool::Bezier) {
            return;
        }
        let Some(step) = self.engine.last_step_id() else {
            return;
        };
        let instance = self.engine.instance();
        // Steps that fell out of the history are dropped now and then.
        if self.pen_curve_steps.len() >= 512 {
            let max = self.engine.max_history() as u64;
            self.pen_curve_steps
                .retain(|k, _| k.0 == instance && k.1 + 2 * max >= step);
        }
        self.pen_curve_steps.insert(
            (instance, step),
            PenStep {
                shape: id,
                tool: self.tool,
                undo_to,
                redo_to,
            },
        );
    }

    /// After an undo (`undone`) or redo of the step `step` (see
    /// [`Self::pen_curve_steps`]): a curve drawn with the Pen or Bezier
    /// tool goes on being drawn with it, from where it stood then.
    fn resume_pen_step(&mut self, step: Option<u64>, undone: bool) {
        if !self.pen_step_shown_on_current_page(step) {
            return;
        }
        let key = step.map(|s| (self.engine.instance(), s));
        if let Some(&ps) = key.and_then(|k| self.pen_curve_steps.get(&k)) {
            let to = if undone { ps.undo_to } else { ps.redo_to };
            self.resume_curve(ps.shape, ps.tool, to);
        }
    }

    fn pen_step_shown_on_current_page(&self, step: Option<u64>) -> bool {
        step.and_then(|step| self.pen_curve_steps.get(&(self.engine.instance(), step)))
            .and_then(|step| self.doc().top_level_of(step.shape))
            .and_then(|id| self.doc().locate(id).ok())
            .and_then(|(id, _)| self.doc().master.iter().find(|layer| layer.id == id))
            .is_none_or(|layer| self.doc().layer_shows_on(layer, self.page_index()))
    }

    /// The curve `id`, just made with the outline `line` from the B-spline
    /// tool, keeps its control points `points` (folded into its undo
    /// step) when its outline is still `line`.
    pub(crate) fn keep_spline(
        &mut self,
        id: ShapeId,
        line: &tracedraw_core::BezPath,
        points: Vec<Point>,
        fixed: Option<Vec<bool>>,
    ) {
        let fresh = matches!(
            self.doc().find_shape(id).map(|s| &s.kind),
            Some(ShapeKind::Path { path, .. }) if path == line
        );
        if fresh {
            let _ = self.engine.amend(&Command::SetSpline {
                shape: id,
                points,
                fixed,
            });
        }
    }

    /// Start artistic text at a point, or paragraph text in a frame.
    /// Start editing an existing text object in place.
    pub fn begin_text_edit(&mut self, id: ShapeId) {
        let len = match self.doc().find_shape(id).map(|s| &s.kind) {
            Some(ShapeKind::Text { spans, .. }) => tracedraw_core::spans_char_count(spans),
            _ => return,
        };
        self.finish_text();
        self.text_edit = Some(TextEdit::at_end(id, len));
        self.select(vec![id]);
        self.sync_text_defaults_from(id);
    }

    pub fn start_text(&mut self, at: Point, frame: Option<Size>) {
        self.start_text_in(at, frame, None);
    }

    /// [`App::start_text`]; with `inside`, the new paragraph frame's lines
    /// keep inside that closed shape's outline (Put Text Inside Shape,
    /// D#3238).
    pub fn start_text_in(&mut self, at: Point, frame: Option<Size>, inside: Option<ShapeId>) {
        self.finish_text();
        self.bar_to_new_text_style();
        let span = TextSpan {
            bold: self.text_bold,
            italic: self.text_italic,
            ..TextSpan::new("", self.text_font.clone(), self.text_size_pt)
        };
        let mut para = tracedraw_core::ParagraphStyle::default();
        para.hyphenate = self.text_hyphenation;
        // New text: % of the character height counts from the font size
        // (discussion #1918).
        para.leading_from_size = true;
        para.inside = inside;
        let clean_rev = self.engine.revision();
        let before = self.engine.last_step_id();
        if let Some(id) = self.new_shape(ShapeKind::Text {
            spans: vec![span],
            origin: at,
            frame,
            align: self.text_align,
            para,
            on_path: None,
        }) {
            let created = self
                .doc()
                .find_shape(id)
                .and(self.engine.last_step_id())
                .map(|step| crate::text_editing::NewText { before, step });
            self.text_edit = Some(TextEdit {
                created,
                typing: None,
                ..TextEdit::at_end(id, 0)
            });
            self.select(vec![id]);
            self.note_fresh_text_edit(id, clean_rev);
        }
    }

    /// How much larger than its font size a text shows on the page: the
    /// vertical scale of its transformation (with its groups'). A text
    /// scaled with the Pick tool shows its size as seen, and a size typed
    /// for it is the size it shows.
    pub fn text_scale(&self, id: ShapeId) -> f64 {
        let Some(s) = self.doc().find_shape(id) else {
            return 1.0;
        };
        let parent = self.doc().parent_transform(id).unwrap_or(Affine::IDENTITY);
        let k = tracedraw_core::document::axis_scale(parent * s.transform).1;
        if k.is_finite() && k > 1e-9 {
            k
        } else {
            1.0
        }
    }

    /// The bar's bold, italic and alignment back to those of new text,
    /// for text about to be made: the ones of the text edited or selected
    /// last are not carried over (#2346).
    pub fn bar_to_new_text_style(&mut self) {
        self.text_bold = self.text_default_bold;
        self.text_italic = self.text_default_italic;
        self.text_align = self.text_default_align;
    }

    /// Property bar defaults follow the text object being edited.
    pub fn sync_text_defaults_from(&mut self, id: ShapeId) {
        // Found inside groups too: a text in a group chosen on its own
        // showed the font of the text read before it (#3896).
        let kind = self.doc().find_shape(id).map(|s| s.kind.clone()).ok_or(());
        if let Ok(ShapeKind::Text { spans, align, .. }) = &kind {
            // While editing, the style at the caret (of the character
            // before it); with the Shape tool, of the first chosen
            // character (#1662).
            let at = self.shown_char(id);
            let span_at = at.and_then(|at| {
                let mut seen = 0usize;
                spans.iter().find(|sp| {
                    let n = sp.char_count();
                    let hit = at < seen + n;
                    seen += n;
                    hit
                })
            });
            // A style chosen for the caret's place, for what is typed
            // there next (#4822).
            let typing = self
                .text_edit
                .as_ref()
                .filter(|te| te.shape == id && !te.has_selection())
                .and_then(|te| te.typing.as_ref().filter(|(at, _)| *at == te.caret))
                .map(|(_, s)| s.clone());
            if let Some(sp) = typing.as_ref().or(span_at).or_else(|| spans.first()) {
                self.text_font = sp.font_family.clone();
                // The size as seen on the page, to the hundredth of a point.
                let seen = sp.size_pt * self.text_scale(id);
                self.text_size_pt = (seen * 100.0).round() / 100.0;
                self.text_bold = sp.bold;
                self.text_italic = sp.italic;
                self.text_underline = sp.underline.is_on();
                self.text_strikethrough = sp.strikethrough.is_on();
                self.text_shown = Some(TextShown {
                    shape: id,
                    font: Some(self.text_font.clone()),
                    size_pt: Some(self.text_size_pt),
                    bold: Some(sp.bold),
                    italic: Some(sp.italic),
                    underline: Some(sp.underline.is_on()),
                    strikethrough: Some(sp.strikethrough.is_on()),
                });
            }
            // The alignment of the paragraph at the caret.
            let index = self.paragraph_range(id).map_or(0, |(a, _)| {
                tracedraw_core::paragraphs::paragraph_of(spans, a)
            });
            self.text_align = match &kind {
                Ok(ShapeKind::Text { para, .. }) => {
                    tracedraw_core::paragraphs::paragraph_format(spans, *align, para, index).align
                }
                _ => *align,
            };
        }
    }

    /// Leave the text editing before an Undo. A text emptied by a Cut,
    /// its last step, keeps its place, as the Undo gives its characters
    /// back: finishing it took a new text away with every step it had,
    /// the Cut among them, and the Undo then found nothing to undo or
    /// undid an older edit (#6943).
    pub(crate) fn leave_text_for_undo(&mut self) {
        let cut_emptied = self.text_edit.is_some()
            && self.engine.undo_label() == Some("Cut")
            && self.edit_text().is_empty();
        if cut_emptied {
            self.ime_preedit.clear();
            self.text_edit = None;
        } else {
            self.finish_text();
        }
    }

    pub fn finish_text(&mut self) {
        self.ime_preedit.clear();
        // A paragraph text frame stays when it is left empty: it is a
        // frame to type or flow text into later, and drawing the next
        // frame deleted it (#1822). Only an artistic text (or a text on
        // a path) left with no characters goes.
        let frame = self.text_edit.as_ref().is_some_and(|te| {
            matches!(
                self.doc().find_shape(te.shape).map(|s| &s.kind),
                Some(ShapeKind::Text {
                    frame: Some(_),
                    on_path: None,
                    ..
                })
            )
        });
        let empty = !frame && self.edit_text().trim().is_empty();
        // A text started here and given no characters goes with the step
        // that created it (and the styles given to it since), as if it had
        // never been started: no Undo brings an empty text back (#1481).
        let new_text = if empty {
            self.join_new_text_steps()
        } else {
            None
        };
        if let Some(te) = self.text_edit.take() {
            if empty {
                let withdrawn = new_text.is_some_and(|step| self.engine.withdraw_step(step));
                if !withdrawn {
                    // A text object emptied by this session's last edit
                    // goes in that step, so its Undo gives the characters
                    // back rather than an empty text. (A dimension's label
                    // is read back in steps of its own, #644.)
                    let depth = self.engine.history_labels().0.len();
                    let top_level = self
                        .page_layers()
                        .iter()
                        .any(|l| l.shapes.iter().any(|s| s.id == te.shape));
                    let own = top_level && te.step == Some(depth) && self.engine.at_recorded_step();
                    // A callout's text takes its callout (#6506).
                    let cmd = Command::DeleteShapes {
                        shapes: self.with_whole_callouts(vec![te.shape]),
                    };
                    let _ = if own {
                        self.engine.amend(&cmd)
                    } else {
                        self.engine.run(&cmd)
                    };
                }
                self.selection.retain(|s| *s != te.shape);
            } else if self.settings.hyphens_when_typing && !self.settings.custom_hyphens.is_empty()
            {
                // Custom optional hyphens break the lines of text typed
                // with a defined word.
                crate::ui::writing_tools::apply_custom_hyphens(self, &[te.shape]);
            }
            // A dimension's label read back in this step (deleted, the
            // measured one comes back, #644); then what was noted for its
            // edit goes.
            self.bake_dimensions();
            self.dimension_labels_seen.clear();
        }
    }

    // ----- editing -----------------------------------------------------------

    /// Edit > Delete Unselected (Ctrl+Delete, #4669): every object of the
    /// page that is not selected and does not hold a selected object goes
    /// in one step; locked and hidden objects, and those on locked or
    /// hidden layers, stay.
    pub fn delete_unselected(&mut self) {
        if self.selection.is_empty() {
            return;
        }
        fn holds(s: &Shape, ids: &[ShapeId]) -> bool {
            if ids.contains(&s.id) {
                return true;
            }
            match &s.kind {
                ShapeKind::Group { children } => children.iter().any(|c| holds(c, ids)),
                ShapeKind::ClipFrame { frame, contents } => {
                    holds(frame, ids) || contents.iter().any(|c| holds(c, ids))
                }
                _ => false,
            }
        }
        let keep = self.selection.clone();
        let shapes: Vec<ShapeId> = self
            .doc()
            .page(self.page)
            .map(|p| {
                p.layers
                    .iter()
                    .filter(|l| l.visible && !l.locked)
                    .flat_map(|l| &l.shapes)
                    .filter(|s| !s.locked && s.visible && !holds(s, &keep))
                    .map(|s| s.id)
                    .collect()
            })
            .unwrap_or_default();
        if shapes.is_empty() {
            return;
        }
        self.run(Command::DeleteShapes { shapes });
    }

    pub fn delete_selection(&mut self) {
        if self.selection.is_empty() {
            return;
        }
        let taken = std::mem::take(&mut self.selection);
        let mut shapes = self.with_whole_callouts(taken);
        // The dimensions measuring what goes, when so set (#4211).
        if self.settings.delete_dimensions_with_object {
            let more = self.dimensions_measuring(&shapes);
            shapes.extend(more);
        }
        // A part of a dimension goes on its own, the rest of it staying
        // as objects of their own (#3348).
        if let Some(cmds) = self.dimension_part_delete_commands(&shapes) {
            if let Err(e) = self.engine.run_batch("Delete", &cmds) {
                self.status = e.to_string();
                self.selection = shapes;
                return;
            }
            if let Some(rec) = &mut self.recording {
                rec.extend(cmds);
            }
            return;
        }
        // A frame of a linked chain goes without its text: the frames
        // left take it, in the same step (#1986, see `textflow.rs`).
        let flow = self.flow_around_deleted(&shapes);
        let before = self.engine.revision();
        self.run(Command::DeleteShapes { shapes });
        // The text being typed went with what was deleted: the typing
        // ends with it (#6506).
        if self
            .text_edit
            .as_ref()
            .is_some_and(|te| self.doc().find_shape(te.shape).is_none())
        {
            self.text_edit = None;
            self.ime_preedit.clear();
        }
        if flow.is_empty() || self.engine.revision() == before {
            return;
        }
        if let Err(e) = self.engine.amend_batch("Delete", &flow) {
            self.status = e.to_string();
            return;
        }
        if let Some(rec) = &mut self.recording {
            rec.extend(flow);
        }
    }

    /// Whether the Shape tool has nodes chosen: Delete then takes the
    /// nodes, never the object they belong to.
    pub fn nodes_chosen(&self) -> bool {
        self.tool == Tool::Shape && !self.node_selection.is_empty()
    }

    /// Edit > Delete and the Delete row of the right-click menu (#1982):
    /// with the Shape tool and nodes chosen, the chosen nodes go and the
    /// curve stays, as the Delete key does; otherwise the selected
    /// objects go. Before, the menus deleted the whole object while nodes
    /// were chosen.
    pub fn delete_nodes_or_selection(&mut self) {
        if self.nodes_chosen() {
            self.delete_selected_nodes();
        } else {
            self.delete_selection();
        }
    }

    /// Whether the toolbar's Delete button has something to delete: the
    /// selected characters of the text being edited, the chosen nodes
    /// with the Shape tool, the selected guidelines or objects.
    pub fn can_delete(&self) -> bool {
        if self.editing_text() {
            return self.text_selection_active();
        }
        self.nodes_chosen() || !self.selected_guides.is_empty() || !self.selection.is_empty()
    }

    /// The toolbar's Delete button (#1611): what the Delete key does to
    /// the selection, for a screen with no keyboard.
    pub fn delete_command(&mut self) {
        if self.editing_text() {
            if self.text_selection_active() {
                self.text_delete_forward();
            }
        } else if self.tool == Tool::Shape && self.delete_chosen_segment() {
            // A segment clicked on goes, as the Delete key takes it: the
            // menu row and a key of the user's own for Delete took its end
            // node instead (#6829).
        } else if self.nodes_chosen() {
            self.delete_selected_nodes();
        } else if !self.selected_guides.is_empty() && self.selection.is_empty() {
            if !self.delete_selected_guides() {
                self.status = crate::i18n::tr("status.guideline_locked");
            }
        } else {
            self.delete_selection();
        }
    }

    pub fn select_all(&mut self) {
        // With facing pages the whole spread shown is taken (#3744).
        if self.focus_shape_on_page().is_none() {
            self.adopt_whole_spread();
        }
        let ids = self.selectable_ids();
        self.select(ids);
    }

    pub fn copy(&mut self) {
        let shapes = self.selected_shapes();
        if !shapes.is_empty() {
            let doc = self.doc();
            let layers = shapes
                .iter()
                .map(|s| {
                    let top = doc.top_level_of(s.id)?;
                    doc.locate(top).ok().map(|(layer, _)| layer)
                })
                .collect();
            let from = CopiedFrom {
                drawing: self.engine.instance(),
                layers,
                picked: self.picked_layer,
            };
            self.clipboard = Some(Clipboard {
                shapes,
                styles: self.doc().object_styles.clone(),
                symbols: self.doc().symbols.clone(),
                system: Default::default(),
                guides: Vec::new(),
                page_center: Some(self.page_rect().center()),
                from: Some(from),
            });
            self.status = crate::i18n::trf(
                "status.objects_copied",
                &[("n", &self.selection.len().to_string())],
            );
        }
    }

    pub fn cut(&mut self) {
        // While a text is being edited: its selected characters (#1377).
        if self.editing_text() {
            self.text_cut();
            return;
        }
        // Guidelines selected and no objects: they go (#376).
        if self.selection.is_empty() && self.copy_selected_guides() {
            self.delete_selected_guides();
            return;
        }
        self.copy_with_system();
        self.delete_selection();
    }

    pub fn paste(&mut self) {
        let Some(cb) = self.clipboard.clone() else {
            return;
        };
        if !cb.guides.is_empty() && cb.shapes.is_empty() {
            self.paste_guides(&cb.guides);
            return;
        }
        let Some(layer) = self.active_layer() else {
            return;
        };
        let mut ids = Vec::new();
        let mut cmds = Vec::new();
        let here = self.doc().object_styles.clone();
        let mut symbols = self.doc().symbols.clone();
        let had_symbols = symbols.len();
        let mut copies = Vec::new();
        for s in &cb.shapes {
            let id = self.engine.new_shape_id();
            let mut shape = reid(s.clone(), id, &mut self.engine);
            crate::styles::keep_links_to(&mut shape, &cb.styles, &here);
            crate::symbol_paste::bring(&mut shape, &cb.symbols, &mut symbols);
            ids.push(id);
            copies.push(shape);
        }
        // Symbols this drawing lacks come first, for the instances.
        for symbol in symbols.drain(had_symbols..) {
            cmds.push(Command::AddSymbol { symbol });
        }
        crate::textflow::relink_copies(&cb.shapes, &mut copies);
        self.unlink_foreign_blend_ends(&mut copies);
        // Copies of connected objects still in the drawing come with
        // their connectors (#476).
        // Only objects of this drawing count (the same id and identity):
        // another drawing's ids may name other objects here.
        let connectors = self.pasted_connector_copies(&cb.shapes, &copies);
        // Each copy goes back to the layer its object lies on (#5622).
        let homes = self.copied_layers(&cb, layer);
        let home_of: std::collections::HashMap<ShapeId, LayerId> =
            copies.iter().map(|s| s.id).zip(homes).collect();
        let mut copies: Vec<Shape> = copies.into_iter().chain(connectors).collect();
        // Copied from a page of another size: the same place from the
        // page's centre, as a page of another size is laid out round its
        // centre; kept from the corner, a copy from a small page landed
        // off to one side of a large one (#4755).
        if let Some(from) = cb.page_center {
            let d = self.page_rect().center() - from;
            if d.hypot() > 1e-9
                && !self.editing_clip_contents()
                && self.symmetry_edit.is_none()
            {
                let t = Affine::translate(d);
                for s in &mut copies {
                    s.transform = t * s.transform;
                }
            }
        }
        self.bring_into_edited_frame(&mut copies);
        let active = layer;
        // Pasted wholly beside the page, with the desktop taking such
        // objects: onto the desktop layer (#3100).
        let layer = match copies.iter().map(|s| s.bounds()).reduce(|a, b| a.union(b)) {
            Some(all) if !self.editing_clip_contents() && self.symmetry_edit.is_none() => {
                self.layer_beside_page(layer, all)
            }
            _ => layer,
        };
        let moved = layer;
        for shape in copies {
            // The desktop's say comes first; else the copy's own layer.
            let layer = home_of
                .get(&shape.id)
                .copied()
                .filter(|_| moved == active)
                .unwrap_or(moved);
            cmds.push(Command::AddShape { layer, shape });
        }
        // Pasted with an object of a merged group selected: into that
        // group, over the object, so the copies merge too (#4348).
        if let Some(reference) = self
            .selection
            .last()
            .copied()
            .filter(|id| self.merge_group_of(*id).is_some())
        {
            cmds.push(Command::PlaceBeside {
                shapes: ids.clone(),
                reference,
                in_front: true,
            });
        }
        if let Err(e) = self.engine.run_batch("Paste", &cmds) {
            self.status = e.to_string();
        }
        if self.settings.hyphens_when_pasting && !self.settings.custom_hyphens.is_empty() {
            crate::ui::writing_tools::apply_custom_hyphens(self, &ids);
        }
        self.select(ids.clone());
        if self.symmetry_edit.is_some() {
            self.join_symmetry(&ids);
        }
    }

    /// The layer each object of `cb` is pasted on (#5622): the one it
    /// was copied from, when that is in this drawing, shows on this page
    /// and can take objects; else `active`. A layer made active in the
    /// Objects docker after the copy takes them all, and so does the
    /// active one while a clip frame's contents or a symmetry are edited.
    fn copied_layers(&self, cb: &Clipboard, active: LayerId) -> Vec<LayerId> {
        let n = cb.shapes.len();
        let Some(from) = cb.from.as_ref().filter(|f| {
            f.drawing == self.engine.instance()
                && f.picked == self.picked_layer
                && !self.editing_clip_contents()
                && self.symmetry_edit.is_none()
        }) else {
            return vec![active; n];
        };
        let open: Vec<LayerId> = self
            .page_layers()
            .iter()
            .filter(|l| l.visible && !l.locked)
            .map(|l| l.id)
            .collect();
        (0..n)
            .map(|i| {
                from.layers
                    .get(i)
                    .copied()
                    .flatten()
                    .filter(|l| open.contains(l))
                    .unwrap_or(active)
            })
            .collect()
    }

    /// Objects about to be pasted while a clip frame's contents are
    /// edited go where the frame shows them (#2044): pasted where they
    /// were copied, away from the frame, they became contents the frame
    /// cut away whole, so the paste seemed to land outside the frame and
    /// showed nothing once the edit was finished. Objects that would lie
    /// wholly outside the frame's box are centred on it, together;
    /// objects reaching into the frame stay where they were copied.
    pub(crate) fn bring_into_edited_frame(&self, pasted: &mut [Shape]) {
        let Some(all) = pasted.iter().map(|s| s.bounds()).reduce(|a, b| a.union(b)) else {
            return;
        };
        let Some(d) = self.edited_frame_shift(all) else {
            return;
        };
        for s in pasted {
            s.transform_by(Affine::translate(d));
        }
    }

    /// How far objects of box `all` move to land in the clip frame whose
    /// contents are edited (see [`App::bring_into_edited_frame`]): `None`
    /// when no frame is edited or they reach into it already. Options >
    /// Clip Frames > Auto-center has the say: with Never they stay where
    /// they were copied, with Always they are centred (#5058).
    fn edited_frame_shift(&self, all: Rect) -> Option<kurbo::Vec2> {
        use crate::settings::AutoCenter;
        if !self.editing_clip_contents() {
            return None;
        }
        let auto = self.settings.clip_frame.auto_center;
        if auto == AutoCenter::Never {
            return None;
        }
        let frame = self
            .clip_frame_edit
            .as_ref()
            .and_then(|(frame, _)| self.doc().find_shape(*frame))
            .map(|f| f.bounds())?;
        let finite = |r: Rect| [r.x0, r.y0, r.x1, r.y1].iter().all(|v| v.is_finite());
        if !finite(frame) || !finite(all) {
            return None;
        }
        if auto == AutoCenter::WhenOutside && all.intersect(frame).area() > 0.0 {
            return None;
        }
        Some(frame.center() - all.center())
    }

    /// Objects `ids` just pasted from another program (a picture, text)
    /// while a clip frame's contents are edited go where the frame shows
    /// them, in the step that pasted them, as copies made here do
    /// (#2044): they came in at the page centre or where the other
    /// program had them, and the frame cut them away whole.
    pub(crate) fn bring_pasted_into_edited_frame(&mut self, ids: &[ShapeId]) {
        let Some(all) = ids
            .iter()
            .filter_map(|id| self.doc().find_shape(*id))
            .map(|s| s.bounds())
            .reduce(|a, b| a.union(b))
        else {
            return;
        };
        let Some(d) = self.edited_frame_shift(all) else {
            return;
        };
        let cmd = Command::TransformShapes {
            shapes: ids.to_vec(),
            transform: Affine::translate(d),
        };
        if let Err(e) = self.engine.amend(&cmd) {
            self.status = e.to_string();
        }
    }

    /// The repeat of the last Duplicate ends once its copies are no
    /// longer exactly the selection (a click elsewhere, Esc, another
    /// object picked): the next Duplicate places the copy by the
    /// duplicate offset again, as in the reference program (#1494).
    /// Checked after every frame.
    pub fn forget_duplicate_unless_selected(&mut self) {
        let copies_selected = self.last_duplicate.len() == self.selection.len()
            && self
                .last_duplicate
                .iter()
                .all(|(_, c)| self.selection.contains(c));
        if !copies_selected && !self.last_duplicate.is_empty() {
            let pairs = std::mem::take(&mut self.last_duplicate);
            self.forgotten_duplicate =
                Some((pairs, self.engine.revision(), self.selection.clone()));
        }
        let guides_selected = self.last_guide_duplicate.as_ref().is_some_and(|d| {
            self.selection.is_empty()
                && d.page == self.page
                && d.pairs.len() == self.selected_guides.len()
                && d.pairs
                    .iter()
                    .all(|(_, c)| self.selected_guides.contains(c))
        });
        if !guides_selected {
            self.last_guide_duplicate = None;
        }
    }

    /// Undo right after the copies of the last Duplicate were deselected,
    /// with nothing changed since: they are selected again and the next
    /// Duplicate repeats what was done to them, as before the deselect;
    /// no step of the drawing is undone (#1494).
    fn undo_duplicate_deselect(&mut self) -> bool {
        let Some((pairs, revision, then)) = self.forgotten_duplicate.take() else {
            return false;
        };
        let copies: Vec<ShapeId> = pairs.iter().map(|(_, c)| *c).collect();
        let doc = self.engine.document();
        let all_there = pairs
            .iter()
            .all(|(o, c)| doc.find_shape(*o).is_some() && doc.find_shape(*c).is_some());
        if revision != self.engine.revision()
            || self.selection != then
            || !all_there
            || copies.is_empty()
        {
            return false;
        }
        self.select(copies);
        self.last_duplicate = pairs;
        self.status = crate::i18n::tr("status.duplicate_reselected");
        true
    }

    /// The clip frame `id` is among the contents of, the innermost one;
    /// `None` for an object outside every frame and for a frame's own
    /// outline.
    fn clip_frame_holding(&self, id: ShapeId) -> Option<ShapeId> {
        fn holds(s: &Shape, id: ShapeId) -> bool {
            s.id == id
                || match &s.kind {
                    ShapeKind::Group { children } => children.iter().any(|c| holds(c, id)),
                    ShapeKind::ClipFrame { frame, contents } => {
                        holds(frame, id) || contents.iter().any(|c| holds(c, id))
                    }
                    _ => false,
                }
        }
        let doc = self.doc();
        doc.ancestors(id).into_iter().rev().find(|a| {
            matches!(
                doc.find_shape(*a).map(|s| &s.kind),
                Some(ShapeKind::ClipFrame { contents, .. })
                    if contents.iter().any(|c| holds(c, id))
            )
        })
    }

    /// Edit > Duplicate (Ctrl+D): [`duplicate`](Self::duplicate), which
    /// Edit > Repeat then does again. It was not noted, so Repeat went
    /// back to an older action, such as the last drag.
    pub fn duplicate_again(&mut self) {
        let before = self.selection.clone();
        let last = self.engine.last_step_id();
        self.duplicate();
        if self.engine.last_step_id() != last && !self.selection.is_empty() {
            self.note_repeatable_from(Repeatable::Duplicate, before);
        }
    }

    /// The copies selected were moved and turned about their own middle,
    /// one after the other: the turn and how far the middle went. The two
    /// taken as one turn go round a point halfway, so with a half turn the
    /// next copy landed back on the original (#6966).
    fn moved_and_turned(&self, step: Affine) -> Option<(Affine, Vec2)> {
        if self.moved_rotation_center().is_some() {
            return None;
        }
        let turn = rotation_about(step, Point::ZERO)?;
        let (mut moved, mut turned) = (Vec2::ZERO, false);
        let mut at = self.engine.last_step_id();
        while let Some((_, e)) = at.and_then(|id| self.repeatables.iter().rev().find(|(i, _)| *i == id)) {
            if !same_objects(&e.before, &self.selection) || !same_objects(&e.after, &self.selection) {
                break;
            }
            match &e.action {
                Repeatable::Transform { transform, before } => {
                    let c = before.center();
                    let to = *transform * c;
                    if rotation_about(*transform, c).is_some() {
                        if (to - c).hypot() > 1e-6 {
                            return None;
                        }
                        turned = true;
                    } else if transform_kind(&e.action) == Some(0) {
                        moved += to - c;
                    } else {
                        return None;
                    }
                }
                _ => {}
            }
            at = at.and_then(|id| self.engine.step_below(id));
        }
        (turned && moved.hypot() > 1e-9).then_some((turn, moved))
    }

    pub fn duplicate(&mut self) {
        self.forget_duplicate_unless_selected();
        // Guidelines selected and no objects: the guidelines (#376).
        if self.selection.is_empty() && self.duplicate_selected_guides() {
            return;
        }
        let shapes = self.selected_shapes();
        let Some(layer) = self.active_layer() else {
            return;
        };
        // The copies of the last Duplicate still selected: each new copy
        // takes the step from its original to it (the offset, or what was
        // done to the copy since).
        let step_of = |id: ShapeId| -> Option<Affine> {
            let (orig, _) = self.last_duplicate.iter().find(|(_, c)| *c == id)?;
            let o = self.doc().find_shape(*orig)?;
            let c = self.doc().find_shape(id)?;
            (o.transform.determinant().abs() > 1e-12).then(|| c.transform * o.transform.inverse())
        };
        let steps: Vec<Option<Affine>> = shapes.iter().map(|s| step_of(s.id)).collect();
        // Copies made in place and not changed since: the offset (#3520).
        let untouched = |m: &Option<Affine>| {
            m.is_some_and(|m| {
                m.as_coeffs()
                    .iter()
                    .zip(Affine::IDENTITY.as_coeffs())
                    .all(|(a, b)| (a - b).abs() < 1e-9)
            })
        };
        let smart = !self.last_duplicate.is_empty()
            && self.selection.len() == self.last_duplicate.len()
            && steps.iter().all(Option::is_some)
            && !(self.last_duplicate_in_place && steps.iter().all(untouched));
        let turn_and_move = steps.first().copied().flatten().filter(|_| smart).and_then(|first| {
            // Not changed since the last Duplicate: what that one did.
            let last = self
                .last_duplicate_turn
                .filter(|(id, _, _)| *id == self.engine.last_step_id())
                .map(|(_, turn, moved)| (turn, moved));
            last.or_else(|| self.moved_and_turned(first))
        });
        let steps: Vec<Option<Affine>> = match (turn_and_move, self.selection_bounds()) {
            (Some((turn, moved)), Some(b)) => {
                let c = b.center().to_vec2();
                let m = Affine::translate(c + moved) * turn * Affine::translate(-c);
                vec![Some(m); steps.len()]
            }
            _ => steps,
        };
        let mut ids = Vec::new();
        let mut copies = Vec::new();
        let mut pairs = Vec::new();
        for (s, step) in shapes.iter().zip(steps) {
            let id = self.engine.new_shape_id();
            let mut shape = reid(s.clone(), id, &mut self.engine);
            let step = match step {
                Some(m) if smart => m,
                _ => Affine::translate(self.duplicate_offset),
            };
            shape.transform_by(step);
            ids.push(id);
            pairs.push((s.id, id));
            copies.push(shape);
        }
        crate::textflow::relink_copies(&shapes, &mut copies);
        // A copy of a connected object comes with its connector (#476).
        let originals: Vec<ShapeId> = shapes.iter().map(|s| s.id).collect();
        let connectors = self.connector_copies(&originals, &copies);
        let mut cmds: Vec<Command> = copies
            .into_iter()
            .chain(connectors)
            .map(|shape| Command::AddShape { layer, shape })
            .collect();
        if cmds.is_empty() {
            return;
        }
        // A copy of an object of a merged group stays in that group, just
        // over its original, and merges with the others (#4348). So does
        // a copy of an object inside the group in focus: put on the
        // layer, it was outside the focus, faded and out of reach until
        // focus mode was left (#5105).
        let focus = self.focus_target();
        let in_focus = |orig: ShapeId| {
            focus.is_some_and(|f| f != orig && self.doc().ancestors(orig).contains(&f))
        };
        for (orig, copy) in &pairs {
            if self.merge_group_of(*orig).is_some() || in_focus(*orig) {
                cmds.push(Command::PlaceBeside {
                    shapes: vec![*copy],
                    reference: *orig,
                    in_front: true,
                });
            } else if let Some(frame) = self.clip_frame_holding(*orig) {
                // A copy of an object picked inside a clip frame stays
                // among the frame's contents (#5612).
                cmds.push(Command::PlaceInside {
                    contents: vec![*copy],
                    frame,
                });
            }
        }
        if let Err(e) = self.engine.run_batch("Duplicate", &cmds) {
            self.status = e.to_string();
        }
        self.carry_pivots(&pairs);
        self.select(ids.clone());
        self.last_duplicate = pairs;
        self.last_duplicate_in_place = false;
        self.last_duplicate_turn =
            turn_and_move.map(|(turn, moved)| (self.engine.last_step_id(), turn, moved));
        self.forgotten_duplicate = None;
        if self.symmetry_edit.is_some() {
            self.join_symmetry(&ids);
        }
    }

    /// Copies take the centre of rotation moved for their originals, at
    /// the same place of each copy (or of the copies' box): a copy made
    /// with Duplicate and turned, then repeated, goes on round the point
    /// the original was turned about. The copies turned
    /// about the middle of their box (#2375, #2376).
    fn carry_pivots(&mut self, pairs: &[(ShapeId, ShapeId)]) {
        for (orig, copy) in pairs {
            if let Some(local) = self.pivots.single.get(orig).copied() {
                self.pivots.single.insert(*copy, local);
            }
        }
        let mut originals: Vec<ShapeId> = pairs.iter().map(|(o, _)| *o).collect();
        originals.sort();
        if let Some(uv) = self.pivots.several.get(&originals).copied() {
            let mut copies: Vec<ShapeId> = pairs.iter().map(|(_, c)| *c).collect();
            copies.sort();
            self.pivots.several.insert(copies, uv);
        }
    }

    /// What Object > Group puts in the group: the selection, and the
    /// start and end objects of its blends. A click selects a blend's
    /// start or end object alone, and the blend is grouped with both
    /// (#1842).
    fn group_members(&self) -> Vec<ShapeId> {
        let mut out = self.selection.clone();
        for (start, e) in self.selected_blends() {
            let end = match e {
                tracedraw_core::live::Effect::Blend { end_id, .. } => end_id,
                _ => None,
            };
            for id in std::iter::once(start).chain(end) {
                if !out.contains(&id) && self.doc().shape(id).is_ok() {
                    out.push(id);
                }
            }
        }
        out
    }

    /// Object > Group can run: two objects or more are selected, or a
    /// blend (its start and end objects).
    pub fn can_group(&self) -> bool {
        self.selection.len() > 1 || self.group_members().len() > 1
    }

    pub fn group_selection(&mut self) {
        let shapes = self.group_members();
        if shapes.len() < 2 {
            return;
        }
        // Objects inside a group are grouped there (#6237): the new group
        // is found among that group's objects.
        let first = shapes.first().copied();
        let parent = first.and_then(|id| self.doc().ancestors(id).last().copied());
        self.selection.clear();
        self.run(Command::Group { shapes });
        let inner = parent.and_then(|p| match &self.doc().find_shape(p)?.kind {
            ShapeKind::Group { children } => children
                .iter()
                .filter(|s| match &s.kind {
                    ShapeKind::Group { children } => children.iter().any(|c| Some(c.id) == first),
                    _ => false,
                })
                .map(|g| g.id)
                .next(),
            _ => None,
        });
        let group = inner.or_else(|| {
            self.page_layers()
                .into_iter()
                .flat_map(|l| &l.shapes)
                .filter(|s| matches!(s.kind, ShapeKind::Group { .. }))
                .max_by_key(|s| s.id)
                .map(|g| g.id)
        });
        if let Some(g) = group {
            self.selection = vec![g];
        }
    }

    /// Ungroup: the selected groups, and the selected clip frames whose
    /// frame is a group, which come apart into one clip frame per object
    /// of the frame (#1605). The members come out selected.
    pub fn ungroup_selection(&mut self) {
        let groups: Vec<ShapeId> = self
            .selected_shapes()
            .iter()
            .filter(|s| matches!(s.kind, ShapeKind::Group { .. }) || s.is_clip_frame_of_group())
            .map(|s| s.id)
            .collect();
        if groups.is_empty() {
            return;
        }
        // The members come out selected: a group's objects, and a clip
        // frame's pieces (the clip frame itself and the new ones beside
        // it). The group's objects are new on the layer too, so the
        // objects added are taken once, each id selected once.
        let before = self.top_level_ids();
        let mut members: Vec<ShapeId> = Vec::new();
        for s in self.selected_shapes() {
            match &s.kind {
                ShapeKind::Group { children } => members.extend(children.iter().map(|c| c.id)),
                ShapeKind::ClipFrame { .. } if s.is_clip_frame_of_group() => members.push(s.id),
                _ => {}
            }
        }
        self.selection.clear();
        // A group's drop shadow stays where it showed (#3831): it was the
        // group's own, cast by all its objects together, and went with the
        // group. It comes out as the bitmap Break Drop Shadow Apart makes,
        // just behind the group's objects, in the same undo step.
        let mut shadows = Vec::new();
        for g in &groups {
            let Some(s) = self
                .doc()
                .shape_on_page(*g)
                .filter(|s| s.shadow.is_some_and(|sh| sh.opacity > 0.0))
            else {
                continue;
            };
            let Ok((layer, _)) = self.doc().locate(*g) else {
                continue;
            };
            if let Some(bitmap) = self.shadow_bitmap(&s) {
                let id = bitmap.id;
                shadows.push(Command::AddShape {
                    layer,
                    shape: bitmap,
                });
                shadows.push(Command::PlaceBeside {
                    shapes: vec![id],
                    reference: *g,
                    in_front: false,
                });
            }
        }
        if shadows.is_empty() {
            for g in groups {
                self.run(Command::Ungroup { group: g });
            }
        } else {
            shadows.extend(groups.into_iter().map(|group| Command::Ungroup { group }));
            if let Err(e) = self.engine.run_batch("Ungroup", &shadows) {
                self.status = e.to_string();
            }
        }
        let mut have: std::collections::HashSet<ShapeId> = members.iter().copied().collect();
        for id in self.added_top_level_ids(&before) {
            if have.insert(id) {
                members.push(id);
            }
        }
        self.doc().retain_existing(&mut members);
        self.select(members);
    }

    /// The ids of the objects on the drawing's layers (not inside groups
    /// or clip frames), to tell the objects a command added.
    pub(crate) fn top_level_ids(&self) -> std::collections::HashSet<ShapeId> {
        self.doc()
            .pages
            .iter()
            .flat_map(|p| &p.layers)
            .flat_map(|l| &l.shapes)
            .map(|s| s.id)
            .collect()
    }

    /// The objects on the drawing's layers that were not there in
    /// `before` (the ids [`Self::top_level_ids`] gave), in the drawing's
    /// order: what a command added, or brought out of a group or a clip
    /// frame.
    pub(crate) fn added_top_level_ids(
        &self,
        before: &std::collections::HashSet<ShapeId>,
    ) -> Vec<ShapeId> {
        self.doc()
            .pages
            .iter()
            .flat_map(|p| &p.layers)
            .flat_map(|l| &l.shapes)
            .map(|s| s.id)
            .filter(|id| !before.contains(id))
            .collect()
    }

    /// Convert to Curves: shapes and text become curves; a table becomes a
    /// group of curves (cell fills, borders, text), a dimension a group of
    /// its lines, arrowheads and label as curves, and a symbol instance
    /// a group of its symbol's objects as curves. An envelope, perspective
    /// or distortion becomes part of the curves (#647). Bitmaps are left as
    /// they are, with a note in the status bar.
    pub fn convert_to_curves(&mut self) {
        // Options > Edit > Convert the copies of Grid and Transform too
        // (#5373): such objects are flattened into their copies first,
        // then every piece becomes curves, as one undo step.
        let copies = self.settings.curves_with_copies
            && self.selected_shapes().iter().any(|s| {
                s.effects.iter().any(|e| {
                    matches!(
                        e,
                        tracedraw_core::live::Effect::Transform { .. }
                            | tracedraw_core::live::Effect::Grid { .. }
                    )
                })
            });
        if copies {
            let mark = self.engine.begin_group();
            self.flatten_effects();
            self.convert_selection_to_curves(true);
            self.engine.end_group(mark, "Convert To Curves");
            return;
        }
        self.convert_selection_to_curves(true);
    }

    /// [`App::convert_to_curves`]; `bake` false keeps the outline warps
    /// live (the Shape tool converting an object to edit its nodes).
    pub(crate) fn convert_selection_to_curves(&mut self, bake: bool) {
        let shapes = self.selected_shapes();
        self.convert_shapes_to_curves(shapes, bake);
    }

    /// [`App::convert_selection_to_curves`] for `shapes`, one undo step.
    pub(crate) fn convert_shapes_to_curves(&mut self, shapes: Vec<Shape>, bake: bool) {
        let symbols = self.doc().symbols.clone();
        let mut cmds = Vec::new();
        for s in &shapes {
            // A dimension becomes a group of plain curves (#640).
            if bake {
                if let Some(mut c) = self.dimension_curves_commands(s) {
                    cmds.append(&mut c);
                    continue;
                }
            }
            let engine = &mut self.engine;
            let mut next_id = || engine.new_shape_id();
            let c = if bake {
                s.converted_to_curves(&symbols, &mut next_id)
            } else {
                s.curves_kind(&symbols, &mut next_id)
                    .map(|kind| Shape { kind, ..s.clone() })
            };
            let Some(c) = c else {
                continue;
            };
            cmds.push(Command::SetShapeKind {
                shape: s.id,
                kind: c.kind,
            });
            if c.effects != s.effects || c.parked_effects != s.parked_effects {
                cmds.push(Command::SetEffectStack {
                    shape: s.id,
                    effects: c.effects,
                    parked: c.parked_effects,
                });
            }
        }
        if shapes
            .iter()
            .any(|s| matches!(s.kind, ShapeKind::Bitmap { .. }))
        {
            self.status = crate::i18n::tr("status.bitmap_not_curves");
        }
        if !cmds.is_empty() {
            if let Err(e) = self.engine.run_batch("Convert To Curves", &cmds) {
                self.status = e.to_string();
            }
        }
    }

    /// Something selected that Convert to Curves would change.
    pub fn can_convert_to_curves(&self) -> bool {
        // A Grid's or Transform's copies count with the option (#5373).
        if self.settings.curves_with_copies {
            return *self.from_selection("converts_to_curves_copies", |shapes| {
                shapes.iter().any(|s| {
                    s.converts_to_curves()
                        || s.has_outline_warp()
                        || crate::dimensions::is_dimension(s)
                        || s.effects.iter().any(|e| {
                            matches!(
                                e,
                                tracedraw_core::live::Effect::Transform { .. }
                                    | tracedraw_core::live::Effect::Grid { .. }
                            )
                        })
                })
            });
        }
        *self.from_selection("converts_to_curves", |shapes| {
            shapes.iter().any(|s| {
                s.converts_to_curves() || s.has_outline_warp() || crate::dimensions::is_dimension(s)
            })
        })
    }

    /// Order: 0 = to front, 1 = forward one, 2 = back one, 3 = to back.
    pub fn order(&mut self, op: u8) {
        let cmds = self.order_commands(op);
        self.run_order(cmds);
    }

    /// To Front of Page (`front`) or To Back of Page: the selected objects
    /// to the front or back of their layers, and a master layer holding
    /// one of them in front of the page's own layers or behind them, so a
    /// master object can come over the page's objects (#1132).
    pub fn order_page(&mut self, front: bool) {
        let doc = self.doc();
        let mut cmds = Vec::new();
        for id in &self.selection {
            let Ok((layer, _)) = doc.locate(*id) else {
                continue;
            };
            let master = doc.master.iter().find(|l| l.id == layer);
            let moves = master.is_some_and(|l| l.in_front != front);
            let set = Command::SetLayerInFront {
                layer,
                in_front: front,
            };
            if moves && !cmds.contains(&set) {
                cmds.push(set);
            }
        }
        cmds.extend(self.order_commands(if front { 0 } else { 3 }));
        self.run_order(cmds);
    }

    fn run_order(&mut self, cmds: Vec<Command>) {
        if !cmds.is_empty() {
            if let Err(e) = self.engine.run_batch("Order", &cmds) {
                self.status = e.to_string();
            }
        }
    }

    /// The moves of [`Self::order`]: 0 to the front of the layer, 1 one
    /// forward, 2 one back, else to the back. The selected objects of a
    /// layer keep their order among themselves: to the back the lowest
    /// goes first to the very bottom, the next just above it, and so on.
    /// Moved one by one in the order they were picked, objects already at
    /// the bottom stayed while the others went beneath them one after the
    /// other, turning their order round (#6585).
    fn order_commands(&self, op: u8) -> Vec<Command> {
        let doc = self.doc();
        // The selected objects of each layer, by their place in it.
        let mut by_layer: Vec<(tracedraw_core::LayerId, Vec<(usize, ShapeId)>)> = Vec::new();
        for id in &self.selection {
            if let Ok((layer_id, idx)) = doc.locate(*id) {
                match by_layer.iter_mut().find(|(l, _)| *l == layer_id) {
                    Some((_, v)) => v.push((idx, *id)),
                    None => by_layer.push((layer_id, vec![(idx, *id)])),
                }
            }
        }
        let mut cmds = Vec::new();
        for (layer_id, mut picked) in by_layer {
            let Ok(layer) = doc.layer(layer_id) else {
                continue;
            };
            picked.sort();
            picked.dedup();
            // The layer's order as the moves change it.
            let mut order: Vec<ShapeId> = layer.shapes.iter().map(|s| s.id).collect();
            let len = order.len();
            let n = picked.len();
            // The moves, each with the place it goes to: the top ones first
            // when going up, the bottom ones first when going down, so one
            // moved does not pass another of the selection.
            let moves: Vec<(ShapeId, usize)> = match op {
                0 => picked
                    .iter()
                    .enumerate()
                    .rev()
                    .map(|(k, &(_, id))| (id, len - n + k))
                    .collect(),
                1 => picked
                    .iter()
                    .rev()
                    .map(|&(idx, id)| (id, (idx + 1).min(len.saturating_sub(1))))
                    .collect(),
                2 => picked
                    .iter()
                    .map(|&(idx, id)| (id, idx.saturating_sub(1)))
                    .collect(),
                _ => picked
                    .iter()
                    .enumerate()
                    .map(|(k, &(_, id))| (id, k))
                    .collect(),
            };
            // One forward or back, an object stops below (above) the one
            // of the selection that moved before it: the run moves as one.
            let mut last: Option<usize> = None;
            for (id, target) in moves {
                let Some(now) = order.iter().position(|s| *s == id) else {
                    continue;
                };
                let target = match (op, last) {
                    (1, Some(l)) => target.min(l.saturating_sub(1)).max(now),
                    (2, Some(l)) => target.max(l + 1).min(now),
                    _ => target,
                };
                last = Some(target);
                if now == target {
                    continue;
                }
                let s = order.remove(now);
                order.insert(target.min(order.len()), s);
                cmds.push(Command::Reorder {
                    shape: id,
                    layer: layer_id,
                    index: target,
                });
            }
        }
        cmds
    }

    pub fn apply_fill(&mut self, fill: Fill) {
        self.apply_fill_as(fill, true);
    }

    /// A fill picked by dragging in a colour picker (Properties > Fill):
    /// while the button is held every change replaces the step the drag
    /// made before (one undo step for the whole drag), and the colour joins
    /// the document palette only when the button is let go
    /// (`end_live_fill`).
    pub fn apply_fill_live(&mut self, fill: Fill) {
        let mut color = match &fill {
            Fill::Solid(c) => Some(*c),
            _ => None,
        };
        if let Some((rev, c)) = self.live_fill {
            if rev == self.engine.revision() {
                let _ = self.engine.undo();
                // A non-uniform fill keeps the colour from before.
                color = color.or(c);
            }
        }
        let before = self.engine.revision();
        self.palette_hold = true;
        self.apply_fill_as(fill, false);
        self.palette_hold = false;
        let after = self.engine.revision();
        self.live_fill = (after != before).then_some((after, color));
    }

    /// The button is up: a fill dragged in a colour picker is done, and
    /// its colour joins the document palette as part of its step.
    pub fn end_live_fill(&mut self) {
        let Some((rev, color)) = self.live_fill.take() else {
            return;
        };
        if rev != self.engine.revision() {
            return;
        }
        if let Some(c) = color {
            self.add_ink_for(c);
            self.remember_color(c);
        }
    }

    /// Apply a fill; `remember`: its colour joins the document palette
    /// (and its ink the drawing) now.
    fn apply_fill_as(&mut self, fill: Fill, remember: bool) {
        if let Fill::Solid(c) = &fill {
            self.current_colors.0 = *c;
        }
        // Characters selected in the text being edited take the colour.
        if self.text_selection_active() {
            let used = match &fill {
                Fill::Solid(c) => Some(*c),
                _ => None,
            };
            if self.text_apply_fill(fill) && remember {
                if let Some(c) = used {
                    self.add_ink_for(c);
                    self.remember_color(c);
                }
            }
            return;
        }
        // So do characters chosen with the Shape tool (#1662).
        if self.chosen_chars_active() {
            let used = match &fill {
                Fill::Solid(c) => Some(*c),
                _ => None,
            };
            if self.chosen_chars_apply_fill(fill) && remember {
                if let Some(c) = used {
                    self.add_ink_for(c);
                    self.remember_color(c);
                }
            }
            return;
        }
        // With the Mesh Fill, Shape or Interactive Fill tool, a colour goes
        // to the chosen mesh nodes (#2506).
        if let Fill::Solid(c) = &fill {
            if matches!(
                self.tool,
                Tool::MeshFill | Tool::Shape | Tool::InteractiveFill
            ) && (self.color_mesh_node(*c) || self.color_color_point(*c))
            {
                return;
            }
        }
        // Characters selected in a table cell take the colour, not the
        // cell (#5484).
        if self.palette_goes_to_cells() {
            let used = match &fill {
                Fill::Solid(c) => Some(*c),
                _ => None,
            };
            if self.cell_chars_apply_fill(fill.clone()) {
                if let (Some(c), true) = (used, remember) {
                    self.add_ink_for(c);
                    self.remember_color(c);
                }
                return;
            }
        }
        // With the Table tool, a colour fills the selected cells; so it
        // does for cells chosen with the Pick or the Shape tool (#2707).
        if self.palette_goes_to_cells() && self.table_set_cell_fill(Some(fill.clone())) {
            return;
        }
        // A live fill chosen with Ctrl+click takes the colour alone
        // (#4300).
        if self.color_live_fill(&fill) {
            return;
        }
        // Monochrome bitmaps take the colour as their background.
        if let Fill::Solid(c) = &fill {
            if self.recolor_mono_bitmaps(false, *c) {
                return;
            }
        }
        if self.selection.is_empty() {
            self.request_default_change(crate::defaults::DefaultChange::Fill(fill));
        } else {
            let shapes = self.selection.clone();
            let used = match &fill {
                Fill::Solid(c) => Some(*c),
                _ => None,
            };
            let before = self.engine.revision();
            // A new mesh fill lies over each object's own box, where its
            // grid and nodes are drawn and edited (#2506).
            let fitted = match &fill {
                Fill::Mesh(m) => crate::copy_props::new_mesh_commands(m, &self.selected_shapes()),
                _ => Vec::new(),
            };
            if fitted.is_empty() {
                self.run(Command::SetFill { shapes, fill });
            } else if let Err(e) = self.run_batch_keeping_lines("Fill", &fitted) {
                self.status = e.to_string();
            }
            if let Some(c) = used.filter(|_| remember && self.engine.revision() != before) {
                self.add_ink_for(c);
                self.remember_color(c);
            }
        }
    }

    /// A spot colour from a colour book (a palette's spot colour) whose
    /// ink the drawing does not have yet: the ink joins the drawing's list,
    /// named as in the palette, as part of the step that applied it.
    pub fn add_ink_for(&mut self, c: Color) {
        let Color::Spot {
            ink,
            c: cc,
            m,
            y,
            k,
            ..
        } = c
        else {
            return;
        };
        if self.doc().ink(ink).is_some() {
            return;
        }
        let name = self
            .palettes
            .iter()
            .flat_map(|p| &p.colors)
            .find(|(_, pc)| matches!(pc, Color::Spot { ink: i, .. } if *i == ink))
            .map(|(n, _)| n.clone())
            .unwrap_or_else(|| format!("Spot {ink:08x}"));
        let mut inks = self.doc().inks.clone();
        inks.push(tracedraw_core::document::Ink {
            id: ink,
            name,
            cmyk: [cc, m, y, k],
        });
        let _ = self.engine.amend(&Command::SetInks { inks });
    }

    /// Add a colour to the document palette as a step of its own (its
    /// eyedropper, Add from selection); nothing when it is there already.
    /// Either way its swatch gets the white frame of the last colour used,
    /// so a colour picked again shows where it is (#1125).
    pub fn add_to_document_palette(&mut self, c: Color) {
        if let Some(i) = self.doc().palette.iter().position(|x| *x == c) {
            self.doc_palette_current = Some(i);
            return;
        }
        let mut colors = self.doc().palette.clone();
        colors.push(c);
        self.run(Command::SetDocumentPalette { colors });
        self.doc_palette_current = self.doc().palette.iter().position(|x| *x == c);
    }

    /// The uniform colours that `cmds` give fills and outlines join the
    /// document palette (see [`App::remember_color`]), in the step that
    /// gave them: whatever applied them, the Object Properties docker, the
    /// property bar, the Interactive Fill tool or an eyedropper. Only the
    /// palette and the colour panel added theirs, so the palette missed
    /// most of the colours used (#2378).
    pub fn remember_colors_of(&mut self, cmds: &[Command]) {
        use tracedraw_core::patch::{FillField, StrokeField};
        let mut colors = Vec::new();
        for cmd in cmds {
            match cmd {
                Command::SetFill {
                    fill: Fill::Solid(c),
                    ..
                } => colors.push(*c),
                Command::PatchFill {
                    fill: Fill::Solid(c),
                    fields,
                    ..
                } if fields.iter().any(|f| {
                    matches!(
                        f,
                        FillField::All | FillField::StartColor | FillField::EndColor
                    )
                }) =>
                {
                    colors.push(*c)
                }
                Command::SetStroke {
                    stroke: Some(st), ..
                } => colors.push(st.color),
                Command::PatchStroke { stroke, fields, .. }
                    if fields.contains(&StrokeField::Paint) =>
                {
                    colors.push(stroke.color)
                }
                _ => {}
            }
        }
        if colors.is_empty() || self.palette_hold {
            return;
        }
        // The swatch framed as the last used stays the one the caller
        // chose when every colour was there already.
        let current = self.doc_palette_current;
        let mut added = false;
        for c in colors {
            let len = self.doc().palette.len();
            self.remember_color(c);
            added |= self.doc().palette.len() > len;
        }
        if !added {
            self.doc_palette_current = current;
        }
    }

    /// The document palette collects the colours applied to objects; the addition joins the step that applied it.
    pub fn remember_color(&mut self, c: Color) {
        // A colour of the palette applied again: its swatch is the last
        // used (#1125).
        if let Some(i) = self.doc().palette.iter().position(|x| *x == c) {
            self.doc_palette_current = Some(i);
            return;
        }
        // A colour passed over while dragging in a picker waits for the
        // button to be let go (#6030).
        if self.palette_hold
            || !self.settings.palette.auto_update_document
            || matches!(c, Color::Registration)
        {
            return;
        }
        let mut colors = self.doc().palette.clone();
        colors.push(c);
        match self.engine.amend(&Command::SetDocumentPalette { colors }) {
            Ok(_) => self.doc_palette_current = Some(self.doc().palette.len() - 1),
            Err(e) => self.status = e.to_string(),
        }
    }

    /// An outline colour picked by dragging in a colour picker (the text
    /// outline swatch of Properties > Character): while the button is held
    /// every change replaces the step the drag made before, and the colour
    /// joins the document palette only when the button is let go
    /// (`end_live_stroke`), not every shade passed over (#6030).
    pub fn apply_outline_color_live(&mut self, c: Color) {
        if let Some((rev, _)) = self.live_stroke {
            if rev == self.engine.revision() {
                let _ = self.engine.undo();
            }
        }
        let before = self.engine.revision();
        self.palette_hold = true;
        self.apply_outline_color(Some(c));
        self.palette_hold = false;
        let after = self.engine.revision();
        self.live_stroke = (after != before).then_some((after, Some(c)));
    }

    pub fn apply_outline_color(&mut self, color: Option<Color>) {
        if let Some(c) = color {
            self.current_colors.1 = c;
        }
        // Characters selected in the text being edited take the outline.
        if self.text_selection_active() {
            if self.text_apply_outline_color(color) {
                if let Some(c) = color {
                    self.add_ink_for(c);
                    self.remember_color(c);
                }
            }
            return;
        }
        // So do characters chosen with the Shape tool (#1662).
        if self.chosen_chars_active() {
            if self.chosen_chars_apply_outline_color(color) {
                if let Some(c) = color {
                    self.add_ink_for(c);
                    self.remember_color(c);
                }
            }
            return;
        }
        // Characters selected in a table cell take it (#5484).
        if self.palette_goes_to_cells() && self.cell_chars_apply_outline_color(color) {
            if let Some(c) = color {
                self.add_ink_for(c);
                self.remember_color(c);
            }
            return;
        }
        // Chosen table cells take it on their borders (#2707).
        if self.palette_goes_to_cells() && self.table_set_cell_outline_color(color) {
            return;
        }
        // Monochrome bitmaps take the colour as their foreground.
        if let Some(c) = color {
            if self.recolor_mono_bitmaps(true, c) {
                return;
            }
        }
        if self.selection.is_empty() {
            self.request_default_change(crate::defaults::DefaultChange::OutlineColor(color));
        } else {
            // Only the colour changes: each object (and each object in a
            // group) keeps its own width, dash and the rest.
            let shapes = self.selection.clone();
            let cmd = match color {
                Some(c) => Command::PatchStroke {
                    shapes,
                    stroke: Stroke {
                        color: c,
                        ..Stroke::default()
                    },
                    fields: vec![tracedraw_core::patch::StrokeField::Paint],
                },
                None => Command::SetStroke {
                    shapes,
                    stroke: None,
                },
            };
            // Run as a command of its own, so Edit > Repeat repeats it on
            // the next objects selected (#4293).
            let step = self.engine.last_step_id();
            self.run(cmd);
            if self.engine.last_step_id() == step {
                return;
            }
            if let Some(c) = color {
                self.add_ink_for(c);
                self.remember_color(c);
            }
        }
    }

    /// The Colour panel with its fill and outline locked together: the
    /// selection gets `c` as its fill and as its outline colour, in one
    /// undo step.
    pub fn apply_fill_and_outline(&mut self, c: Color) {
        if self.selection.is_empty() {
            return;
        }
        let mark = self.engine.begin_group();
        self.apply_fill(Fill::Solid(c));
        self.apply_outline_color(Some(c));
        self.engine.end_group(mark, "Fill and Outline");
    }

    /// Swap Colors (Colour panel): each selected object's fill colour
    /// becomes its outline colour and its outline colour its solid fill,
    /// objects inside groups each on their own, in one undo step (see
    /// [`Command::SwapColors`], which walks the drawing once however many
    /// objects there are). The panel's current colours are left alone:
    /// they are not part of the drawing, so Undo could not give them back.
    pub fn swap_colors(&mut self) {
        // The objects of the selection that exist, gathered in one pass.
        let shapes: Vec<ShapeId> = self.selected_rc().iter().map(|s| s.id).collect();
        if shapes.is_empty() {
            return;
        }
        self.run(Command::SwapColors { shapes });
    }

    /// Swap Fills (Colour panel, #3770): two selected objects exchange
    /// the fills they show (a colour, a gradient, a pattern; a mesh is
    /// fitted to its new object), one undo step. Nothing with another
    /// number of objects selected.
    pub fn swap_fills(&mut self) {
        let shapes = self.selected_shapes();
        let [a, b] = shapes.as_slice() else {
            return;
        };
        let (sa, sb) = (
            crate::copy_props::properties_source(a),
            crate::copy_props::properties_source(b),
        );
        let (fa, fb) = (
            crate::copy_props::shown_fill(&sa),
            crate::copy_props::shown_fill(&sb),
        );
        let mut cmds = crate::copy_props::fill_commands(&fb, &sb, std::slice::from_ref(a));
        cmds.extend(crate::copy_props::fill_commands(&fa, &sa, std::slice::from_ref(b)));
        if let Err(e) = self.engine.run_batch("Swap Fills", &cmds) {
            self.status = e.to_string();
        }
    }

    /// Outline From Fill (Colour panel, #3770): each selected object's
    /// outline takes the colour of its own fill (the first colour of a
    /// gradient), objects inside groups each on their own, the outline's
    /// width and style kept; an object without an outline gets the
    /// default outline in that colour. Objects without a fill are left
    /// alone. One undo step.
    pub fn outline_from_fill(&mut self) {
        fn leaves(s: &Shape, out: &mut Vec<(ShapeId, Color)>) {
            if let ShapeKind::Group { children } = &s.kind {
                children.iter().for_each(|c| leaves(c, out));
                return;
            }
            let src = crate::copy_props::properties_source(s);
            if let Some(c) = crate::copy_props::shown_fill(&src).preview_color() {
                out.push((s.id, c));
            }
        }
        let mut found = Vec::new();
        for s in self.selected_shapes() {
            leaves(&s, &mut found);
        }
        let base = self
            .default_stroke()
            .unwrap_or_else(|| Stroke::new(Color::BLACK, 0.2));
        let cmds: Vec<Command> = found
            .into_iter()
            .map(|(id, c)| {
                let mut stroke = base.clone();
                stroke.color = c;
                stroke.fill = None;
                Command::PatchStroke {
                    shapes: vec![id],
                    stroke,
                    fields: vec![tracedraw_core::patch::StrokeField::Paint],
                }
            })
            .collect();
        if cmds.is_empty() {
            return;
        }
        if let Err(e) = self.engine.run_batch("Outline From Fill", &cmds) {
            self.status = e.to_string();
        }
    }

    /// Object > Thicker Outline and Thinner Outline (#2905): the
    /// selection's outline one step up or down the outline width list,
    /// as the wheel over the width box steps it, in the outline's unit.
    /// Thinner stops at the hairline (it never takes the outline off);
    /// thicker gives an object without an outline a hairline. Each object
    /// keeps its own colour and the rest of its outline.
    pub fn step_outline_width(&mut self, up: bool) {
        if self.selection.is_empty() {
            return;
        }
        let width = self
            .first_paint_target()
            .and_then(|s| s.stroke.as_ref().map(|k| k.width));
        if let Some(Some(w)) =
            crate::ui::propbar::outline_width_step(width, up, self.outline_units())
        {
            self.apply_outline_width(w);
        }
    }

    pub fn apply_outline_width(&mut self, width: f64) {
        if self.text_selection_active() {
            self.text_apply_outline_width(width);
            return;
        }
        if self.chosen_chars_active() {
            self.chosen_chars_apply_outline_width(width);
            return;
        }
        let shapes = self.selected_shapes();
        if shapes.is_empty() {
            self.request_default_change(crate::defaults::DefaultChange::OutlineWidth(width));
            return;
        }
        // Only the width changes: each object (and each object in a
        // group) keeps its own colour and the rest of its outline.
        let cmds = vec![Command::PatchStroke {
            shapes: shapes.iter().map(|s| s.id).collect(),
            stroke: Stroke {
                width,
                ..Stroke::default()
            },
            fields: vec![tracedraw_core::patch::StrokeField::Width],
        }];
        if let Err(e) = self.engine.run_batch("Outline Width", &cmds) {
            self.status = e.to_string();
        }
    }

    /// The symmetry being edited, when `cmds` move or scale it: a command
    /// that puts its effects back as they are now. While a symmetry is
    /// edited its mirror lines stay where they are as its object is moved,
    /// scaled or turned; out of edit mode they go with the object
    /// (`Shape::transform_by`).
    pub fn edited_lines_kept(&self, cmds: &[Command]) -> Option<Command> {
        let id = self.symmetry_edit?;
        cmds.iter()
            .any(|c| matches!(c, Command::TransformShapes { shapes, .. } if shapes.contains(&id)))
            .then(|| self.effects_as_now(id))
            .flatten()
    }

    /// [`Engine::run_batch`] keeping the edited symmetry's mirror lines
    /// in place (see [`App::edited_lines_kept`]), in the same undo step.
    pub fn run_batch_keeping_lines(
        &mut self,
        label: &'static str,
        cmds: &[Command],
    ) -> tracedraw_core::Result<()> {
        let keep = self.edited_lines_kept(cmds);
        self.engine.run_batch(label, cmds)?;
        if let Some(k) = keep {
            self.engine.amend(&k)?;
        }
        self.scale_effects_after(cmds);
        self.remember_colors_of(cmds);
        Ok(())
    }

    /// With Options > Edit "Scale effects with the object" on, the
    /// effects of the objects `cmds` just resized take the same factor, in
    /// the same Undo step.
    pub(crate) fn scale_effects_after(&mut self, cmds: &[Command]) {
        if !self.settings.effects_scale_with_object {
            return;
        }
        for cmd in cmds {
            let Command::TransformShapes { shapes, transform } = cmd else {
                continue;
            };
            // How much the area grows, as for an outline that scales with
            // its object: a move, turn or mirror gives 1.
            let factor = transform.determinant().abs().sqrt();
            let changed: Vec<ShapeId> = shapes
                .iter()
                .copied()
                .filter(|id| {
                    self.doc().find_shape(*id).is_some_and(|s| {
                        let mut scaled = s.clone();
                        scaled.scale_effects(factor);
                        scaled != *s
                    })
                })
                .collect();
            if changed.is_empty() {
                continue;
            }
            if let Err(e) = self.engine.amend(&Command::ScaleEffects {
                shapes: changed,
                factor,
            }) {
                self.status = e.to_string();
            }
        }
    }

    /// Put `id`'s live effects back as they are now (those switched off
    /// too), for a command that changes only the space an outline is
    /// written in, not where it is: a TransformShapes doing that would
    /// carry a symmetry's mirror lines away from the outline.
    pub fn effects_as_now(&self, id: ShapeId) -> Option<Command> {
        let s = self.doc().find_shape(id)?;
        Some(Command::SetEffectStack {
            shape: id,
            effects: s.effects.clone(),
            parked: s.parked_effects.clone(),
        })
    }

    pub fn transform_selection(&mut self, t: Affine) {
        if self.selection.is_empty() {
            return;
        }
        let shapes = self.selection.clone();
        let pivot = self.moved_rotation_center();
        // What follows the transform (the contents of an unlocked
        // PowerClip put back, hinted objects snapped to the pixels, the
        // text of linked frames flowed again) is part of it: one Undo
        // takes it all back.
        let mark = self.engine.begin_group();
        // Paragraph text takes a scale as a new frame (see text_frames.rs).
        if !self.transform_with_frames(&shapes, t) {
            self.run(Command::TransformShapes {
                shapes: shapes.clone(),
                transform: t,
            });
        }
        let label = self.engine.undo_label().unwrap_or("Transform");
        self.compensate_unlocked_clip_frames(&shapes, t);
        self.apply_hinting(&shapes);
        self.reflow_chains_of(&shapes);
        self.engine.end_group(mark, label);
        // A centre of rotation that was moved goes where the transform
        // takes it: several objects kept it as a place in their box, which
        // a turn about it moved away from the point they turned round
        // (#2353).
        if let Some(p) = pivot {
            self.set_pivot(t * p);
        }
    }

    /// Move the selection by `d`; with no object selected, the selected
    /// guidelines that are not locked (#781).
    pub fn nudge(&mut self, d: Vec2) {
        if self.selection.is_empty() {
            self.transform_selected_guides(Affine::translate(d), 0, "Nudge Guidelines");
            return;
        }
        let before = self.engine.revision();
        self.transform_selection(Affine::translate(d));
        // The next picture may draw again only the part the nudged
        // objects left and the part they cover now, as after a move with
        // the mouse (#4556); a small object nudged on a full page drew
        // the whole page again at every key press (#5005).
        let after = self.engine.revision();
        if after != before {
            self.raster.borrow_mut().move_commit = Some((before, after));
        }
    }

    pub fn mirror(&mut self, horizontal: bool) {
        let Some(b) = self.selection_bounds() else {
            return;
        };
        // Across the property bar's object origin when Options > Edit asks
        // for it (#6580), else across the centre.
        let c = if self.settings.mirror_from_origin {
            crate::ui::propbar::origin_point(b, self.object_origin)
        } else {
            b.center()
        };
        let t = if horizontal {
            Affine::translate((c.x, 0.0))
                * Affine::scale_non_uniform(-1.0, 1.0)
                * Affine::translate((-c.x, 0.0))
        } else {
            Affine::translate((0.0, c.y))
                * Affine::scale_non_uniform(1.0, -1.0)
                * Affine::translate((0.0, -c.y))
        };
        if !self.mirror_with_fitted_texts(t, horizontal) {
            self.transform_selection(t);
        }
    }

    /// Mirror the selection by `t` (a reflection, left to right when
    /// `horizontal`) when it holds texts fitted to a path: those mirror
    /// their path, not their letters, so they still read (#3255); the
    /// rest mirrors as usual, one step. False, doing nothing, without such
    /// texts. (A handle dragged across flips the letters instead, see
    /// `mirror_with_fitted_letters`, #4588.)
    pub(crate) fn mirror_with_fitted_texts(&mut self, t: Affine, horizontal: bool) -> bool {
        let (cmds, texts) = self.mirror_fitted_texts(t, horizontal);
        if texts.is_empty() {
            return false;
        }
        let all = self.selection.clone();
        let mark = self.engine.begin_group();
        let rest: Vec<ShapeId> = all
            .iter()
            .copied()
            .filter(|id| !texts.contains(id))
            .collect();
        if !rest.is_empty() {
            self.selection = rest;
            self.transform_selection(t);
        }
        if let Err(e) = self.engine.run_batch("Mirror", &cmds) {
            self.status = e.to_string();
        }
        self.engine.end_group(mark, "Mirror");
        self.selection = all;
        true
    }

    pub fn undo(&mut self) {
        // While a curve is drawn, a step of it goes first.
        if self.curve_undo_step() {
            return;
        }
        self.curve_steps.clear();
        self.leave_text_for_undo();
        if self.undo_duplicate_deselect() {
            return;
        }
        // Invert Selection or Select Similar just made (#2002).
        if self.undo_selection_step() {
            return;
        }
        let step = self.engine.last_step_id();
        // The creation step may remove the curve, so check its source layer
        // before swapping the document rather than looking it up afterwards.
        let resume_pen = self.pen_step_shown_on_current_page(step);
        let at = self.page_index_now();
        let before = self.engine.shared_document();
        let undone = match self.engine.undo() {
            Ok(l) => {
                self.status = crate::i18n::trf("status.undo_n", &[("l", l)]);
                true
            }
            Err(e) => {
                self.status = e.to_string();
                false
            }
        };
        self.engine.document().retain_existing(&mut self.selection);
        if undone {
            self.settle_page_after_history(at);
            self.clip_edit_across(step, true);
            // A curve taken up by an earlier undo goes; undoing a Pen or
            // Bezier step takes its curve up again (#631). A curve being
            // drawn otherwise stays.
            if self.curve.as_ref().is_some_and(|c| c.resumed) {
                self.curve = None;
            }
            if self.curve.is_none() && resume_pen {
                self.resume_pen_step(step, true);
            }
            self.sync_layer_ranges(None);
            self.select_changed_by_history(&before);
        }
    }

    pub fn redo(&mut self) {
        if self.curve_redo_step() {
            return;
        }
        // Nodes drawn on from a curve an undo took up replace what was
        // undone: there is nothing to redo while they are drawn (#631).
        if self.curve.as_ref().is_some_and(|c| c.resumed) && !self.curve_steps.undo.is_empty() {
            self.status = tracedraw_core::Error::NothingToRedo.to_string();
            return;
        }
        self.curve_steps.clear();
        if self.redo_selection_step() {
            return;
        }
        if self.engine.redo_label().is_some() {
            self.prepare_shared_layer_editing();
        }
        let at = self.page_index_now();
        let before = self.engine.shared_document();
        let redone = match self.engine.redo() {
            Ok(l) => {
                self.status = crate::i18n::trf("status.redo_n", &[("l", l)]);
                true
            }
            Err(e) => {
                self.status = e.to_string();
                false
            }
        };
        self.engine.document().retain_existing(&mut self.selection);
        if redone {
            self.settle_page_after_history(at);
            self.clip_edit_across(self.engine.last_step_id(), false);
            if self.curve.as_ref().is_some_and(|c| c.resumed) {
                self.curve = None;
            }
            if self.curve.is_none() {
                self.resume_pen_step(self.engine.last_step_id(), false);
            }
            self.sync_layer_ranges(None);
            self.select_changed_by_history(&before);
        }
    }

    /// After Undo or Redo (#4658): the objects the step changed, brought
    /// back or moved are selected, so the next edit goes on with them, as
    /// when they were changed. Objects only taken away select nothing new;
    /// a selection holding everything that changed, or inside it (a member
    /// of a group), stays, and so do layers picked in the Objects panel.
    /// Options > General > "Select what Undo changes" turns it off.
    fn select_changed_by_history(&mut self, before: &tracedraw_core::Document) {
        if !self.settings.undo_selects_changed
            || self.curve.is_some()
            || !self.selected_layers.is_empty()
        {
            return;
        }
        let doc = self.engine.shared_document();
        let changed: Vec<ShapeId> = self
            .selectable_ids()
            .into_iter()
            .filter(|id| before.find_shape(*id) != doc.find_shape(*id))
            .collect();
        if changed.is_empty() {
            return;
        }
        // What is selected stays when it holds everything that changed, or
        // lies inside it (a member of a group that changed).
        let tops: Vec<ShapeId> = self
            .selection
            .iter()
            .filter_map(|s| doc.top_level_of(*s))
            .collect();
        let holds = changed.iter().all(|c| tops.contains(c));
        let inside = !tops.is_empty() && tops.iter().all(|t| changed.contains(t));
        if !(holds || inside) {
            self.select(changed);
        }
    }

    /// Where the current page stands among the drawing's pages.
    fn page_index_now(&self) -> usize {
        self.doc()
            .pages
            .iter()
            .position(|p| p.id == self.page)
            .unwrap_or(0)
    }

    /// After Undo or Redo: when the step took away the page shown (Undo
    /// of Insert Page, Redo of Delete Page), the page now at its place
    /// becomes current, the last one past the end. The view stayed on a
    /// page that no longer existed, blank, and nothing drawn there was
    /// made.
    fn settle_page_after_history(&mut self, at: usize) {
        if self.doc().page(self.page).is_ok() {
            return;
        }
        let n = self.doc().pages.len();
        if n == 0 {
            return;
        }
        let idx = at.min(n - 1);
        self.page = self.doc().pages[idx].id;
        self.selection.clear();
        self.fit_pending = true;
    }

    // ----- files -------------------------------------------------------------

    /// A new drawing in its own tab, with the settings last used in the
    /// Create a New Document dialog.
    pub fn new_document(&mut self) {
        let name = self.next_untitled_name();
        let mut doc = self.settings.new_document.build(name);
        self.settings.document_defaults.apply(&mut doc);
        crate::styles::start_with_library(&mut doc, &self.settings.object_style_library);
        self.open_document(doc, None);
        self.status.clear();
    }

    /// File > New, Ctrl+N, the New button and the "+" tab: the Create a
    /// New Document dialog, unless it was turned off, then a new drawing
    /// with the last used settings.
    pub fn request_new_document(&mut self) {
        if self.settings.show_new_document_dialog {
            self.dialog = crate::ui::dialogs::Dialog::NewDocument(
                crate::new_document::NewDocState::from_settings(
                    &self.settings.new_document,
                    self.peek_untitled_name(),
                ),
            );
        } else {
            self.new_document();
        }
    }

    /// File > Open: several files can be picked at once (Ctrl or Shift
    /// in the dialog), each opening in a tab of its own (#4496).
    pub fn open_dialog(&mut self) {
        Self::open_file_dialog().pick_files(self, |app, paths| app.open_paths_in_turn(paths));
    }

    /// Open `paths` one after the other: each waits until the dialog the
    /// one before asked is answered (#4954).
    pub fn open_paths_in_turn(&mut self, paths: Vec<PathBuf>) {
        self.open_queue.extend(paths);
        self.open_next_queued();
    }

    /// Open the next file picked together when no dialog is waiting for
    /// an answer; true when one was opened.
    pub fn open_next_queued(&mut self) -> bool {
        let mut opened = false;
        while !self.closing_all && matches!(self.dialog, crate::ui::dialogs::Dialog::None) {
            let Some(p) = self.open_queue.pop_front() else {
                break;
            };
            self.open_path(p);
            opened = true;
        }
        opened
    }

    /// File > Open's dialog. Pictures are among what it opens, each a new
    /// drawing holding it (#2600); the dialog left them out, so a PNG or
    /// JPG could not be chosen there and the window stayed on the empty
    /// start screen (#2924).
    pub(crate) fn open_file_dialog() -> crate::files::Dialog {
        let all: Vec<&str> = OPEN_EXTENSIONS
            .iter()
            .chain(PICTURE_EXTENSIONS)
            .copied()
            .collect();
        // A .zip of drawings, or a .cdr sent as `name.cdr.zip` (#4435).
        let mut all = all;
        all.push("zip");
        crate::files::Dialog::new()
            .add_filter(crate::i18n::tr("file.all_supported"), &all)
            .add_filter(crate::i18n::tr("file.images"), PICTURE_EXTENSIONS)
            .add_filter("HPGL plotter (*.plt, *.hpgl)", &["plt", "hpgl", "hgl"])
            .add_filter("Text (*.txt, *.rtf, *.docx)", &["txt", "rtf", "docx"])
            .add_filter(
                crate::i18n::tr("file.spreadsheets"),
                &crate::spreadsheet_import::EXTENSIONS,
            )
            .add_filter("SVG (*.svg, *.svgz)", &["svg", "svgz"])
            .add_filter("PDF, AI (*.pdf, *.ai)", &["pdf", "ai"])
            .add_filter("PostScript (*.ps, *.eps, *.prn)", &["ps", "eps", "prn"])
            .add_filter("DXF (*.dxf)", &["dxf"])
            .add_filter("Windows Metafile (*.emf, *.wmf)", &["emf", "wmf"])
            .add_filter("Photoshop (*.psd, *.psb)", &["psd", "psb"])
            .add_filter(crate::i18n::tr("file.cdr_files"), &["cdr", "cdt", "cdrt"])
            .add_filter("ZIP (*.zip)", &["zip"])
            .add_filter(crate::i18n::tr("file.symbol_library"), &["csl"])
            .add_filter("CMX (*.cmx)", &["cmx"])
            .add_filter(
                "PageMaker (*.pmd, *.pm6, *.p65)",
                &crate::pmd_open::EXTENSIONS,
            )
            .add_filter("TraceDraw (*.tdraw)", &["tdraw"])
    }

    /// Open `path`, or show the drawing already open from it (read from
    /// it, or saved to it) instead of reading it into a second tab (#645).
    /// Every way of opening a file comes here; templates (always a new,
    /// untitled drawing, see [`App::open_as_template`]) and Revert read the
    /// file again.
    pub fn open_path(&mut self, path: PathBuf) {
        // A .zip chosen in File > Open (a .cdr sent as `name.cdr.zip`, or
        // drawings sent zipped) opens the drawings it is or holds (#4435).
        let inside = crate::drop_files::unpack_drawings(&path);
        if !inside.is_empty() {
            for p in inside {
                self.open_path(p);
            }
            return;
        }
        if !is_template_path(&path) {
            if let Some(i) = self.tab_with_file(&path) {
                self.switch_document(i);
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                self.status = crate::i18n::trf("status.already_open", &[("name", &name)]);
                self.settings.touch_recent(&path);
                self.settings.save();
                return;
            }
        }
        self.open_path_with_password(path, "");
    }

    /// A picture file opened (#2600): a new, untitled drawing named after
    /// the file whose page is the picture's size, the picture filling it
    /// at the resolution the file records, nothing to undo yet. A file
    /// that cannot be read leaves the new drawing out and says why.
    pub fn open_picture(&mut self, path: &std::path::Path) {
        let tabs = self.docs.len();
        let had = self.has_document();
        self.new_document();
        let title = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(App::untitled_name);
        let before = self.selection.clone();
        self.import_bitmap(path);
        let picture = self
            .selection
            .first()
            .copied()
            .filter(|_| self.selection != before);
        let Some(bounds) = picture.and_then(|_| self.selection_bounds()) else {
            // Not read: the status bar says why; the empty drawing goes.
            let status = std::mem::take(&mut self.status);
            if self.docs.len() > tabs {
                self.close_active_document();
            }
            if !had {
                self.show_welcome = true;
            }
            self.status = status;
            return;
        };
        let page = self.page;
        let cmds = [
            Command::SetTitle { title },
            Command::ResizePage {
                page,
                size: tracedraw_core::Size::new(bounds.width(), bounds.height()),
            },
            Command::TransformShapes {
                shapes: self.selection.clone(),
                transform: Affine::translate((-bounds.x0, -bounds.y0)),
            },
        ];
        if let Err(e) = self.engine.run_batch("Open", &cmds) {
            self.status = e.to_string();
        }
        // Opened, not edited: nothing to undo and nothing unsaved.
        let doc = self.doc().clone();
        self.engine.replace(doc);
        self.file = None;
        self.opened_from = None;
        self.show_welcome = false;
        self.fit_pending = true;
        self.settings.touch_recent(path);
        self.settings.save();
        self.status = crate::i18n::tr("status.opened");
    }

    /// Open `path` as a template: a new, untitled drawing even when the file
    /// is open already.
    pub fn open_as_template(&mut self, path: PathBuf) {
        let tabs = self.docs.len();
        self.open_path_with_password(path, "");
        if self.docs.len() > tabs {
            self.file = None;
            self.opened_from = None;
            self.show_welcome = false;
        }
    }

    /// The kind of file `path` holds, by its extension, except that an
    /// `.ai` file written as PostScript (the format's versions before the
    /// PDF-based ones) reads as EPS.
    pub(crate) fn file_kind(path: &std::path::Path) -> String {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ext == "ai" && crate::files::read(path).is_ok_and(|b| b.starts_with(b"%!")) {
            return "eps".into();
        }
        // A PDF named `.eps` or `.ps` (some drawings are handed out so):
        // the PostScript reader turned it down as "not a PostScript file",
        // and dropped on a drawing it did not come in (#4668).
        if (ext == "eps" || ext == "ps") && is_pdf_head(&crate::files::head(path, 1024)) {
            return "pdf".into();
        }
        // Print files: PostScript, often after a printer job header.
        if ext == "prn" {
            return "ps".into();
        }
        // Templates (`.cdt`, and `.cdrt` from recent versions) are
        // drawings of the same format; opened, they are untitled.
        if ext == "cdt" || ext == "cdrt" {
            return "cdr".into();
        }
        // Symbol libraries (#2709) are drawings of the same format that
        // hold symbols; the reader goes by the file's own header.
        if ext == "csl" {
            return "cdr".into();
        }
        // Every version of a desktop publishing file is read alike (#2822).
        if crate::pmd_open::is_pmd(&ext) {
            return "pmd".into();
        }
        ext
    }

    /// Open `path`; `password` opens a protected PDF (empty: none).
    /// The file File > Revert reads again: the drawing's own file, else
    /// the one it was read from in another format. A `.cdr` (or an SVG, a
    /// PDF...) opens with no file of its own, so that Save asks where, and
    /// Revert stayed greyed out for it (#3809).
    pub fn revert_path(&self) -> Option<PathBuf> {
        self.file.clone().or_else(|| self.opened_from.clone())
    }

    pub fn open_path_with_password(&mut self, path: PathBuf, password: &str) {
        let ext = Self::file_kind(&path);
        // A format kept closed by its maker (#2589): say how to bring the
        // drawing in, instead of a reading error.
        if closed_native_format(&ext) {
            self.status = closed_format_message(&path);
            return;
        }
        // A picture (a JPG or PNG opened with TraceDraw from the file
        // manager, #2600): a new drawing holding it.
        if PICTURE_EXTENSIONS.contains(&ext.as_str()) {
            self.open_picture(&path);
            return;
        }
        // A drawing read already off the interface's thread (#2849).
        let opened_read: Option<crate::opening::OpenRead> = match self.opened_read.take() {
            Some((p, read))
                if p == path && matches!(ext.as_str(), "tdraw" | "cdr" | "cmx" | "pdf" | "ai") =>
            {
                Some(read)
            }
            _ => None,
        };
        // A large drawing is read off the interface's thread, with a
        // window that shows how far it got (#2849); the open ends when
        // it is read ([`App::poll_opening`]). A `.cdr` or `.cmx` always:
        // 76 000 objects in a 5 MB file froze the window just the same
        // as a large picture did.
        // A damaged `.cdr` opened anyway is read here, where the flag that
        // says so is set (#4332).
        if matches!(ext.as_str(), "tdraw" | "cdr" | "cmx")
            && opened_read.is_none()
            && !(ext == "cdr" && self.open_damaged_anyway)
        {
            let from = if ext == "tdraw" && !self.settings.progress_every_file {
                crate::opening::BACKGROUND_FROM
            } else {
                0
            };
            if let Some(size) = crate::opening::wants_background_from(&path, from) {
                // Several drawings opened at once (File > Open with
                // Ctrl or Shift, a drop, a .zip): each waits for the one
                // being read, which went on to be dropped (#4496).
                if let Some(old) = &self.opening {
                    if old.path != path {
                        self.opening_next.push((path, password.to_string()));
                    }
                    return;
                }
                self.opening = Some(crate::opening::Opening::start(
                    path,
                    password.to_string(),
                    size,
                ));
                return;
            }
        }
        // A large file of another format is read on the interface's
        // thread: the window says it is being opened first
        // ([`App::poll_open_notice`]). Not a drawing read already off the
        // interface's thread: its notice dropped what was read, so the
        // file was read again and again, the two windows taking turns
        // (#4525).
        if ext != "tdraw"
            && ext != "pdf"
            && ext != "ai"
            && opened_read.is_none()
            && self.save_on_worker
            && self.open_noticed.as_ref() != Some(&path)
            && std::fs::metadata(&path)
                .is_ok_and(|m| m.len() >= crate::opening::BACKGROUND_FROM)
        {
            if self.open_notice.is_some() {
                self.open_notice_next.push((path, password.to_string()));
            } else {
                self.status =
                    crate::i18n::trf("status.opening", &[("p", &path.display().to_string())]);
                self.open_notice = Some((path, password.to_string(), 0));
            }
            return;
        }
        // A package's fonts, beside the drawing, before its text is laid
        // out (#852).
        if ext == "tdraw" {
            self.load_package_fonts(&path);
        }
        // Objects of a `.cdr` file left out because they could not be read.
        let mut unread = 0usize;
        let mut cdr_read_incomplete = false;
        let mut damaged: Option<String> = None;
        let mut shrunk = Vec::new();
        // A PDF opened as pictures, at this resolution (#2570).
        let mut pictures: Option<f64> = None;
        // The version of an opened `.cdr` file: saving keeps it.
        let mut cdr_version = None;
        let mut opened_version = None;
        // The format version of an opened `.tdraw` file: saving keeps it.
        let mut tdraw_version = None;
        let duotone_notice = self.settings.warnings.psd_duotone;
        let result = if ext == "svg" || ext == "svgz" {
            Self::read_svg_text(&path)
                .and_then(|text| {
                    tracedraw_io::svg_import::parse(
                        &text,
                        &mut tracedraw_core::id::IdSource::default(),
                    )
                })
                .map(|imported| {
                    let title = path
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(App::untitled_name);
                    let mut doc = App::localized_document(title, imported.size);
                    let mut ids = doc.ids().clone();
                    let n = imported.shapes.len();
                    for s in imported.shapes {
                        let shape = reid_with(s, &mut ids);
                        doc.pages[0].layers[0].shapes.push(shape);
                    }
                    doc.set_ids(ids);
                    (doc, opened_objects("SVG", n))
                })
        } else if ext == "psd" || ext == "psb" {
            crate::files::read(&path)
                .map_err(|e| e.to_string())
                .and_then(|bytes| {
                    let mut imported = tracedraw_io::psd::parse(
                        &bytes,
                        &mut tracedraw_core::id::IdSource::default(),
                    )?;
                    crate::bitmap_file::keep_psd_mode(&bytes, &mut imported.shapes);
                    Ok((imported, crate::bitmap_file::psd_is_duotone(&bytes)))
                })
                .map(|(imported, duotone)| {
                    let title = path
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(App::untitled_name);
                    for w in &imported.warnings {
                        log::warn!("psd: {w}");
                    }
                    let mut doc = App::localized_document(title, imported.size);
                    let mut ids = doc.ids().clone();
                    let n = imported.shapes.len();
                    for s in imported.shapes {
                        let shape = reid_with(s, &mut ids);
                        doc.pages[0].layers[0].shapes.push(shape);
                    }
                    doc.set_ids(ids);
                    // Its inks are not read: say so, with the option on
                    // (#3025).
                    let said = if duotone && duotone_notice {
                        format!("PSD: {n} layer(s). {}", crate::i18n::tr("status.psd_duotone"))
                    } else {
                        format!("PSD: {n} layer(s)")
                    };
                    (doc, said)
                })
        } else if ext == "emf" || ext == "wmf" {
            crate::files::read(&path)
                .map_err(|e| e.to_string())
                .and_then(|bytes| {
                    tracedraw_io::emf::parse(&bytes, &mut tracedraw_core::id::IdSource::default())
                })
                .map(|imported| {
                    let title = path
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(App::untitled_name);
                    for w in &imported.warnings {
                        log::warn!("metafile: {w}");
                    }
                    let mut doc = App::localized_document(title, imported.size);
                    let mut ids = doc.ids().clone();
                    let n = imported.shapes.len();
                    for s in imported.shapes {
                        let shape = reid_with(s, &mut ids);
                        doc.pages[0].layers[0].shapes.push(shape);
                    }
                    doc.set_ids(ids);
                    (doc, opened_objects(&ext.to_ascii_uppercase(), n))
                })
        } else if ext == "eps" || ext == "ps" {
            crate::files::read(&path)
                .map_err(|e| e.to_string())
                .and_then(|bytes| {
                    tracedraw_io::eps_import::parse(
                        &bytes,
                        &mut tracedraw_core::id::IdSource::default(),
                    )
                })
                .map(|imported| {
                    let title = path
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(App::untitled_name);
                    for w in &imported.warnings {
                        log::warn!("eps: {w}");
                    }
                    // Every page of a PostScript file (print files have
                    // several), each at its own size.
                    let pages = imported.pages();
                    let first = pages
                        .first()
                        .map(|p| p.1)
                        .unwrap_or(tracedraw_core::document::paper::A4);
                    let mut doc = App::localized_document(title, first);
                    let layer_name = doc.pages[0].layers[0].name.clone();
                    let mut ids = doc.ids().clone();
                    let count = pages.len();
                    let mut n = 0;
                    for (i, (shapes, size)) in pages.into_iter().enumerate() {
                        n += shapes.len();
                        let shapes: Vec<_> =
                            shapes.into_iter().map(|s| reid_with(s, &mut ids)).collect();
                        if i == 0 {
                            doc.pages[0].layers[0].shapes = shapes;
                            continue;
                        }
                        let mut layer =
                            tracedraw_core::document::Layer::new(ids.layer(), layer_name.clone());
                        layer.shapes = shapes;
                        doc.pages.push(tracedraw_core::document::Page {
                            id: ids.page(),
                            name: crate::i18n::trf("doc.page_n", &[("n", &(i + 1).to_string())]),
                            size,
                            layers: vec![layer],
                            guides: Vec::new(),
                            background: None,
                        });
                    }
                    doc.set_ids(ids);
                    let format = if ext == "eps" { "EPS" } else { "PostScript" };
                    let msg = if count > 1 {
                        crate::i18n::trf(
                            "status.opened_pages",
                            &[
                                ("format", format),
                                ("pages", &count.to_string()),
                                ("objects", &n.to_string()),
                            ],
                        )
                    } else {
                        opened_objects(format, n)
                    };
                    (doc, msg)
                })
        } else if matches!(ext.as_str(), "plt" | "hpgl" | "hgl") {
            crate::files::read(&path)
                .map_err(|e| e.to_string())
                .and_then(|bytes| {
                    tracedraw_io::plt::parse(&bytes, &mut tracedraw_core::id::IdSource::default())
                })
                .map(|imported| {
                    let title = path
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(App::untitled_name);
                    for w in &imported.warnings {
                        log::warn!("plt: {w}");
                    }
                    let mut doc = App::localized_document(title, imported.size);
                    let mut ids = doc.ids().clone();
                    let n = imported.shapes.len();
                    for s in imported.shapes {
                        let shape = reid_with(s, &mut ids);
                        doc.pages[0].layers[0].shapes.push(shape);
                    }
                    doc.set_ids(ids);
                    (doc, format!("HPGL: {n} stroke(s)"))
                })
        } else if crate::spreadsheet_import::is_spreadsheet(&ext) {
            crate::spreadsheet_import::read_sheet(&path).map(|(rows, source)| {
                let title = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(App::untitled_name);
                let doc = crate::spreadsheet_import::document_from(&title, &rows, source);
                let n = rows.len();
                (doc, format!("{n} row(s)"))
            })
        } else if matches!(ext.as_str(), "txt" | "rtf" | "docx") {
            Self::parse_text_file(&path).map(|imported| {
                let title = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(App::untitled_name);
                for w in &imported.warnings {
                    log::warn!("text: {w}");
                }
                let n = imported.text().chars().count();
                // The file's page and margins (DOCX), else A4 with 20 mm
                // margins; a page for each page the text fills (#4780).
                let (size, place) = match imported.page {
                    Some(setup) => (setup.size, setup.placement()),
                    None => (
                        tracedraw_core::document::paper::A4,
                        tracedraw_io::text_import::Placement::a4(),
                    ),
                };
                let mut doc = App::localized_document(title, size);
                let mut ids = doc.ids().clone();
                let frames = crate::textflow::paginate_text(imported, place, || ids.shape());
                for (k, frame) in frames.into_iter().enumerate() {
                    if k > 0 {
                        let mut page = doc.pages[0].clone();
                        page.id = ids.page();
                        page.name = crate::i18n::trf("doc.page_n", &[("n", &(k + 1).to_string())]);
                        page.layers.truncate(1);
                        page.layers[0].id = ids.layer();
                        page.layers[0].shapes.clear();
                        doc.pages.push(page);
                    }
                    doc.pages[k].layers[0].shapes.push(frame);
                }
                doc.set_ids(ids);
                (doc, format!("Text: {n} character(s)"))
            })
        } else if ext == "dxf" {
            crate::files::read(&path)
                .map_err(|e| e.to_string())
                .and_then(|bytes| {
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    tracedraw_io::dxf::parse(&text, &mut tracedraw_core::id::IdSource::default())
                })
                .map(|imported| {
                    let title = path
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(App::untitled_name);
                    for w in &imported.warnings {
                        log::warn!("dxf: {w}");
                    }
                    let n = imported.shapes.len();
                    let doc = tracedraw_io::dxf::to_document(imported, &title);
                    let mut doc2 = App::localized_document(title, doc.pages[0].size);
                    let mut ids = tracedraw_core::id::IdSource::default();
                    let pid = ids.page();
                    doc2.pages[0].id = pid;
                    doc2.pages[0].layers.clear();
                    for l in &doc.pages[0].layers {
                        let mut layer =
                            tracedraw_core::document::Layer::new(ids.layer(), l.name.clone());
                        for s in &l.shapes {
                            layer.shapes.push(reid_with(s.clone(), &mut ids));
                        }
                        doc2.pages[0].layers.push(layer);
                    }
                    doc2.set_ids(ids);
                    (doc2, opened_objects("DXF", n))
                })
        } else if ext == "pdf" || ext == "ai" {
            use tracedraw_io::pdf_import::ImportError;
            if self.ask_pdf_text(&path, false) {
                return;
            }
            // Each page as one picture, as the Import PDF dialog said
            // (#2570): its text drawn from the fonts the file embeds.
            let as_picture = self.pdf_open_picture.take();
            let mut options = self.pdf_options();
            if as_picture.is_some() {
                options.text_as_curves = true;
            }
            // A large PDF is read off the interface's thread, with the
            // window that shows how far it got; the open goes on here
            // once it is read (#5126).
            if opened_read.is_none() {
                if let Some(size) = crate::opening::wants_background(&path) {
                    if let Some(old) = &self.opening {
                        if old.path != path {
                            self.opening_next.push((path, password.to_string()));
                        }
                        return;
                    }
                    // The answers given stand when the open goes on.
                    self.pdf_text_chosen = true;
                    self.pdf_open_picture = as_picture;
                    self.opening = Some(crate::opening::Opening::start_pdf(
                        path,
                        password.to_string(),
                        size,
                        options,
                    ));
                    return;
                }
            }
            let parsed = match opened_read {
                Some(Ok(crate::opening::OpenedFile::Pdf(Some(pdf)))) => Ok(*pdf),
                Some(Ok(crate::opening::OpenedFile::Pdf(None))) => Err(ImportError::NeedsPassword),
                Some(Ok(_)) => Err(ImportError::Failed("the opened file is not a PDF".into())),
                Some(Err(e)) => Err(ImportError::Failed(e)),
                None => crate::files::read(&path)
                    .map_err(|e| ImportError::Failed(e.to_string()))
                    .and_then(|bytes| {
                        tracedraw_io::pdf_import::parse_with_options(
                            &bytes,
                            &mut tracedraw_core::id::IdSource::default(),
                            password,
                            options,
                        )
                    }),
            };
            if matches!(parsed, Err(ImportError::NeedsPassword)) {
                // The answer stands for the password's retry.
                self.pdf_text_chosen = true;
                self.pdf_open_picture = as_picture;
                self.ask_pdf_password(path, false, !password.is_empty());
                return;
            }
            parsed.map_err(|e| e.to_string()).map(|mut imported| {
                if options.text_as_curves {
                    crate::ui::pdf_import_dialog::remaining_text_to_curves(&mut imported.pages);
                }
                let title = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(App::untitled_name);
                for w in &imported.warnings {
                    log::warn!("pdf: {w}");
                }
                shrunk = std::mem::take(&mut imported.shrunk_pictures);
                if let Some(pic) = &as_picture {
                    crate::ui::pdf_import_dialog::pages_for_pictures(&mut imported.pages, pic);
                    pictures = Some(pic.dpi);
                }
                let pages = imported.pages.len();
                let n: usize = imported.pages.iter().map(|p| p.shapes.len()).sum();
                let title = imported.title.clone().unwrap_or(title);
                let first = imported
                    .pages
                    .first()
                    .map(|p| p.size)
                    .unwrap_or(tracedraw_core::document::paper::A4);
                let mut doc2 = App::localized_document(title, first);
                let layer_name = doc2.pages[0].layers[0].name.clone();
                doc2.pages.clear();
                doc2.inks = std::mem::take(&mut imported.inks);
                let mut ids = tracedraw_core::id::IdSource::default();
                for (i, p) in imported.pages.into_iter().enumerate() {
                    let pid = ids.page();
                    let lid = ids.layer();
                    let mut layer = tracedraw_core::document::Layer::new(lid, layer_name.clone());
                    for s in p.shapes {
                        layer.shapes.push(reid_with(s, &mut ids));
                    }
                    doc2.pages.push(tracedraw_core::document::Page {
                        id: pid,
                        name: crate::i18n::trf("doc.page_n", &[("n", &(i + 1).to_string())]),
                        size: p.size,
                        layers: vec![layer],
                        guides: Vec::new(),
                        background: None,
                    });
                }
                doc2.set_ids(ids);
                // An RGB drawing opens as an RGB document, as the command
                // line's does, so a .cdr saved from it keeps its RGB
                // colours (#4096).
                tracedraw_io::pdf_import::open_in_colour_mode(&mut doc2);
                // The paragraph frames the file's text continues in are
                // linked (#2323).
                let links = {
                    let shapes: Vec<&Shape> = doc2
                        .pages
                        .iter()
                        .flat_map(|p| &p.layers)
                        .flat_map(|l| &l.shapes)
                        .collect();
                    crate::textflow::imported_flow_links(&shapes)
                };
                for (id, data) in links {
                    if let Some(s) = doc2.find_shape_mut(id) {
                        s.data = data;
                    }
                }
                (
                    doc2,
                    crate::i18n::trf(
                        "status.opened_pages",
                        &[
                            ("format", "PDF"),
                            ("pages", &pages.to_string()),
                            ("objects", &n.to_string()),
                        ],
                    ),
                )
            })
        } else if ext == "pmd" {
            // What a desktop publishing file holds that can be read: its
            // text and pictures, with a note of what is left (#2822).
            crate::files::read(&path)
                .map_err(|e| e.to_string())
                .and_then(|bytes| {
                    let title = path
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(App::untitled_name);
                    crate::pmd_open::document(&title, &bytes)
                })
                .map(|o| {
                    let msg = crate::i18n::trf(
                        "pmd.opened",
                        &[
                            ("p", &o.paragraphs.to_string()),
                            ("n", &o.pictures.to_string()),
                        ],
                    );
                    (o.doc, msg)
                })
        } else if ext == "cmx" {
            match opened_read {
                Some(Ok(crate::opening::OpenedFile::Cdr(mut doc, report))) => {
                    for w in &report.warnings {
                        log::warn!("cmx: {w}");
                    }
                    unread = report.skipped_objects;
                    // Text that continues in other frames flows on into them (#4104).
                    crate::textflow::link_and_flow_marked_frames(&mut doc);
                    let msg = crate::i18n::trf(
                        "status.opened_pages",
                        &[
                            ("format", "CMX"),
                            ("pages", &report.pages.to_string()),
                            ("objects", &report.shapes.to_string()),
                        ],
                    );
                    Ok((doc, msg))
                }
                Some(Ok(crate::opening::OpenedFile::Damaged { message, .. })) => Err(message),
                Some(Ok(crate::opening::OpenedFile::Tdraw(..) | crate::opening::OpenedFile::Pdf(..))) => {
                    Err("the opened file is not a CMX file".into())
                }
                Some(Err(e)) => Err(e),
                None => Self::open_cdr(&path).map(|(doc, report)| {
                    for w in &report.warnings {
                        log::warn!("cmx: {w}");
                    }
                    unread = report.skipped_objects;
                    (
                        doc,
                        crate::i18n::trf(
                            "status.opened_pages",
                            &[
                                ("format", "CMX"),
                                ("pages", &report.pages.to_string()),
                                ("objects", &report.shapes.to_string()),
                            ],
                        ),
                    )
                }),
            }
        } else if ext == "cdr" {
            let anyway = std::mem::take(&mut self.open_damaged_anyway);
            let workbook_tables = self.settings.formats.cdr_workbook_tables;
            let read = match opened_read {
                Some(Ok(crate::opening::OpenedFile::Cdr(mut doc, report))) => {
                    // Text that continues in other frames flows on into them (#4104).
                    crate::textflow::link_and_flow_marked_frames(&mut doc);
                    Ok((doc, *report))
                }
                // Refused as damaged on the worker: why, for the window
                // that offers to open it anyway (#4332).
                Some(Ok(crate::opening::OpenedFile::Damaged { message, why })) => {
                    Err((message, Some(why)))
                }
                Some(Ok(crate::opening::OpenedFile::Tdraw(..) | crate::opening::OpenedFile::Pdf(..))) => {
                    Err(("the opened file is not a .cdr file".into(), None))
                }
                Some(Err(e)) => Err((e, None)),
                None => Self::open_cdr_with(&path, anyway),
            };
            read.map_err(|(e, why)| {
                damaged = why;
                e
            })
            .map(|(mut doc, mut report)| {
                cdr_read_incomplete = report.bitmap_scale.is_some()
                    || report.bitmap_effects_omitted
                    || report.skipped_objects > 0
                    || anyway;
                // Embedded spreadsheets as editable tables, when asked (#5375).
                if workbook_tables {
                    let books = std::mem::take(&mut report.workbooks);
                    crate::spreadsheet_import::workbook_tables(&mut doc, &books);
                }
                Self::cdr_opened(
                    doc,
                    report,
                    anyway,
                    &mut unread,
                    &mut cdr_version,
                    &mut opened_version,
                )
            })
        } else if let Some(read) = opened_read {
            match read {
                Ok(crate::opening::OpenedFile::Tdraw(d, known)) => {
                    tdraw_version = Some(known);
                    Ok((d, crate::i18n::tr("status.opened")))
                }
                Ok(
                    crate::opening::OpenedFile::Cdr(..)
                    | crate::opening::OpenedFile::Damaged { .. }
                    | crate::opening::OpenedFile::Pdf(..),
                ) => Err("the opened file is not a drawing of TraceDraw's own".into()),
                Err(e) => Err(e),
            }
        } else {
            crate::files::read(&path)
                .and_then(|bytes| tracedraw_core::document::tdraw_text(&bytes))
                .map_err(|e| e.to_string())
                .and_then(|json| {
                    // A newer file saves back in the newest version known
                    // here.
                    let known = tracedraw_core::document::tdraw_text_version(&json)
                        .min(tracedraw_core::document::TDRAW_FORMAT_VERSION);
                    tdraw_version = Some(known);
                    tracedraw_core::Document::from_json(&json).map_err(|e| e.to_string())
                })
                .map(|d| (d, crate::i18n::tr("status.opened")))
        };
        match result {
            Ok((mut doc, msg)) => {
                // Brush strokes of a `.cdr` file open live (#3680).
                if ext == "cdr" {
                    crate::fit_live::adopt_imported_strokes(&mut doc);
                }
                self.open_document(doc, None);
                if ext == "pmd" {
                    self.open_limits = Some(crate::i18n::tr("pmd.limits"));
                }
                if let Some(dpi) = pictures {
                    self.opened_pages_to_pictures(dpi);
                }
                self.opened_from = (!crate::files::WEB && !is_template_path(&path))
                    .then(|| crate::files::canonical(&path));
                if cdr_read_incomplete {
                    self.cdr_lossy_source.clone_from(&self.opened_from);
                }
                self.cdr_version = cdr_version;
                self.cdr_unsaved_version =
                    opened_version.filter(|v| *v < tracedraw_cdr::write::CHECKED_SINCE);
                self.tdraw_version = tdraw_version;
                if cdr_version.is_some() {
                    self.apply_open_policy();
                }
                // A template starts a new drawing: it saves in the version
                // Options sets, not the template's own (#613).
                if is_template_path(&path) {
                    self.cdr_version = None;
                    self.cdr_unsaved_version = None;
                }
                self.file = if matches!(
                    ext.as_str(),
                    "cdr"
                        | "cmx"
                        | "svg"
                        | "svgz"
                        | "pdf"
                        | "ai"
                        | "eps"
                        | "ps"
                        | "dxf"
                        | "psd"
                        | "psb"
                        | "emf"
                        | "wmf"
                        | "plt"
                        | "hpgl"
                        | "hgl"
                        | "txt"
                        | "rtf"
                        | "docx"
                        | "xlsx"
                        | "csv"
                        | "tsv"
                        | "pmd"
                ) {
                    None
                } else {
                    Some(path.clone())
                };
                self.status = format!("{}: {msg}", path.display());
                self.fit_pending = true;
                self.settings.touch_recent(&path);
                self.settings.last_dir = path.parent().map(|p| p.to_path_buf());
                self.settings.save();
                self.store_thumbnail(&path);
                self.show_welcome = false;
                self.check_missing_fonts();
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                self.pdf_shrunk = shrunk;
                self.show_open_notes(name, unread);
                // A symbol library shows its symbols (#2709).
                if is_symbol_library_path(&path) {
                    self.open_docker(DockerTab::Symbols);
                }
            }
            Err(e) => {
                self.status = crate::i18n::trf(
                    "status.could_not_open",
                    &[("p", &path.display().to_string()), ("e", &e.to_string())],
                );
                // A damaged file: said in a window, which offers to open
                // it anyway, not only in a line of the status bar (#4332).
                if let Some(reason) = damaged {
                    self.dialog = crate::ui::dialogs::Dialog::DamagedFile { path, reason };
                } else if matches!(ext.as_str(), "cdr" | "cmx") {
                    log::warn!("{}", self.status);
                    self.dialog = crate::ui::dialogs::Dialog::OpenDrawingError(self.status.clone());
                }
            }
        }
    }

    pub fn save(&mut self, save_as: bool) {
        self.save_with(save_as, false);
    }

    /// File > Save and Save As from the menus, the toolbar and the
    /// keyboard: as [`App::save`], a large drawing written off the
    /// interface's thread with a window saying so, so the program does
    /// not stand still with nothing on screen while it is saved (#4011).
    pub fn save_showing_progress(&mut self, save_as: bool) {
        self.save_with(save_as, true);
    }

    fn save_with(&mut self, save_as: bool, progress: bool) {
        // A drawing from GitHub saves back as a commit (Save As saves a
        // file as usual).
        if !save_as && self.remote.is_some() {
            self.github.status.clear();
            self.dialog = crate::ui::dialogs::Dialog::GithubSave(self.github_form(true));
            return;
        }
        // A drawing opened from a `.cdr` version TraceDraw does not save
        // in: say so and let the user choose the version first.
        if !save_as {
            if let Some(version) = self.cdr_unsaved_version {
                self.dialog = crate::ui::dialogs::Dialog::OldCdrVersion { version };
                return;
            }
        }
        // In a browser every save is a download, so there is no path to
        // write back to.
        if !save_as && !crate::files::WEB {
            if let Some(path) = self.file.clone() {
                self.save_to_with(path, progress);
                return;
            }
            // A drawing opened from a `.cdr` file goes back to that file in
            // its own version; the file another program wrote is kept
            // beside it (`keep_original_cdr`).
            if let Some(path) = self.opened_cdr_file() {
                self.save_to_with(path, progress);
                return;
            }
        }
        self.save_as_dialog();
    }

    /// The `.cdr` file the drawing was opened from, when Save writes it
    /// again: one of a version TraceDraw saves in that is still there.
    fn opened_cdr_file(&self) -> Option<PathBuf> {
        let path = crate::files::plain_path(self.opened_from.as_deref()?);
        (self.cdr_version.is_some()
            && self.cdr_unsaved_version.is_none()
            && is_cdr_path(&path)
            && !crate::files::is_document_path(&path)
            && crate::files::exists(&path))
        .then_some(path)
    }

    /// The first save over the `.cdr` file the drawing was opened from
    /// keeps that file as `<name>_original.cdr` (`_original_2` and so on
    /// when there is one), unless TraceDraw wrote it: what a `.cdr` file
    /// saved here does not hold yet is still in it. The copy's path.
    fn keep_original_cdr(&self, path: &std::path::Path) -> Result<Option<PathBuf>, String> {
        let first = self
            .opened_from
            .as_deref()
            .is_some_and(|from| crate::files::same_path(from, &crate::files::canonical(path)));
        if !first || crate::files::WEB || !crate::files::exists(path) {
            return Ok(None);
        }
        // The names of a package's members stand in it as they are.
        const OWN: &[u8] = b"tracedraw/";
        let bytes = crate::files::read(path).map_err(|e| e.to_string())?;
        if bytes.windows(OWN.len()).any(|w| w == OWN) {
            return Ok(None);
        }
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let copy = (1..10_000)
            .map(|n| match n {
                1 => format!("{stem}_original.cdr"),
                n => format!("{stem}_original_{n}.cdr"),
            })
            .map(|name| path.with_file_name(name))
            .find(|p| !crate::files::exists(p));
        let Some(copy) = copy else {
            return Ok(None);
        };
        crate::files::write(&copy, bytes).map_err(|e| e.to_string())?;
        Ok(Some(copy))
    }

    /// Save As for a drawing opened from a `.cdr` version TraceDraw does
    /// not save in, offering the oldest version it saves.
    pub(crate) fn save_as_from_old_cdr(&mut self) {
        self.save_as_dialog();
        if let crate::ui::dialogs::Dialog::SaveAs(st) = &mut self.dialog {
            st.version = tracedraw_cdr::write::CHECKED_SINCE;
        }
    }

    /// The `.cdr` version the active drawing is saved in.
    pub fn cdr_save_version(&self) -> u16 {
        writable_cdr_version(
            self.cdr_version
                .unwrap_or(self.settings.formats.cdr_version),
        )
    }

    /// Save to the `.cdr` file `path` in `version`, which the drawing then
    /// keeps (Save writes it again).
    pub(crate) fn save_cdr_to(&mut self, path: PathBuf, version: u16) {
        let version = writable_cdr_version(version);
        self.cdr_version = Some(version);
        self.cdr_unsaved_version = None;
        self.save_to(path);
    }

    pub(crate) fn save_to(&mut self, path: PathBuf) {
        self.save_to_with(path, false);
    }

    /// As [`App::save_to`], a large `.tdraw` drawing written off the
    /// interface's thread (see [`App::save_showing_progress`]).
    pub(crate) fn save_to_showing_progress(&mut self, path: PathBuf) {
        self.save_to_with(path, true);
    }

    fn save_to_with(&mut self, path: PathBuf, progress: bool) {
        if self.is_lossy_cdr_source(&path) {
            self.dialog = crate::ui::dialogs::Dialog::ConfirmCdrOverwrite { path };
            return;
        }
        self.save_to_confirmed(path, progress);
    }

    fn is_lossy_cdr_source(&self, path: &std::path::Path) -> bool {
        self.cdr_lossy_source
            .as_ref()
            .is_some_and(|source| crate::files::same_path(source, &crate::files::canonical(path)))
    }

    pub(crate) fn save_to_confirmed(&mut self, path: PathBuf, progress: bool) {
        // Script > Record keeps the save (#5134).
        self.note_recorded_line(&crate::scripting::save_script_line(&path, false));
        // A save still being written ends first: two never write at once.
        self.wait_for_saving();
        // Time counted for the active task goes into the file too.
        self.flush_tracked_time();
        // Mesh fills a `.cdr` file gets as one colour each: the status
        // says so once it is saved (discussion #2073).
        let cdr = is_cdr_path(&path);
        let meshes = if cdr {
            tracedraw_cdr::write::mesh_fills_kept_as_one_colour(self.engine.document())
        } else {
            0
        };
        // Texts on a path go out as curves; the status says so (#6812).
        let fitted = if cdr {
            tracedraw_cdr::write::fitted_texts_saved_as_curves(self.engine.document())
        } else {
            0
        };
        let bytes = if cdr {
            let doc = self.engine.document();
            let changed;
            let doc = if !self.cdr_embed_profile && doc.cmyk_profile.is_some() {
                let mut d = doc.clone();
                d.cmyk_profile = None;
                changed = d;
                &changed
            } else if self.cdr_embed_profile && doc.cmyk_profile.is_none() {
                // A drawing without its own profile takes the one Colour
                // Management loaded, when there is one.
                match self.settings_cmyk_profile() {
                    Some(p) => {
                        let mut d = doc.clone();
                        d.cmyk_profile = Some(p);
                        changed = d;
                        &changed
                    }
                    None => doc,
                }
            } else {
                doc
            };
            let mut previews = cdr_previews(doc);
            previews.embed_fonts = self.cdr_embed_fonts;
            Ok(tracedraw_cdr::write::document_to_cdr_version_with(
                doc,
                self.cdr_save_version(),
                &previews,
            ))
        } else {
            // Fonts that came with other drawings go along (text imported
            // or pasted from them), and, with Embed fonts on, the
            // installed fonts the text uses whose licence allows it.
            self.backup_before_save(&path);
            // A plain file of 0.46 or older saves packed (#2849).
            let version = self
                .tdraw_version
                .unwrap_or(tracedraw_core::document::TDRAW_FORMAT_VERSION)
                .max(tracedraw_core::document::PACKED_VERSION);
            self.keep_saved_view();
            let fonts = tracedraw_text::fonts();
            let carried = fonts.with_carried_fonts(self.engine.document());
            let doc = if self.tdraw_embed_fonts {
                fonts.with_embedded_fonts(&carried)
            } else {
                std::borrow::Cow::Borrowed(&*carried)
            };
            if progress
                && self.save_on_worker
                && (self.settings.progress_every_file || crate::saving::is_large(&path, &doc))
            {
                let state = (self.engine.instance(), self.engine.revision());
                let copy = doc.into_owned();
                match crate::saving::Saving::start(path.clone(), copy, version, state) {
                    Ok(job) => {
                        self.status = crate::i18n::trf(
                            "status.saving",
                            &[("p", &path.display().to_string())],
                        );
                        self.saving = Some(job);
                        return;
                    }
                    Err(e) => {
                        return self.saved_to(path, Err(e));
                    }
                }
            }
            // Written to the file as it is made: the JSON of a large
            // drawing is several times its size.
            let result = crate::files::write_with(&path, |w| {
                crate::thumbnails::write_saved(&doc, w, version)
            })
            .map_err(|e| e.to_string());
            return self.saved_to(path, result);
        };
        // Without its copy the file is not written over.
        let original = match self.keep_original_cdr(&path) {
            Ok(copy) => copy,
            Err(e) => return self.saved_to(path, Err(e)),
        };
        self.backup_before_save(&path);
        let result = bytes.and_then(|b| crate::files::write(&path, b).map_err(|e| e.to_string()));
        let saved = result.is_ok();
        self.saved_to(path, result);
        if let Some(copy) = original.filter(|_| saved) {
            let name = copy
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            self.status = format!(
                "{} {}",
                self.status,
                crate::i18n::trf("status.kept_original", &[("p", &name)])
            );
        }
        if saved && meshes > 0 {
            self.status = format!(
                "{} {}",
                self.status,
                crate::i18n::trf("status.saved_mesh_as_colour", &[("n", &meshes.to_string())])
            );
        }
        if saved && fitted > 0 {
            self.status = format!(
                "{} {}",
                self.status,
                crate::i18n::trf("status.saved_fitted_text_as_curves", &[("n", &fitted.to_string())])
            );
        }
    }

    /// A large file of another format about to be opened: once its
    /// notice has been on screen for a frame, read it. Whether one is
    /// waiting.
    pub fn poll_open_notice(&mut self) -> bool {
        let Some((_, _, frames)) = &mut self.open_notice else {
            return false;
        };
        if *frames < 2 {
            *frames += 1;
            return true;
        }
        if let Some((path, password, _)) = self.open_notice.take() {
            self.open_noticed = Some(path.clone());
            self.open_path_with_password(path, &password);
            self.open_noticed = None;
        }
        // The next one's notice shows before it is read in its turn.
        if self.open_notice.is_none() && !self.open_notice_next.is_empty() {
            let (path, password) = self.open_notice_next.remove(0);
            self.status =
                crate::i18n::trf("status.opening", &[("p", &path.display().to_string())]);
            self.open_notice = Some((path, password, 0));
        }
        self.open_notice.is_some()
    }

    /// The export running off the interface's thread, once it is over:
    /// the status line, as after any export. Whether it is still running.
    pub fn poll_exporting(&mut self) -> bool {
        let Some(job) = &self.exporting else {
            return false;
        };
        let Some(result) = job.poll() else {
            return true;
        };
        if let Some(job) = self.exporting.take() {
            crate::ui::dialogs::export_done(self, result, job.last_options);
        }
        false
    }

    /// Wait for the export running off the interface's thread, if one is
    /// (the program closes, or another export starts).
    pub fn wait_for_exporting(&mut self) {
        if let Some(job) = self.exporting.take() {
            let result = job.wait();
            crate::ui::dialogs::export_done(self, result, job.last_options);
        }
    }

    /// The large drawing being written off the interface's thread, once
    /// its file is written: its state, the status line and the recent
    /// files, as after any save. Whether it is still being written.
    pub fn poll_saving(&mut self) -> bool {
        let Some(job) = &self.saving else {
            return false;
        };
        let Some(result) = job.poll() else {
            return true;
        };
        if let Some(job) = self.saving.take() {
            self.finish_saving(job, result);
        }
        false
    }

    /// Wait for the drawing being written off the interface's thread, if
    /// one is (the program closes, or the drawing is saved again).
    pub fn wait_for_saving(&mut self) {
        if let Some(job) = self.saving.take() {
            let result = job.wait();
            self.finish_saving(job, result);
        }
    }

    fn finish_saving(&mut self, job: crate::saving::Saving, result: Result<(), String>) {
        // Another drawing is the active one now: the file is written,
        // and that is all there is to say here.
        if self.engine.instance() != job.state.0 {
            self.status = match result {
                Ok(()) => {
                    crate::i18n::trf("status.saved", &[("p", &job.path.display().to_string())])
                }
                Err(e) => crate::i18n::trf("status.save_failed", &[("e", &e)]),
            };
            return;
        }
        let changed_since = self.engine.revision() != job.state.1;
        let saved = result.is_ok();
        self.saved_to(job.path, result);
        // Changed while it was written (a macro, an agent): the file holds
        // the drawing as it was, so it still has unsaved changes.
        if saved && changed_since {
            self.engine.mark_unsaved();
        }
    }

    /// After writing the drawing to `path`: its state, the status line and
    /// the recent files.
    fn saved_to(&mut self, path: PathBuf, result: Result<(), String>) {
        match result {
            Ok(()) => {
                self.engine.mark_saved();
                if self.is_lossy_cdr_source(&path) {
                    self.cdr_lossy_source = None;
                }
                self.file = Some(path.clone());
                // A file that was not there to be held is now.
                self.file_holds.written(&path);
                // The drawing is the saved file's now, not the one it was
                // read from.
                self.opened_from = None;
                self.status =
                    crate::i18n::trf("status.saved", &[("p", &path.display().to_string())]);
                self.settings.touch_recent(&path);
                self.settings.save();
                self.store_thumbnail(&path);
                crate::thumbnails::tell_explorer_changed(&path);
            }
            Err(e) => {
                self.status = crate::i18n::trf("status.save_failed", &[("e", &e.to_string())])
            }
        }
    }

    /// Options > Save: copy the file about to be replaced to
    /// `backup_of_<name>`, next to it or in the chosen folder.
    fn backup_before_save(&mut self, path: &std::path::Path) {
        let b = &self.settings.backup;
        // A document the Android picker returned has no folder to copy
        // into (the system holds it).
        if !b.before_save || !crate::files::exists(path) || crate::files::is_document_path(path) {
            return;
        }
        let Some(name) = path.file_name() else {
            return;
        };
        let dir = b
            .before_save_dir
            .clone()
            .or_else(|| path.parent().map(|p| p.to_path_buf()))
            .unwrap_or_default();
        let target = dir.join(format!("backup_of_{}", name.to_string_lossy()));
        if let Err(e) = crate::files::copy(path, &target) {
            log::warn!("backup of {} failed: {e}", path.display());
        }
    }

    /// Options > Save > Auto-backup: every few minutes, save each open
    /// drawing with unsaved changes as `AutoBackup_of_<name>.tdraw` in the
    /// auto-backup folder (one not changed since its last backup is not
    /// written again). Called every frame; returns true when it saved.
    pub fn auto_backup_tick(&mut self, now: web_time::Instant) -> bool {
        let b = self.settings.backup.clone();
        // In a browser a backup belongs to the session that wrote it: none
        // before the session has its marker.
        if !b.auto || (crate::files::WEB && self.session.is_none()) {
            return false;
        }
        if self.auto_backup_job.is_some() {
            return self.finish_auto_backup(false);
        }
        let due = std::time::Duration::from_secs(u64::from(b.minutes.max(1)) * 60);
        let last = *self.last_auto_backup.get_or_insert(now);
        if now.duration_since(last) < due {
            return false;
        }
        self.last_auto_backup = Some(now);
        let Some(dir) = self.auto_backup_dir() else {
            return false;
        };
        // A browser has no threads: written on the spot.
        if crate::files::WEB {
            return self.write_backups_now(&dir);
        }
        // Copies of the drawings (pictures are shared, not copied) go to
        // a thread that writes them as they are made, so the window does
        // not stop while a large drawing is written.
        let fonts = tracedraw_text::fonts();
        let jobs: Vec<(String, (u64, u64), tracedraw_core::Document)> = self
            .backups_due(false)
            .into_iter()
            .map(|(slot, name, state)| {
                let doc = fonts
                    .with_carried_fonts(self.slot_document(slot))
                    .into_owned();
                (name, state, doc)
            })
            .collect();
        if jobs.is_empty() {
            return false;
        }
        let to = dir.clone();
        let thread = std::thread::Builder::new()
            .name("auto-backup".into())
            .spawn(move || {
                jobs.into_iter()
                    .map(|(name, state, doc)| {
                        let written = write_backup(&to.join(&name), &doc);
                        (name, state, written)
                    })
                    .collect()
            });
        match thread {
            Ok(thread) => self.auto_backup_job = Some(AutoBackupJob { dir, thread }),
            Err(e) => log::warn!("auto-backup not started: {e}"),
        }
        false
    }

    /// The auto-backup folder: Options > Save's or the default one; in a
    /// browser, the page's storage (`files::WEB_BACKUP_DIR`).
    fn auto_backup_dir(&self) -> Option<PathBuf> {
        if crate::files::WEB {
            return Some(PathBuf::from(crate::files::WEB_BACKUP_DIR));
        }
        self.settings
            .backup
            .auto_dir
            .clone()
            .or_else(App::auto_backup_dir_default)
    }

    /// The open drawing in `slot` (`None`: the active one).
    fn slot_document(&self, slot: Option<usize>) -> &tracedraw_core::Document {
        match slot.and_then(|i| self.docs.get(i)) {
            Some(d) => d.engine.document(),
            None => self.doc(),
        }
    }

    /// True while a drawing has unsaved changes.
    pub fn has_unsaved(&self) -> bool {
        (self.has_document() && self.engine.is_dirty())
            || self
                .docs
                .iter()
                .enumerate()
                .any(|(i, d)| i != self.active_doc && d.engine.is_dirty())
    }

    /// The drawings with unsaved changes (`None`: the active one) with
    /// their backup's file name and their state; with `all` false only
    /// those whose last backup holds another state (or that have none).
    fn backups_due(&self, all: bool) -> Vec<(Option<usize>, String, (u64, u64))> {
        let mut out = Vec::new();
        if self.has_document() && self.engine.is_dirty() {
            let state = (self.engine.instance(), self.engine.revision());
            out.push((None, self.backup_file(None), state));
        }
        for (i, slot) in self.docs.iter().enumerate() {
            if i != self.active_doc && slot.engine.is_dirty() {
                let state = (slot.engine.instance(), slot.engine.revision());
                out.push((Some(i), self.backup_file(Some(i)), state));
            }
        }
        if !all {
            out.retain(|(_, name, state)| self.backed_up.get(name) != Some(state));
        }
        out
    }

    /// The file name of a drawing's auto-backup in the folder: inside the
    /// session's own folder, so two tabs or two TraceDraws running at
    /// once never write over each other's backups (both had
    /// `AutoBackup_of_Untitled-1.tdraw`, and the one that closed cleanly
    /// deleted the other's).
    fn backup_file(&self, slot: Option<usize>) -> String {
        let name = self.backup_name(slot);
        match self.session.as_ref() {
            Some(s) => format!("{}/{name}", s.id()),
            None => name,
        }
    }

    /// Write the due auto-backups at once, on this thread. True when one
    /// was saved.
    fn write_backups_now(&mut self, dir: &std::path::Path) -> bool {
        let fonts = tracedraw_text::fonts();
        let written: Vec<BackupWritten> = self
            .backups_due(false)
            .into_iter()
            .map(|(slot, name, state)| {
                let doc = fonts.with_carried_fonts(self.slot_document(slot));
                let result = write_backup(&dir.join(&name), &doc);
                (name, state, result)
            })
            .collect();
        self.record_backups(dir, written)
    }

    /// Note the auto-backups written into `dir` in this session's records.
    /// True when one was saved.
    fn record_backups(&mut self, dir: &std::path::Path, written: Vec<BackupWritten>) -> bool {
        let mut saved = false;
        for (name, state, result) in written {
            match result {
                Ok(()) => {
                    saved = true;
                    self.backed_up.insert(name.clone(), state);
                    if let Some(s) = self.session.as_mut().filter(|s| s.dir() == dir) {
                        s.wrote(&name, crate::recovery::now_secs());
                    }
                }
                Err(e) => log::warn!("auto-backup {name} failed: {e}"),
            }
        }
        saved
    }

    /// Back up at once, without waiting for the auto-backup's minutes:
    /// the browser page is being hidden (it may be closed or discarded
    /// without another word), the Android app goes to the background (the
    /// system may end it there), or the program quits without having
    /// asked about unsaved drawings. Backups of drawings saved or closed
    /// since are deleted. True when one was written (#1395).
    pub fn backup_now(&mut self) -> bool {
        if !self.settings.backup.auto {
            return false;
        }
        let Some(dir) = self.session.as_ref().map(|s| s.dir().to_path_buf()) else {
            return false;
        };
        self.finish_auto_backup(true);
        let saved = self.write_backups_now(&dir);
        let keep: Vec<String> = self
            .backups_due(true)
            .into_iter()
            .map(|(_, name, _)| name)
            .collect();
        if let Some(s) = self.session.as_mut() {
            let gone: Vec<String> = s
                .backups()
                .iter()
                .filter(|b| !keep.contains(b))
                .cloned()
                .collect();
            for name in gone {
                s.forget(&name, crate::recovery::now_secs());
                self.backed_up.remove(&name);
            }
        }
        saved
    }

    /// The auto-backup being written, when it is done (or at once with
    /// `wait`): its files go into this session's records. True when one
    /// was saved.
    fn finish_auto_backup(&mut self, wait: bool) -> bool {
        if !wait
            && !self
                .auto_backup_job
                .as_ref()
                .is_some_and(|j| j.thread.is_finished())
        {
            return false;
        }
        let Some(job) = self.auto_backup_job.take() else {
            return false;
        };
        let Ok(results) = job.thread.join() else {
            log::warn!("auto-backup stopped");
            return false;
        };
        self.record_backups(&job.dir, results)
    }

    /// Session recovery, called every frame with the time in seconds: on
    /// the first call, start this session's marker and offer what a
    /// session that ended without closing left; then check in now and
    /// then. Nothing happens with auto-backup off; in a browser, nothing
    /// until the page's storage has been read.
    pub fn session_tick(&mut self, now: u64) {
        if !self.settings.backup.auto {
            return;
        }
        // A page left for good starts no new session in its last frames.
        #[cfg(target_arch = "wasm32")]
        if !crate::web::backups::ready() || crate::web::backups::left() {
            return;
        }
        // Tests leave the real auto-backup folder alone unless they name one.
        if cfg!(test) && self.settings.backup.auto_dir.is_none() {
            return;
        }
        if self.session.is_none() {
            let Some(dir) = self.auto_backup_dir() else {
                return;
            };
            let id = crate::recovery::new_id();
            let found = crate::recovery::find(&dir, Self::recovery_seen_at(now), Some(&id));
            let (offer, empty): (Vec<_>, Vec<_>) =
                found.into_iter().partition(|f| !f.backups.is_empty());
            crate::recovery::dismiss(&empty, false);
            // The backups of tabs still open are not kept in memory.
            #[cfg(target_arch = "wasm32")]
            crate::web::backups::release_except(
                &offer
                    .iter()
                    .flat_map(|f| f.backups.iter().cloned())
                    .collect::<Vec<_>>(),
            );
            self.recovery_offer = offer;
            let session = crate::recovery::Session::new(dir, id);
            #[cfg(target_arch = "wasm32")]
            crate::web::backups::watch_session(session.marker());
            self.session = Some(session);
        }
        // Offered once no other dialog is open, never dropped for one.
        if !self.recovery_offer.is_empty()
            && matches!(self.dialog, crate::ui::dialogs::Dialog::None)
        {
            self.dialog =
                crate::ui::dialogs::Dialog::Recover(std::mem::take(&mut self.recovery_offer));
        }
        if let Some(s) = self.session.as_mut() {
            s.heartbeat(now);
        }
    }

    /// Open the drawings a session that ended without closing left, as
    /// unsaved drawings without a file, and forget them in the folder.
    pub fn recover(&mut self, found: &[crate::recovery::Found]) {
        let mut opened = Vec::new();
        for path in found.iter().flat_map(|f| &f.backups) {
            let doc = crate::files::read(path)
                .and_then(|bytes| tracedraw_core::document::tdraw_text(&bytes))
                .map_err(|e| e.to_string())
                .and_then(|json| {
                    tracedraw_core::Document::from_json(&json).map_err(|e| e.to_string())
                });
            match doc {
                Ok(mut doc) => {
                    // The tab shows the drawing's name the backup carries.
                    if let Some(name) = path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .and_then(|s| s.strip_prefix("AutoBackup_of_"))
                        .filter(|s| !s.is_empty())
                    {
                        doc.title = name.to_string();
                    }
                    self.open_document(doc, None);
                    self.engine.mark_unsaved();
                    opened.push(path.clone());
                }
                Err(e) => log::warn!("recovering {}: {e}", path.display()),
            }
        }
        // What opened goes from the folder; a backup that did not open
        // stays there for the user.
        for path in &opened {
            let _ = crate::files::remove(path);
        }
        for (f, path) in found
            .iter()
            .flat_map(|f| f.backups.iter().map(move |b| (f, b)))
        {
            if let Some(dir) = f.marker.parent() {
                crate::recovery::remove_empty_folders(path, dir);
            }
        }
        crate::recovery::dismiss(found, false);
    }

    /// Customization > Command Bars > Reset: the bars of a new
    /// installation, where they first were.
    pub fn reset_command_bars(&mut self) {
        self.settings.bars = crate::ui::bars::BarLayout::default();
        self.settings.palette.show_palette = true;
        self.show_standard_toolbar = true;
        self.show_property_bar = true;
        self.show_toolbox = true;
        self.show_status_bar = true;
        self.show_text_toolbar = false;
        self.show_zoom_toolbar = false;
        self.show_transform_toolbar = false;
    }

    /// Help > Updates: check now and show the answer. A copy installed from
    /// the Microsoft Store opens its Store page instead: the Store updates it.
    pub fn check_for_updates(&mut self, ctx: Option<egui::Context>) {
        if crate::updates::store_install() {
            self.open_url(crate::updates::store_page());
            return;
        }
        // The box says what the card would: no card over it afterwards.
        self.update_card_hidden = true;
        // Debug builds: a pretend update for the visual checks.
        #[cfg(all(debug_assertions, not(target_arch = "wasm32")))]
        if crate::updates::demo(&self.updates, &self.installer, ctx.clone()) {
            self.dialog = crate::ui::dialogs::Dialog::Updates;
            return;
        }
        self.updates.start(ctx);
        self.dialog = crate::ui::dialogs::Dialog::Updates;
    }

    /// Called every frame with the time in seconds: once a day (Options >
    /// Global > General), and at every start while an update found
    /// earlier is not installed or skipped, start a quiet check; a
    /// release newer than this one that the user did not skip is shown
    /// by the update card (`ui/update_card.rs`). A copy
    /// installed from the Microsoft Store never checks: the Store updates it.
    pub fn update_tick(&mut self, now: u64, ctx: Option<egui::Context>) {
        if crate::files::WEB || cfg!(test) {
            return;
        }
        // An Android copy from the APK, when asked to (#6577): the daily
        // check alone, with no first-start question.
        if crate::updates::store_install() {
            if crate::updates::apk_notice(self.settings.apk_update_notice) {
                self.update_tick_daily(now, ctx);
            }
            return;
        }
        self.update_tick_desktop(now, ctx);
    }

    /// [`Self::update_tick`] on a desktop: first ask whether to check at
    /// all (once, at first start), then the daily check.
    fn update_tick_desktop(&mut self, now: u64, ctx: Option<egui::Context>) {
        if !self.settings.update_check_asked {
            // No check before the answer; the question waits for any
            // other start-up dialog (recovery, notes) to close.
            if matches!(self.dialog, crate::ui::dialogs::Dialog::None) {
                self.dialog = crate::ui::dialogs::Dialog::UpdatePolicy;
            }
            return;
        }
        self.update_tick_daily(now, ctx);
    }

    /// The check once a day, and at every start while an update found
    /// earlier is neither installed nor skipped.
    fn update_tick_daily(&mut self, now: u64, ctx: Option<egui::Context>) {
        // Remember what the last check found, so that every start asks
        // again while the update is not installed (the card shows then).
        match self.updates.get() {
            crate::updates::UpdateState::Available(r)
                if self.settings.pending_update != r.version =>
            {
                self.settings.pending_update = r.version;
                self.settings.save();
            }
            crate::updates::UpdateState::Latest if !self.settings.pending_update.is_empty() => {
                self.settings.pending_update.clear();
                self.settings.save();
            }
            _ => {}
        }
        let pending = self.settings.pending_update != self.settings.skipped_update
            && crate::updates::is_newer(&self.settings.pending_update, env!("CARGO_PKG_VERSION"));
        let due = now.saturating_sub(self.settings.last_update_check) >= crate::updates::DAILY;
        if self.settings.check_updates
            && (due || pending)
            && self.updates.get() == crate::updates::UpdateState::Idle
        {
            self.settings.last_update_check = now;
            self.updates.start(ctx);
        }
    }

    /// The answer to the first-start question: check for updates once a
    /// day (`always`) or never. Options > Global > General changes it later.
    pub fn set_update_policy(&mut self, always: bool) {
        self.settings.check_updates = always;
        self.settings.update_check_asked = true;
        self.settings.save();
    }

    /// The time the markers of other sessions are judged at. The Android
    /// app runs as one process: a marker found when it starts belongs to a
    /// session that is gone (the system ended it in the background),
    /// however recently it checked in.
    fn recovery_seen_at(now: u64) -> u64 {
        if crate::files::ANDROID {
            u64::MAX
        } else {
            now
        }
    }

    /// The program closes: a clean exit when no drawing is left unsaved
    /// (they were asked about). Otherwise the system quit it without
    /// asking (the menu's Quit on macOS, a log-out) or the renderer check
    /// closed the window: the drawings are backed up and kept, and the
    /// next start offers them at once (#1395).
    pub fn leave_session(&mut self) {
        if !self.has_unsaved() {
            self.end_session();
            return;
        }
        self.backup_now();
        if let Some(mut s) = self.session.take() {
            s.leave();
        }
    }

    /// A clean exit: this session's marker and auto-backups go.
    pub fn end_session(&mut self) {
        // A backup still being written finishes first, so the clean exit
        // removes it with the others.
        self.finish_auto_backup(true);
        if let Some(s) = self.session.take() {
            s.end();
        }
    }

    /// `AutoBackup_of_<drawing name>.tdraw` for the active drawing (`None`)
    /// or another open one.
    fn backup_name(&self, slot: Option<usize>) -> String {
        let i = slot.unwrap_or(self.active_doc);
        let stem = self.backup_stem(i);
        // Two drawings of the same name (files of one name in two
        // folders, `logo.tdraw` beside `logo.cdr`) get a backup each: the
        // later ones are numbered.
        let key = stem.to_lowercase();
        let earlier = self
            .dirty_documents()
            .into_iter()
            .filter(|&j| j < i && self.backup_stem(j).to_lowercase() == key)
            .count();
        if earlier == 0 {
            format!("AutoBackup_of_{stem}.tdraw")
        } else {
            format!("AutoBackup_of_{stem} ({}).tdraw", earlier + 1)
        }
    }

    /// The name drawing `i`'s auto-backup is called after.
    fn backup_stem(&self, i: usize) -> String {
        let title = self.drawing_title(i);
        // The name in its own script, accents and vowel marks included
        // (the tab of a recovered drawing shows it again); only what no
        // file name can hold changes, the same on every system.
        let stem: String = crate::files::clean_file_name_for(
            title
                .trim_end_matches('*')
                .trim()
                .trim_end_matches(".tdraw")
                .trim_end_matches(".cdr"),
            true,
        )
        .trim_start_matches('.')
        .to_string();
        stem
    }

    /// Ctrl+8 and Ctrl+2: the selected text (or the text being edited)
    /// one keyboard text increment larger or smaller.
    pub fn step_text_size(&mut self, up: bool) {
        let step = self.settings.text_increment_pt.max(0.1);
        let size = if up {
            self.text_size_pt + step
        } else {
            self.text_size_pt - step
        };
        self.text_size_pt = size.clamp(1.0, 3000.0);
        self.apply_text_style();
    }

    /// Put `contents` inside `frame` (a clip frame), centring them in the
    /// frame first when Options > Clip Frames asks for it: always, or when
    /// they lie completely outside the frame (the default).
    pub fn place_inside(&mut self, contents: Vec<ShapeId>, frame: ShapeId) {
        use crate::settings::AutoCenter;
        let bounds = |app: &App, ids: &[ShapeId]| -> Option<Rect> {
            ids.iter()
                .filter_map(|id| app.doc().shape(*id).ok().map(|(_, s)| s.bounds()))
                .reduce(|a, b| a.union(b))
        };
        let mut cmds = Vec::new();
        // A clip frame inside another is measured where it shows (#4227).
        let frame_box = bounds(self, &[frame])
            .or_else(|| self.doc().shape_on_page(frame).map(|s| s.bounds()));
        if let (Some(c), Some(f)) = (bounds(self, &contents), frame_box) {
            let center = match self.settings.clip_frame.auto_center {
                AutoCenter::Always => true,
                AutoCenter::Never => false,
                AutoCenter::WhenOutside => c.intersect(f).area() <= 0.0,
            };
            if center {
                let d = f.center() - c.center();
                cmds.push(Command::TransformShapes {
                    shapes: contents.clone(),
                    transform: Affine::translate(d),
                });
            }
        }
        cmds.push(Command::PlaceInside { contents, frame });
        if let Err(e) = self.engine.run_batch("Place Inside Frame", &cmds) {
            self.status = format!("ClipFrame: {e}");
        }
    }

    /// File > Export (Ctrl+E, the toolbar button). On the desktop the
    /// Save dialog comes first (folder, name and format, every format
    /// offered, the last one used first), then the Export dialog with the
    /// options of the format chosen; OK writes the file, Cancel nothing.
    /// With "Do not show this dialog again" (Options > Global > File
    /// Formats) the file is written right after the Save dialog with the
    /// last options. In the browser and on Android the options come first
    /// and OK asks for the file (see `EXPORT_FILE_FIRST`). The choices
    /// start with those of the last export of this session, else those
    /// of Options > Global > File Formats (#617).
    pub fn export(&mut self) {
        self.export_asking(false);
    }

    /// File > Export with Options (Ctrl+Shift+E), or Export chosen with
    /// Shift held: [`App::export`] with the options shown whatever "Do
    /// not show this dialog again" says.
    pub fn export_with_options(&mut self) {
        self.export_asking(true);
    }

    fn export_asking(&mut self, show_options: bool) {
        use crate::ui::dialogs::{
            choose_export_file, export_with_file_dialog, Dialog, EXPORT_FILE_FIRST,
        };
        // One export at a time: Ctrl+E again while its file dialog or its
        // options are open opened another, and another (#5539).
        if matches!(self.dialog, Dialog::Export(_))
            || (EXPORT_FILE_FIRST && crate::files::native_dialog_open())
        {
            return;
        }
        let mut st = self
            .last_export
            .clone()
            .unwrap_or_else(|| self.settings.formats.state());
        st.remember = true;
        st.target = None;
        st.dont_show = self.settings.formats.skip_export_dialog;
        // Selected only from the start, when the options say so and
        // something is selected (#3208).
        if self.settings.formats.export_selected_only && !self.selection.is_empty() {
            st.set_selection_only(true);
        }
        let skip = self.settings.formats.skip_export_dialog && !show_options;
        // With the options window turned off there is no Selected only box
        // to tick: a selection is what goes (#4256: the toolbar's Export
        // wrote the whole page with objects selected). Shift shows the
        // window to choose otherwise.
        if skip {
            st.set_selection_only(!self.selection.is_empty());
        }
        if EXPORT_FILE_FIRST {
            choose_export_file(self, st, skip);
        } else if skip {
            export_with_file_dialog(self, &st, true, None);
            self.keep_export_choices(&st);
        } else {
            self.dialog = Dialog::Export(st);
        }
    }

    /// A File > Export done with `st`: the next export of the session
    /// starts with its choices, and with Options > Global > File Formats >
    /// Remember the settings of the last export on, so does the next
    /// session (#617). The presets for the web and office keep nothing.
    pub fn keep_export_choices(&mut self, st: &crate::ui::dialogs::ExportState) {
        if !st.remember {
            return;
        }
        let mut kept = st.clone();
        // The file's own title and tags are not choices, and Selected only
        // was for that selection: the next export, which may go straight to
        // the file, starts with the whole page again.
        kept.title.clear();
        kept.tags.clear();
        kept.selection_only = false;
        kept.preset_name = None;
        // The file belongs to this export; the check box to the settings.
        kept.target = None;
        kept.dont_show = false;
        // The PDF compression (Compress pictures, Target file size and
        // their page size) is for one file: each export starts with it
        // off until it is ticked again (#4617).
        kept.pdf_compress = false;
        kept.pdf_target = false;
        kept.pdf_page = 0;
        crate::prefs::keep_format_choices(&mut self.export_by_format, &kept);
        self.last_export = Some(kept.clone());
        if self.settings.formats.remember_last {
            self.settings.formats.remember(&kept);
            self.settings.save();
        }
    }

    /// The Export dialog `st` switched to the format `format`: it takes the
    /// choices that format was last exported with, in this session or,
    /// with Remember the settings of the last export on, an earlier one
    /// (#617). A format not exported yet keeps the dialog's choices.
    pub fn recall_export_format(&self, st: &mut crate::ui::dialogs::ExportState, format: usize) {
        st.format = format;
        st.script = None;
        if !st.remember {
            return;
        }
        let saved = self
            .export_by_format
            .iter()
            .find(|p| p.format == format)
            .or_else(|| {
                self.settings
                    .formats
                    .remember_last
                    .then(|| {
                        self.settings
                            .formats
                            .export_by_format
                            .iter()
                            .find(|p| p.format == format)
                    })
                    .flatten()
            });
        match saved {
            Some(p) => p.recall(st),
            None => st.all_pages = crate::ui::dialogs::ExportState::pages_by_default(format),
        }
    }

    /// After a drawing opened: say which objects could not be read and
    /// which fonts are missing, as far as Options > Global > Warnings asks
    /// for it, unless another dialog is up.
    pub fn show_open_notes(&mut self, name: String, unread: usize) {
        // Pictures shrunk on reading are told whatever the warnings say,
        // after the missing fonts' dialog when it comes first (#1835).
        let shrunk = crate::ui::dialogs::shrunk_sizes(&std::mem::take(&mut self.pdf_shrunk));
        let limits = self.open_limits.take();
        if !matches!(self.dialog, crate::ui::dialogs::Dialog::None) {
            return;
        }
        // Options > Global > Warnings may take the automatic font for each
        // missing one without asking (#3725), as OK in the dialog would
        // with its automatic choices; a family with no font to stand in
        // for it is still asked about.
        let mut accepted = false;
        if self.ask_missing_fonts
            && self.settings.warnings.accept_missing_fonts
            && !self.missing_fonts.is_empty()
        {
            let mut st =
                crate::ui::missing_fonts::MissingFontsState::new(name.clone(), 0, &self.missing_fonts);
            if st.rows.iter().all(|r| r.automatic.is_some()) {
                st.keep = self.settings.warnings.accept_missing_fonts_keep;
                self.apply_font_choices(&st);
                accepted = true;
            }
        }
        let w = &self.settings.warnings;
        // The windowed application asks which font draws each missing
        // one (#936), as long as Options > Global > Warnings asks for the
        // dialog itself (its own choice, not the plain note's: a "Do not
        // show again" ticked on the note before the dialog existed left
        // the dialog unseen, #1243); the note about unread objects follows.
        if !accepted
            && self.ask_missing_fonts
            && w.ask_missing_fonts
            && !self.missing_fonts.is_empty()
        {
            self.dialog = crate::ui::dialogs::Dialog::MissingFonts(
                crate::ui::missing_fonts::MissingFontsState::new(
                    name,
                    if w.unread_objects { unread } else { 0 },
                    &self.missing_fonts,
                ),
            );
            if let crate::ui::dialogs::Dialog::MissingFonts(st) = &mut self.dialog {
                st.shrunk = shrunk;
            }
            return;
        }
        // Without the dialog, the status line's note of the fonts (set
        // when they were checked) opens the Warnings page when clicked,
        // so the dialog can be turned on again from where its absence is
        // noticed.
        if !accepted && self.ask_missing_fonts && !self.missing_fonts.is_empty() {
            self.status_opens_options = Some((
                self.status.clone(),
                crate::ui::dialogs::OptionsPage::Warnings,
            ));
        }
        let notes = crate::ui::dialogs::OpenNotes {
            name,
            unread: if w.unread_objects { unread } else { 0 },
            fonts: if w.missing_fonts && !accepted {
                self.missing_fonts.clone()
            } else {
                Vec::new()
            },
            shrunk,
            limits,
            dont_show: false,
        };
        if notes.unread > 0
            || !notes.fonts.is_empty()
            || !notes.shrunk.is_empty()
            || notes.limits.is_some()
        {
            self.dialog = crate::ui::dialogs::Dialog::OpenNotes(notes);
        }
    }

    /// File > Print (Ctrl+P, the toolbar button): the Print dialog,
    /// starting with the choices of Options > Global > Printing.
    pub fn print(&mut self) {
        let mut st = self.settings.printing.state();
        // The drawing's own bleed, when it has one, is the bleed limit.
        let bleed = self.doc().metadata.bleed;
        if bleed > 0.0 {
            st.bleed_limit = bleed;
        }
        // The system's printers, the dialog starting on the one printed
        // to last, else the default one. Reading them can take seconds, so
        // it happens off the interface's thread; the list read last shows
        // meanwhile (#614).
        st.show_tiles = self.print_tiles.is_some();
        st.printers = self.printers_seen.clone();
        if self.printer_last.is_some() {
            st.printer = self.printer_last.clone();
        }
        if let Some((range, pages, parity, copies)) = &self.print_range_applied {
            st.range = *range;
            st.pages = pages.clone();
            st.parity = *parity;
            st.copies = *copies;
            st.all_pages = *range != 1;
        }
        if !st.printers.is_empty() {
            st.printer = crate::printers::starting_printer(st.printer.as_deref(), &st.printers);
        }
        st.looking_for_printers = true;
        // The list read when the application started may still be on its
        // way (or waiting to be taken): no second read meanwhile.
        if self.printer_fetch.is_none() {
            self.fetch_printers(crate::printers::system_printers);
        }
        self.dialog = crate::ui::dialogs::Dialog::Print(st);
    }

    /// Read the printer list with `list` off the interface's thread (at
    /// once in the browser, which has no threads and no printers).
    pub fn fetch_printers(&mut self, list: fn() -> Vec<crate::printers::Printer>) {
        let (tx, rx) = std::sync::mpsc::channel();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let spawned = std::thread::Builder::new()
                .name("printers".into())
                .spawn(move || {
                    let _ = tx.send(list());
                });
            if let Err(e) = spawned {
                log::warn!("no printer list: {e}");
            }
        }
        #[cfg(target_arch = "wasm32")]
        let _ = tx.send(list());
        self.printer_fetch = Some(rx);
    }

    /// Run `job` (a print to a printer) off the interface's thread; its
    /// outcome goes to the status bar when it is done (#810).
    pub fn start_print_job(
        &mut self,
        job: impl FnOnce() -> Result<String, String> + Send + 'static,
    ) {
        let (tx, rx) = std::sync::mpsc::channel();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let spawned = std::thread::Builder::new()
                .name("print".into())
                .spawn(move || {
                    let _ = tx.send(job());
                });
            if let Err(e) = spawned {
                self.status = format!("{}: {e}", crate::i18n::tr("dialog.print_failed"));
                return;
            }
        }
        #[cfg(target_arch = "wasm32")]
        let _ = tx.send(job());
        // A print still on its way (another drawing to another printer)
        // goes on; its outcome is still told (#6114).
        if let Some(before) = self.print_job.replace(rx) {
            self.print_jobs_before.push(before);
        }
    }

    /// A large drawing read off the interface's thread (#2849): once it
    /// is read, finish opening it. Whether it is still being read.
    pub fn poll_opening(&mut self) -> bool {
        let Some(job) = &self.opening else {
            return false;
        };
        let Some(read) = job.poll() else {
            return true;
        };
        if let Some(job) = self.opening.take() {
            self.opened_read = Some((job.path.clone(), read));
            self.open_path_with_password(job.path, &job.password);
            self.opened_read = None;
        }
        // The next drawing opened with it (#4496).
        while self.opening.is_none() && !self.opening_next.is_empty() {
            let (path, password) = self.opening_next.remove(0);
            self.open_path_with_password(path, &password);
        }
        self.opening.is_some()
    }

    /// Stop reading the large drawing being opened, and the ones waiting
    /// for it.
    pub fn cancel_opening(&mut self) {
        self.opening_next.clear();
        if let Some(job) = self.opening.take() {
            job.cancel();
            self.status = crate::i18n::tr("status.open_cancelled");
        }
    }

    /// The outcome of the print on its way, once there is one, into the
    /// status bar. Returns whether a print is still on its way.
    pub fn poll_print_job(&mut self) -> bool {
        // The prints sent before the last one: each says how it ended
        // once it has (#6114).
        let mut i = 0;
        while i < self.print_jobs_before.len() {
            let r = match self.print_jobs_before[i].try_recv() {
                Ok(r) => r,
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    i += 1;
                    continue;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    Err(crate::i18n::tr("dialog.print_failed"))
                }
            };
            self.print_jobs_before.remove(i);
            self.status = match r {
                Ok(msg) => msg,
                Err(e) => format!("{}: {e}", crate::i18n::tr("dialog.print_failed")),
            };
        }
        let earlier = !self.print_jobs_before.is_empty();
        let Some(rx) = &self.print_job else {
            return earlier;
        };
        let done = match rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                // A long print says how far it is: the sheets drawn,
                // then the sheets the printer's queue took.
                if let Some((stage, done, total)) = self.print_progress.get() {
                    let key = if stage == crate::printers::PrintProgress::DRAWING {
                        "status.print_drawing"
                    } else {
                        "status.print_sending"
                    };
                    self.status = crate::i18n::trf(
                        key,
                        &[("n", &done.to_string()), ("total", &total.to_string())],
                    );
                }
                return true;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err(crate::i18n::tr("dialog.print_failed"))
            }
        };
        self.status = match done {
            Ok(msg) => msg,
            Err(e) => format!("{}: {e}", crate::i18n::tr("dialog.print_failed")),
        };
        self.print_job = None;
        earlier
    }

    /// The printer list once it has been read: into the Print dialog's
    /// state, keeping the printer chosen when the system has it, else the
    /// default (a destination picked meanwhile stays). Returns whether the
    /// list is still being read.
    pub fn poll_printers(&mut self, st: &mut crate::ui::dialogs::PrintState) -> bool {
        let Some(rx) = &self.printer_fetch else {
            st.looking_for_printers = false;
            return false;
        };
        match rx.try_recv() {
            Ok(list) => {
                let list = crate::printers::by_name(list);
                // A destination the user chose meanwhile stays, unless it
                // names a printer the system does not have.
                let gone = st
                    .printer
                    .as_ref()
                    .is_some_and(|p| !list.iter().any(|q| &q.name == p));
                if !st.printer_picked || gone {
                    st.printer = crate::printers::starting_printer(st.printer.as_deref(), &list);
                }
                self.printers_seen = list.clone();
                st.printers = list;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => return true,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
        }
        self.printer_fetch = None;
        st.looking_for_printers = false;
        false
    }

    /// File > Print Preview: the sheets for the given print settings, or
    /// for those of Options > Global > Printing.
    pub fn print_preview(&mut self, st: Option<crate::ui::dialogs::PrintState>) {
        let mut st = st.unwrap_or_else(|| self.settings.printing.state());
        // The printers, for the preview's printer choice (#792): the list
        // read last at once, the system's read again off the interface's
        // thread, as the Print dialog does.
        if st.printers.is_empty() {
            st.printers = self.printers_seen.clone();
            if !st.printer_picked && self.printer_last.is_some() {
                st.printer = self.printer_last.clone();
            }
            if !st.printers.is_empty() && !st.printer_picked {
                st.printer = crate::printers::starting_printer(st.printer.as_deref(), &st.printers);
            }
        }
        if self.printer_fetch.is_none() && !crate::files::WEB {
            st.looking_for_printers = true;
            self.fetch_printers(crate::printers::system_printers);
        }
        let mut pv = crate::ui::print_preview::PrintPreview::new(st);
        // The View button's choices as they were last left (#3603).
        pv.rulers = self.settings.print_preview_rulers;
        pv.strip = self.settings.print_preview_strip;
        pv.options = self.settings.print_preview_options;
        self.print_preview = Some(pv);
    }

    pub fn import(&mut self) {
        let mut all: Vec<String> = IMPORT_EXTENSIONS.iter().map(|e| e.to_string()).collect();
        let scripted: Vec<_> = self
            .settings
            .script_filters
            .iter()
            .filter(|f| f.import)
            .cloned()
            .collect();
        for f in &scripted {
            all.extend(f.extensions.iter().cloned());
        }
        let all: Vec<&str> = all.iter().map(String::as_str).collect();
        let mut dialog =
            crate::files::Dialog::new().add_filter(crate::i18n::tr("file.all_importable"), &all);
        for f in &scripted {
            let exts: Vec<&str> = f.extensions.iter().map(String::as_str).collect();
            dialog = dialog.add_filter(f.label(), &exts);
        }
        dialog
            .set_title(crate::files::Dialog::command_title("menu.file.import"))
            .add_filter("HPGL plotter (*.plt, *.hpgl)", &["plt", "hpgl", "hgl"])
            .add_filter("Text (*.txt, *.rtf, *.docx)", &["txt", "rtf", "docx"])
            .add_filter(
                crate::i18n::tr("file.spreadsheets"),
                &crate::spreadsheet_import::EXTENSIONS,
            )
            .add_filter("TraceDraw (*.tdraw)", &["tdraw"])
            .add_filter(crate::i18n::tr("file.cdr_files"), &["cdr", "cdt", "cdrt"])
            .add_filter(crate::i18n::tr("file.symbol_library"), &["csl"])
            .add_filter("CMX (*.cmx)", &["cmx"])
            .add_filter(
                "PageMaker (*.pmd, *.pm6, *.p65)",
                &crate::pmd_open::EXTENSIONS,
            )
            .add_filter("SVG (*.svg, *.svgz)", &["svg", "svgz"])
            .add_filter("PDF, AI (*.pdf, *.ai)", &["pdf", "ai"])
            .add_filter("PostScript (*.ps, *.eps, *.prn)", &["ps", "eps", "prn"])
            .add_filter("DXF (*.dxf)", &["dxf"])
            .add_filter("Windows Metafile (*.emf, *.wmf)", &["emf", "wmf"])
            .add_filter("Photoshop (*.psd, *.psb)", &["psd", "psb"])
            .add_filter(
                crate::i18n::tr("file.images"),
                &[
                    "png", "jpg", "jpeg", "bmp", "gif", "webp", "tif", "tiff", "jxl",
                ],
            )
            .pick_files(self, |app, paths| app.import_picked_many(paths));
    }

    /// Import a file into the active layer, by extension.
    /// File > Import of `path`: the objects are added to the active
    /// layer and selected, as one undo step; Options > Global > File
    /// Formats may centre them in the view.
    /// Imported text with a word that has custom optional hyphens gets
    /// hyphenation (Text > Custom Optional Hyphens, "When pasting and
    /// importing text").
    pub(crate) fn hyphenate_imported(&mut self, ids: &[ShapeId]) {
        if self.settings.hyphens_when_pasting && !self.settings.custom_hyphens.is_empty() {
            crate::ui::writing_tools::apply_custom_hyphens(self, ids);
        }
    }

    pub fn import_path(&mut self, path: &std::path::Path) {
        let at = (self.settings.formats.import_place == crate::prefs::ImportPlace::ViewCenter)
            .then(|| self.view_center());
        self.import_path_placed(path, at);
    }

    /// The middle of the drawing window, page space.
    pub fn view_center(&self) -> Point {
        self.view.visible_page_rect(self.canvas_rect).center()
    }

    /// Import `path` like File > Import; `at` puts the middle of what came
    /// there instead of where the file has it.
    pub fn import_path_placed(&mut self, path: &std::path::Path, at: Option<Point>) {
        let before = self.selection.clone();
        self.import_path_as_in_file(path);
        let Some(at) = at else {
            return;
        };
        if self.selection == before || self.selection.is_empty() {
            return;
        }
        self.move_import_to(at);
    }

    /// Put the middle of the selection, just imported, at `at`, in the
    /// import's own undo step.
    pub fn move_import_to(&mut self, at: Point) {
        let Some(b) = self.selection_bounds() else {
            return;
        };
        let d = at - b.center();
        if !(d.x.is_finite() && d.y.is_finite()) {
            return;
        }
        // Part of the import's own undo step.
        let cmd = Command::TransformShapes {
            shapes: self.selection.clone(),
            transform: Affine::translate(d),
        };
        if let Err(e) = self.engine.amend(&cmd) {
            self.status = e.to_string();
        }
    }

    pub(crate) fn import_path_as_in_file(&mut self, path: &std::path::Path) {
        let path = path.to_path_buf();
        // An installed script filter goes before the built-in readers.
        let raw_ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if let Some(filter) = self.import_filter_for(&raw_ext) {
            self.import_with_script(&path, &filter);
            return;
        }
        let ext = Self::file_kind(&path);
        if closed_native_format(&ext) {
            self.status = closed_format_message(&path);
            return;
        }
        if ext == "svg" || ext == "svgz" {
            self.import_svg(&path);
            return;
        }
        if ext == "pdf" || ext == "ai" {
            self.import_pdf(&path);
            return;
        }
        if ext == "dxf" {
            self.import_dxf(&path);
            return;
        }
        if ext == "emf" || ext == "wmf" {
            self.import_metafile(&path);
            return;
        }
        if matches!(ext.as_str(), "plt" | "hpgl" | "hgl") {
            self.import_plt(&path);
            return;
        }
        if matches!(ext.as_str(), "txt" | "rtf" | "docx") {
            self.import_text_file(&path);
            return;
        }
        if crate::spreadsheet_import::is_spreadsheet(&ext) {
            self.import_spreadsheet(&path);
            return;
        }
        if ext == "eps" || ext == "ps" {
            self.import_eps(&path);
            return;
        }
        if ext == "psd" || ext == "psb" {
            self.import_psd(&path);
            return;
        }
        if ext == "pmd" {
            // Its text and pictures (#2822).
            let read = crate::files::read(&path)
                .map_err(|e| e.to_string())
                .and_then(|bytes| crate::pmd_open::document("", &bytes).map(|o| o.doc));
            self.import_document(read);
            return;
        }
        if ext == "tdraw" {
            // A package's fonts, beside the drawing, before its text is
            // laid out, as File > Open has them (#852).
            self.load_package_fonts(&path);
            let read = crate::files::read(&path)
                .and_then(|bytes| tracedraw_core::document::tdraw_text(&bytes))
                .map_err(|e| e.to_string())
                .and_then(|json| {
                    tracedraw_core::Document::from_json(&json).map_err(|e| e.to_string())
                });
            self.import_document(read);
            return;
        }
        if ext != "cdr" && ext != "cmx" {
            self.import_bitmap(&path);
            return;
        }
        let library = is_symbol_library_path(&path);
        let read = Self::open_cdr(&path).map(|(doc, _)| doc);
        let carried = read.as_ref().ok().map(|d| d.cmyk_profile.clone());
        // Several pages: which, and where, asked as for a PDF (#4693).
        let asked = match &read {
            Ok(doc) if !library => self.ask_drawing_pages(&path, doc),
            _ => false,
        };
        if !asked {
            self.import_document_with(read, library);
        }
        if let Some(carried) = carried {
            self.warn_import_profile(carried.as_ref());
        }
        if library {
            self.open_docker(DockerTab::Symbols);
        }
    }

    /// The objects of a drawing read for File > Import (a `.cdr`, `.cmx`
    /// or `.tdraw` file, or the error reading it): those of every page go
    /// into the active layer, selected, as one undo step (#1142).
    fn import_document(&mut self, read: std::result::Result<tracedraw_core::Document, String>) {
        self.import_document_with(read, false);
    }

    /// [`App::import_document`]; the symbols the objects show come along
    /// (#2709), and with `library` (a symbol library, `.csl`) every symbol
    /// the file defines, used on its pages or not, goes to the Symbols
    /// docker, in the same undo step.
    fn import_document_with(
        &mut self,
        read: std::result::Result<tracedraw_core::Document, String>,
        library: bool,
    ) {
        match read {
            Ok(doc) => {
                let Some(layer) = self.active_layer() else {
                    return;
                };
                // Compared without the objects' identities, which this
                // drawing gave its own symbols: the same symbol imported
                // again is found, not added twice.
                let mut symbols: Vec<tracedraw_core::document::Symbol> = self
                    .doc()
                    .symbols
                    .iter()
                    .cloned()
                    .map(symbol_without_uids)
                    .collect();
                let from: Vec<tracedraw_core::document::Symbol> = doc
                    .symbols
                    .iter()
                    .cloned()
                    .map(symbol_without_uids)
                    .collect();
                let had_symbols = symbols.len();
                if library {
                    for index in 0..from.len() {
                        let mut probe = Shape::new(ShapeId(0), ShapeKind::SymbolInstance { index });
                        crate::symbol_paste::bring(&mut probe, &from, &mut symbols);
                    }
                }
                // The imported text keeps its letters; saving the drawing
                // carries the fonts along.
                self.add_carried_fonts(&doc.fonts);
                let mut ids = Vec::new();
                let originals: Vec<Shape> = doc
                    .pages
                    .iter()
                    .flat_map(|p| &p.layers)
                    .flat_map(|l| &l.shapes)
                    .cloned()
                    .collect();
                let mut copies = Vec::new();
                for s in &originals {
                    let id = self.engine.new_shape_id();
                    let mut shape = reid(s.clone(), id, &mut self.engine);
                    self.apply_import_policy(
                        std::slice::from_mut(&mut shape),
                        doc.cmyk_profile.as_ref(),
                    );
                    crate::symbol_paste::bring(&mut shape, &from, &mut symbols);
                    ids.push(id);
                    copies.push(shape);
                }
                // Linked text frames imported together stay a chain.
                crate::textflow::relink_copies(&originals, &mut copies);
                let added = symbols.len() - had_symbols;
                // Symbols this drawing lacks come first, for the instances.
                let mut cmds: Vec<Command> = symbols
                    .drain(had_symbols..)
                    .map(|symbol| Command::AddSymbol { symbol })
                    .collect();
                cmds.extend(
                    copies
                        .into_iter()
                        .map(|shape| Command::AddShape { layer, shape }),
                );
                if cmds.is_empty() {
                    if library {
                        self.status = crate::i18n::tr("status.no_new_symbols");
                    }
                    return;
                }
                if let Err(e) = self.engine.run_batch("Import", &cmds) {
                    self.status = e.to_string();
                } else if library {
                    self.status =
                        crate::i18n::trf("status.symbols_imported", &[("n", &added.to_string())]);
                }
                self.hyphenate_imported(&ids);
                self.select(ids);
            }
            Err(e) => self.status = crate::i18n::trf("status.import_failed", &[("e", &e)]),
        }
    }

    /// Free physical RAM in bytes; 0 when the OS will not say.
    fn free_ram() -> u64 {
        crate::opening::free_ram()
    }

    /// The document and the status line an opened `.cdr` leaves, from
    /// what the reader reported.
    fn cdr_opened(
        doc: tracedraw_core::Document,
        report: tracedraw_cdr::ParseReport,
        anyway: bool,
        unread: &mut usize,
        cdr_version: &mut Option<u16>,
        opened_version: &mut Option<u16>,
    ) -> (tracedraw_core::Document, String) {
        let ver = report.version.map(|v| v.name()).unwrap_or_default();
        for w in &report.warnings {
            log::warn!("cdr: {w}");
        }
        *unread = report.skipped_objects;
        *cdr_version = report.version.map(|v| writable_cdr_version(v.0));
        *opened_version = report.version.map(|v| v.0);
        let mut msg = crate::i18n::trf(
            "status.opened_cdr",
            &[
                ("version", &ver.to_string()),
                ("pages", &report.pages.to_string()),
                ("objects", &report.shapes.to_string()),
                ("skipped", &report.skipped_objects.to_string()),
            ],
        );
        // Opened anyway though damaged: said (#4332).
        if anyway {
            msg.push(' ');
            msg.push_str(&crate::i18n::tr("status.opened_damaged"));
        }
        // An older version than TraceDraw saves: say which version Save
        // will write.
        if let (Some(v), Some(w)) = (report.version, *cdr_version) {
            if v.0 != w {
                msg.push(' ');
                msg.push_str(&crate::i18n::trf(
                    "status.cdr_saves_as",
                    &[("version", &w.to_string())],
                ));
            }
        }
        (doc, msg)
    }

    /// Read a `.cdr` file through the file layer (uploads in a browser).
    pub(crate) fn open_cdr(
        path: &std::path::Path,
    ) -> std::result::Result<(tracedraw_core::Document, tracedraw_cdr::ParseReport), String> {
        Self::open_cdr_with(path, false).map_err(|(e, _)| e)
    }

    /// [`App::open_cdr`], reading damaged streams as far as they go when
    /// `anyway` (#4332). An error comes with why the file is damaged when
    /// that is why it was refused.
    pub(crate) fn open_cdr_with(
        path: &std::path::Path,
        anyway: bool,
    ) -> std::result::Result<
        (tracedraw_core::Document, tracedraw_cdr::ParseReport),
        (String, Option<String>),
    > {
        tracedraw_cdr::set_open_ram(Self::free_ram());
        let (mut doc, report) = crate::files::open_cdr(path, anyway).map_err(|e| {
            let why = match &e {
                tracedraw_cdr::Error::Damaged(why) => Some(why.clone()),
                _ => None,
            };
            (crate::opening::cdr_error_message(&e), why)
        })?;
        // Clones saved by TraceDraw follow their masters again (#2879).
        crate::object_clone::rebase_clone_links(&mut doc);
        // Text that continues in other frames flows on into them (#4104).
        crate::textflow::link_and_flow_marked_frames(&mut doc);
        Ok((doc, report))
    }

    /// The objects a drawing or picture file holds, as File > Import reads
    /// them, without a drawing to put them in: for macros, whose
    /// `Layer.Import` took pictures only, so drawings (SVG, PDF and the
    /// others) did not come in (#5230). A PDF or a drawing of several
    /// pages gives its first page; a picture gives one bitmap, sized at
    /// its resolution.
    pub(crate) fn read_file_objects(path: &std::path::Path) -> std::result::Result<Vec<Shape>, String> {
        use tracedraw_core::id::IdSource;
        let ext = Self::file_kind(path);
        if closed_native_format(&ext) {
            return Err(closed_format_message(path));
        }
        let bytes = || crate::files::read(path).map_err(|e| e.to_string());
        let first_page = |doc: tracedraw_core::Document| -> Vec<Shape> {
            doc.pages
                .first()
                .map(|p| p.layers.iter().flat_map(|l| l.shapes.iter().cloned()).collect())
                .unwrap_or_default()
        };
        Ok(match ext.as_str() {
            "svg" | "svgz" => {
                let text = Self::read_svg_text(path)?;
                tracedraw_io::svg_import::parse(&text, &mut IdSource::default())?.shapes
            }
            "pdf" | "ai" => tracedraw_io::pdf_import::parse(&bytes()?, &mut IdSource::default())?
                .pages
                .into_iter()
                .next()
                .map(|p| p.shapes)
                .unwrap_or_default(),
            "dxf" => {
                let text = String::from_utf8_lossy(&bytes()?).into_owned();
                tracedraw_io::dxf::parse(&text, &mut IdSource::default())?.shapes
            }
            "emf" | "wmf" => tracedraw_io::emf::parse(&bytes()?, &mut IdSource::default())?.shapes,
            "plt" | "hpgl" | "hgl" => tracedraw_io::plt::parse(&bytes()?, &mut IdSource::default())?.shapes,
            "eps" | "ps" => tracedraw_io::eps_import::parse(&bytes()?, &mut IdSource::default())?.shapes,
            "psd" | "psb" => tracedraw_io::psd::parse(&bytes()?, &mut IdSource::default())?.shapes,
            "cdr" | "cmx" => first_page(Self::open_cdr(path)?.0),
            "tdraw" => {
                let json = tracedraw_core::document::tdraw_text(&bytes()?).map_err(|e| e.to_string())?;
                first_page(tracedraw_core::Document::from_json(&json).map_err(|e| e.to_string())?)
            }
            _ => {
                let img = crate::files::open_image(path)
                    .map_err(|e| e.to_string())?
                    .to_rgba8();
                let (w, h) = img.dimensions();
                let png = crate::bitmap_fx::encode(&img).ok_or("encode failed")?;
                let (mm_w, mm_h) = (w as f64 * 25.4 / 96.0, h as f64 * 25.4 / 96.0);
                vec![Shape::new(
                    ShapeId(0),
                    ShapeKind::Bitmap {
                        rect: Rect::new(0.0, 0.0, mm_w, mm_h),
                        width_px: w,
                        height_px: h,
                        png: png.into(),
                        fx: None,
                    },
                )]
            }
        })
    }

    /// Read an SVG file (plain or gzip-compressed) as text.
    fn read_svg_text(path: &std::path::Path) -> std::result::Result<String, String> {
        let bytes = crate::files::read(path).map_err(|e| e.to_string())?;
        if bytes.len() > 2 && bytes[0] == 0x1f && bytes[1] == 0x8b {
            use std::io::Read;
            let mut out = String::new();
            flate2::read::GzDecoder::new(&bytes[..])
                .read_to_string(&mut out)
                .map_err(|e| e.to_string())?;
            Ok(out)
        } else {
            String::from_utf8(bytes).map_err(|e| e.to_string())
        }
    }

    /// Import an SVG into the active layer, keeping its groups and clips.
    pub fn import_svg(&mut self, path: &std::path::Path) {
        let Some(layer) = self.active_layer() else {
            return;
        };
        let parsed = Self::read_svg_text(path).and_then(|text| {
            tracedraw_io::svg_import::parse(&text, &mut tracedraw_core::id::IdSource::default())
        });
        match parsed {
            Ok(imported) => {
                let mut cmds = Vec::new();
                let mut ids = Vec::new();
                for s in imported.shapes {
                    let id = self.engine.new_shape_id();
                    let shape = reid(s, id, &mut self.engine);
                    ids.push(id);
                    cmds.push(Command::AddShape { layer, shape });
                }
                if let Err(e) = self.engine.run_batch("Import", &cmds) {
                    self.status = e.to_string();
                }
                self.hyphenate_imported(&ids);
                self.select(ids);
            }
            Err(e) => self.status = crate::i18n::trf("status.import_failed", &[("e", &e)]),
        }
    }

    /// Import a PDF or AI file: one page goes into the active layer; for
    /// several, a dialog asks which pages and where.
    pub fn import_pdf(&mut self, path: &std::path::Path) {
        self.import_pdf_with_password(path, "");
    }

    /// [`App::import_pdf`] with the password of a protected file.
    pub fn import_pdf_with_password(&mut self, path: &std::path::Path, password: &str) {
        use tracedraw_io::pdf_import::ImportError;
        if self.ask_pdf_text(path, true) {
            return;
        }
        let options = self.pdf_options();
        let parsed = crate::files::read(path)
            .map_err(|e| ImportError::Failed(e.to_string()))
            .and_then(|bytes| {
                tracedraw_io::pdf_import::parse_with_options(
                    &bytes,
                    &mut tracedraw_core::id::IdSource::default(),
                    password,
                    options,
                )
            });
        if matches!(parsed, Err(ImportError::NeedsPassword)) {
            self.pdf_text_chosen = true;
            self.ask_pdf_password(path.to_path_buf(), true, !password.is_empty());
            return;
        }
        match parsed {
            Ok(mut imported) => {
                if options.text_as_curves {
                    crate::ui::pdf_import_dialog::remaining_text_to_curves(&mut imported.pages);
                }
                if imported.pages.len() > 1 {
                    // Which pages, and where (a page of their own each, or
                    // the current page).
                    self.ask_pdf_pages(path, imported);
                } else {
                    self.import_pdf_pages(path, &imported, &[0], false);
                }
            }
            Err(e) => {
                self.status = crate::i18n::trf("status.import_failed", &[("e", &e.to_string())])
            }
        }
    }

    /// Import a Photoshop file: one bitmap per layer, grouped.
    pub fn import_psd(&mut self, path: &std::path::Path) {
        let Some(layer) = self.active_layer() else {
            return;
        };
        let parsed = crate::files::read(path)
            .map_err(|e| e.to_string())
            .and_then(|bytes| {
                let mut imported =
                    tracedraw_io::psd::parse(&bytes, &mut tracedraw_core::id::IdSource::default())?;
                // A 1-bit, grayscale or indexed file keeps its mode (#3025).
                crate::bitmap_file::keep_psd_mode(&bytes, &mut imported.shapes);
                Ok((imported, crate::bitmap_file::psd_is_duotone(&bytes)))
            });
        match parsed {
            Ok((imported, duotone)) => {
                // Its inks are not read: say so, with the option on (#3025).
                if duotone && self.settings.warnings.psd_duotone {
                    self.status = crate::i18n::tr("status.psd_duotone");
                }
                let mut children = Vec::new();
                for s in imported.shapes {
                    let id = self.engine.new_shape_id();
                    children.push(reid(s, id, &mut self.engine));
                }
                let shape = match children.len() {
                    0 => return,
                    1 => children.remove(0),
                    _ => {
                        let id = self.engine.new_shape_id();
                        let mut g = Shape::new(id, ShapeKind::Group { children });
                        g.fill = Fill::None;
                        g.stroke = None;
                        g.name = path.file_stem().map(|s| s.to_string_lossy().to_string());
                        g
                    }
                };
                let id = shape.id;
                self.run(Command::AddShape { layer, shape });
                self.select(vec![id]);
            }
            Err(e) => self.status = crate::i18n::trf("status.import_failed", &[("e", &e)]),
        }
    }

    /// Import an HPGL plotter file into the active layer.
    pub fn import_plt(&mut self, path: &std::path::Path) {
        let Some(layer) = self.active_layer() else {
            return;
        };
        let parsed = crate::files::read(path)
            .map_err(|e| e.to_string())
            .and_then(|bytes| {
                tracedraw_io::plt::parse(&bytes, &mut tracedraw_core::id::IdSource::default())
            });
        match parsed {
            Ok(imported) => {
                let mut cmds = Vec::new();
                let mut ids = Vec::new();
                for s in imported.shapes {
                    let id = self.engine.new_shape_id();
                    let shape = reid(s, id, &mut self.engine);
                    ids.push(id);
                    cmds.push(Command::AddShape { layer, shape });
                }
                if let Err(e) = self.engine.run_batch("Import", &cmds) {
                    self.status = e.to_string();
                }
                for w in &imported.warnings {
                    log::warn!("plt import: {w}");
                }
                self.hyphenate_imported(&ids);
                self.select(ids);
            }
            Err(e) => self.status = crate::i18n::trf("status.import_failed", &[("e", &e)]),
        }
    }

    /// Parse a text document (TXT, RTF, DOCX) by extension.
    pub(crate) fn parse_text_file(
        path: &std::path::Path,
    ) -> Result<tracedraw_io::text_import::ImportedText, String> {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let bytes = crate::files::read(path).map_err(|e| e.to_string())?;
        match ext.as_str() {
            "rtf" => tracedraw_io::text_import::parse_rtf(&bytes),
            "docx" => tracedraw_io::text_import::parse_docx(&bytes),
            _ => Ok(tracedraw_io::text_import::parse_txt(&bytes)),
        }
    }

    /// Import a text document (TXT, RTF, DOCX) as a paragraph text frame
    /// as wide as the page inside 20 mm margins, or the document's own
    /// margins when it gives them (DOCX), and as tall as its lines (#5828).
    /// A text longer than the page
    /// goes on over new pages after the current one, of its size, in
    /// frames linked one to the next; a page break of the file starts a
    /// new page (#4780). One undo step.
    pub fn import_text_file(&mut self, path: &std::path::Path) {
        let Some(layer) = self.active_layer() else {
            return;
        };
        match Self::parse_text_file(path) {
            Ok(imported) => {
                for w in &imported.warnings {
                    log::warn!("text import: {w}");
                }
                let page = self.page_rect();
                let margin = 20.0_f64.min(page.width() / 4.0).min(page.height() / 4.0);
                let place = match imported.page {
                    // The file's margins, on this page.
                    Some(setup) => {
                        let fits = setup.left + setup.right < page.width() - 10.0
                            && setup.top + setup.bottom < page.height() - 10.0;
                        let (l, t, r, b) = if fits {
                            (setup.left, setup.top, setup.right, setup.bottom)
                        } else {
                            (margin, margin, margin, margin)
                        };
                        tracedraw_io::text_import::Placement {
                            origin_top_left: Point::new(page.x0 + l, page.y1 - t),
                            size: Size::new(page.width() - l - r, page.height() - t - b),
                        }
                    }
                    None => tracedraw_io::text_import::Placement {
                        origin_top_left: Point::new(page.x0 + margin, page.y1 - margin),
                        size: Size::new(page.width() - 2.0 * margin, page.height() - 2.0 * margin),
                    },
                };
                let name = path.file_stem().map(|s| s.to_string_lossy().to_string());
                let mut frames = {
                    let engine = &mut self.engine;
                    crate::textflow::paginate_text(imported, place, || engine.new_shape_id())
                };
                for f in &mut frames {
                    f.name = name.clone();
                }
                // A text that fits on the page comes in a frame as tall as
                // its lines, its top edge where the page's text starts,
                // not a frame filling the page below it (#5828).
                if let [only] = frames.as_mut_slice() {
                    if let ShapeKind::Text {
                        spans,
                        origin,
                        frame: Some(frame),
                        align,
                        para,
                        ..
                    } = &mut only.kind
                    {
                        if let Some((o, f)) =
                            crate::text_frames::grown_frame(spans, *origin, *frame, *align, para)
                        {
                            if f.height < frame.height {
                                *origin = o;
                                *frame = f;
                            }
                        }
                    }
                }
                let first = frames.remove(0);
                let first_id = first.id;
                let mut cmds = vec![Command::AddShape {
                    layer,
                    shape: first,
                }];
                let at = self.page_index() + 1;
                let size = self.doc().pages.get(self.page_index()).map(|p| p.size);
                let base = self.doc().pages.len();
                for (k, frame) in frames.into_iter().enumerate() {
                    cmds.push(Command::InsertPage {
                        at: at + k,
                        name: Some(crate::i18n::trf(
                            "doc.page_n",
                            &[("n", &(base + k + 1).to_string())],
                        )),
                        size: size.unwrap_or(tracedraw_core::document::paper::A4),
                        layer: Some(crate::i18n::trf("docker.layer_n", &[("n", "1")])),
                        shapes: vec![frame],
                    });
                }
                let added_pages = cmds.len() > 1;
                if let Err(e) = self.engine.run_batch("Import", &cmds) {
                    self.status = e.to_string();
                    return;
                }
                if added_pages {
                    self.renumber_default_pages();
                }
                self.select(vec![first_id]);
                self.check_missing_fonts();
            }
            Err(e) => self.status = crate::i18n::trf("status.import_failed", &[("e", &e)]),
        }
    }

    /// Import an EPS file into the active layer.
    pub fn import_eps(&mut self, path: &std::path::Path) {
        let Some(layer) = self.active_layer() else {
            return;
        };
        let parsed = crate::files::read(path)
            .map_err(|e| e.to_string())
            .and_then(|bytes| {
                tracedraw_io::eps_import::parse(
                    &bytes,
                    &mut tracedraw_core::id::IdSource::default(),
                )
            });
        match parsed {
            // A program that drew nothing the reader keeps: said, rather
            // than nothing happening at all (#4668).
            Ok(imported) if imported.shapes.is_empty() => {
                let mut e = String::from("no objects could be read from it");
                if let Some(w) = imported.warnings.first() {
                    e.push_str(&format!(" ({w})"));
                }
                log::warn!("eps import: {}", imported.warnings.join("; "));
                self.status = crate::i18n::trf("status.import_failed", &[("e", &e)]);
            }
            Ok(imported) => {
                let mut cmds = Vec::new();
                let mut ids = Vec::new();
                for s in imported.shapes {
                    let id = self.engine.new_shape_id();
                    let shape = reid(s, id, &mut self.engine);
                    ids.push(id);
                    cmds.push(Command::AddShape { layer, shape });
                }
                if let Err(e) = self.engine.run_batch("Import", &cmds) {
                    self.status = e.to_string();
                }
                if !imported.warnings.is_empty() {
                    log::warn!("eps import: {}", imported.warnings.join("; "));
                }
                self.hyphenate_imported(&ids);
                self.select(ids);
            }
            Err(e) => self.status = crate::i18n::trf("status.import_failed", &[("e", &e)]),
        }
    }

    /// Import an EMF or WMF metafile into the active layer.
    pub fn import_metafile(&mut self, path: &std::path::Path) {
        let Some(layer) = self.active_layer() else {
            return;
        };
        let parsed = crate::files::read(path)
            .map_err(|e| e.to_string())
            .and_then(|bytes| {
                tracedraw_io::emf::parse(&bytes, &mut tracedraw_core::id::IdSource::default())
            });
        match parsed {
            Ok(imported) => {
                let mut cmds = Vec::new();
                let mut ids = Vec::new();
                for s in imported.shapes {
                    let id = self.engine.new_shape_id();
                    let shape = reid(s, id, &mut self.engine);
                    ids.push(id);
                    cmds.push(Command::AddShape { layer, shape });
                }
                if let Err(e) = self.engine.run_batch("Import", &cmds) {
                    self.status = e.to_string();
                }
                if !imported.warnings.is_empty() {
                    log::warn!("metafile import: {}", imported.warnings.join("; "));
                }
                self.hyphenate_imported(&ids);
                self.select(ids);
            }
            Err(e) => self.status = crate::i18n::trf("status.import_failed", &[("e", &e)]),
        }
    }

    /// Import a DXF drawing into the active layer.
    pub fn import_dxf(&mut self, path: &std::path::Path) {
        let Some(layer) = self.active_layer() else {
            return;
        };
        let parsed = crate::files::read(path)
            .map_err(|e| e.to_string())
            .and_then(|bytes| {
                let text = String::from_utf8_lossy(&bytes).into_owned();
                tracedraw_io::dxf::parse(&text, &mut tracedraw_core::id::IdSource::default())
            });
        match parsed {
            Ok(imported) => {
                let mut cmds = Vec::new();
                let mut ids = Vec::new();
                for s in imported.shapes {
                    let id = self.engine.new_shape_id();
                    let shape = reid(s, id, &mut self.engine);
                    ids.push(id);
                    cmds.push(Command::AddShape { layer, shape });
                }
                if let Err(e) = self.engine.run_batch("Import", &cmds) {
                    self.status = e.to_string();
                }
                self.hyphenate_imported(&ids);
                self.select(ids);
            }
            Err(e) => self.status = crate::i18n::trf("status.import_failed", &[("e", &e)]),
        }
    }

    /// Reset rotation/skew/scale, keeping the object where it is.
    pub fn clear_transformations(&mut self) {
        let shapes = self.selected_shapes();
        let cmds: Vec<Command> = shapes
            .iter()
            .map(|s| {
                let c = s.bounds().center();
                let local_c = s.transform.inverse() * c;
                let t = Affine::translate(c - local_c);
                Command::TransformShapes {
                    shapes: vec![s.id],
                    transform: t * s.transform.inverse(),
                }
            })
            .collect();
        if !cmds.is_empty() {
            let _ = self.run_batch_keeping_lines("Clear Transformations", &cmds);
        }
    }

    /// File > Export as PDF: the dialog for the active drawing.
    /// File > Package: the Package Drawing dialog (#852).
    pub fn package_dialog(&mut self) {
        self.dialog =
            crate::ui::dialogs::Dialog::Package(crate::ui::package_dialog::PackageState::new(self));
    }

    /// File > Publish to PDF. On the desktop the Save dialog comes first,
    /// in the folder a PDF was last written to, as File > Export does
    /// (#4237): the name, then the PDF's settings, which are kept from
    /// the last time, and OK writes it. In the browser and on Android the
    /// settings come first (see `EXPORT_FILE_FIRST`).
    pub fn publish_pdf(&mut self) {
        let st = crate::ui::publish_pdf::PublishState::new(self);
        if !crate::ui::dialogs::EXPORT_FILE_FIRST {
            self.dialog = crate::ui::dialogs::Dialog::PublishPdf(Box::new(st));
            return;
        }
        crate::ui::publish_pdf::pdf_save_dialog(&st.file).save_file(self, move |app, path| {
            let mut st = st;
            st.file = crate::ui::publish_pdf::with_pdf_extension(path);
            app.dialog = crate::ui::dialogs::Dialog::PublishPdf(Box::new(st));
        });
    }

    /// The Publish to PDF dialog at once, its file chosen in it: the
    /// Export dialog's PDF Settings button, which has its file.
    pub fn publish_pdf_dialog(&mut self) {
        self.dialog = crate::ui::dialogs::Dialog::PublishPdf(Box::new(
            crate::ui::publish_pdf::PublishState::new(self),
        ));
    }

    // ----- view --------------------------------------------------------------

    pub fn zoom_to_page(&mut self) {
        self.note_view_step(crate::view_steps::ViewStep::FitPage);
        self.fit_page_view();
    }

    fn fit_page_view(&mut self) {
        // In the Multipage View the page in use fills the window, not
        // every page shown (#3780); a new view still fits them all.
        if self.multipage && self.canvas_rect.is_positive() {
            let page = self.page_rect();
            self.view.fit(page, self.canvas_rect);
            return;
        }
        self.fit_pending = true;
    }

    /// The view a drawing opens in, in a window showing `canvas`, after
    /// the page was fitted to it: Options > Display > View when a drawing
    /// opens (#1134). As saved takes the page, the point in the middle of
    /// the window and the zoom the drawing was saved with; a drawing
    /// saved without them (or with numbers that cannot be used) stays
    /// fitted to the page.
    pub fn apply_open_view(&mut self, canvas: egui::Rect) {
        use crate::settings::OpenView;
        let keep = self.canvas_rect;
        self.canvas_rect = canvas;
        match self.settings.open_view {
            OpenView::FitPage => {}
            OpenView::FitObjects => {
                if !self.multipage {
                    if let Some(b) = self.drawn_bounds() {
                        self.view.fit(
                            b.inflate(b.width() * 0.05 + 1.0, b.height() * 0.05 + 1.0),
                            canvas,
                        );
                    }
                }
            }
            OpenView::PageWidth => self.zoom_to_page_width(),
            OpenView::PageHeight => self.zoom_to_page_height(),
            OpenView::Actual => {
                let c = self.page_rect().center();
                self.centre_view_at(c, 100.0, canvas);
            }
            OpenView::Percent => {
                let c = self.page_rect().center();
                let percent = self.settings.open_zoom_percent;
                // A number read from damaged settings opens at real size.
                let percent = if percent.is_finite() {
                    percent.clamp(
                        *crate::settings::OPEN_ZOOM_RANGE.start(),
                        *crate::settings::OPEN_ZOOM_RANGE.end(),
                    )
                } else {
                    100.0
                };
                self.centre_view_at(c, percent, canvas);
            }
            OpenView::AsSaved => {
                let pages = self.doc().pages.len();
                if let Some(v) = self.doc().saved_view.filter(|v| v.is_valid(pages)) {
                    if let Some(id) = self.doc().pages.get(v.page).map(|p| p.id) {
                        if self.multipage {
                            self.multipage_activate(id);
                        } else if id != self.page {
                            self.page = id;
                            self.view.fit(self.fit_rect(), canvas);
                        }
                        if !self.multipage {
                            self.centre_view_at(
                                Point::new(v.x, v.y),
                                v.zoom_percent as f32,
                                canvas,
                            );
                        }
                    }
                }
            }
        }
        self.canvas_rect = keep;
    }

    /// Put page point `p` in the middle of `canvas` at `percent` zoom.
    fn centre_view_at(&mut self, p: Point, percent: f32, canvas: egui::Rect) {
        let zoom = (percent / 100.0 * self.zoom_100()).clamp(0.05, 400.0);
        if !zoom.is_finite() {
            return;
        }
        let c = canvas.center();
        self.view.zoom = zoom;
        self.view.origin = Pos2::new(c.x - p.x as f32 * zoom, c.y + p.y as f32 * zoom);
    }

    /// Keep the page, the point in the middle of the window and the zoom
    /// in the drawing, for As saved (#1134); no undo step, no change mark.
    pub fn keep_saved_view(&mut self) {
        let c = self.view.to_page(self.canvas_rect.center());
        let view = tracedraw_core::document::SavedView {
            page: self.page_index(),
            x: c.x,
            y: c.y,
            zoom_percent: self.zoom_percent() as f64,
        };
        let view = view.is_valid(self.doc().pages.len()).then_some(view);
        if view != self.doc().saved_view {
            if let Err(e) = self.engine.run(&Command::SetSavedView { view }) {
                log::warn!("saved view: {e}");
            }
        }
    }

    /// Zoom so the page's width fills the window, keeping the vertical
    /// position.
    pub fn zoom_to_page_width(&mut self) {
        let page = self.page_rect();
        let cy = self.view.to_page(self.canvas_rect.center()).y;
        let r = Rect::new(page.x0, cy - 1e-3, page.x1, cy + 1e-3);
        self.view.fit(r, self.canvas_rect);
    }

    /// Zoom so the page's height fills the window, keeping the horizontal
    /// position.
    pub fn zoom_to_page_height(&mut self) {
        let page = self.page_rect();
        let cx = self.view.to_page(self.canvas_rect.center()).x;
        let r = Rect::new(cx - 1e-3, page.y0, cx + 1e-3, page.y1);
        self.view.fit(r, self.canvas_rect);
    }

    pub fn zoom_to_fit(&mut self) {
        self.note_view_step(crate::view_steps::ViewStep::FitAll);
        // In the Multipage View, the objects of the page in use (#3780).
        if self.multipage && self.drawn_bounds().is_none() {
            self.fit_page_view();
            return;
        }
        let Some(b) = self.drawn_bounds() else {
            self.fit_pending = true;
            return;
        };
        let margin = self.fit_margin();
        self.view.fit_with_margin(b, self.canvas_rect, margin);
    }

    /// The edge Zoom to Fit and Zoom to Selection leave round what they
    /// show: thin, but wide enough for the selection handles, which
    /// stand outside the selection box (#5717: with everything selected,
    /// the window's edge cut the corner handles in half).
    pub fn fit_margin(&self) -> f32 {
        crate::view::TIGHT_FIT_MARGIN.max(self.handle_offset() + self.handle_size() / 2.0 + 2.0)
    }

    /// The bounds of what the current page draws: its objects with their
    /// shadows, contours, extrusions and other live effects, so Zoom to
    /// Fit leaves a margin round a shadow too, not only round the
    /// objects' own outlines (#2898).
    pub fn drawn_bounds(&self) -> Option<Rect> {
        let page = self.doc().page(self.page).ok()?;
        page.layers
            .iter()
            .flat_map(|l| &l.shapes)
            .map(|s| {
                let b = self.visual_bounds(s);
                match s.shadow.filter(|sh| sh.opacity > 0.0) {
                    Some(sh) => b.union(sh.bounds(s.shadow_box())),
                    None => b,
                }
            })
            .filter(|b| {
                b.x0.is_finite() && b.y0.is_finite() && b.x1.is_finite() && b.y1.is_finite()
            })
            .reduce(|a, b| a.union(b))
    }

    pub fn zoom_to_selection(&mut self) {
        self.note_view_step(crate::view_steps::ViewStep::FitSelection);
        if let Some(b) = self.selection_bounds() {
            let margin = self.fit_margin();
            self.view.fit_with_margin(b, self.canvas_rect, margin);
        }
    }

    /// Interface points per mm at 100%: real size at the calibrated screen
    /// resolution (Options > Display > Ruler calibration, 96 per inch by
    /// default; 96 when Zoom relative to 1:1 is off), or in the Pixels view one pixel at the system's scaling
    /// per document pixel. Both go through the interface's zoom, which
    /// sizes the menus and bars, never the drawing.
    fn zoom_100(&self) -> f32 {
        let per_inch = if self.view_mode == ViewMode::Pixels {
            self.document_dpi().max(1.0) as f32
                / crate::ui::ui_zoom(crate::settings::effective_ui_size(&self.settings))
        } else {
            crate::settings::zoom_points_per_inch(&self.settings)
        };
        per_inch / 25.4
    }

    pub fn zoom_percent(&self) -> f32 {
        self.view.zoom / self.zoom_100() * 100.0
    }

    pub fn set_zoom_percent(&mut self, pct: f32) {
        let anchor: Pos2 = self.canvas_rect.center();
        let target = pct / 100.0 * self.zoom_100();
        self.view.zoom_at(anchor, target / self.view.zoom);
    }

    pub fn add_page(&mut self) {
        let size = self.page_size();
        self.run(self.localized_page(size));
        if let Some(p) = self.doc().pages.last() {
            self.page = p.id;
        }
        self.selection.clear();
        self.selected_layers.clear();
        self.fit_pending = true;
    }

    /// The document navigator's insert buttons: a page like the current
    /// one, before or after it, made current, in one undo step.
    pub fn insert_page(&mut self, after: bool) {
        let idx = self.page_index();
        let size = self.page_size();
        let Command::AddPage { name, size, layer } = self.localized_page(size) else {
            return;
        };
        let old: Vec<PageId> = self.doc().pages.iter().map(|p| p.id).collect();
        self.run(Command::InsertPage {
            at: if after { idx + 1 } else { idx },
            name,
            size,
            layer,
            shapes: Vec::new(),
        });
        let Some(new) = self
            .doc()
            .pages
            .iter()
            .map(|p| p.id)
            .find(|id| !old.contains(id))
        else {
            return;
        };
        self.page = new;
        self.selection.clear();
        self.selected_layers.clear();
        self.fit_pending = true;
    }

    /// Duplicate the current page before or after it, with its layers
    /// only or with their contents too; the copy becomes the current page.
    pub fn duplicate_page(&mut self, before: bool, contents: bool) {
        let page = self.page;
        let old: Vec<_> = self.doc().pages.iter().map(|p| p.id).collect();
        let originals = self.page_shapes(page);
        let revision = self.engine.revision();
        self.run(Command::DuplicatePage {
            page,
            before,
            contents,
        });
        let new = self.doc().pages.iter().position(|p| !old.contains(&p.id));
        if let Some(i) = new.filter(|_| self.settings.page_copy_next_number) {
            let from = self.doc().page(page).map(|p| p.name.clone()).unwrap_or_default();
            if let Some(name) = next_page_number(&from) {
                let id = self.doc().pages[i].id;
                let cmd = Command::RenamePage { page: id, name };
                if let Err(e) = self.engine.amend_batch("Duplicate Page", &[cmd]) {
                    self.status = e.to_string();
                }
            }
        }
        // A copy of a page with the name every page gets by its place
        // ("Page 1") is named by its own place too, and the pages after
        // it follow (#6867: it was "Page 1 (copy)").
        if let Some(i) = new {
            let copy = &self.doc().pages[i];
            let automatic = copy
                .name
                .strip_suffix(" (copy)")
                .and_then(crate::page_names::default_name_pattern);
            if let Some(pattern) = automatic {
                let cmd = Command::RenamePage {
                    page: copy.id,
                    name: pattern.replace("{n}", &(i + 1).to_string()),
                };
                if let Err(e) = self.engine.amend_batch("Duplicate Page", &[cmd]) {
                    self.status = e.to_string();
                }
                self.renumber_default_pages();
            }
        }
        if let Some(i) = new.filter(|_| contents && self.engine.revision() != revision) {
            let id = self.doc().pages[i].id;
            let cmds = self.relink_page_copies(&originals, &self.page_shapes(id));
            if !cmds.is_empty() {
                if let Err(e) = self.engine.amend_batch("Duplicate Page", &cmds) {
                    self.status = e.to_string();
                }
            }
        }
        if let Some(i) = new {
            self.goto_page(i);
        }
    }

    /// The objects on the layers of `page`, bottom layer first.
    fn page_shapes(&self, page: PageId) -> Vec<Shape> {
        self.doc()
            .page(page)
            .map(|p| {
                p.layers
                    .iter()
                    .flat_map(|l| l.shapes.iter().cloned())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The commands that make the objects of a duplicated page `copies`
    /// (made of `originals`, member by member) link among themselves: a
    /// copied chain of linked text frames is a chain of the copies and a
    /// copied blend ends at the copy of its end object. They named the
    /// original page's objects, so the copied frames ran on into the
    /// original chain and a copied blend drew its steps to the original
    /// end object.
    fn relink_page_copies(&self, originals: &[Shape], copies: &[Shape]) -> Vec<Command> {
        fn strip(s: &mut Shape) {
            crate::textflow::without_links(&mut s.data);
            match &mut s.kind {
                ShapeKind::Group { children } => children.iter_mut().for_each(strip),
                ShapeKind::ClipFrame { frame, contents } => {
                    strip(frame);
                    contents.iter_mut().for_each(strip);
                }
                _ => {}
            }
        }
        fn changes(was: &Shape, now: &Shape, out: &mut Vec<Command>) {
            if was.data != now.data {
                out.push(Command::SetObjectData {
                    shape: now.id,
                    data: now.data.clone(),
                });
            }
            if was.effects != now.effects {
                out.push(Command::SetEffects {
                    shape: now.id,
                    effects: now.effects.clone(),
                });
            }
            match (&was.kind, &now.kind) {
                (ShapeKind::Group { children: a }, ShapeKind::Group { children: b }) => {
                    a.iter().zip(b).for_each(|(x, y)| changes(x, y, out));
                }
                (
                    ShapeKind::ClipFrame {
                        frame: fa,
                        contents: a,
                    },
                    ShapeKind::ClipFrame {
                        frame: fb,
                        contents: b,
                    },
                ) => {
                    changes(fa, fb, out);
                    a.iter().zip(b).for_each(|(x, y)| changes(x, y, out));
                }
                _ => {}
            }
        }
        if originals.len() != copies.len() {
            return Vec::new();
        }
        let mut fixed = copies.to_vec();
        fixed.iter_mut().for_each(strip);
        crate::textflow::relink_copies(originals, &mut fixed);
        let mut out = Vec::new();
        for (was, now) in copies.iter().zip(&fixed) {
            changes(was, now, &mut out);
        }
        out
    }

    pub fn delete_page(&mut self) {
        let page = self.page;
        let flow = self.flow_around_deleted_pages(&[page]);
        let revision = self.engine.revision();
        self.run(Command::DeletePage { page });
        if self.engine.revision() != revision {
            self.amend_flow("Delete Page", flow);
        }
        if let Some(p) = self.doc().pages.first() {
            self.page = p.id;
        }
        self.selection.clear();
        self.selected_layers.clear();
        self.fit_pending = true;
    }

    /// Page > Delete Page: the pages from index `a` to `b` (0 = the
    /// first, both kept in range) in one undo step, never every page; the
    /// page after them (else the one before) is the current one (#500).
    pub fn delete_pages(&mut self, a: usize, b: usize) {
        let ids: Vec<_> = self.doc().pages.iter().map(|p| p.id).collect();
        let n = ids.len();
        if n == 0 || a > b || a >= n || b + 1 - a >= n {
            return;
        }
        let b = b.min(n - 1);
        let cmds: Vec<Command> = ids[a..=b]
            .iter()
            .map(|&page| Command::DeletePage { page })
            .collect();
        let flow = self.flow_around_deleted_pages(&ids[a..=b]);
        if let Err(e) = self.engine.run_batch("Delete Page", &cmds) {
            self.status = e.to_string();
            return;
        }
        self.amend_flow("Delete Page", flow);
        self.renumber_default_pages();
        let next = ids
            .get(b + 1)
            .or_else(|| a.checked_sub(1).and_then(|i| ids.get(i)));
        if let Some(&p) = next {
            self.page = p;
        }
        self.selection.clear();
        self.selected_layers.clear();
        self.fit_pending = true;
    }

    /// Delete the pages `pages` (any of them, in one undo step), never
    /// every page; the first page left after the first deleted one (else
    /// the last page left) is the current one (#5507).
    pub fn delete_picked_pages(&mut self, pages: &[PageId]) {
        let ids: Vec<PageId> = self.doc().pages.iter().map(|p| p.id).collect();
        let gone: Vec<PageId> = ids.iter().copied().filter(|p| pages.contains(p)).collect();
        if gone.is_empty() || gone.len() >= ids.len() {
            return;
        }
        let cmds: Vec<Command> = gone.iter().map(|&page| Command::DeletePage { page }).collect();
        let flow = self.flow_around_deleted_pages(&gone);
        if let Err(e) = self.engine.run_batch("Delete Page", &cmds) {
            self.status = e.to_string();
            return;
        }
        self.amend_flow("Delete Page", flow);
        self.renumber_default_pages();
        let first = ids.iter().position(|p| gone.contains(p)).unwrap_or(0);
        let next = ids[first..]
            .iter()
            .find(|p| !gone.contains(p))
            .or_else(|| ids.iter().rev().find(|p| !gone.contains(p)));
        if let Some(&p) = next {
            self.page = p;
        }
        self.picked_pages.clear();
        self.selection.clear();
        self.selected_layers.clear();
        self.fit_pending = true;
    }

    /// Move the pages `pages` together, keeping their order, so they sit
    /// before the `slot`-th of the other pages (all of them when `slot` is
    /// past the end), in one undo step (#5507).
    pub fn move_picked_pages(&mut self, pages: &[PageId], slot: usize) {
        let ids: Vec<PageId> = self.doc().pages.iter().map(|p| p.id).collect();
        let moved: Vec<PageId> = ids.iter().copied().filter(|p| pages.contains(p)).collect();
        if moved.is_empty() {
            return;
        }
        let mut order: Vec<PageId> = ids.iter().copied().filter(|p| !pages.contains(p)).collect();
        let at = slot.min(order.len());
        for (k, p) in moved.iter().enumerate() {
            order.insert(at + k, *p);
        }
        let mut sim = ids.clone();
        let mut cmds = Vec::new();
        for (j, want) in order.iter().enumerate() {
            if sim[j] != *want {
                let from = sim.iter().position(|p| p == want).unwrap_or(j);
                let p = sim.remove(from);
                sim.insert(j, p);
                cmds.push(Command::MovePage { page: *want, to: j });
            }
        }
        if cmds.is_empty() {
            return;
        }
        if let Err(e) = self.engine.run_batch("Move Page", &cmds) {
            self.status = e.to_string();
        }
        self.page_tabs_followed = None;
    }

    /// The commands that keep the text of linked frame chains running
    /// through the pages `pages` when they are deleted: the frames left
    /// take it, as when the frames themselves are deleted (#1986). The
    /// text the deleted frames showed was lost with the page.
    pub(crate) fn flow_around_deleted_pages(&self, pages: &[PageId]) -> Vec<Command> {
        let ids: Vec<ShapeId> = pages
            .iter()
            .flat_map(|p| self.page_shapes(*p))
            .map(|s| s.id)
            .collect();
        self.flow_around_deleted(&ids)
    }

    /// Run `flow` (from [`Self::flow_around_deleted`]) in the step just
    /// made.
    pub(crate) fn amend_flow(&mut self, label: &'static str, flow: Vec<Command>) {
        if flow.is_empty() {
            return;
        }
        if let Err(e) = self.engine.amend_batch(label, &flow) {
            self.status = e.to_string();
            return;
        }
        if let Some(rec) = &mut self.recording {
            rec.extend(flow);
        }
    }

    /// Page > Delete Page asks which pages, the current one first.
    pub fn ask_delete_page(&mut self) {
        let i = self.page_index() + 1;
        self.dialog = crate::ui::dialogs::Dialog::DeletePage {
            from: i,
            to: i,
            through: false,
        };
    }

    pub fn goto_page(&mut self, idx: usize) {
        // A page on the desktop already (the Multipage View, the other
        // page of a spread of facing pages) becomes current where it is.
        let id = self.doc().pages.get(idx).map(|p| p.id);
        if self.multipage
            || id.is_some_and(|id| {
                id != self.page && self.shown_pages().iter().any(|(p, _)| *p == id)
            })
        {
            if let Some(id) = id {
                self.multipage_activate(id);
                // A page gone to that is not on screen comes into view
                // at the same zoom (#4241): before, the view stayed and
                // the page gone to could be out of sight.
                if self.multipage && self.page == id && !self.page_on_screen() {
                    self.centre_page_at_zoom();
                }
            }
            return;
        }
        let Some(new) = id else {
            return;
        };
        // The zoom stays: the page is shown where it was left, else
        // centred in the window, always at the zoom in use; it was
        // fitted to the window each time (#3434), and each page came
        // back at the zoom it was left at, so the zoom kept changing
        // from page to page (#4241).
        let restricted = new != self.page && self.prepare_range_page_change(idx);
        if new != self.page {
            self.page_views.insert(self.page, self.view);
        }
        // With facing pages the spread is what stays in place (#5121):
        // kept from the page's own centre, the spread moved a page width
        // on screen at each turn to the next spread.
        let left = self.shown_spread_rect(self.page).unwrap_or_else(|| self.page_rect());
        self.page = new;
        self.selection.clear();
        self.selected_layers.clear();
        if restricted {
            self.sync_layer_ranges(None);
        }
        // The same part of the page at the same zoom, the view kept where
        // it was from the page's centre (#4538: it was kept from the top
        // left corner, so a page of another size jumped).
        let same_place = |app: &mut Self| {
            let r = app.shown_spread_rect(app.page).unwrap_or_else(|| app.page_rect());
            let z = app.view.zoom;
            let (lc, rc) = (left.center(), r.center());
            app.view.origin.x += (lc.x - rc.x) as f32 * z;
            app.view.origin.y -= (lc.y - rc.y) as f32 * z;
        };
        if self.settings.same_view_on_every_page {
            same_place(self);
            return;
        }
        match self.page_views.get(&new).copied() {
            Some(v) if v.zoom == self.view.zoom => self.view = v,
            Some(v) => {
                let c = self.canvas_rect.center();
                let mid = v.to_page(c);
                let z = self.view.zoom;
                self.view.origin = egui::pos2(c.x - mid.x as f32 * z, c.y + mid.y as f32 * z);
            }
            // A page not shown yet opens at the same place from its
            // centre as the page left, not centred in the window (#4538).
            None if self.canvas_rect.width() > 0.0 && self.canvas_rect.height() > 0.0 => same_place(self),
            None => self.centre_page_at_zoom(),
        }
    }

    /// Whether the current page shows in the window at all.
    pub(crate) fn page_on_screen(&self) -> bool {
        let r = self.page_rect();
        let a = self.view.to_screen(tracedraw_core::geometry::Point::new(r.x0, r.y0));
        let b = self.view.to_screen(tracedraw_core::geometry::Point::new(r.x1, r.y1));
        egui::Rect::from_two_pos(a, b).intersects(self.canvas_rect)
    }

    /// Show the current page in the middle of the window at the zoom it
    /// has; fitted when the window has no size yet.
    pub fn centre_page_at_zoom(&mut self) {
        let c = self.canvas_rect.center();
        if !(self.canvas_rect.width() > 0.0 && self.canvas_rect.height() > 0.0) {
            self.fit_pending = true;
            return;
        }
        let page = self.page_rect().center();
        let z = self.view.zoom;
        self.view.origin = egui::pos2(c.x - page.x as f32 * z, c.y + page.y as f32 * z);
    }

    /// Run `f` (a change of the page's size or orientation) keeping the
    /// zoom and the page's centre where it is on screen; the page was
    /// fitted to the window again (#3434).
    pub fn keeping_page_centre(&mut self, f: impl FnOnce(&mut Self)) {
        let before = self.view.to_screen(self.page_rect().center());
        f(self);
        let after = self.view.to_screen(self.page_rect().center());
        self.view.origin += before - after;
    }

    /// View > Printable Area's margins on a page `width` x `height` mm:
    /// the hard margins of the printer printed to last (Options >
    /// Printing keeps it), else of the system's default printer, as the
    /// system reports them; 5 mm a side while they are read or when it
    /// does not say (#1924). Whether they are the printer's own.
    pub fn printable_margins(
        &self,
        width: f64,
        height: f64,
    ) -> (crate::printers::HardMargins, bool) {
        let printer = self.settings.printing.printer.as_deref();
        match self.printer_margins.get(printer) {
            Some(m) => (m.for_sheet(width, height), true),
            None => (crate::printers::HardMargins::FALLBACK, false),
        }
    }

    pub fn page_index(&self) -> usize {
        self.doc()
            .pages
            .iter()
            .position(|p| p.id == self.page)
            .unwrap_or(0)
    }
}

/// Give a copied shape (and any children) fresh ids.
/// Re-number a shape tree with fresh engine ids (for other modules).
pub fn reid_pub(s: Shape, id: ShapeId, engine: &mut Engine) -> Shape {
    reid(s, id, engine)
}

fn reid(mut s: Shape, id: ShapeId, engine: &mut Engine) -> Shape {
    s.id = id;
    // A copy is not in its original's text chain (duplicate, paste and
    // import link the copies of a chain copied whole: `relink_copies`).
    crate::textflow::without_links(&mut s.data);
    match &mut s.kind {
        ShapeKind::Group { children } => {
            for c in children.iter_mut() {
                let nid = engine.new_shape_id();
                *c = reid(c.clone(), nid, engine);
            }
        }
        ShapeKind::ClipFrame { frame, contents } => {
            let fid = engine.new_shape_id();
            **frame = reid((**frame).clone(), fid, engine);
            for c in contents.iter_mut() {
                let nid = engine.new_shape_id();
                *c = reid(c.clone(), nid, engine);
            }
        }
        _ => {}
    }
    s
}

/// The drawing's inks `have` with the inks `come` of an imported file:
/// an ink of a name the drawing has is that ink, the others are added
/// with numbers of their own. Gives the inks and, for each imported ink
/// whose number changes, its old and new number.
pub(crate) fn merge_inks(
    have: &[tracedraw_core::document::Ink],
    come: &[tracedraw_core::document::Ink],
) -> (Vec<tracedraw_core::document::Ink>, Vec<(u32, u32)>) {
    let mut inks = have.to_vec();
    let mut map = Vec::new();
    for ink in come {
        let id = match inks.iter().find(|i| i.name == ink.name) {
            Some(i) => i.id,
            None => {
                let id = inks
                    .iter()
                    .map(|i| i.id)
                    .max()
                    .map_or(1, |m| m.saturating_add(1));
                inks.push(tracedraw_core::document::Ink { id, ..ink.clone() });
                id
            }
        };
        if id != ink.id {
            map.push((ink.id, id));
        }
    }
    (inks, map)
}

/// A spot colour of an imported ink on the number `map` gives it.
pub(crate) fn renumber_ink(c: Color, map: &[(u32, u32)]) -> Color {
    let mut c = c;
    if let Color::Spot { ink, .. } = &mut c {
        if let Some((_, to)) = map.iter().find(|(from, _)| from == ink) {
            *ink = *to;
        }
    }
    c
}

/// Re-number a shape tree from an id source (documents built outside the engine).
fn reid_with(mut s: Shape, ids: &mut tracedraw_core::id::IdSource) -> Shape {
    s.id = ids.shape();
    crate::textflow::without_links(&mut s.data);
    match &mut s.kind {
        ShapeKind::Group { children } => {
            for c in children.iter_mut() {
                *c = reid_with(c.clone(), ids);
            }
        }
        ShapeKind::ClipFrame { frame, contents } => {
            **frame = reid_with((**frame).clone(), ids);
            for c in contents.iter_mut() {
                *c = reid_with(c.clone(), ids);
            }
        }
        _ => {}
    }
    s
}

pub fn fill_preview_color(fill: &Fill) -> Option<egui::Color32> {
    match fill {
        Fill::None => None,
        Fill::Solid(c) => Some(crate::canvas::to_color32(*c)),
        other => other.preview_color().map(crate::canvas::to_color32),
    }
}

pub fn fill_description(fill: &Fill) -> String {
    use crate::i18n::{tr, trf};
    match fill {
        Fill::None => tr("fill.none"),
        Fill::Solid(c) => color_description(*c),
        Fill::Fountain(f) => match f.kind {
            tracedraw_core::FountainKind::Linear => tr("fill.linear_fountain"),
            tracedraw_core::FountainKind::Radial => tr("fill.radial_fountain"),
            tracedraw_core::FountainKind::Conical => tr("fill.conical_fountain"),
            tracedraw_core::FountainKind::Square => tr("fill.square_fountain"),
            tracedraw_core::FountainKind::Diamond => tr("fill.diamond_fountain"),
            tracedraw_core::FountainKind::Shaped => tr("fill.shaped_fountain"),
            tracedraw_core::FountainKind::Points => tr("fill.points_fountain"),
        },
        Fill::Pattern(tracedraw_core::Pattern::TwoColor { tile, .. }) => {
            trf(
                "fill.two_color_pattern",
                &[("t", &crate::ui::dockers::pattern_tile_name(*tile))],
            )
        }
        Fill::Pattern(tracedraw_core::Pattern::Bitmap { .. }) => tr("fill.bitmap_pattern"),
        Fill::Pattern(tracedraw_core::Pattern::Vector { .. }) => tr("fill.vector_pattern"),
        Fill::Texture(_) => tr("fill.texture_fill"),
        Fill::Procedural(p) => trf(
            "fill.procedural_fill",
            &[(
                "p",
                &tr(crate::ui::dockers::procedural_pattern_key(p.pattern)),
            )],
        ),
        Fill::Mesh(m) => trf(
            "fill.mesh_fill_n",
            &[("r", &m.rows.to_string()), ("c", &m.cols.to_string())],
        ),
    }
}

/// [`color_description`], a spot colour of `doc` by its ink's name and
/// tint ("CutContour 100%", #2186) rather than its number.
pub fn color_description_in(doc: &tracedraw_core::Document, c: Color) -> String {
    if let Color::Spot { ink, tint, .. } = c {
        if let Some(i) = doc.ink(ink).filter(|i| !i.name.is_empty()) {
            let t = if tint.is_finite() { tint } else { 1.0 };
            return format!("{} {:.0}%", i.name, t.clamp(0.0, 1.0) * 100.0);
        }
    }
    color_description(c)
}

/// [`fill_description`], a spot colour of `doc` by its ink's name.
pub fn fill_description_in(doc: &tracedraw_core::Document, fill: &Fill) -> String {
    match fill {
        Fill::Solid(c) => color_description_in(doc, *c),
        other => fill_description(other),
    }
}

pub fn color_description(c: Color) -> String {
    match c {
        Color::Rgb { r, g, b } => format!(
            "R:{} G:{} B:{}",
            (r * 255.0).round(),
            (g * 255.0).round(),
            (b * 255.0).round()
        ),
        Color::Cmyk { c, m, y, k } => format!(
            "C:{} M:{} Y:{} K:{}",
            (c * 100.0).round(),
            (m * 100.0).round(),
            (y * 100.0).round(),
            (k * 100.0).round()
        ),
        Color::Gray { v } => format!("Gray {}", (v * 255.0).round()),
        Color::Hsb { h, s, b } => format!(
            "H:{} S:{} B:{}",
            h.round(),
            (s * 100.0).round(),
            (b * 100.0).round()
        ),
        Color::Hsl { h, s, l } => format!(
            "H:{} S:{} L:{}",
            h.round(),
            (s * 100.0).round(),
            (l * 100.0).round()
        ),
        Color::Lab { l, a, b } => format!("L:{} a:{} b:{}", l.round(), a.round(), b.round()),
        Color::Yiq { y, i, q } => format!(
            "Y:{} I:{} Q:{}",
            (y * 255.0).round(),
            (i * 255.0).round(),
            (q * 255.0).round()
        ),
        Color::Registration => "Registration".into(),
        Color::Spot { ink, tint, .. } => format!("Spot {ink} {:.0}%", tint * 100.0),
    }
}

/// Whether the first bytes of a file are those of a PDF: its `%PDF-`
/// header in the first kilobyte (after a few stray bytes, as the format
/// allows), before any PostScript `%!` header.
pub(crate) fn is_pdf_head(head: &[u8]) -> bool {
    let find = |pat: &[u8]| head.windows(pat.len()).position(|w| w == pat);
    match (find(b"%PDF-"), find(b"%!")) {
        (Some(pdf), Some(ps)) => pdf < ps,
        (Some(_), None) => true,
        _ => false,
    }
}

/// Native files of applications that do not publish their format (#2589):
/// there are no public notes to read them from, so they are not read.
pub(crate) fn closed_native_format(ext: &str) -> bool {
    matches!(ext, "af" | "afdesign" | "afphoto" | "afpub")
}

/// What to do with a file of a closed format: export it from the
/// application that made it.
pub(crate) fn closed_format_message(path: &std::path::Path) -> String {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    crate::i18n::trf("status.closed_format", &[("name", &name)])
}

/// True for a template's path (`.tdt`, `.cdt`, `.cdrt`, any case): opened,
/// it makes a new untitled drawing every time.
pub(crate) fn is_template_path(path: &std::path::Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        ["tdt", "cdt", "cdrt", "csl"]
            .iter()
            .any(|t| e.eq_ignore_ascii_case(t))
    })
}

/// `sym` with no object identities, for comparing symbols of two
/// drawings (each drawing gives the objects identities of its own).
pub(crate) fn symbol_without_uids(
    mut sym: tracedraw_core::document::Symbol,
) -> tracedraw_core::document::Symbol {
    fn clear(s: &mut Shape) {
        s.uid = None;
        match &mut s.kind {
            ShapeKind::Group { children } => children.iter_mut().for_each(clear),
            ShapeKind::ClipFrame { frame, contents } => {
                clear(frame);
                contents.iter_mut().for_each(clear);
            }
            _ => {}
        }
    }
    clear(&mut sym.shape);
    sym
}

/// True for a symbol library, a path ending in `.csl` (any case, #2709).
pub(crate) fn is_symbol_library_path(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("csl"))
}

/// True for a path ending in `.cdr` (any case).
pub(crate) fn is_cdr_path(path: &std::path::Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("cdr"))
}

/// The `.cdr` version saving writes for `version`: versions older than 7
/// become 7 and newer than 27 become 27.
pub(crate) fn writable_cdr_version(version: u16) -> u16 {
    version.clamp(
        tracedraw_cdr::write::CHECKED_SINCE,
        tracedraw_cdr::write::CHECKED_UNTIL,
    )
}

/// The status after opening a file of `format` with `n` objects.
fn opened_objects(format: &str, n: usize) -> String {
    crate::i18n::trf(
        "status.opened_objects",
        &[("format", format), ("objects", &n.to_string())],
    )
}

/// The CMYK profile a drawing carries, when it reads as a CMYK profile.
pub(crate) fn carried_cmyk_profile(
    doc: &tracedraw_core::Document,
) -> Option<tracedraw_core::icc::Profile> {
    let p = doc.cmyk_profile.as_ref()?;
    let profile = tracedraw_core::icc::Profile::parse(&p.data).ok()?;
    (profile.color_space() == tracedraw_core::icc::ColorSpace::Cmyk).then_some(profile)
}

/// The pictures a version 16+ `.cdr` file stores with the drawing: a
/// thumbnail (the first page with what lies beside it) and each page, 256 pixels on the longer side.
pub(crate) fn cdr_previews(doc: &tracedraw_core::Document) -> tracedraw_cdr::write::Previews {
    let pages: Vec<tracedraw_cdr::write::Png> = tracedraw_io::page_pictures(doc, 256)
        .into_iter()
        .map(|(data, width, height)| tracedraw_cdr::write::Png {
            data,
            width,
            height,
        })
        .collect();
    tracedraw_cdr::write::Previews {
        // The thumbnail shows what lies beside the first page too (#2357).
        thumbnail: tracedraw_io::whole_page_picture(doc, 256)
            .map(|(data, width, height)| tracedraw_cdr::write::Png {
                data,
                width,
                height,
            })
            .or_else(|| pages.first().cloned()),
        pages,
        fonts: cdr_font_faces(doc),
        embed_fonts: false,
        shadows: cdr_shadow_pictures(doc),
        painted_bitmaps: tracedraw_io::bitmap_fill_pictures(doc),
        // Paragraph text goes out as lines: the other program hung on
        // TraceDraw's paragraph frames (#1698).
        paragraph_frames: false,
    }
}

/// The drop shadows of the drawing's objects as the pictures the `.cdr`
/// writer draws beneath them (#1031).
pub(crate) fn cdr_shadow_pictures(
    doc: &tracedraw_core::Document,
) -> Vec<tracedraw_cdr::write::ShadowPicture> {
    tracedraw_io::shadow_pictures(doc, tracedraw_io::SHADOW_PICTURE_DPI)
        .into_iter()
        .map(
            |(shape, rect, data, width, height)| tracedraw_cdr::write::ShadowPicture {
                shape,
                rect,
                png: tracedraw_cdr::write::Png {
                    data,
                    width,
                    height,
                },
            },
        )
        .collect()
}

/// The faces the drawing's text uses, with their font files where
/// installed or carried, for the `.cdr` font table and embedding.
pub(crate) fn cdr_font_faces(
    doc: &tracedraw_core::Document,
) -> Vec<tracedraw_cdr::write::FontFace> {
    cdr_font_faces_from(doc, tracedraw_text::fonts())
}

/// [`cdr_font_faces`] with the fonts of `fonts`: each face's file is the
/// one that draws its text (see `FontSystem::face_file`).
pub(crate) fn cdr_font_faces_from(
    doc: &tracedraw_core::Document,
    fonts: &tracedraw_text::FontSystem,
) -> Vec<tracedraw_cdr::write::FontFace> {
    doc.font_faces_used()
        .into_iter()
        .map(|(family, bold, italic)| tracedraw_cdr::write::FontFace {
            data: fonts.face_file(&family, bold, italic),
            family,
            bold,
            italic,
        })
        .collect()
}

/// The box a 3-point rectangle or ellipse takes, in the space of its
/// base: the base runs along x from 0 to `len`, and `height` is how far
/// the third point lies from it (signed, across the base). The rectangle
/// has the base as one side and reaches `height` from it; the ellipse has
/// the base as its centre line, an axis, and reaches `height` on both
/// sides of it, as the tool's hint says (#1511).
pub fn three_point_box(tool: Tool, len: f64, height: f64) -> Rect {
    if tool == Tool::ThreePointEllipse {
        Rect::new(0.0, -height.abs(), len, height.abs())
    } else {
        Rect::new(0.0, height.min(0.0), len, height.max(0.0))
    }
}

/// The height (see [`three_point_box`]) of the 3-Point Ellipse that is
/// the circle with the base of length `len` as its diameter, on the side
/// of `height` (#4086: Ctrl at the third point).
pub fn circle_on_base_height(len: f64, height: f64) -> f64 {
    if height < 0.0 {
        -len / 2.0
    } else {
        len / 2.0
    }
}

/// The curve of the 3-point curve tool from `a` to `b` through `c`: a
/// quadratic through `c`, written as a cubic, that passes `c` at the
/// share of the way given by the square roots of its distances to the
/// ends (so a third point near one end still gives a round bow, #6032;
/// at the middle when `c` is as far from both); with `arc`
/// (the constrain key held, #934) the arc of the circle through the
/// three points, a bow standing evenly on its chord wherever `c` is
/// (the quadratic when the points are in a line or nearly).
pub fn three_point_curve(
    a: Point,
    b: Point,
    c: Point,
    arc: bool,
    round: bool,
) -> tracedraw_core::BezPath {
    if arc {
        if let Some(p) = three_point_arc(a, b, c) {
            return p;
        }
    }
    if round {
        if let Some(p) = three_point_round(a, b, c) {
            return p;
        }
    }
    let ctrl = three_point_quad_control(a, b, c);
    let mut path = tracedraw_core::BezPath::new();
    path.move_to(a);
    path.curve_to(
        a + (ctrl - a) * (2.0 / 3.0),
        b + (ctrl - b) * (2.0 / 3.0),
        b,
    );
    path
}

/// The control point of the quadratic from `a` to `b` that passes `c` at
/// t = √|ac| / (√|ac| + √|cb|) (#6032). That share keeps the bow round
/// when `c` lies near one end, where passing it at the middle bent the
/// curve sharply there. At t = ½ (and when `c` sits on an end) it is the
/// quadratic through `c` at its middle.
fn three_point_quad_control(a: Point, b: Point, c: Point) -> Point {
    let (ra, rb) = ((c - a).hypot().sqrt(), (b - c).hypot().sqrt());
    let mut t = ra / (ra + rb);
    if !(t.is_finite() && t > 1e-6 && t < 1.0 - 1e-6) {
        t = 0.5;
    }
    let s = 1.0 - t;
    let k = 2.0 * t * s;
    Point::new(
        (c.x - s * s * a.x - t * t * b.x) / k,
        (c.y - s * s * a.y - t * t * b.y) / k,
    )
}

/// Options > Tools > Curves > Smoother 3-point curves (#5381): one cubic
/// from `a` to `b` whose handles leave along the circle through the three
/// points, their lengths chosen so the curve passes through `c` where it
/// lies along the span (at the share of the way its distances to the ends
/// give). The bend is shared evenly instead of gathering at `c`. None when
/// the points are in a line or the handles would turn back or grow past
/// twice the chord (the usual curve is drawn then).
fn three_point_round(a: Point, b: Point, c: Point) -> Option<tracedraw_core::BezPath> {
    let chord = (b - a).hypot();
    let d = 2.0 * (a.x * (b.y - c.y) + b.x * (c.y - a.y) + c.x * (a.y - b.y));
    if !(chord > 1e-9) || !d.is_finite() || d.abs() <= 2e-3 * chord * chord {
        return None;
    }
    let (a2, b2, c2) = (a.to_vec2().hypot2(), b.to_vec2().hypot2(), c.to_vec2().hypot2());
    let center = Point::new(
        (a2 * (b.y - c.y) + b2 * (c.y - a.y) + c2 * (a.y - b.y)) / d,
        (a2 * (c.x - b.x) + b2 * (a.x - c.x) + c2 * (b.x - a.x)) / d,
    );
    // The circle's tangent at an end, pointing toward the third point.
    let tangent = |p: Point| {
        let r = p - center;
        let t = Vec2::new(-r.y, r.x);
        let len = t.hypot();
        if !(len > 1e-12) {
            return None;
        }
        let t = t / len;
        Some(if t.dot(c - p) < 0.0 { -t } else { t })
    };
    let (ua, ub) = (tangent(a)?, tangent(b)?);
    let (da, db) = ((c - a).hypot(), (b - c).hypot());
    let t = da / (da + db).max(1e-12);
    let s = 1.0 - t;
    // c = s³a + 3s²t(a + α·ua) + 3st²(b + β·ub) + t³b, for α and β.
    let rest = c.to_vec2() - a.to_vec2() * (s * s * s + 3.0 * s * s * t)
        - b.to_vec2() * (3.0 * s * t * t + t * t * t);
    let (ka, kb) = (3.0 * s * s * t, 3.0 * s * t * t);
    let (m00, m01, m10, m11) = (ka * ua.x, kb * ub.x, ka * ua.y, kb * ub.y);
    let det = m00 * m11 - m01 * m10;
    if !(det.abs() > 1e-12) {
        return None;
    }
    let alpha = (rest.x * m11 - m01 * rest.y) / det;
    let beta = (m00 * rest.y - m10 * rest.x) / det;
    let ok = |v: f64| v.is_finite() && v > 0.0 && v <= 2.0 * chord;
    if !(ok(alpha) && ok(beta)) {
        return None;
    }
    let mut path = tracedraw_core::BezPath::new();
    path.move_to(a);
    path.curve_to(a + ua * alpha, b + ub * beta, b);
    Some(path)
}

/// The arc from `a` to `b` through `c` of the circle through all three,
/// as cubic segments of at most a quarter turn; `None` when the points
/// are (nearly) in a line, the circle then too large to draw.
fn three_point_arc(a: Point, b: Point, c: Point) -> Option<tracedraw_core::BezPath> {
    use std::f64::consts::TAU;
    let chord = (b - a).hypot().max((c - a).hypot()).max((c - b).hypot());
    let d = 2.0 * (a.x * (b.y - c.y) + b.x * (c.y - a.y) + c.x * (a.y - b.y));
    // Twice the triangle's area against the square of its longest side:
    // flatter than about one part in a thousand is a line.
    let flat = d.abs() <= 2e-3 * chord * chord;
    if chord.is_nan() || chord <= 1e-9 || d.is_nan() || flat {
        return None;
    }
    let (a2, b2, c2) = (
        a.to_vec2().hypot2(),
        b.to_vec2().hypot2(),
        c.to_vec2().hypot2(),
    );
    let center = Point::new(
        (a2 * (b.y - c.y) + b2 * (c.y - a.y) + c2 * (a.y - b.y)) / d,
        (a2 * (c.x - b.x) + b2 * (a.x - c.x) + c2 * (b.x - a.x)) / d,
    );
    let r = (a - center).hypot();
    if !(r.is_finite() && center.x.is_finite() && center.y.is_finite()) {
        return None;
    }
    let angle = |p: Point| (p - center).atan2();
    let from = angle(a);
    let turn = |p: Point| (angle(p) - from).rem_euclid(TAU);
    // The way round from `a` to `b` that passes `c`.
    let to_b = turn(b);
    let sweep = if turn(c) < to_b { to_b } else { to_b - TAU };
    let n = (sweep.abs() / (TAU / 4.0)).ceil().max(1.0) as usize;
    let step = sweep / n as f64;
    // Each piece's handles lie along its tangents, k radii long, k being
    // 4/3 tan(a quarter of the piece's angle), as for any circular arc.
    let k = 4.0 / 3.0 * (step / 4.0).tan();
    let on = |t: f64| center + Vec2::new(t.cos(), t.sin()) * r;
    let tangent = |t: f64| Vec2::new(-t.sin(), t.cos()) * r;
    let mut path = tracedraw_core::BezPath::new();
    path.move_to(a);
    for i in 0..n {
        let t0 = from + step * i as f64;
        let t1 = t0 + step;
        let p0 = if i == 0 { a } else { on(t0) };
        let p1 = if i + 1 == n { b } else { on(t1) };
        path.curve_to(p0 + tangent(t0) * k, p1 - tangent(t1) * k, p1);
    }
    Some(path)
}

/// `a` and `b` name the same objects, in any order (and some).
fn same_objects(a: &[ShapeId], b: &[ShapeId]) -> bool {
    !a.is_empty() && a.len() == b.len() && a.iter().all(|id| b.contains(id))
}

/// The turn `t` makes (its linear part, a rotation with no resize, slant
/// or mirror), about `c` instead of its own centre. `None` when `t` is not
/// such a turn.
pub(crate) fn rotation_about(t: Affine, c: Point) -> Option<Affine> {
    let [a, b, cc, d, _, _] = t.as_coeffs();
    let tol = 1e-9;
    let is_turn = (a - d).abs() < tol
        && (b + cc).abs() < tol
        && (a * a + b * b - 1.0).abs() < tol
        && (b.abs() > 1e-12 || a < 0.0);
    if !is_turn || !(c.x.is_finite() && c.y.is_finite()) {
        return None;
    }
    let linear = Affine::new([a, b, cc, d, 0.0, 0.0]);
    Some(Affine::translate(c.to_vec2()) * linear * Affine::translate(-c.to_vec2()))
}

/// `t`, done to objects whose box was `before`, redone about the same
/// place of the box `now`: a turn about the old box's centre turns about
/// the new box's centre, a resize from a side or a corner resizes from the
/// same side or corner, a move moves as far (#1289). The place is the
/// point `t` leaves where it is: the only one for a turn or a resize both
/// ways, else the box's centre, side or corner it keeps. Without one (a
/// resize and a move at once) `t` is used as it is.
pub(crate) fn repeated_transform(t: Affine, before: Rect, now: Rect) -> Affine {
    let [a, b, c, d, e, f] = t.as_coeffs();
    let size = before.width().max(before.height()).max(1e-9);
    let eps = 1e-9 * size.max(1.0);
    let linear_is_identity =
        (a - 1.0).abs() < 1e-12 && b.abs() < 1e-12 && c.abs() < 1e-12 && (d - 1.0).abs() < 1e-12;
    if linear_is_identity {
        return t;
    }
    // (I - L) p = (e, f).
    let (m00, m01, m10, m11) = (1.0 - a, -c, -b, 1.0 - d);
    let det = m00 * m11 - m01 * m10;
    let fixed = if det.abs() > 1e-9 {
        Some(Point::new(
            (e * m11 - m01 * f) / det,
            (m00 * f - m10 * e) / det,
        ))
    } else {
        // The centre, a side's middle or a corner it keeps in place.
        let (x0, y0, x1, y1) = (before.x0, before.y0, before.x1, before.y1);
        let (xm, ym) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
        [
            (xm, ym),
            (x0, ym),
            (x1, ym),
            (xm, y0),
            (xm, y1),
            (x0, y0),
            (x1, y0),
            (x0, y1),
            (x1, y1),
        ]
        .into_iter()
        .map(|(x, y)| Point::new(x, y))
        .find(|p| (t * *p - *p).hypot() <= eps.max(1e-6 * size))
    };
    let Some(p0) = fixed.filter(|p| p.x.is_finite() && p.y.is_finite()) else {
        return t;
    };
    let rel = |v: f64, lo: f64, len: f64| {
        if len.abs() > 1e-12 {
            (v - lo) / len
        } else {
            0.5
        }
    };
    let u = rel(p0.x, before.x0, before.width());
    let v = rel(p0.y, before.y0, before.height());
    let p = Point::new(now.x0 + u * now.width(), now.y0 + v * now.height());
    if !(p.x.is_finite() && p.y.is_finite()) {
        return t;
    }
    let linear = Affine::new([a, b, c, d, 0.0, 0.0]);
    Affine::translate(p.to_vec2()) * linear * Affine::translate(-p.to_vec2())
}

/// The pie the Pie and Arc buttons of the Ellipse tool start from, as in
/// the Options dialog: 0 to 270 degrees. The property bar started from 90
/// to 90 degrees, a whole turn, so a pie looked like a plain ellipse with
/// a line from its centre to the top, and the setting was kept from then
/// on.
pub const DEFAULT_ELLIPSE_ARC: tracedraw_core::EllipseArc = tracedraw_core::EllipseArc {
    start_deg: 0.0,
    end_deg: 270.0,
    pie: true,
    inner: 0.0,
};

/// A pie or arc whose ends meet: a whole turn, the plain ellipse with a
/// line to its centre. Saved by the property bar's old default; the
/// Ellipse tool reads it back as a plain ellipse.
pub(crate) fn is_whole_turn(a: &tracedraw_core::EllipseArc) -> bool {
    let sweep = (a.end_deg - a.start_deg).rem_euclid(360.0);
    sweep.min(360.0 - sweep) < 1e-9
}

/// The name for a copy of a page named `name` when Options > Edit >
/// "Duplicate Page numbers the copy" is on (#6542): a name of digits
/// alone gives the next number, its leading zeros kept ("09" -> "10",
/// "007" -> "008"). Any other name gives None and the copy keeps the
/// usual name.
pub(crate) fn next_page_number(name: &str) -> Option<String> {
    let t = name.trim();
    if t.is_empty() || t.len() > 18 || !t.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: u64 = t.parse().ok()?;
    Some(format!("{:0width$}", n + 1, width = t.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #6542: with the option on, a copy of a page named by a number is
    /// named by the next number; any other name keeps the usual copy
    /// name, and with the option off nothing changes.
    #[test]
    fn a_numbered_page_copy_takes_the_next_number_when_asked() {
        assert_eq!(next_page_number("14").as_deref(), Some("15"));
        assert_eq!(next_page_number(" 09 ").as_deref(), Some("10"));
        assert_eq!(next_page_number("99").as_deref(), Some("100"));
        assert_eq!(next_page_number("Cover"), None);
        assert_eq!(next_page_number("14 copy"), None);
        assert_eq!(next_page_number(""), None);
        let mut app = App::headless();
        let page = app.page;
        app.run(Command::RenamePage { page, name: "14".into() });
        app.duplicate_page(false, true);
        let plain = app.doc().pages[app.page_index()].name.clone();
        assert_ne!(plain, "15");
        app.settings.page_copy_next_number = true;
        app.goto_page(0);
        app.duplicate_page(false, true);
        assert_eq!(app.doc().pages[app.page_index()].name, "15");
        assert_eq!(app.doc().pages[0].name, "14");
        app.engine.undo().unwrap();
        assert_eq!(app.doc().pages.len(), 2);
    }

    /// #6867: a copy of a page with its number name is numbered by its
    /// place, and the pages after it with number names follow; a page
    /// named otherwise keeps its name; one undo step.
    #[test]
    fn a_duplicated_page_is_numbered_by_its_place() {
        crate::i18n::set_language("en");
        let mut app = App::headless();
        let size = app.page_size();
        for _ in 0..2 {
            let cmd = app.localized_page(size);
            app.run(cmd);
        }
        let named = |app: &App| -> Vec<String> { app.doc().pages.iter().map(|p| p.name.clone()).collect() };
        let third = app.doc().pages[2].id;
        app.run(Command::RenamePage { page: third, name: "Cover".into() });
        assert_eq!(named(&app), ["Page 1", "Page 2", "Cover"]);
        app.goto_page(0);
        let steps = app.engine.history_labels().0.len();
        app.duplicate_page(false, true);
        assert_eq!(named(&app), ["Page 1", "Page 2", "Page 3", "Cover"]);
        assert_eq!(app.page_index(), 1);
        app.goto_page(0);
        app.duplicate_page(true, false);
        assert_eq!(named(&app), ["Page 1", "Page 2", "Page 3", "Page 4", "Cover"]);
        assert_eq!(app.engine.history_labels().0.len(), steps + 2);
        app.engine.undo().unwrap();
        assert_eq!(named(&app), ["Page 1", "Page 2", "Page 3", "Cover"]);
        // A page of another name: the copy keeps the copy name.
        app.goto_page(3);
        app.duplicate_page(false, false);
        assert_eq!(app.doc().pages[4].name, "Cover (copy)");
    }

    /// #5612: a copy of an object picked inside a clip frame (Duplicate,
    /// or a drag dropped as a copy) stays among the frame's contents,
    /// where the copy shows moved by the offset; a copy of the frame
    /// itself is a frame of its own on the layer.
    #[test]
    fn a_copy_of_an_object_inside_a_clip_frame_stays_in_the_frame() {
        let mut app = App::headless();
        let rect = |app: &mut App, r: Rect| {
            app.new_shape(ShapeKind::Rect {
                rect: r,
                radius: 0.0,
                corners: None,
            })
            .expect("rectangle")
        };
        let frame = rect(&mut app, Rect::new(0.0, 0.0, 100.0, 100.0));
        let inner = rect(&mut app, Rect::new(10.0, 10.0, 30.0, 30.0));
        app.engine
            .run(&Command::PlaceInside {
                contents: vec![inner],
                frame,
            })
            .expect("placed inside");
        let holder = app.doc().top_level_of(inner).expect("the clip frame");
        let contents = |app: &App| match &app.doc().find_shape(holder).expect("frame").kind {
            ShapeKind::ClipFrame { contents, .. } => contents.iter().map(|c| c.id).collect(),
            _ => Vec::<ShapeId>::new(),
        };
        assert_eq!(contents(&app), [inner]);
        app.select(vec![inner]);
        app.duplicate_by(kurbo::Vec2::new(40.0, 5.0));
        let [copy] = app.selection[..] else {
            panic!("one copy selected: {:?}", app.selection);
        };
        assert_eq!(contents(&app), [inner, copy]);
        let bb = app.doc().shape_on_page(copy).expect("copy").bounds();
        assert!((bb.x0 - 50.0).abs() < 1e-6 && (bb.y0 - 15.0).abs() < 1e-6, "{bb:?}");
        app.undo();
        assert_eq!(contents(&app), [inner], "one undo step");
        // A drag let go as a copy (a right click during it).
        app.select(vec![inner]);
        app.copy_selection_by(Affine::translate((20.0, 0.0)));
        let [dragged] = app.selection[..] else {
            panic!("one copy selected");
        };
        assert_eq!(contents(&app), [inner, dragged]);
        let bb = app.doc().shape_on_page(dragged).expect("copy").bounds();
        assert!((bb.x0 - 30.0).abs() < 1e-6, "{bb:?}");
        app.undo();
        assert_eq!(contents(&app), [inner]);
        app.select(vec![holder]);
        app.duplicate();
        let [whole] = app.selection[..] else {
            panic!("one copy selected");
        };
        assert!(app.doc().ancestors(whole).is_empty());
        assert_eq!(contents(&app), [inner]);
    }

    /// #5622: an object copied on a lower layer is pasted on that layer,
    /// over the layer's other objects, not on the topmost layer; objects
    /// of two layers each go back to their own. A layer made active in
    /// the Objects docker after the copy takes the paste.
    #[test]
    fn a_paste_goes_to_the_layer_copied_from() {
        let mut app = App::headless();
        let rect = |app: &mut App, x: f64| {
            app.new_shape(ShapeKind::Rect {
                rect: Rect::new(x, 10.0, x + 20.0, 30.0),
                radius: 0.0,
                corners: None,
            })
            .expect("rectangle")
        };
        let low = rect(&mut app, 10.0);
        let low_2 = rect(&mut app, 40.0);
        let first = app.active_layer().expect("layer");
        app.engine
            .run(&Command::AddLayer {
                page: app.page,
                name: "Second".into(),
            })
            .expect("add layer");
        let second = app.active_layer().expect("the new, topmost layer");
        assert_ne!(first, second);
        let high = rect(&mut app, 70.0);
        let layer_of = |app: &App, id: ShapeId| app.doc().locate(id).expect("on a layer");
        assert_eq!(layer_of(&app, high).0, second);
        app.select(vec![low]);
        app.copy();
        app.paste();
        let [copy] = app.selection[..] else {
            panic!("one copy selected: {:?}", app.selection);
        };
        assert_eq!(layer_of(&app, copy), (first, 2), "over the first layer's objects");
        // Two layers' objects: each to its own.
        app.select(vec![low_2, high]);
        app.copy();
        app.paste();
        let mut got: Vec<LayerId> = app.selection.iter().map(|id| layer_of(&app, *id).0).collect();
        got.sort_by_key(|l| *l != first);
        assert_eq!(got, [first, second]);
        // A layer made active after the copy is where the paste goes.
        app.select(vec![low]);
        app.copy();
        app.picked_layer = Some(second);
        app.paste();
        let [copy] = app.selection[..] else {
            panic!("one copy selected");
        };
        assert_eq!(layer_of(&app, copy).0, second);
    }

    /// Objects locked in a file stay out of the selection (#2347): the
    /// objects imported from a .cdr came in selected, the locked ones
    /// too, and a drag or a nudge then moved them as if they were free.
    /// The Objects docker's rows select them no more than a click on the
    /// page does, and an object inside a locked group neither.
    #[test]
    fn locked_objects_imported_or_picked_in_the_list_are_never_selected() {
        let rect = |ids: &mut tracedraw_core::id::IdSource, x: f64, locked: bool| {
            let mut s = Shape::new(
                ids.shape(),
                ShapeKind::Rect {
                    rect: Rect::new(x, 10.0, x + 20.0, 30.0),
                    radius: 0.0,
                    corners: None,
                },
            );
            s.locked = locked;
            s
        };
        let mut src = tracedraw_core::Document::new("locked", Size::new(200.0, 100.0));
        let mut ids = src.ids().clone();
        let free = rect(&mut ids, 10.0, false);
        let locked = rect(&mut ids, 40.0, true);
        let inner = rect(&mut ids, 70.0, false);
        let mut group = Shape::new(
            ids.shape(),
            ShapeKind::Group {
                children: vec![inner],
            },
        );
        group.locked = true;
        src.pages[0].layers[0].shapes = vec![free, locked, group];
        src.set_ids(ids);

        let mut app = App::headless();
        app.import_document(Ok(src));
        let layer = &app.doc().pages[0].layers[0].shapes;
        let (free, locked, group) = (layer[0].id, layer[1].id, layer[2].id);
        let ShapeKind::Group { children } = &layer[2].kind else {
            panic!("group");
        };
        let inner = children[0].id;
        assert!(app.doc().find_shape(locked).expect("locked").locked);
        assert_eq!(
            app.selection,
            vec![free],
            "only the free object is selected"
        );
        // A move moves the free object alone.
        let before = app.doc().find_shape(locked).expect("locked").bounds();
        app.transform_selection(Affine::translate((5.0, 0.0)));
        assert_eq!(
            app.doc().find_shape(locked).expect("locked").bounds(),
            before
        );
        // Picked in the Objects docker or by id: nothing selected.
        for id in [locked, group, inner] {
            app.select(vec![id]);
            assert!(app.selection.is_empty(), "{id:?} selected");
        }
        // Unlocked, it is picked as before.
        app.run(Command::SetLocked {
            shapes: vec![locked],
            locked: false,
        });
        app.select(vec![locked]);
        assert_eq!(app.selection, vec![locked]);
    }

    /// A PDF's spot inks come with it: opened, the drawing has them;
    /// imported, an ink of a name the drawing has is that ink and the
    /// others are added on numbers of their own (#1703).
    #[test]
    fn pdf_spot_inks_come_into_the_drawing() {
        use tracedraw_core::document::Ink;
        let mut src = tracedraw_core::Document::new("spots", Size::new(100.0, 50.0));
        src.inks = vec![
            Ink {
                id: 1,
                name: "Gold 871".into(),
                cmyk: [0.0, 0.2, 0.8, 0.1],
            },
            Ink {
                id: 2,
                name: "Warm Red".into(),
                cmyk: [0.0, 0.9, 0.9, 0.0],
            },
        ];
        let mut ids = src.ids().clone();
        for (i, ink) in src.inks.clone().iter().enumerate() {
            let mut s = Shape::new(
                ids.shape(),
                ShapeKind::Rect {
                    rect: Rect::new(10.0 + 30.0 * i as f64, 10.0, 30.0 + 30.0 * i as f64, 30.0),
                    radius: 0.0,
                    corners: None,
                },
            );
            s.fill = Fill::Solid(ink.color(0.5));
            s.stroke = None;
            src.pages[0].layers[0].shapes.push(s);
        }
        src.set_ids(ids);
        let dir = std::env::temp_dir().join(format!("tracedraw-pdfinks-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("spots.pdf");
        std::fs::write(&path, tracedraw_io::pdf::document_to_pdf(&src)).expect("written");

        let mut app = App::headless();
        app.run(Command::SetInks {
            inks: vec![
                Ink {
                    id: 1,
                    name: "Other".into(),
                    cmyk: [1.0, 0.0, 0.0, 0.0],
                },
                Ink {
                    id: 5,
                    name: "Warm Red".into(),
                    cmyk: [0.0, 0.9, 0.9, 0.0],
                },
            ],
        });
        app.import_pdf(&path);
        let names: Vec<(u32, &str)> = app
            .doc()
            .inks
            .iter()
            .map(|i| (i.id, i.name.as_str()))
            .collect();
        assert_eq!(names, [(1, "Other"), (5, "Warm Red"), (6, "Gold 871")]);
        let mut spots: Vec<u32> = app
            .selection
            .iter()
            .filter_map(|id| app.doc().find_shape(*id))
            .filter_map(|s| match s.fill {
                Fill::Solid(Color::Spot { ink, .. }) => Some(ink),
                _ => None,
            })
            .collect();
        spots.sort();
        assert_eq!(spots, [5, 6]);

        let docs = app.docs.len();
        app.open_path(path.clone());
        assert_eq!(app.docs.len(), docs + 1);
        let names: Vec<&str> = app.doc().inks.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["Gold 871", "Warm Red"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Duplicate, then the copy moved or scaled while it stays selected:
    /// the next Duplicate repeats that step from the copy, as the
    /// reference program does; with something else selected it is the
    /// plain offset again (#559).
    #[test]
    fn duplicate_repeats_what_was_done_to_the_copy() {
        let mut app = App::headless();
        let a = app
            .new_shape(ShapeKind::Rect {
                rect: Rect::new(0.0, 0.0, 10.0, 10.0),
                radius: 0.0,
                corners: None,
            })
            .expect("rect");
        app.select(vec![a]);
        let x0 = |app: &App, id: ShapeId| app.doc().find_shape(id).expect("shape").bounds().x0;
        let w = |app: &App, id: ShapeId| app.doc().find_shape(id).expect("shape").bounds().width();
        app.duplicate();
        let b = app.selection[0];
        assert!(
            (x0(&app, b) - app.duplicate_offset.x).abs() < 1e-9,
            "the offset at first"
        );
        // Moved to 20 mm from the original.
        let dx = 20.0 - app.duplicate_offset.x;
        app.transform_selection(Affine::translate((dx, -app.duplicate_offset.y)));
        assert!((x0(&app, b) - 20.0).abs() < 1e-9);
        app.duplicate();
        let c = app.selection[0];
        assert!((x0(&app, c) - 40.0).abs() < 1e-6, "{}", x0(&app, c));
        app.duplicate();
        let d = app.selection[0];
        assert!((x0(&app, d) - 60.0).abs() < 1e-6);
        // Scaled by 10 % about its left edge: each next copy 10 % larger.
        app.select(vec![a]);
        app.duplicate();
        let e = app.selection[0];
        let left = x0(&app, e);
        app.transform_selection(
            Affine::translate((left, 0.0)) * Affine::scale(1.1) * Affine::translate((-left, 0.0)),
        );
        app.duplicate();
        let f = app.selection[0];
        assert!((w(&app, f) - 12.1).abs() < 1e-6, "{}", w(&app, f));
        // Something else selected: the plain offset.
        app.select(vec![a]);
        app.duplicate();
        let g = app.selection[0];
        assert!((x0(&app, g) - app.duplicate_offset.x).abs() < 1e-9);
    }

    /// A copy made in place (+) and turned: the next Duplicate turns a
    /// new copy as much again, as after Ctrl+D; left as it is, the next
    /// Duplicate uses the offset (#3520).
    #[test]
    fn a_copy_in_place_turned_repeats_its_turn() {
        let mut app = App::headless();
        let a = app
            .new_shape(ShapeKind::Rect {
                rect: Rect::new(0.0, 0.0, 10.0, 10.0),
                radius: 0.0,
                corners: None,
            })
            .expect("rect");
        app.duplicate_offset = Vec2::new(5.0, 5.0);
        app.select(vec![a]);
        app.duplicate_in_place();
        let b = app.selection[0];
        let pivot = Point::new(30.0, 5.0);
        let turn = Affine::translate(pivot.to_vec2())
            * Affine::rotate(30f64.to_radians())
            * Affine::translate(-pivot.to_vec2());
        app.transform_selection(turn);
        app.duplicate();
        let c = app.selection[0];
        let t = |app: &App, id: ShapeId| app.doc().find_shape(id).expect("shape").transform;
        let want = turn * turn * t(&app, a);
        for (x, y) in t(&app, c).as_coeffs().iter().zip(want.as_coeffs()) {
            assert!((x - y).abs() < 1e-6, "{:?} {:?}", t(&app, c), want);
        }
        // In place and untouched: the offset.
        app.select(vec![a]);
        app.duplicate_in_place();
        app.duplicate();
        let d = app.selection[0];
        let off = t(&app, d) * t(&app, a).inverse();
        assert!((off.translation() - Vec2::new(5.0, 5.0)).hypot() < 1e-9, "{off:?}");
    }

    /// The reporter's steps (#1494): Duplicate leaves the copy on the
    /// original; the copy turned 9 degrees and scaled 10 % about its
    /// centre, each next Duplicate turns and scales a new copy as much
    /// again about the same centre. A move typed afterwards joins the
    /// step. Deselecting ends it: the next Duplicate, with the copy
    /// picked again, is in place.
    #[test]
    fn smart_duplicate_repeats_a_turn_and_scale_until_deselected() {
        let mut app = App::headless();
        let a = app
            .new_shape(ShapeKind::Rect {
                rect: Rect::new(0.0, 0.0, 10.0, 10.0),
                radius: 0.0,
                corners: None,
            })
            .expect("rect");
        app.select(vec![a]);
        let t = |app: &App, id: ShapeId| app.doc().find_shape(id).expect("shape").transform;
        let near = |x: Affine, y: Affine| {
            x.as_coeffs()
                .iter()
                .zip(y.as_coeffs())
                .all(|(p, q)| (p - q).abs() < 1e-9)
        };
        app.duplicate();
        let b = app.selection[0];
        assert_ne!(a, b);
        assert!(near(t(&app, b), Affine::IDENTITY), "in place");
        let c = Vec2::new(5.0, 5.0);
        let step = Affine::translate(c)
            * Affine::rotate(9f64.to_radians())
            * Affine::scale(1.1)
            * Affine::translate(-c);
        app.transform_selection(step);
        app.forget_duplicate_unless_selected();
        app.duplicate();
        let d = app.selection[0];
        assert!(near(t(&app, d), step * step), "{:?}", t(&app, d));
        app.forget_duplicate_unless_selected();
        app.duplicate();
        let e = app.selection[0];
        assert!(near(t(&app, e), step * step * step));
        // Several changes in a row are one step: turned, then moved.
        app.transform_selection(Affine::translate((4.0, 0.0)));
        app.forget_duplicate_unless_selected();
        app.duplicate();
        let f = app.selection[0];
        let moved = Affine::translate((4.0, 0.0)) * step * step * step;
        assert!(near(t(&app, f), moved * (step * step).inverse() * moved));
        // Deselected, then the copy picked again: in place.
        app.select(Vec::new());
        app.forget_duplicate_unless_selected();
        app.select(vec![f]);
        app.forget_duplicate_unless_selected();
        app.duplicate();
        let g = app.selection[0];
        assert!(near(t(&app, g), t(&app, f)));
    }

    /// #6614: a PDF opens under its own file's name in the tab and the
    /// title bar, never under the title stored inside it (the name of the
    /// drawing it was made from, the same in every PDF exported from
    /// it); that title stays the drawing's title.
    #[test]
    fn an_opened_pdf_goes_by_its_file_name_not_the_title_inside_it() {
        let mut src =
            tracedraw_core::Document::new("Inside title", tracedraw_core::document::paper::A4);
        let id = src.ids_mut().shape();
        let mut s = Shape::new(
            id,
            ShapeKind::Rect {
                rect: Rect::new(10.0, 10.0, 30.0, 30.0),
                radius: 0.0,
                corners: None,
            },
        );
        s.fill = Fill::Solid(tracedraw_core::Color::rgb8(255, 0, 0));
        src.pages[0].layers[0].shapes.push(s);
        let dir = std::env::temp_dir().join(format!("tracedraw-pdfname-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("Beachy Head 5ml.pdf");
        std::fs::write(&path, tracedraw_io::pdf::document_to_pdf(&src)).expect("written");
        let mut app = App::headless();
        app.settings.formats.pdf_ask_text = false;
        app.open_path(path.clone());
        assert_eq!(app.doc().title, "Inside title", "{}", app.status);
        assert_eq!(app.document_name(), "Beachy Head 5ml");
        assert_eq!(app.export_stem(), "Beachy Head 5ml");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The name an export starts with: the drawing's file, else the
    /// `.cdr` it was opened from (it has no file of its own until saved),
    /// else its name as the tab shows it, in the interface's language
    /// (#3254, #3208, #5519).
    #[test]
    fn exports_are_named_after_the_drawing_or_the_file_it_came_from() {
        let mut app = App::headless();
        app.file = None;
        app.opened_from = None;
        app.run(Command::SetTitle {
            title: String::new(),
        });
        assert_eq!(app.export_stem(), App::untitled_name());
        let third = crate::i18n::trf("doc.untitled_n", &[("n", "3")]);
        app.run(Command::SetTitle {
            title: third.clone(),
        });
        assert_eq!(app.export_stem(), third, "a new drawing's own name");
        assert!(!app.export_stem().contains("Graphic"));
        app.run(Command::SetTitle {
            title: "Poster".into(),
        });
        assert_eq!(app.export_stem(), "Poster");
        app.opened_from = Some(PathBuf::from("/work/MyDesign.cdr"));
        assert_eq!(app.export_stem(), "MyDesign");
        app.file = Some(PathBuf::from("/work/Saved as.tdraw"));
        assert_eq!(app.export_stem(), "Saved as");
        // Selected only from the start when the options say so and there
        // is a selection.
        app.settings.formats.export_selected_only = true;
        app.settings.formats.skip_export_dialog = false;
        app.export_with_options();
        if let crate::ui::dialogs::Dialog::Export(st) = &app.dialog {
            assert!(!st.selection_only, "nothing selected");
        }
        // Its Save dialog answered (cancelled): one export at a time
        // (#5539).
        crate::files::test_save::finish(&mut app);
        app.dialog = crate::ui::dialogs::Dialog::None;
        let id = app
            .new_shape(ShapeKind::Rect {
                rect: Rect::new(0.0, 0.0, 10.0, 10.0),
                radius: 0.0,
                corners: None,
            })
            .expect("rect");
        app.select(vec![id]);
        let _ = crate::files::test_save::asked();
        app.export_with_options();
        if let crate::ui::dialogs::Dialog::Export(st) = &app.dialog {
            assert!(st.selection_only);
        } else {
            // The Save dialog comes first on the desktop; its answer opens
            // the options, which start with Selected only.
            let asked = crate::files::test_save::asked();
            assert_eq!(asked.len(), 1);
            assert_eq!(asked[0].file_name(), Some("Saved as.svg"));
        }
    }

    #[test]
    fn export_selection_default_replaces_the_previous_all_objects_scope() {
        use crate::ui::dialogs::{Dialog, ExportState, EXPORT_FILE_FIRST};

        let mut app = App::headless();
        app.settings.formats.remember_last = false;
        app.settings.formats.export_selected_only = true;
        app.settings.formats.skip_export_dialog = false;
        app.settings.export_all_objects_choice = true;
        app.keep_export_choices(&ExportState {
            all_objects: true,
            remember: true,
            ..ExportState::default()
        });
        let id = app
            .new_shape(ShapeKind::Rect {
                rect: Rect::new(0.0, 0.0, 10.0, 10.0),
                radius: 0.0,
                corners: None,
            })
            .expect("rect");
        app.select(vec![id]);
        if EXPORT_FILE_FIRST {
            crate::files::test_save::answer(Some(PathBuf::from("selection.png")));
        }
        app.export_with_options();
        crate::files::test_save::finish(&mut app);
        let Dialog::Export(st) = &app.dialog else {
            panic!("expected export options");
        };
        assert!(st.selection_only && !st.all_objects);
    }

    /// A deselect by accident: Undo right after it selects the copies of
    /// the last Duplicate again and the next Duplicate repeats the step
    /// again; no change of the drawing is undone. With a change made
    /// since, Undo undoes that as usual (#1494).
    #[test]
    fn undo_after_a_deselect_brings_the_duplicate_repeat_back() {
        let mut app = App::headless();
        let a = app
            .new_shape(ShapeKind::Rect {
                rect: Rect::new(0.0, 0.0, 10.0, 10.0),
                radius: 0.0,
                corners: None,
            })
            .expect("rect");
        app.select(vec![a]);
        let t = |app: &App, id: ShapeId| app.doc().find_shape(id).expect("shape").transform;
        let near = |x: Affine, y: Affine| {
            x.as_coeffs()
                .iter()
                .zip(y.as_coeffs())
                .all(|(p, q)| (p - q).abs() < 1e-9)
        };
        app.duplicate();
        let step = Affine::translate((12.0, 0.0));
        app.transform_selection(step);
        app.forget_duplicate_unless_selected();
        app.duplicate();
        let c = app.selection[0];
        assert!(near(t(&app, c), step * step));
        // Deselected by accident, then Undo: the copy again, nothing undone.
        let steps = app.engine.history_labels().0.len();
        app.select(Vec::new());
        app.forget_duplicate_unless_selected();
        app.undo();
        app.forget_duplicate_unless_selected();
        assert_eq!(app.selection, vec![c]);
        assert_eq!(app.engine.history_labels().0.len(), steps, "no step undone");
        app.duplicate();
        let d = app.selection[0];
        assert!(near(t(&app, d), step * step * step), "{:?}", t(&app, d));
        // Deselected and then something changed: Undo undoes that change.
        app.select(Vec::new());
        app.forget_duplicate_unless_selected();
        app.select(vec![a]);
        app.forget_duplicate_unless_selected();
        app.transform_selection(Affine::translate((0.0, 5.0)));
        let moved = t(&app, a);
        app.select(Vec::new());
        app.undo();
        assert!(!near(t(&app, a), moved), "the move is undone");
    }

    #[test]
    fn templates_open_as_drawings() {
        use std::path::Path;
        assert_eq!(App::file_kind(Path::new("a/Logo.CDT")), "cdr");
        assert_eq!(App::file_kind(Path::new("menu.cdrt")), "cdr");
        assert_eq!(App::file_kind(Path::new("x.cdr")), "cdr");
    }

    /// #2709: a symbol library (`.csl`) is listed by File > Open and
    /// Import, opens untitled with its symbols in the Symbols docker, and
    /// imports every symbol it defines (used or not) in one undo step,
    /// without the ones the drawing has already; instances imported with
    /// a drawing point at its symbols here.
    #[test]
    fn symbol_libraries_open_and_import_their_symbols() {
        use std::path::Path;
        use tracedraw_core::document::Symbol;
        crate::i18n::set_language("en");
        assert_eq!(App::file_kind(Path::new("shapes.CSL")), "cdr");
        assert!(OPEN_EXTENSIONS.contains(&"csl") && IMPORT_EXTENSIONS.contains(&"csl"));
        assert!(is_template_path(Path::new("a/lib.csl")));
        // A library of two symbols, one of them placed on its page.
        let square = |id: u64, w: f64| {
            let mut s = Shape::new(
                ShapeId(id),
                ShapeKind::Rect {
                    rect: Rect::new(0.0, 0.0, w, w),
                    radius: 0.0,
                    corners: None,
                },
            );
            s.fill = Fill::Solid(Color::rgb8(200, 0, 0));
            s
        };
        let mut lib = tracedraw_core::Document::new("lib", Size::new(210.0, 297.0));
        lib.symbols.push(Symbol {
            name: "Star".into(),
            shape: square(100, 10.0),
        });
        lib.symbols.push(Symbol {
            name: "Arrow".into(),
            shape: square(101, 20.0),
        });
        lib.pages[0].layers[0].shapes.push(Shape::new(
            ShapeId(1),
            ShapeKind::SymbolInstance { index: 1 },
        ));
        // Opened (the writer saves symbols as their curves, so this file
        // carries no symbol table; the reader's side of the table is
        // tested in tracedraw-cdr): untitled, the Symbols docker open.
        let bytes = tracedraw_cdr::write::document_to_cdr(&lib);
        let dir = std::env::temp_dir().join(format!("tracedraw-csl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("Shapes.csl");
        std::fs::write(&path, &bytes).expect("write");
        let mut app = App::headless();
        app.open_path(path.clone());
        assert!(app.has_document());
        assert!(app.file.is_none(), "a library opens untitled");
        assert!(app.open_dockers.contains(&DockerTab::Symbols));
        let _ = std::fs::remove_dir_all(&dir);
        let read = lib.clone();
        // Imported into a drawing that has one of them already.
        let mut app = App::headless();
        let star = read
            .symbols
            .iter()
            .find(|s| s.name == "Star")
            .cloned()
            .expect("star");
        app.run(Command::AddSymbol { symbol: star });
        let steps = app.engine.history_labels().0.len();
        app.import_document_with(Ok(read.clone()), true);
        assert_eq!(
            app.engine.history_labels().0.len(),
            steps + 1,
            "one undo step"
        );
        let names: Vec<String> = app.doc().symbols.iter().map(|s| s.name.clone()).collect();
        assert_eq!(
            names.iter().filter(|n| *n == "Star").count(),
            1,
            "{names:?}"
        );
        assert!(names.iter().any(|n| n == "Arrow"), "{names:?}");
        // The instance imported with it shows the Arrow here.
        let arrow = app
            .doc()
            .symbols
            .iter()
            .position(|s| s.name == "Arrow")
            .expect("arrow");
        let instances: Vec<usize> = app
            .doc()
            .all_layers()
            .flat_map(|l| &l.shapes)
            .filter_map(|s| match s.kind {
                ShapeKind::SymbolInstance { index } => Some(index),
                _ => None,
            })
            .collect();
        assert_eq!(instances, [arrow]);
        // Imported again: nothing new to add but the placed instance.
        app.import_document_with(Ok(read), true);
        assert_eq!(app.doc().symbols.len(), names.len());
        // A plain drawing brings only the symbols its objects show.
        let mut app = App::headless();
        app.import_document_with(Ok(lib), false);
        let names: Vec<&str> = app.doc().symbols.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["Arrow"]);
    }

    #[test]
    fn palette_picks_set_the_current_colours() {
        let mut app = App::headless();
        assert_eq!(app.current_colors, (Color::BLACK, Color::WHITE));
        let red = Color::rgb8(255, 0, 0);
        let blue = Color::rgb8(0, 0, 255);
        app.apply_fill(Fill::Solid(red));
        app.apply_outline_color(Some(blue));
        app.apply_outline_color(None);
        app.apply_fill(Fill::None);
        assert_eq!(app.current_colors, (red, blue));
    }

    #[test]
    fn a_drawing_shows_through_the_cmyk_profile_it_carries() {
        use tracedraw_core::icc::test_profiles as tp;
        let mut doc = tracedraw_core::Document::default();
        assert!(carried_cmyk_profile(&doc).is_none());
        doc.cmyk_profile = Some(tracedraw_core::DocumentProfile::new(
            "Synthetic CMYK",
            tp::lut16_cmyk_profile(),
        ));
        let p = carried_cmyk_profile(&doc).expect("profile");
        assert_eq!(p.description(), Some("Synthetic CMYK"));
        // Not a CMYK profile, or not a profile: the settings decide.
        let rgb = tp::matrix_trc_profile(tp::para_srgb(), tp::para_srgb(), tp::para_srgb());
        doc.cmyk_profile = Some(tracedraw_core::DocumentProfile::new("RGB", rgb));
        assert!(carried_cmyk_profile(&doc).is_none());
        doc.cmyk_profile = Some(tracedraw_core::DocumentProfile::new("Junk", vec![1, 2, 3]));
        assert!(carried_cmyk_profile(&doc).is_none());
    }

    /// Dockers move between the two columns and float; one brought to
    /// the front the old way is put in front where it lies; the places
    /// survive the preferences.
    #[test]
    fn dockers_move_between_the_columns_and_float() {
        let mut app = App::headless();
        assert_eq!(app.open_dockers, DockerTab::default_strip());
        app.move_docker(DockerTab::Hints, DockerPlace::Left, None);
        assert_eq!(app.left_dockers, [DockerTab::Hints]);
        assert!(app.show_left_dockers && app.left_tab == DockerTab::Hints);
        assert_eq!(
            app.open_dockers,
            [DockerTab::Properties, DockerTab::Objects]
        );
        assert_eq!(app.docker_tab, DockerTab::Properties);
        assert!(app.docker_shown(DockerTab::Hints) && app.docker_shown(DockerTab::Properties));
        // The old way of bringing a docker to the front, from a menu or
        // a shortcut: the left column shows it and the right column stays
        // as it was.
        app.show_dockers = false;
        app.reconcile_dockers();
        app.show_left_dockers = false;
        app.docker_tab = DockerTab::Hints;
        app.show_dockers = true;
        app.reconcile_dockers();
        assert!(app.show_left_dockers && app.left_tab == DockerTab::Hints);
        assert!(!app.show_dockers && app.docker_tab == DockerTab::Properties);
        assert_eq!(
            app.open_dockers,
            [DockerTab::Properties, DockerTab::Objects]
        );
        // Toggling a left docker closes its column; again, opens it.
        app.toggle_docker(DockerTab::Hints);
        assert!(!app.show_left_dockers);
        app.toggle_docker(DockerTab::Hints);
        assert!(app.show_left_dockers);
        // Floating: where it is dropped; closed, it is gone; opened again
        // from a menu, it joins the default column.
        app.move_docker(
            DockerTab::Objects,
            DockerPlace::Floating,
            Some(Pos2::new(300.0, 200.0)),
        );
        assert_eq!(
            app.docker_place(DockerTab::Objects),
            Some(DockerPlace::Floating)
        );
        assert_eq!(app.floating_dockers[0].pos, Pos2::new(300.0, 200.0));
        assert!(app.docker_shown(DockerTab::Objects));
        assert_eq!(app.open_dockers, [DockerTab::Properties]);
        // The places survive the preferences.
        let setup = app.docker_setup();
        let mut next = App::headless();
        next.set_docker_setup(&setup);
        assert_eq!(next.left_dockers, [DockerTab::Hints]);
        assert!(next.show_left_dockers);
        assert_eq!(next.floating_dockers[0].tab, DockerTab::Objects);
        assert_eq!(next.floating_dockers[0].pos, Pos2::new(300.0, 200.0));
        assert_eq!(next.open_dockers, [DockerTab::Properties]);
        app.close_docker(DockerTab::Objects);
        assert_eq!(app.docker_place(DockerTab::Objects), None);
        app.toggle_docker(DockerTab::Objects);
        assert_eq!(
            app.open_dockers,
            [DockerTab::Properties, DockerTab::Objects]
        );
        assert!(app.show_dockers && app.docker_tab == DockerTab::Objects);
        // Taking the last docker out of the left column closes it.
        app.move_docker(DockerTab::Hints, DockerPlace::Right, None);
        assert!(app.left_dockers.is_empty() && !app.show_left_dockers);
        assert_eq!(app.docker_tab, DockerTab::Hints);
    }

    /// A side holds a second column, between its column at the window's
    /// edge and the drawing: dockers move into it and out, it never
    /// stands alone (its dockers join the edge column when that one
    /// empties), and it comes back from the preferences.
    /// A tab dropped among a column's tabs goes at that place: within its
    /// own column the column keeps its front tab and whether it is open;
    /// from another column (a second column included) it comes to the
    /// front there; a docker alone in a side's edge column dropped among
    /// the second column's tabs makes one column of them (#1051).
    #[test]
    fn insert_docker_puts_a_tab_among_a_columns_tabs() {
        use DockerTab::*;
        let mut app = App::headless();
        assert_eq!(app.open_dockers, [Hints, Properties, Objects]);
        app.set_docker_column(DockerPlace::Right, false, Some(Objects));
        app.insert_docker(Properties, DockerPlace::Right, 0);
        assert_eq!(app.open_dockers, [Properties, Hints, Objects]);
        assert_eq!((app.docker_tab, app.show_dockers), (Objects, false));
        app.insert_docker(Properties, DockerPlace::Right, 99);
        assert_eq!(app.open_dockers, [Hints, Objects, Properties]);
        // Into a second column, between its two tabs.
        app.move_docker(Transformations, DockerPlace::RightInner, None);
        app.move_docker(Undo, DockerPlace::RightInner, None);
        app.insert_docker(Hints, DockerPlace::RightInner, 1);
        assert_eq!(app.inner_dockers.tabs, [Transformations, Hints, Undo]);
        assert_eq!(app.open_dockers, [Objects, Properties]);
        assert!(app.inner_dockers.shown && app.inner_dockers.front == Hints);
        // Reordered inside the second column, the front stays.
        app.insert_docker(Undo, DockerPlace::RightInner, 0);
        assert_eq!(app.inner_dockers.tabs, [Undo, Transformations, Hints]);
        assert_eq!(app.inner_dockers.front, Hints);
        // The edge column's last docker dropped among the second
        // column's tabs: one column, at the edge.
        app.insert_docker(Objects, DockerPlace::RightInner, 3);
        assert_eq!(app.open_dockers, [Properties]);
        app.insert_docker(Properties, DockerPlace::RightInner, 2);
        assert!(app.inner_dockers.tabs.is_empty());
        assert_eq!(
            app.open_dockers,
            [Undo, Transformations, Properties, Hints, Objects]
        );
        // Whatever the drop, the tab is in one column exactly once.
        let n = app
            .open_dockers
            .iter()
            .filter(|t| **t == Properties)
            .count();
        assert_eq!(n, 1);
        assert_eq!(app.docker_tab, Properties);
        // A floating docker dropped on the left column's tabs joins it.
        app.move_docker(Shaping, DockerPlace::Floating, None);
        app.move_docker(Undo, DockerPlace::Left, None);
        app.insert_docker(Shaping, DockerPlace::Left, 0);
        assert_eq!(app.left_dockers, [Shaping, Undo]);
        assert!(app.floating_dockers.is_empty());
    }

    #[test]
    fn a_side_holds_a_second_docker_column() {
        let mut app = App::headless();
        assert_eq!(app.open_dockers, DockerTab::default_strip());
        app.move_docker(DockerTab::Properties, DockerPlace::RightInner, None);
        assert_eq!(
            app.docker_place(DockerTab::Properties),
            Some(DockerPlace::RightInner)
        );
        assert_eq!(app.inner_dockers.tabs, [DockerTab::Properties]);
        assert!(app.docker_shown(DockerTab::Properties));
        assert_eq!(app.open_dockers, [DockerTab::Hints, DockerTab::Objects]);
        assert_eq!(
            app.docker_column(DockerPlace::RightInner),
            (&[DockerTab::Properties][..], DockerTab::Properties, true)
        );
        // Its own collapse, toggle and front, apart from the edge column.
        app.toggle_docker(DockerTab::Properties);
        assert!(!app.inner_dockers.shown && app.show_dockers);
        app.toggle_docker(DockerTab::Properties);
        assert!(app.inner_dockers.shown);
        app.show_dockers = true;
        app.docker_tab = DockerTab::Properties;
        app.reconcile_dockers();
        assert!(app.inner_dockers.shown && app.inner_dockers.front == DockerTab::Properties);
        assert!(app.open_dockers.contains(&app.docker_tab));
        assert!(crate::ui::menus::effect_docker_open(
            &app,
            DockerTab::Properties
        ));
        // The other side has one too.
        app.move_docker(DockerTab::Hints, DockerPlace::Left, None);
        app.move_docker(DockerTab::Objects, DockerPlace::LeftInner, None);
        // The edge column emptied: the second column's dockers take its
        // place.
        assert_eq!(app.open_dockers, [DockerTab::Properties]);
        assert!(app.inner_dockers.tabs.is_empty());
        assert_eq!(app.left_dockers, [DockerTab::Hints]);
        assert_eq!(app.left_inner_dockers.tabs, [DockerTab::Objects]);
        app.move_docker(DockerTab::Hints, DockerPlace::Right, None);
        assert_eq!(app.left_dockers, [DockerTab::Objects]);
        assert!(app.show_left_dockers && app.left_tab == DockerTab::Objects);
        assert!(app.left_inner_dockers.tabs.is_empty());
        // Kept in the preferences and back at the next start.
        app.move_docker(DockerTab::Properties, DockerPlace::RightInner, None);
        app.move_docker(DockerTab::ColorStyles, DockerPlace::Right, None);
        assert_eq!(app.inner_dockers.tabs, [DockerTab::Properties]);
        app.sync_settings();
        let json = serde_json::to_string(&app.settings).expect("json");
        let saved: crate::settings::Settings = serde_json::from_str(&json).expect("settings");
        let mut next = App::headless();
        next.apply_settings(saved);
        assert_eq!(next.inner_dockers.tabs, [DockerTab::Properties]);
        assert!(next.inner_dockers.shown);
        assert_eq!(
            next.open_dockers,
            [DockerTab::Hints, DockerTab::ColorStyles]
        );
        assert_eq!(next.left_dockers, [DockerTab::Objects]);
        let plain = serde_json::to_string(&App::headless().docker_setup()).expect("json");
        assert!(!plain.contains("inner"), "{plain}");
        // Preferences from before have no second column; a second column
        // left alone in the preferences joins the edge column.
        let old: crate::settings::DockerSetup =
            serde_json::from_str(r#"{"open":["docker.hints"],"front":"docker.hints"}"#)
                .expect("old");
        let mut third = App::headless();
        third.set_docker_setup(&old);
        assert!(third.inner_dockers.tabs.is_empty());
        third.set_docker_setup(&crate::settings::DockerSetup {
            inner: vec!["docker.objects".into()],
            inner_front: "docker.objects".into(),
            inner_shown: true,
            ..Default::default()
        });
        assert_eq!(third.open_dockers, [DockerTab::Objects]);
        assert!(third.show_dockers && third.inner_dockers.tabs.is_empty());
    }

    /// Two texts in other fonts grouped, each chosen on its own inside
    /// the group: the bar shows the font of the one chosen, not of the
    /// one read before it (#3896).
    #[test]
    fn a_text_chosen_inside_a_group_shows_its_own_font() {
        use tracedraw_core::Command;
        let mut app = App::headless();
        let mut ids = Vec::new();
        for (n, family) in ["Selawik", "Quicksand"].into_iter().enumerate() {
            ids.push(
                app.new_shape(ShapeKind::Text {
                    spans: vec![TextSpan::new("Hello", family, 24.0)],
                    origin: Point::new(10.0, 20.0 + 30.0 * n as f64),
                    frame: None,
                    align: tracedraw_core::TextAlign::Left,
                    para: Default::default(),
                    on_path: None,
                })
                .expect("text"),
            );
        }
        app.run(Command::Group {
            shapes: ids.clone(),
        });
        for (id, family) in [
            (ids[0], "Selawik"),
            (ids[1], "Quicksand"),
            (ids[0], "Selawik"),
        ] {
            app.select(vec![id]);
            app.sync_text_defaults_from(id);
            assert_eq!(app.text_settings_shown().0, family);
        }
    }

    /// Many selected objects (Select All) are gathered in one pass and
    /// kept for the frame: the same list while nothing changes, a new one
    /// when the drawing or the selection changes; objects inside groups
    /// are found too, in the order of the selection (#367).
    #[test]
    fn the_selected_objects_are_gathered_once_and_kept_while_nothing_changes() {
        use tracedraw_core::{geometry::Rect, Command};
        let mut app = App::headless();
        let mut ids = Vec::new();
        for k in 0..20 {
            let x = k as f64 * 5.0;
            ids.push(
                app.new_shape(ShapeKind::Rect {
                    rect: Rect::new(x, 0.0, x + 4.0, 4.0),
                    radius: 0.0,
                    corners: None,
                })
                .expect("rect"),
            );
        }
        // Two of them grouped, one picked inside the group.
        app.run(Command::Group {
            shapes: vec![ids[0], ids[1]],
        });
        let mut sel: Vec<ShapeId> = ids[2..].iter().rev().copied().collect();
        sel.push(ids[0]);
        app.select(sel.clone());
        let a = app.selected_rc();
        let b = app.selected_rc();
        assert!(std::rc::Rc::ptr_eq(&a, &b), "kept while nothing changes");
        let got: Vec<ShapeId> = a.iter().map(|s| s.id).collect();
        assert_eq!(got, sel, "every object, in the selection's order");
        let slow: Vec<Shape> = sel
            .iter()
            .filter_map(|id| app.doc().shape_on_page(*id))
            .collect();
        assert_eq!(*a, slow, "the same objects as one by one");
        assert!(app.selection_nested());
        // A change of the drawing: gathered again, with the change.
        app.run(Command::SetOpacity {
            shapes: vec![ids[5]],
            opacity: 0.5,
        });
        let c = app.selected_rc();
        assert!(!std::rc::Rc::ptr_eq(&a, &c));
        assert!(c
            .iter()
            .any(|s| s.id == ids[5] && (s.opacity - 0.5).abs() < 1e-9));
        // A change of the selection too.
        app.select(ids[2..12].to_vec());
        assert_eq!(app.selected_rc().len(), 10);
        assert!(!app.selection_nested());
    }

    #[test]
    fn two_dockers_stack_in_one_column_and_come_back_so() {
        // #2312: Objects above, Properties below, in the same column.
        let mut app = App::headless();
        app.open_docker(DockerTab::Properties);
        app.open_docker(DockerTab::Objects);
        app.stack_docker(DockerTab::Properties, DockerPlace::Right);
        assert_eq!(app.docker_tab, DockerTab::Objects);
        assert_eq!(app.docker_below(DockerPlace::Right), Some(DockerTab::Properties));
        assert!(app.docker_shown(DockerTab::Objects) && app.docker_shown(DockerTab::Properties));
        // Opening the lower one keeps both; its toggle takes it out of
        // the lower part only.
        app.open_docker(DockerTab::Properties);
        assert_eq!(app.docker_tab, DockerTab::Objects);
        assert_eq!(app.docker_below(DockerPlace::Right), Some(DockerTab::Properties));
        app.docker_stacks[0].split = 0.7;
        // Saved and read back.
        let setup = app.docker_setup();
        assert_eq!(setup.stacks.len(), 1);
        let mut next = App::headless();
        next.set_docker_setup(&setup);
        assert_eq!(next.docker_below(DockerPlace::Right), Some(DockerTab::Properties));
        assert!((next.docker_stacks[0].split - 0.7).abs() < 1e-6);
        app.toggle_docker(DockerTab::Properties);
        assert_eq!(app.docker_below(DockerPlace::Right), None);
        assert!(app.show_dockers && app.docker_tab == DockerTab::Objects);
        assert!(app.open_dockers.contains(&DockerTab::Properties));
        // Brought to the front, it leaves the lower part.
        app.stack_docker(DockerTab::Properties, DockerPlace::Right);
        app.open_docker(DockerTab::Hints);
        assert_eq!(app.docker_below(DockerPlace::Right), Some(DockerTab::Properties));
        app.set_docker_column(DockerPlace::Right, true, Some(DockerTab::Properties));
        assert_eq!(app.docker_below(DockerPlace::Right), None);
        // A docker from another column joins this one, under the front.
        app.move_docker(DockerTab::Undo, DockerPlace::Left, None);
        app.stack_docker(DockerTab::Undo, DockerPlace::Right);
        assert_eq!(app.docker_place(DockerTab::Undo), Some(DockerPlace::Right));
        assert_eq!(app.docker_below(DockerPlace::Right), Some(DockerTab::Undo));
        assert_eq!(app.docker_tab, DockerTab::Properties);
        assert!(app.left_dockers.is_empty());
        // Closed, the column shows one docker again.
        app.close_docker(DockerTab::Undo);
        assert_eq!(app.docker_below(DockerPlace::Right), None);
        // The front docker itself goes below: the next tab comes up.
        app.stack_docker(DockerTab::Properties, DockerPlace::Right);
        assert_ne!(app.docker_tab, DockerTab::Properties);
        assert_eq!(app.docker_below(DockerPlace::Right), Some(DockerTab::Properties));
        // A second column that empties into the edge column keeps its
        // stack.
        let mut side = App::headless();
        side.move_docker(DockerTab::Properties, DockerPlace::RightInner, None);
        side.move_docker(DockerTab::Undo, DockerPlace::RightInner, None);
        side.stack_docker(DockerTab::Properties, DockerPlace::RightInner);
        assert_eq!(side.docker_below(DockerPlace::RightInner), Some(DockerTab::Properties));
        for t in side.open_dockers.clone() {
            side.close_docker(t);
        }
        assert_eq!(side.docker_tab, DockerTab::Undo);
        assert_eq!(side.docker_below(DockerPlace::Right), Some(DockerTab::Properties));
        assert_eq!(side.docker_below(DockerPlace::RightInner), None);
    }

    /// #4372: a column split in two holds a group of tabs in each part:
    /// a click on a lower tab shows it below, the upper docker staying;
    /// the groups come back with the workspace, and a tab moves from one
    /// group to the other.
    #[test]
    fn a_split_column_keeps_a_group_of_tabs_in_each_part() {
        let mut app = App::headless();
        for t in [
            DockerTab::Properties,
            DockerTab::Objects,
            DockerTab::Hints,
            DockerTab::Undo,
        ] {
            app.open_docker(t);
        }
        app.set_docker_column(DockerPlace::Right, true, Some(DockerTab::Objects));
        app.stack_docker(DockerTab::Hints, DockerPlace::Right);
        app.stack_docker(DockerTab::Undo, DockerPlace::Right);
        let place = DockerPlace::Right;
        assert_eq!(app.docker_lower_group(place), [DockerTab::Hints, DockerTab::Undo]);
        assert_eq!(app.docker_below(place), Some(DockerTab::Undo));
        assert_eq!(app.docker_tab, DockerTab::Objects);
        assert!(!app.docker_shown(DockerTab::Hints));
        // The strip: the upper tabs, then the lower group.
        let (tabs, _, _) = app.docker_column(place);
        let order = crate::ui::dockers::strip_order(tabs, app.docker_lower_group(place));
        assert_eq!(&order[order.len() - 2..], [DockerTab::Hints, DockerTab::Undo]);
        // A lower tab clicked: shown below, the upper one stays.
        crate::ui::dockers::click_tab(&mut app, place, DockerTab::Hints);
        assert_eq!(app.docker_below(place), Some(DockerTab::Hints));
        assert_eq!(app.docker_tab, DockerTab::Objects);
        assert!(app.docker_shown(DockerTab::Hints) && app.docker_shown(DockerTab::Objects));
        // An upper tab clicked: the lower part keeps its docker.
        crate::ui::dockers::click_tab(&mut app, place, DockerTab::Properties);
        assert_eq!(app.docker_tab, DockerTab::Properties);
        assert_eq!(app.docker_below(place), Some(DockerTab::Hints));
        // Opened by its shortcut, a lower docker shows below.
        app.open_docker(DockerTab::Undo);
        assert_eq!(app.docker_below(place), Some(DockerTab::Undo));
        assert_eq!(app.docker_tab, DockerTab::Properties);
        // Saved and read back.
        let setup = app.docker_setup();
        let mut next = App::headless();
        next.set_docker_setup(&setup);
        assert_eq!(next.docker_lower_group(place), [DockerTab::Hints, DockerTab::Undo]);
        assert_eq!(next.docker_below(place), Some(DockerTab::Undo));
        // Dropped among the upper tabs: it leaves the lower group.
        app.insert_docker_upper(DockerTab::Undo, place, Some(DockerTab::Properties));
        assert_eq!(app.docker_lower_group(place), [DockerTab::Hints]);
        assert_eq!(app.docker_below(place), Some(DockerTab::Hints));
        let (tabs, _, _) = app.docker_column(place);
        let at = |t| tabs.iter().position(|x| *x == t);
        assert!(at(DockerTab::Undo) < at(DockerTab::Properties));
        // Dropped into the lower group at its start.
        app.stack_docker_at(DockerTab::Objects, place, 0);
        assert_eq!(app.docker_lower_group(place), [DockerTab::Objects, DockerTab::Hints]);
        // Show Below unticked for one tab: only that one leaves.
        app.unstack_tab(place, DockerTab::Hints);
        assert_eq!(app.docker_lower_group(place), [DockerTab::Objects]);
        assert_eq!(app.docker_below(place), Some(DockerTab::Objects));
        // Its last tab closed: the column shows one docker again.
        app.close_docker(DockerTab::Objects);
        assert!(app.docker_lower_group(place).is_empty());
        assert_eq!(app.docker_below(place), None);
    }

    /// #3953: a locked docker stays in front of its column; a docker
    /// opened after it goes under it, and with the one under it locked
    /// too, to the side's second column. Clicking another tab of the
    /// column stacks it the same way, and the lock is kept with the
    /// workspace. Unlocked, a new docker takes the front as before.
    #[test]
    fn a_locked_docker_keeps_its_place_when_another_opens() {
        let mut app = App::headless();
        app.set_docker_setup(&crate::settings::DockerSetup {
            open: vec!["docker.properties".into(), "docker.hints".into()],
            front: "docker.properties".into(),
            ..Default::default()
        });
        app.show_dockers = true;
        app.open_docker(DockerTab::Objects);
        assert_eq!(app.docker_tab, DockerTab::Objects, "unlocked: replaced");
        app.open_docker(DockerTab::Properties);
        app.set_docker_locked(DockerTab::Properties, true);
        app.open_docker(DockerTab::Undo);
        assert_eq!(app.docker_tab, DockerTab::Properties, "locked stays");
        assert_eq!(app.docker_below(DockerPlace::Right), Some(DockerTab::Undo));
        assert!(app.docker_shown(DockerTab::Undo));
        // Another one replaces the unlocked lower docker.
        app.open_docker(DockerTab::Objects);
        assert_eq!(app.docker_tab, DockerTab::Properties);
        assert_eq!(app.docker_below(DockerPlace::Right), Some(DockerTab::Objects));
        // A tab of the column clicked: it goes under too.
        crate::ui::dockers::click_tab(&mut app, DockerPlace::Right, DockerTab::Hints);
        assert_eq!(app.docker_tab, DockerTab::Properties);
        assert_eq!(app.docker_below(DockerPlace::Right), Some(DockerTab::Hints));
        // Brought to the front the old way, through docker_tab.
        app.docker_tab = DockerTab::Objects;
        app.reconcile_dockers();
        assert_eq!(app.docker_tab, DockerTab::Properties);
        assert_eq!(app.docker_below(DockerPlace::Right), Some(DockerTab::Objects));
        // Both locked: the next one opens in a new column beside.
        app.set_docker_locked(DockerTab::Objects, true);
        app.open_docker(DockerTab::Color);
        assert_eq!(app.docker_tab, DockerTab::Properties);
        assert_eq!(app.docker_below(DockerPlace::Right), Some(DockerTab::Objects));
        assert_eq!(app.docker_place(DockerTab::Color), Some(DockerPlace::RightInner));
        assert!(app.docker_shown(DockerTab::Color));
        // Kept with the workspace.
        let setup = app.docker_setup();
        assert_eq!(setup.locked, ["docker.properties", "docker.objects"]);
        let mut other = App::headless();
        other.set_docker_setup(&setup);
        assert!(other.docker_locked(DockerTab::Properties) && other.docker_locked(DockerTab::Objects));
        assert!(!other.docker_locked(DockerTab::Color));
    }

    /// #4254: a docker ticked in a column's three-dot list goes under a
    /// locked docker there, never in its place.
    #[test]
    fn a_locked_docker_stays_when_one_opens_from_the_list() {
        let mut app = App::headless();
        app.set_docker_setup(&crate::settings::DockerSetup {
            open: vec!["docker.properties".into()],
            front: "docker.properties".into(),
            ..Default::default()
        });
        app.show_dockers = true;
        app.set_docker_locked(DockerTab::Properties, true);
        crate::ui::dockers::open_from_list(&mut app, DockerTab::Undo, DockerPlace::Right);
        assert_eq!(app.docker_tab, DockerTab::Properties);
        assert_eq!(app.docker_below(DockerPlace::Right), Some(DockerTab::Undo));
        // Unlocked: it takes the front as before.
        app.set_docker_locked(DockerTab::Properties, false);
        crate::ui::dockers::open_from_list(&mut app, DockerTab::Objects, DockerPlace::Right);
        assert_eq!(app.docker_tab, DockerTab::Objects);
    }

    #[test]
    fn a_closed_docker_stays_closed_the_next_time() {
        let mut app = App::headless();
        app.set_docker_setup(&crate::settings::DockerSetup {
            open: DockerTab::default_strip()
                .iter()
                .map(|t| t.key().to_string())
                .collect(),
            front: DockerTab::Hints.key().into(),
            ..Default::default()
        });
        app.show_dockers = true;
        assert_eq!(app.open_dockers, DockerTab::default_strip());
        // Closing Hints takes its tab away and brings the next one forward.
        app.close_docker(DockerTab::Hints);
        assert_eq!(
            app.open_dockers,
            [DockerTab::Properties, DockerTab::Objects]
        );
        assert_eq!(app.docker_tab, DockerTab::Properties);
        assert!(app.show_dockers);
        // The next start puts the column back as it was left.
        app.sync_settings();
        let saved = app.settings.clone();
        assert_eq!(
            saved.dockers.as_ref().map(|d| d.front.as_str()),
            Some("docker.properties")
        );
        let mut next = App::headless();
        next.apply_settings(saved);
        assert_eq!(
            next.open_dockers,
            [DockerTab::Properties, DockerTab::Objects]
        );
        assert_eq!(next.docker_tab, DockerTab::Properties);
        assert!(next.show_dockers);
        // Closing every docker closes the area, and it stays closed.
        next.close_docker(DockerTab::Objects);
        next.close_docker(DockerTab::Properties);
        assert!(next.open_dockers.is_empty() && !next.show_dockers);
        next.sync_settings();
        let mut third = App::headless();
        third.apply_settings(next.settings.clone());
        assert!(third.open_dockers.is_empty() && !third.show_dockers);
        // A docker opened from a menu joins the column again.
        third.toggle_docker(DockerTab::Hints);
        assert!(third.show_dockers && third.docker_tab == DockerTab::Hints);
        let ctx = crate::theme::ui_context();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1400.0, 900.0),
            )),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| crate::ui::root(&mut third, ui));
        out.textures_delta.clear();
        assert_eq!(third.open_dockers, [DockerTab::Hints]);
        // Names of no docker are skipped; preferences from before keep
        // the default column.
        let mut fourth = App::headless();
        fourth.set_docker_setup(&crate::settings::DockerSetup {
            open: vec!["no.such.key".into(), "docker.objects".into()],
            front: "no.such.key".into(),
            ..Default::default()
        });
        assert_eq!(fourth.open_dockers, [DockerTab::Objects]);
        assert_eq!(fourth.docker_tab, DockerTab::Objects);
        let mut old = App::headless().settings.clone();
        old.dockers = None;
        let mut fifth = App::headless();
        fifth.apply_settings(old);
        assert_eq!(fifth.open_dockers, DockerTab::default_strip());
    }

    /// Tool settings, what the window shows, snapping and the dockers'
    /// choices come back the next time, through the preferences file
    /// (JSON, as in the browser's storage).
    /// The desktop is the theme's colour until one is picked; white picked
    /// is white (it stood for the theme's colour, so picking it did
    /// nothing, #530); Reset goes back to the theme's.
    #[test]
    fn a_white_desktop_picked_is_white() {
        let mut app = App::headless();
        let theme = crate::theme::Tokens::desktop();
        assert_eq!(app.desktop_color(), theme);
        app.settings.desktop_rgb = [255, 255, 255];
        app.settings.desktop_custom = true;
        assert_eq!(app.desktop_color(), egui::Color32::WHITE);
        app.settings.desktop_custom = false;
        assert_eq!(app.desktop_color(), theme);
        // A colour kept before the flag existed still shows.
        app.settings.desktop_rgb = [200, 10, 10];
        assert_eq!(app.desktop_color(), egui::Color32::from_rgb(200, 10, 10));
    }

    /// Delete Page with a range deletes those pages in one undo step and
    /// never every page; the page after them is the current one (#500).
    #[test]
    fn delete_page_takes_a_range_of_pages() {
        let mut app = App::headless();
        for _ in 0..4 {
            app.add_page();
        }
        let ids: Vec<_> = app.doc().pages.iter().map(|p| p.id).collect();
        assert_eq!(ids.len(), 5);
        assert_eq!(crate::ui::dialogs::delete_page_range(4, 2, true, 5), (1, 3));
        assert_eq!(
            crate::ui::dialogs::delete_page_range(9, 2, false, 5),
            (4, 4)
        );
        app.delete_pages(1, 3);
        let left: Vec<_> = app.doc().pages.iter().map(|p| p.id).collect();
        assert_eq!(left, vec![ids[0], ids[4]]);
        assert_eq!(app.page, ids[4]);
        app.undo();
        assert_eq!(app.doc().pages.len(), 5, "one undo step");
        app.delete_pages(0, 4);
        assert_eq!(app.doc().pages.len(), 5, "a drawing keeps a page");
        app.delete_pages(3, 4);
        assert_eq!(app.doc().pages.len(), 3);
        assert_eq!(app.page, ids[2], "the page before them");
    }

    /// Undo of Insert Page while the new page is shown, and Redo of
    /// Delete Page: the page now at its place is current, so drawing goes
    /// on. The view stayed on the page taken away, and a rectangle drawn
    /// there was never made.
    #[test]
    fn undo_of_the_page_shown_moves_to_a_page_that_is_there() {
        let mut app = App::headless();
        app.add_page();
        app.add_page();
        let ids: Vec<_> = app.doc().pages.iter().map(|p| p.id).collect();
        assert_eq!(app.page, ids[2]);
        app.undo();
        assert_eq!(app.page, ids[1], "the last page left");
        let rect = ShapeKind::Rect {
            rect: Rect::new(10.0, 10.0, 60.0, 40.0),
            radius: 0.0,
            corners: None,
        };
        let id = app.new_shape(rect.clone()).expect("drawn on the page shown");
        let page = app.doc().page(ids[1]).expect("page");
        assert!(page
            .layers
            .iter()
            .any(|l| l.shapes.iter().any(|s| s.id == id)));
        // Redo of Delete Page from the page after it.
        app.add_page();
        let ids: Vec<_> = app.doc().pages.iter().map(|p| p.id).collect();
        app.goto_page(1);
        app.delete_pages(1, 1);
        app.undo();
        app.goto_page(1);
        assert_eq!(app.page, ids[1]);
        app.redo();
        assert_eq!(app.page, ids[2], "the page now in its place");
        assert!(app.new_shape(rect).is_some());
    }

    /// A font for new text that is not installed (uninstalled since it
    /// was kept) gives way to an installed one; an installed one stays,
    /// whatever its case (#504).
    #[test]
    fn a_default_font_no_longer_installed_gives_way() {
        let mut app = App::headless();
        app.font_families = vec!["Arial".into(), "Georgia".into()];
        app.text_default_font = "georgia".into();
        app.keep_default_font_installed();
        assert_eq!(app.text_default_font, "georgia");
        app.text_default_font = "Uninstalled Font".into();
        app.text_font = "Uninstalled Font".into();
        app.keep_default_font_installed();
        assert_eq!(app.text_default_font, "Arial");
        assert_eq!(app.text_font, "Arial");
        app.font_families = vec!["Georgia".into()];
        app.text_default_font = "Gone".into();
        app.keep_default_font_installed();
        assert_eq!(app.text_default_font, "Georgia");
    }

    /// The bars of the Brush Strokes, Speech Balloon, Action Lines and
    /// Painterly Brush tools went back to a first start's settings at
    /// every start, while the other tools kept theirs: they are kept now,
    /// through the preferences file and an export of them.
    #[test]
    fn brush_strokes_balloon_action_lines_and_painterly_survive_a_restart() {
        use crate::balloons::BalloonStyle;
        use crate::media::MediaMode;
        let mut app = App::headless();
        app.media_mode = MediaMode::Sprayer;
        app.media_preset = 2;
        app.media_width = 7.5;
        app.media_angle = 30.0;
        app.media_spacing = 12.0;
        app.media_pressure = 0.8;
        app.media_smoothing = 60.0;
        app.balloon_style = BalloonStyle::Shout;
        app.balloon_width = 55.0;
        app.balloon_bend = -40.0;
        app.action_lines.count = 40;
        app.action_lines.radial = true;
        app.action_lines.width = 1.5;
        app.action_lines.taper = crate::action_lines::Taper::default();
        app.action_lines.seed = 7;
        app.painterly.size = 12.0;
        app.painterly.brush = tracedraw_core::painterly::Painterly::new(
            tracedraw_core::painterly::PainterlyBrush::Fur,
        );
        app.sync_settings();
        // Written and read back as the preferences file is.
        let text = serde_json::to_string(&app.settings).expect("saved");
        let read: crate::settings::Settings = serde_json::from_str(&text).expect("read");
        let mut next = App::headless();
        next.apply_settings(read.upgrade());
        assert_eq!(next.media_mode, MediaMode::Sprayer);
        assert_eq!(next.media_preset, 2);
        assert_eq!(next.media_width, 7.5);
        assert_eq!(next.media_angle, 30.0);
        assert_eq!(next.media_spacing, 12.0);
        assert_eq!(next.media_pressure, 0.8);
        assert_eq!(next.media_smoothing, 60.0);
        assert_eq!(next.balloon_style, BalloonStyle::Shout);
        assert_eq!(next.balloon_width, 55.0);
        assert_eq!(next.balloon_bend, -40.0);
        assert_eq!(next.action_lines, app.action_lines);
        assert_eq!(next.painterly, app.painterly);
        // A file edited by hand is brought into the bars' ranges.
        let mut odd = crate::settings::ToolPrefs::default();
        odd.media.width = 1e9;
        odd.balloon.width = -3.0;
        odd.action_lines.count = 0;
        odd.painterly.size = f64::NAN;
        next.apply_tool_prefs(&odd);
        assert_eq!(next.media_width, 50.0);
        assert_eq!(next.balloon_width, 5.0);
        assert_eq!(next.action_lines.count, 2);
        assert_eq!(next.painterly.size, 5.0);
    }

    #[test]
    fn tools_view_snapping_and_dockers_survive_a_restart() {
        let mut app = App::headless();
        // A first start has the preferences' defaults.
        assert_eq!(app.tool_prefs(), crate::settings::ToolPrefs::default());
        assert_eq!(app.view_prefs(), crate::settings::ViewPrefs::default());
        assert_eq!(app.panel_prefs(), crate::settings::PanelPrefs::default());
        app.polygon_points = 8;
        app.spiral_revolutions = 7;
        app.text_font = "Georgia".into();
        app.text_size_pt = 36.0;
        // The font and size of new text are what is kept (#449).
        app.text_default_font = "Georgia".into();
        app.text_default_size = 36.0;
        app.eraser_square = true;
        app.show_grid = true;
        app.show_page_border = false;
        app.view_mode = ViewMode::Wireframe;
        app.snap.dynamic_guides = true;
        app.snap.off = true;
        app.settings.snap.dynamic.angles = vec![30.0, 60.0];
        app.settings.snap.align.each_object = true;
        app.color_model = 0;
        app.color_docker.shown = [false, true, true];
        // #5182: the Color docker's Lock and Apply while choosing stay.
        app.color_docker.lock = true;
        app.color_docker.live = false;
        app.align_to = crate::ops2::AlignTo::PageCenter;
        app.distribute_to = crate::ops::DistributeTo::Page;
        app.envelope_mode = tracedraw_core::envelope::Mode::DoubleArc;
        app.envelope_mapping = tracedraw_core::envelope::Mapping::Vertical;
        app.envelope_keep_lines = true;
        app.mesh_rows = 4;
        app.area_outline_mode = 1;
        app.area_outline_width = 1.5;
        app.callout_style.shape = crate::callouts::CalloutShape::Ellipse;
        app.callout_style.gap = 2.5;
        app.distort.mode = crate::distort_tool::DistortMode::Zipper;
        app.distort.frequency = 9;
        // The palette starts at the bottom; moved to the right, it stays.
        use crate::ui::bars::{move_bar, Bar, Dock};
        assert_eq!(app.settings.bars.dock(Bar::Palette), Dock::Bottom);
        move_bar(&mut app, Bar::Palette, Dock::Right, None);
        // The Multipage View stays on for the drawings opened next (#3724).
        app.set_multipage(true);
        app.sync_settings();
        let json = serde_json::to_string(&app.settings).expect("json");
        let saved: crate::settings::Settings = serde_json::from_str(&json).expect("read back");
        let mut next = App::headless();
        next.apply_settings(saved);
        assert_eq!(next.polygon_points, 8);
        assert_eq!(next.spiral_revolutions, 7);
        assert_eq!(next.text_font, "Georgia");
        assert_eq!(next.text_size_pt, 36.0);
        assert!(next.eraser_square);
        assert!(next.show_grid && !next.show_page_border);
        assert_eq!(next.view_mode, ViewMode::Wireframe);
        assert!(next.multipage);
        assert!(next.snap.dynamic_guides && next.snap.off);
        assert_eq!(next.settings.snap.dynamic.angles, vec![30.0, 60.0]);
        assert!(next.settings.snap.align.each_object);
        assert_eq!(next.color_model, 0);
        assert_eq!(next.color_docker.shown, [false, true, true]);
        assert!(next.color_docker.lock && !next.color_docker.live);
        assert_eq!(next.align_to, crate::ops2::AlignTo::PageCenter);
        assert_eq!(next.distribute_to, crate::ops::DistributeTo::Page);
        assert_eq!(next.settings.bars.dock(Bar::Palette), Dock::Right);
        assert_eq!(
            next.envelope_mode,
            tracedraw_core::envelope::Mode::DoubleArc
        );
        assert_eq!(
            next.envelope_mapping,
            tracedraw_core::envelope::Mapping::Vertical
        );
        assert!(next.envelope_keep_lines);
        assert_eq!(next.mesh_rows, 4);
        assert_eq!((next.area_outline_mode, next.area_outline_width), (1, 1.5));
        assert_eq!(
            (next.callout_style.shape, next.callout_style.gap),
            (crate::callouts::CalloutShape::Ellipse, 2.5)
        );
        assert_eq!(
            (next.distort.mode, next.distort.frequency),
            (crate::distort_tool::DistortMode::Zipper, 9)
        );
        // Values out of range in a file edited by hand are brought in.
        let mut odd = next.settings.clone();
        odd.tools.polygon_points = 0;
        odd.tools.text_size_pt = f64::NAN;
        odd.tools.text_font = " ".into();
        odd.tools.callout_style.gap = f64::NAN;
        odd.view.mode = "no.such.key".into();
        next.apply_settings(odd);
        assert_eq!(next.polygon_points, 3);
        assert_eq!(next.text_size_pt, 24.0);
        assert_eq!(next.text_font, "Georgia");
        assert_eq!(next.view_mode, ViewMode::Enhanced);
        assert_eq!(next.callout_style.gap, 1.0);
        // Preferences written before these existed start as the defaults.
        let old: crate::settings::Settings =
            serde_json::from_str(r#"{"language":"en"}"#).expect("old file");
        assert_eq!(old.tools, crate::settings::ToolPrefs::default());
        assert_eq!(old.view, crate::settings::ViewPrefs::default());
        // Alignment and dynamic guides start off, with their defaults.
        assert!(!old.snap.alignment_guides && !old.snap.dynamic_guides && !old.snap.off);
        assert_eq!(old.snap.align, crate::live_guides::AlignOptions::default());
        assert_eq!(
            old.snap.dynamic,
            crate::live_guides::DynamicOptions::default()
        );
    }

    /// The Common Shapes tool's shape, the eyedroppers' groups and sample
    /// box, the Free Transform mode, the Shape tool's freehand marquee and
    /// the Blend tool's rotation and acceleration went back to a first
    /// start's at every start: they are kept now.
    #[test]
    fn common_shapes_eyedropper_free_transform_and_blend_choices_survive_a_restart() {
        let mut app = App::headless();
        app.common_shape = crate::tools2::CommonShape::ALL[3];
        app.my_shape = Some(42);
        app.eyedropper_groups.size = true;
        app.eyedropper_groups.fill = false;
        app.eyedropper_sample = 5;
        app.free_transform_mode = FreeTransformMode::Skew;
        app.node_lasso = true;
        app.node_lasso_keeps = true;
        app.blend_rotation = 90.0;
        app.blend_accel_objects = 0.4;
        app.blend_accel_colors = -0.3;
        app.sync_settings();
        let text = serde_json::to_string(&app.settings).expect("saved");
        let read: crate::settings::Settings = serde_json::from_str(&text).expect("read");
        let mut next = App::headless();
        next.apply_settings(read.upgrade());
        assert_eq!(next.common_shape, crate::tools2::CommonShape::ALL[3]);
        assert_eq!(next.my_shape, Some(42));
        assert_eq!(next.eyedropper_groups, app.eyedropper_groups);
        assert_eq!(next.eyedropper_sample, 5);
        assert_eq!(next.free_transform_mode, FreeTransformMode::Skew);
        assert!(next.node_lasso && next.node_lasso_keeps);
        assert_eq!(next.blend_rotation, 90.0);
        assert_eq!(next.blend_accel_objects, 0.4);
        assert_eq!(next.blend_accel_colors, -0.3);
        // A file edited by hand: an unknown shape keeps the current one,
        // and values outside the bars come back into them.
        let mut odd = next.tool_prefs();
        odd.common_shape = "no.such.shape".into();
        odd.eyedropper_sample = 3;
        odd.blend_accel_objects = 7.0;
        odd.blend_rotation = f64::NAN;
        next.apply_tool_prefs(&odd);
        assert_eq!(next.common_shape, crate::tools2::CommonShape::ALL[3]);
        assert_eq!(next.eyedropper_sample, 1);
        assert_eq!(next.blend_accel_objects, 1.0);
        assert_eq!(next.blend_rotation, 0.0);
    }

    /// The preferences are saved when something changed, not every
    /// second, and not while Options is open (Cancel puts them back).
    #[test]
    fn a_language_not_picked_is_not_saved_as_picked() {
        let mut app = App::headless();
        // Nothing picked yet: the language shown came from the installer
        // or the system and is not written as a choice.
        for saved in ["", crate::i18n::SYSTEM, "de", "en"] {
            app.settings.language = saved.into();
            app.sync_settings();
            assert_eq!(app.settings.language, saved);
        }
    }

    #[test]
    fn preferences_are_saved_when_they_change() {
        let mut app = App::headless();
        // The first look finds nothing saved yet.
        assert!(app.settings_changed());
        assert!(!app.settings_changed());
        app.polygon_points = 12;
        assert!(app.settings_changed());
        assert!(!app.settings_changed());
        // A save remembers what it wrote.
        app.show_grid = !app.show_grid;
        app.save_settings();
        assert!(!app.settings_changed());
        // Options open: autosave waits; after the dialog closes the first
        // look sees the change and writes it.
        app.options_snapshot = Some(crate::ui::options::OptionsSnapshot::take(&app));
        app.polygon_points = 9;
        app.autosave_settings(None);
        assert!(app.settings_written.is_none() && !app.settings_pending);
        app.options_snapshot = None;
        app.autosave_settings(None);
        assert!(app.settings_written.is_some() && !app.settings_pending);
        assert_eq!(app.settings.tools.polygon_points, 9);
        // Another change within the second waits for the next frame after
        // it, which it asks for.
        app.polygon_points = 10;
        let ctx = egui::Context::default();
        app.settings_looked = None;
        app.autosave_settings(Some(&ctx));
        assert!(app.settings_pending);
        app.settings_written = app
            .settings_written
            .and_then(|t| t.checked_sub(std::time::Duration::from_secs(2)));
        app.autosave_settings(Some(&ctx));
        assert!(!app.settings_pending);
    }

    /// A frame of `events` through `app`'s autosave, as the window runs
    /// it after the interface.
    /// The frame it asks for next.
    fn autosave_frame(
        app: &mut App,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
    ) -> std::time::Duration {
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| app.autosave_settings(Some(ui.ctx())));
        out.textures_delta.clear();
        out.viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|v| v.repaint_delay)
            .unwrap_or(std::time::Duration::MAX)
    }

    /// The preferences are looked at on the frames whose input could
    /// change them and at most once a second otherwise: a pointer move
    /// or an animation frame does not serialize them all (#616).
    #[test]
    fn preferences_are_looked_at_only_when_they_could_have_changed() {
        let mut app = App::headless();
        let ctx = egui::Context::default();
        autosave_frame(&mut app, &ctx, Vec::new());
        let looked = app.settings_looked.expect("the first frame looks");
        let seen = app.settings_saved.clone();
        // Within the second, pointer moves alone look at nothing; the
        // frame asks for one when the second is up.
        app.polygon_points = 7;
        let moved = egui::Event::PointerMoved(egui::pos2(10.0, 10.0));
        let next = autosave_frame(&mut app, &ctx, vec![moved.clone()]);
        assert_eq!(app.settings_looked, Some(looked));
        assert_eq!(app.settings_saved, seen);
        assert!(next <= std::time::Duration::from_secs(1), "{next:?}");
        // A click is looked at at once.
        let click = egui::Event::PointerButton {
            pos: egui::pos2(10.0, 10.0),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        };
        autosave_frame(&mut app, &ctx, vec![click]);
        assert_ne!(app.settings_saved, seen);
        assert!(app.settings_pending || app.settings_written.is_some());
        // A second later any frame looks again (a change from a worker or
        // a resized window).
        app.polygon_points = 8;
        let before = app.settings_saved.clone();
        app.settings_looked = app
            .settings_looked
            .and_then(|t| t.checked_sub(std::time::Duration::from_secs(2)));
        autosave_frame(&mut app, &ctx, vec![moved]);
        assert_ne!(app.settings_saved, before);
        // Only discrete input counts.
        let key = egui::Event::Key {
            key: egui::Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let i = |events| {
            let c = egui::Context::default();
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            c.run_ui(input, |_| {}).textures_delta.clear();
            c.input(input_may_change_settings)
        };
        assert!(i(vec![key]));
        assert!(i(vec![egui::Event::Text("a".into())]));
        assert!(!i(vec![egui::Event::PointerMoved(egui::pos2(1.0, 1.0))]));
        assert!(!i(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, 1.0),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
        }]));
        assert!(!i(Vec::new()));
    }

    /// What the preferences check costs a frame, before (the whole JSON
    /// text built and compared on every frame) and now: run with
    /// `cargo test --release -p tracedraw -- --ignored
    /// settings_check_cost --nocapture`.
    #[test]
    #[ignore]
    fn settings_check_cost() {
        let mut app = App::headless();
        app.settings.recent_files = (0..20)
            .map(|i| format!("/some/folder/drawing {i}.cdr").into())
            .collect();
        let n = 2000;
        let mut last = None;
        let t = std::time::Instant::now();
        for _ in 0..n {
            app.sync_settings();
            let now = serde_json::to_string(&app.settings).ok();
            if now != last {
                last = now;
            }
        }
        eprintln!("before, JSON text every frame: {:?}", t.elapsed() / n);
        let t = std::time::Instant::now();
        for _ in 0..n {
            app.settings_changed();
        }
        eprintln!("a full look now: {:?}", t.elapsed() / n);
        let ctx = egui::Context::default();
        let moved = egui::RawInput {
            events: vec![egui::Event::PointerMoved(egui::pos2(10.0, 10.0))],
            ..Default::default()
        };
        ctx.run_ui(moved, |_| {}).textures_delta.clear();
        app.settings_looked = Some(web_time::Instant::now());
        let t = std::time::Instant::now();
        for _ in 0..n {
            app.autosave_settings(Some(&ctx));
        }
        eprintln!("a pointer-move frame now: {:?}", t.elapsed() / n);
    }

    /// Each built-in workspace that only shows or hides bars, panels and
    /// rulers shows a set of its own: none is the same as another (#4572).
    #[test]
    fn every_workspace_looks_different() {
        let mut app = App::headless();
        let mut seen: Vec<(Workspace, [bool; 6])> = Vec::new();
        for ws in [
            Workspace::Default,
            Workspace::Lite,
            Workspace::Essential,
            Workspace::Classic,
            Workspace::Touch,
        ] {
            app.set_workspace(ws);
            let shown = [
                app.show_standard_toolbar,
                app.show_property_bar,
                app.show_toolbox,
                app.show_status_bar,
                app.show_dockers,
                app.show_rulers,
            ];
            for (other, before) in &seen {
                assert_ne!(*before, shown, "{ws:?} looks like {other:?}");
            }
            seen.push((ws, shown));
        }
        app.set_workspace(Workspace::Classic);
        assert!(app.show_dockers && !app.show_standard_toolbar && !app.show_rulers);
    }

    #[test]
    fn resetting_the_settings_brings_back_the_defaults() {
        let mut app = App::headless();
        app.settings.shortcuts = vec![("menu.file.export".into(), "Ctrl+Shift+X".into())];
        app.settings.ui_size = 1.5;
        app.settings.recent_files = vec!["/kept.tdraw".into()];
        app.show_status_bar = false;
        app.show_page_border = false;
        app.set_workspace(Workspace::Lite);
        app.toolbox_last[0] =
            crate::tools::GROUPS[0].tools[crate::tools::GROUPS[0].tools.len() - 1];
        app.reset_settings();
        assert!(app.settings.shortcuts.is_empty());
        assert_eq!(app.settings.ui_size, 0.0);
        assert_eq!(
            app.settings.recent_files,
            vec![PathBuf::from("/kept.tdraw")]
        );
        assert_eq!(app.workspace, Workspace::Default);
        assert!(app.show_status_bar && app.show_page_border && app.show_dockers);
        assert_eq!(app.toolbox_last[0], crate::tools::GROUPS[0].tools[0]);
    }

    /// #6237: Ctrl+G on objects picked inside a group groups them there,
    /// the new group selected, and one undo takes it back.
    #[test]
    fn grouping_objects_inside_a_group_selects_the_new_group() {
        let mut app = App::headless();
        let ids: Vec<ShapeId> = (0..5)
            .map(|k| {
                let x = k as f64 * 20.0;
                rect_shape(&mut app, Rect::new(x, 0.0, x + 10.0, 10.0), true)
            })
            .collect();
        app.selection = ids.clone();
        app.group_selection();
        let outer = app.selection[0];
        app.selection = vec![ids[1], ids[2], ids[3]];
        app.group_selection();
        let [inner] = app.selection.as_slice() else {
            panic!("one group selected: {:?}", app.selection);
        };
        assert_eq!(app.doc().ancestors(*inner), vec![outer]);
        let ShapeKind::Group { children } = &app.doc().find_shape(*inner).unwrap().kind else {
            panic!("a group");
        };
        assert_eq!(children.len(), 3);
        app.undo();
        let ShapeKind::Group { children } = &app.doc().find_shape(outer).unwrap().kind else {
            panic!("the outer group");
        };
        assert_eq!(children.len(), 5);
    }

    fn rect_shape(app: &mut App, r: Rect, filled: bool) -> ShapeId {
        let id = app
            .new_shape(ShapeKind::Rect {
                rect: r,
                radius: 0.0,
                corners: None,
            })
            .expect("a layer");
        app.run(Command::SetFill {
            shapes: vec![id],
            fill: if filled {
                Fill::Solid(Color::BLACK)
            } else {
                Fill::None
            },
        });
        id
    }

    #[test]
    fn clip_frame_content_outside_the_frame_is_centred_in_one_step() {
        let mut app = App::headless();
        let frame = rect_shape(&mut app, Rect::new(0.0, 0.0, 100.0, 100.0), true);
        let far = rect_shape(&mut app, Rect::new(200.0, 200.0, 220.0, 220.0), true);
        let depth = app.engine.history_labels().0.len();
        app.place_inside(vec![far], frame);
        assert_eq!(app.engine.history_labels().0.len(), depth + 1);
        let ShapeKind::ClipFrame { contents, .. } = &app.doc().find_shape(frame).unwrap().kind
        else {
            panic!("not a ClipFrame");
        };
        let c = contents[0].bounds().center();
        assert!((c.x - 50.0).abs() < 1e-9 && (c.y - 50.0).abs() < 1e-9);
        // Content overlapping the frame stays where it is by default.
        let mut app = App::headless();
        let frame = rect_shape(&mut app, Rect::new(0.0, 0.0, 100.0, 100.0), true);
        let near = rect_shape(&mut app, Rect::new(90.0, 90.0, 120.0, 120.0), true);
        app.place_inside(vec![near], frame);
        let ShapeKind::ClipFrame { contents, .. } = &app.doc().find_shape(frame).unwrap().kind
        else {
            panic!("not a ClipFrame");
        };
        assert!((contents[0].bounds().x0 - 90.0).abs() < 1e-9);
    }

    #[test]
    fn unfilled_objects_hit_only_near_the_outline_unless_treated_as_filled() {
        let mut app = App::headless();
        app.view.zoom = 1.0;
        let id = rect_shape(&mut app, Rect::new(10.0, 10.0, 60.0, 60.0), false);
        let inside = Point::new(35.0, 35.0);
        // Treated as filled (on by default): a click inside takes it.
        assert!(crate::settings::Settings::default().treat_all_filled);
        assert_eq!(app.hit_test(inside), Some(id));
        app.settings.treat_all_filled = false;
        assert_eq!(app.hit_test(inside), None);
        assert_eq!(app.hit_test(Point::new(10.5, 35.0)), Some(id));
        app.settings.treat_all_filled = true;
        assert_eq!(app.hit_test(inside), Some(id));
    }

    /// The property bar's Pie started from 90 to 90 degrees, a whole turn:
    /// every new ellipse came out with a line from its centre to the top,
    /// and the setting was saved. Saved so, it is read back as a plain
    /// ellipse; a real pie is kept; Pie now starts from 0 to 270 degrees.
    #[test]
    fn a_whole_turn_pie_saved_by_the_old_bar_draws_an_ellipse() {
        let mut app = App::headless();
        let old = tracedraw_core::EllipseArc {
            start_deg: 90.0,
            end_deg: 90.0,
            pie: true,
            inner: 0.0,
        };
        app.ellipse_arc = Some(old);
        let prefs = app.tool_prefs();
        let mut back = App::headless();
        back.apply_tool_prefs(&prefs);
        assert_eq!(back.ellipse_arc, None);
        for whole in [(0.0, 360.0), (-90.0, 270.0), (45.0, 405.0)] {
            assert!(is_whole_turn(&tracedraw_core::EllipseArc {
                start_deg: whole.0,
                end_deg: whole.1,
                pie: false,
                inner: 0.0,
            }));
        }
        app.ellipse_arc = Some(DEFAULT_ELLIPSE_ARC);
        let prefs = app.tool_prefs();
        back.apply_tool_prefs(&prefs);
        assert_eq!(back.ellipse_arc, Some(DEFAULT_ELLIPSE_ARC));
        let sweep = (DEFAULT_ELLIPSE_ARC.end_deg - DEFAULT_ELLIPSE_ARC.start_deg).rem_euclid(360.0);
        assert!(sweep > 1.0 && sweep < 359.0, "a pie that shows as one");
    }

    #[test]
    fn filled_ellipses_are_hit_inside_their_curve_not_their_box() {
        let mut app = App::headless();
        app.view.zoom = 1.0;
        let id = app
            .new_shape(ShapeKind::Ellipse {
                rect: Rect::new(0.0, 0.0, 100.0, 100.0),
                arc: None,
            })
            .expect("a layer");
        app.run(Command::SetFill {
            shapes: vec![id],
            fill: Fill::Solid(Color::BLACK),
        });
        assert_eq!(app.hit_test(Point::new(50.0, 50.0)), Some(id));
        // The box corner is outside the circle.
        assert_eq!(app.hit_test(Point::new(3.0, 3.0)), None);
    }

    /// #4755: a copy pasted on a larger page keeps its place from the
    /// page's centre, not from the corner.
    #[test]
    fn paste_on_a_larger_page_keeps_the_place_from_the_centre() {
        let mut app = App::headless();
        let small = app.page_size();
        let c = app.page_rect().center();
        let id = rect_shape(&mut app, Rect::new(c.x - 5.0, c.y - 5.0, c.x + 5.0, c.y + 5.0), true);
        app.select(vec![id]);
        app.copy();
        app.add_page();
        let page = app.page;
        app.resize_pages_about_centre(&[page], Size::new(small.width * 2.0, small.height * 2.0), "Page Size");
        app.paste();
        let pasted = app.selection[0];
        let b = app.doc().shape_on_page(pasted).expect("pasted").bounds();
        let centre = app.page_rect().center();
        assert!((b.center() - centre).hypot() < 1e-6, "{:?} vs {centre:?}", b.center());
    }

    #[test]
    fn undo_levels_limit_the_history() {
        let mut app = App::headless();
        app.settings.undo_levels = 2;
        app.apply_runtime_settings();
        for i in 0..5 {
            rect_shape(&mut app, Rect::new(0.0, 0.0, 10.0 + i as f64, 10.0), true);
        }
        assert_eq!(app.engine.history_labels().0.len(), 2);
    }

    #[test]
    fn clip_frames_turn_into_opacity_masks_and_back() {
        let mut app = App::headless();
        let frame = Shape::new(
            ShapeId(0),
            ShapeKind::Rect {
                rect: Rect::new(0.0, 0.0, 10.0, 10.0),
                radius: 0.0,
                corners: None,
            },
        );
        let clip = app
            .new_shape(ShapeKind::ClipFrame {
                frame: Box::new(frame),
                contents: Vec::new(),
            })
            .expect("clip");
        app.select(vec![clip]);
        app.set_opacity_masks(true, false);
        let mask = |app: &App| app.doc().find_shape(clip).and_then(|s| s.opacity_mask);
        assert_eq!(
            mask(&app),
            Some(tracedraw_core::document::OpacityMask { invert: false })
        );
        app.set_opacity_masks(true, true);
        assert_eq!(
            mask(&app),
            Some(tracedraw_core::document::OpacityMask { invert: true })
        );
        app.set_opacity_masks(false, false);
        assert_eq!(mask(&app), None);
        app.undo();
        assert!(mask(&app).is_some_and(|m| m.invert));
    }

    #[test]
    fn groups_take_a_look_in_one_step_each() {
        let mut app = App::headless();
        let r = Shape::new(
            ShapeId(0),
            ShapeKind::Rect {
                rect: Rect::new(0.0, 0.0, 10.0, 10.0),
                radius: 0.0,
                corners: None,
            },
        );
        let g = app
            .new_shape(ShapeKind::Group { children: vec![r] })
            .expect("group");
        app.select(vec![g]);
        let look = |app: &App| app.doc().find_shape(g).and_then(|s| s.group_look);
        app.set_group_looks(Some(true), None);
        assert!(look(&app).is_some_and(|l| l.as_one && !l.knockout));
        app.set_group_looks(None, Some(true));
        assert!(look(&app).is_some_and(|l| l.as_one && l.knockout));
        app.set_group_looks(Some(false), Some(false));
        assert_eq!(look(&app), None);
        app.undo();
        assert!(look(&app).is_some_and(|l| l.knockout));
    }

    /// The files left in an auto-backup folder.
    fn files_in(dir: &std::path::Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .map(|d| {
                d.flatten()
                    .map(|e| e.file_name().to_string_lossy().to_string())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    /// The program quit without asking about an unsaved drawing (the
    /// menu's Quit on macOS reaches `on_exit` straight away): the drawing
    /// is backed up then and kept, and the very next start offers it,
    /// without waiting for the marker to grow old (#1395).
    #[test]
    fn a_program_quit_without_asking_keeps_its_unsaved_drawings_for_the_next_start() {
        let dir =
            std::env::temp_dir().join(format!("tracedraw-leave-{}", crate::recovery::new_id()));
        let _ = std::fs::remove_dir_all(&dir);
        let start = crate::recovery::now_secs();
        let mut first = App::headless();
        first.settings.backup.auto_dir = Some(dir.clone());
        first.session_tick(start);
        rect_shape(&mut first, Rect::new(0.0, 0.0, 10.0, 10.0), true);
        // No auto-backup was due yet.
        first.leave_session();
        assert!(first.session.is_none());
        assert_eq!(files_in(&dir).len(), 2, "{:?}", files_in(&dir));
        let mut next = App::headless();
        next.settings.backup.auto_dir = Some(dir.clone());
        next.session_tick(start + 5);
        let crate::ui::dialogs::Dialog::Recover(found) = next.dialog.clone() else {
            panic!("{:?}", next.dialog);
        };
        next.dialog = crate::ui::dialogs::Dialog::None;
        next.recover(&found);
        let shapes: usize = next.doc().pages[0]
            .layers
            .iter()
            .map(|l| l.shapes.len())
            .sum();
        assert_eq!(shapes, 1);
        next.end_session();
        assert!(files_in(&dir).is_empty(), "{:?}", files_in(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A dialog open at the start (the browser version's first notes, a
    /// tip) does not drop the offer: it waits until that dialog closes
    /// (#1395).
    #[test]
    fn the_recovery_offer_waits_for_a_dialog_open_at_the_start() {
        let dir =
            std::env::temp_dir().join(format!("tracedraw-wait-{}", crate::recovery::new_id()));
        let _ = std::fs::remove_dir_all(&dir);
        let start = crate::recovery::now_secs();
        let mut first = App::headless();
        first.settings.backup.auto_dir = Some(dir.clone());
        first.session_tick(start);
        rect_shape(&mut first, Rect::new(0.0, 0.0, 10.0, 10.0), true);
        first.leave_session();
        let mut next = App::headless();
        next.settings.backup.auto_dir = Some(dir.clone());
        next.dialog = crate::ui::dialogs::Dialog::Options;
        next.session_tick(start + 5);
        assert!(matches!(next.dialog, crate::ui::dialogs::Dialog::Options));
        next.session_tick(start + 6);
        assert!(matches!(next.dialog, crate::ui::dialogs::Dialog::Options));
        next.dialog = crate::ui::dialogs::Dialog::None;
        next.session_tick(start + 7);
        let crate::ui::dialogs::Dialog::Recover(found) = next.dialog.clone() else {
            panic!("{:?}", next.dialog);
        };
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].backups.len(), 1);
        next.dialog = crate::ui::dialogs::Dialog::None;
        next.end_session();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Closing with every drawing saved (or answered "No") is a clean
    /// exit: nothing is left to offer.
    #[test]
    fn a_clean_exit_leaves_no_backup_behind() {
        let dir =
            std::env::temp_dir().join(format!("tracedraw-clean-{}", crate::recovery::new_id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut app = App::headless();
        app.settings.backup.auto_dir = Some(dir.clone());
        app.session_tick(crate::recovery::now_secs());
        rect_shape(&mut app, Rect::new(0.0, 0.0, 10.0, 10.0), true);
        assert!(app.backup_now());
        app.engine.mark_saved();
        assert!(!app.has_unsaved());
        app.leave_session();
        assert!(files_in(&dir).is_empty(), "{:?}", files_in(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Backing up at once (a browser page hidden, the Android app sent to
    /// the background) writes a drawing only when it changed since its
    /// last backup, and deletes the backup of a drawing saved since.
    #[test]
    fn backing_up_at_once_writes_changed_drawings_and_drops_saved_ones() {
        let dir = std::env::temp_dir().join(format!("tracedraw-now-{}", crate::recovery::new_id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut app = App::headless();
        app.settings.backup.auto_dir = Some(dir.clone());
        // Nothing before the session has its marker.
        assert!(!app.backup_now());
        app.session_tick(crate::recovery::now_secs());
        assert!(!app.backup_now(), "nothing unsaved");
        rect_shape(&mut app, Rect::new(0.0, 0.0, 10.0, 10.0), true);
        assert!(app.backup_now());
        assert!(!app.backup_now(), "unchanged since");
        let backup = dir.join(&app.session.as_ref().expect("session").backups()[0]);
        assert!(backup.is_file());
        rect_shape(&mut app, Rect::new(0.0, 0.0, 20.0, 10.0), true);
        assert!(app.backup_now());
        app.engine.mark_saved();
        assert!(!app.backup_now());
        assert!(!backup.exists());
        assert!(app.session.as_ref().expect("session").backups().is_empty());
        app.end_session();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two TraceDraws running at once with one auto-backup folder keep
    /// their own backups: each one's first new drawing is Untitled-1, and
    /// both backed it up as `AutoBackup_of_Untitled-1.tdraw`, so the
    /// second overwrote the first's and the first, closing cleanly,
    /// deleted the backup the second counted on.
    #[test]
    fn two_programs_at_once_keep_their_own_backups() {
        let dir = std::env::temp_dir().join(format!("tracedraw-two-{}", crate::recovery::new_id()));
        let _ = std::fs::remove_dir_all(&dir);
        let now = crate::recovery::now_secs();
        let start = |dir: &std::path::Path| {
            let mut app = App::headless();
            app.settings.backup.auto_dir = Some(dir.to_path_buf());
            app.session_tick(now);
            app
        };
        let mut a = start(&dir);
        let mut b = start(&dir);
        assert_eq!(a.drawing_title(a.active_doc), b.drawing_title(b.active_doc));
        rect_shape(&mut a, Rect::new(0.0, 0.0, 10.0, 10.0), true);
        rect_shape(&mut b, Rect::new(0.0, 0.0, 20.0, 10.0), true);
        rect_shape(&mut b, Rect::new(0.0, 0.0, 30.0, 10.0), true);
        assert!(a.backup_now() && b.backup_now());
        // The first closes cleanly; the second then ends without closing.
        a.end_session();
        let found = crate::recovery::find(&dir, now + crate::recovery::STALE_SECS + 10, None);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].backups.len(), 1, "the second's backup is there");
        let mut next = start(&dir);
        next.recover(&found);
        assert_eq!(
            next.doc().pages[0].layers[0].shapes.len(),
            2,
            "the second's drawing"
        );
        // Nothing is left behind, not even the sessions' folders.
        drop(b);
        next.end_session();
        assert!(files_in(&dir).is_empty(), "{:?}", files_in(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two open drawings of the same name get an auto-backup each: they
    /// shared one, so only the drawing backed up last came back.
    #[test]
    fn two_drawings_of_one_name_get_a_backup_each() {
        let dir =
            std::env::temp_dir().join(format!("tracedraw-same-{}", crate::recovery::new_id()));
        let _ = std::fs::remove_dir_all(&dir);
        let now = crate::recovery::now_secs();
        let mut app = App::headless();
        app.settings.backup.auto_dir = Some(dir.clone());
        app.session_tick(now);
        for (folder, w) in [("one", 10.0), ("two", 20.0)] {
            let file = std::path::PathBuf::from(format!("/nowhere/{folder}/logo.tdraw"));
            app.open_document(tracedraw_core::Document::default(), Some(file));
            rect_shape(&mut app, Rect::new(0.0, 0.0, w, 10.0), true);
        }
        assert!(app.backup_now());
        let mut names: Vec<String> = app
            .session
            .as_ref()
            .expect("session")
            .backups()
            .iter()
            .map(|b| b.rsplit('/').next().unwrap_or(b).to_string())
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec!["AutoBackup_of_logo (2).tdraw", "AutoBackup_of_logo.tdraw"]
        );
        app.leave_session();
        let found = crate::recovery::find(&dir, now + 1, None);
        assert_eq!(found.iter().map(|f| f.backups.len()).sum::<usize>(), 2);
        let mut next = App::headless();
        next.settings.backup.auto_dir = Some(dir.clone());
        next.recover(&found);
        let mut widths: Vec<f64> = next
            .docs
            .iter()
            .enumerate()
            .filter_map(|(i, _)| next.tab_engine(i))
            .filter_map(|e| {
                e.document().pages[0].layers[0]
                    .shapes
                    .first()
                    .map(|s| s.page_path())
            })
            .map(|p| tracedraw_core::geometry::Shape::bounding_box(&p).width())
            .collect();
        widths.sort_by(f64::total_cmp);
        assert_eq!(widths, vec![10.0, 20.0], "both drawings came back");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn drawings_a_session_left_without_closing_are_recovered() {
        let dir =
            std::env::temp_dir().join(format!("tracedraw-recover-{}", crate::recovery::new_id()));
        let _ = std::fs::remove_dir_all(&dir);
        let start = crate::recovery::now_secs();
        // The first session backs a drawing up and then is gone.
        let mut first = App::headless();
        first.settings.backup.auto_dir = Some(dir.clone());
        first.settings.backup.minutes = 1;
        first.session_tick(start);
        let t0 = web_time::Instant::now();
        assert!(!first.auto_backup_tick(t0));
        rect_shape(&mut first, Rect::new(0.0, 0.0, 10.0, 10.0), true);
        // Written on a thread of its own: not saved on the frame it starts.
        assert!(!first.auto_backup_tick(t0 + std::time::Duration::from_secs(61)));
        assert!(first.finish_auto_backup(true));
        // A second session while the first still checks in: nothing.
        let mut second = App::headless();
        second.settings.backup.auto_dir = Some(dir.clone());
        second.session_tick(start + 10);
        assert!(matches!(second.dialog, crate::ui::dialogs::Dialog::None));
        // Long after the first stopped: its drawing is offered.
        let mut third = App::headless();
        third.settings.backup.auto_dir = Some(dir.clone());
        let later = crate::recovery::now_secs() + crate::recovery::STALE_SECS + 10;
        third.session_tick(later);
        let crate::ui::dialogs::Dialog::Recover(found) = third.dialog.clone() else {
            panic!("{:?}", third.dialog);
        };
        assert_eq!(found.iter().map(|f| f.backups.len()).sum::<usize>(), 1);
        third.dialog = crate::ui::dialogs::Dialog::None;
        third.recover(&found);
        assert!(third.engine.is_dirty());
        assert!(third.file.is_none());
        assert!(!third.doc().title.is_empty());
        let shapes: usize = third.doc().pages[0]
            .layers
            .iter()
            .map(|l| l.shapes.len())
            .sum();
        assert_eq!(shapes, 1);
        assert!(!found[0].backups[0].exists());
        assert!(!found[0].marker.exists());
        // A clean exit leaves nothing behind.
        third.end_session();
        second.end_session();
        let left: Vec<_> = std::fs::read_dir(&dir)
            .map(|d| d.flatten().collect())
            .unwrap_or_default();
        assert!(left.is_empty(), "{left:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// To Front of Page on an object of a master layer brings that layer
    /// in front of the page's own objects, one undo step; To Back of Page
    /// sends it behind again (#1132).
    #[test]
    fn to_front_of_page_brings_a_master_object_over_the_page() {
        let mut app = App::headless();
        let page_obj = rect_shape(&mut app, Rect::new(0.0, 0.0, 100.0, 100.0), true);
        app.run(Command::AddMasterLayer {
            name: "Master Layer 1".into(),
            scope: tracedraw_core::MasterScope::All,
        });
        let master = app.doc().master[0].id;
        app.picked_layer = Some(master);
        let master_obj = rect_shape(&mut app, Rect::new(20.0, 20.0, 60.0, 60.0), true);
        assert_eq!(app.doc().locate(master_obj).map(|l| l.0).ok(), Some(master));
        let top = |app: &App| {
            app.doc()
                .layers_for_page(app.page)
                .unwrap()
                .last()
                .and_then(|l| l.shapes.last())
                .map(|s| s.id)
        };
        assert_eq!(top(&app), Some(page_obj), "behind the page at first");
        app.select(vec![master_obj]);
        app.order_page(true);
        assert!(app.doc().master[0].in_front);
        assert_eq!(top(&app), Some(master_obj));
        let _ = app.undo();
        assert!(!app.doc().master[0].in_front, "one undo step");
        app.order_page(true);
        app.order_page(false);
        assert!(!app.doc().master[0].in_front);
        assert_eq!(top(&app), Some(page_obj));
        // Objects of the page's own layers leave the master layers alone.
        app.order_page(true);
        app.select(vec![page_obj]);
        app.order_page(false);
        assert!(app.doc().master[0].in_front);
    }

    #[test]
    fn guidelines_come_back_after_saving_and_reopening() {
        use tracedraw_core::document::{Guide, GuideLine};
        let dir = std::env::temp_dir().join(format!("tracedraw-guides-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut app = App::headless();
        app.add_guide(Guide::from(GuideLine::Horizontal { y: 40.0 }));
        app.add_guide(Guide::from(GuideLine::Vertical { x: 25.0 }));
        let path = dir.join("guides.tdraw");
        app.save_to(path.clone());
        let mut back = App::headless();
        back.open_path(path);
        let lines: Vec<GuideLine> = back.page_guides().iter().map(|g| g.line).collect();
        assert_eq!(
            lines,
            [
                GuideLine::Horizontal { y: 40.0 },
                GuideLine::Vertical { x: 25.0 }
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Guidelines saved to `.cdr` come back (#1161): those of every page
    /// from the master page's guides layer (as the drawing's master
    /// guidelines, #1928), the others from their page.
    #[test]
    fn guidelines_come_back_from_cdr_files() {
        use tracedraw_core::document::{Guide, GuideLine};
        let dir = std::env::temp_dir().join(format!("tracedraw-cdr-guides-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut app = App::headless();
        app.add_guide(Guide::from(GuideLine::Horizontal { y: 40.0 }));
        app.add_guide(Guide::from(GuideLine::Vertical { x: 25.0 }));
        let path = dir.join("guides.cdr");
        app.save_to(path.clone());
        assert!(path.is_file(), "{}", app.status);
        let mut back = App::headless();
        back.open_path(path);
        // Those every page has come back as the master page's (#1928):
        // the page shows them.
        let lines: Vec<GuideLine> = back
            .doc()
            .guides_on_page(back.page)
            .unwrap_or_default()
            .iter()
            .map(|g| g.line)
            .collect();
        // The file keeps positions in its own units: within a micrometre.
        assert!(
            matches!(
                lines.as_slice(),
                [GuideLine::Horizontal { y }, GuideLine::Vertical { x }]
                    if (y - 40.0).abs() < 1e-3 && (x - 25.0).abs() < 1e-3
            ),
            "{lines:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Auto-backups keep the drawing's name in its own script, vowel
    /// marks and accents included, and a recovered drawing shows it.
    #[test]
    fn auto_backups_keep_names_in_every_script() {
        let mut app = App::headless();
        for (file, backup) in [
            ("שָׁלוֹם.tdraw", "AutoBackup_of_שָׁלוֹם.tdraw"),
            ("cafe\u{301}.tdraw", "AutoBackup_of_cafe\u{301}.tdraw"),
            ("文件 1.cdr", "AutoBackup_of_文件 1.tdraw"),
            ("\u{200F}שלום: א?.tdraw", "AutoBackup_of_שלום_ א_.tdraw"),
        ] {
            app.file = Some(std::path::PathBuf::from("/x").join(file));
            assert_eq!(app.backup_name(None), backup);
        }
        let dir =
            std::env::temp_dir().join(format!("tracedraw-backup-names-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("AutoBackup_of_שָׁלוֹם.tdraw");
        std::fs::write(&path, App::headless().doc().to_json().unwrap()).unwrap();
        let mut back = App::headless();
        back.recover(&[crate::recovery::Found {
            marker: dir.join("marker"),
            backups: vec![path],
        }]);
        assert_eq!(back.doc().title, "שָׁלוֹם");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saving_over_a_file_keeps_a_backup_and_auto_backup_saves_dirty_drawings() {
        let dir = std::env::temp_dir().join(format!("tracedraw-backup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut app = App::headless();
        let path = dir.join("art.tdraw");
        app.save_to(path.clone());
        assert!(path.is_file());
        assert!(
            !dir.join("backup_of_art.tdraw").exists(),
            "nothing to back up yet"
        );
        rect_shape(&mut app, Rect::new(0.0, 0.0, 10.0, 10.0), true);
        app.save_to(path.clone());
        assert!(dir.join("backup_of_art.tdraw").is_file());
        // Auto-backup: due after the interval, only for unsaved changes.
        app.settings.backup.auto_dir = Some(dir.join("auto"));
        app.settings.backup.minutes = 1;
        let t0 = web_time::Instant::now();
        assert!(!app.auto_backup_tick(t0));
        rect_shape(&mut app, Rect::new(0.0, 0.0, 20.0, 10.0), true);
        assert!(!app.auto_backup_tick(t0 + std::time::Duration::from_secs(30)));
        let due = t0 + std::time::Duration::from_secs(61);
        assert!(!app.auto_backup_tick(due));
        // A later frame reports it once the thread has written it.
        let waited = web_time::Instant::now();
        while !app.auto_backup_tick(due) {
            assert!(
                waited.elapsed().as_secs() < 60,
                "auto-backup never finished"
            );
            std::thread::yield_now();
        }
        let saved: Vec<_> = std::fs::read_dir(dir.join("auto"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(saved, ["AutoBackup_of_art.tdraw"], "no .part left");
        let back = std::fs::read(dir.join("auto").join(&saved[0])).unwrap();
        assert!(tracedraw_core::Document::from_tdraw_bytes(&back).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A PDF named `.eps` (or `.ps`) was turned down by the PostScript
    /// reader and, dropped on a drawing, did not come in (#4668): it is
    /// read as the PDF it is. A real EPS, plain or with a binary header,
    /// stays EPS.
    #[test]
    fn a_pdf_named_eps_is_read_as_pdf() {
        let dir = std::env::temp_dir().join(format!("tracedraw-eps-pdf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pdf = dir.join("template.EPS");
        std::fs::write(&pdf, b"%PDF-1.6\n%\xe2\xe3\xcf\xd3\n").unwrap();
        assert_eq!(App::file_kind(&pdf), "pdf");
        let ps = dir.join("print.ps");
        std::fs::write(&ps, b"\x00\x00%PDF-1.4\n").unwrap();
        assert_eq!(App::file_kind(&ps), "pdf");
        let eps = dir.join("logo.eps");
        std::fs::write(&eps, b"%!PS-Adobe-3.0 EPSF-3.0\n%%Title: (%PDF-1.4)\n").unwrap();
        assert_eq!(App::file_kind(&eps), "eps");
        let dos = dir.join("dos.eps");
        std::fs::write(&dos, [0xc5, 0xd0, 0xd3, 0xc6, 30, 0, 0, 0]).unwrap();
        assert_eq!(App::file_kind(&dos), "eps");
        assert_eq!(App::file_kind(&dir.join("missing.eps")), "eps");
        assert_eq!(crate::files::head(&eps, 4), b"%!PS");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn postscript_ai_files_open_as_eps() {
        let dir = std::env::temp_dir().join(format!("tracedraw-ai-kind-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let old = dir.join("old.ai");
        std::fs::write(
            &old,
            b"%!PS-Adobe-3.0 EPSF-3.0\n%%BoundingBox: 0 0 100 100\nnewpath 10 10 moveto 90 10 lineto 90 90 lineto closepath fill\n%%EOF\n",
        )
        .unwrap();
        let new = dir.join("new.ai");
        std::fs::write(&new, b"%PDF-1.5\n").unwrap();
        assert_eq!(App::file_kind(&old), "eps");
        assert_eq!(App::file_kind(&new), "ai");
        assert_eq!(App::file_kind(&dir.join("missing.AI")), "ai");
        assert_eq!(App::file_kind(&dir.join("x.PDF")), "pdf");
        // The old file opens through the PostScript interpreter.
        let mut app = App::headless();
        app.open_path(old);
        let n: usize = app.doc().pages[0]
            .layers
            .iter()
            .map(|l| l.shapes.len())
            .sum();
        assert!(n >= 1, "{}", app.status);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn print_files_open_with_every_page() {
        let dir = std::env::temp_dir().join(format!("tracedraw-prn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Two pages written by the exporter, behind a printer job header.
        let mut app = App::headless();
        rect_shape(&mut app, Rect::new(10.0, 10.0, 50.0, 50.0), true);
        app.add_page();
        rect_shape(&mut app, Rect::new(20.0, 20.0, 40.0, 40.0), true);
        let mut prn =
            b"\x1b%-12345X@PJL JOB NAME=\"art\"\n@PJL ENTER LANGUAGE=POSTSCRIPT\n".to_vec();
        prn.extend_from_slice(tracedraw_io::eps::document_to_ps(app.doc()).as_bytes());
        let path = dir.join("art.prn");
        std::fs::write(&path, prn).unwrap();
        let mut back = App::headless();
        back.open_path(path);
        assert_eq!(back.doc().pages.len(), 2, "{}", back.status);
        for p in &back.doc().pages {
            let n: usize = p.layers.iter().map(|l| l.shapes.len()).sum();
            assert!(n >= 1, "{:?}", p.name);
        }
        // Not saved over: a print file is not a drawing.
        assert!(back.file.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saving_an_incomplete_cdr_over_its_source_requires_confirmation() {
        let dir = std::env::temp_dir().join(format!("td-cdr-source-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("source.cdr");
        let original = b"original drawing";
        std::fs::write(&path, original).unwrap();
        let mut app = App::headless();
        let doc = app.doc().clone();
        let report = tracedraw_cdr::ParseReport {
            version: Some(tracedraw_cdr::Version(27)),
            bitmap_scale: Some(0.5),
            ..Default::default()
        };
        app.opened_read = Some((
            path.clone(),
            Ok(crate::opening::OpenedFile::Cdr(doc, Box::new(report))),
        ));
        app.open_path_with_password(path.clone(), "");
        app.save_to(path.clone());
        assert!(
            matches!(&app.dialog, crate::ui::dialogs::Dialog::ConfirmCdrOverwrite { path: target } if target == &path)
        );
        assert_eq!(std::fs::read(&path).unwrap(), original);
        let copy = dir.join("copy.cdr");
        app.save_to(copy.clone());
        assert!(copy.exists());
        assert_eq!(std::fs::read(&path).unwrap(), original);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_refused_cdr_from_welcome_shows_the_reason_and_keeps_the_drawing() {
        let mut app = App::headless();
        app.show_welcome = true;
        let path = std::path::PathBuf::from("large.cdr");
        let reason = crate::opening::cdr_error_message(&tracedraw_cdr::Error::NeedsMemory {
            need: 7_000_000_000,
            free: 5_000_000_000,
        });
        let pages = app.doc().pages.len();
        app.opened_read = Some((path.clone(), Err(reason.clone())));
        app.open_path(path);
        assert!(matches!(&app.dialog, crate::ui::dialogs::Dialog::OpenDrawingError(text)
            if text.contains("large.cdr") && text.contains(&reason)));
        assert_eq!(app.doc().pages.len(), pages);
        assert!(app.settings.recent_files.iter().all(|p| !p.ends_with("large.cdr")));
    }

    #[test]
    fn a_large_cdr_read_off_the_interface_thread_opens_once() {
        // A large `.cdr` read on a worker came back to be opened; its
        // notice then dropped the reading, so the file was read again,
        // the two windows taking turns for ever (#4525).
        let dir = std::env::temp_dir().join(format!("tracedraw-4525-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("ok1.cdr");
        let f = std::fs::File::create(&path).expect("file");
        f.set_len(crate::opening::BACKGROUND_FROM + 1).expect("size");
        drop(f);
        let mut app = App::headless();
        app.save_on_worker = true;
        app.opened_read = Some((path.clone(), Err("unreadable".into())));
        app.open_path_with_password(path.clone(), "");
        assert!(app.open_notice.is_none(), "read again after its notice");
        assert!(app.opening.is_none());
        // Not read yet: the notice shows first, as before.
        app.open_path_with_password(path.clone(), "");
        assert!(app.open_notice.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_browser_notice_shows_at_every_visit() {
        let mut app = App::headless();
        app.show_web_notice();
        assert!(matches!(app.dialog, crate::ui::dialogs::Dialog::WebNotice));
        app.dialog = crate::ui::dialogs::Dialog::None;
        let mut next = App::headless();
        next.show_web_notice();
        assert!(matches!(next.dialog, crate::ui::dialogs::Dialog::WebNotice));
    }

    /// #1417: the browser notice no longer says that only the bundled
    /// fonts are there: other fonts are fetched when text needs them and
    /// fonts added in Font Manager are kept (#1400).
    #[test]
    fn the_browser_notice_tells_what_fonts_there_are() {
        let text = crate::i18n::tr("web.notice_text");
        assert!(!text.contains("only the bundled"), "{text}");
        assert!(text.contains("Font Manager"), "{text}");
        assert!(text.contains("downloaded the first time"), "{text}");
    }

    /// Save As .cdr with Embed fonts, opened on a machine without the
    /// fonts (#1009): every font file that draws the text goes into the
    /// file, also for text whose face is not one of exactly that name,
    /// weight and slant (a family named with its weight, bold italic and
    /// italic in a family with only regular and bold, a variable font at
    /// 700), each file once, and
    /// the file opened elsewhere draws its text with those fonts and lists
    /// them as the drawing's own.
    #[test]
    fn embedded_cdr_fonts_serve_the_text_where_they_are_not_installed() {
        const REGULAR: &[u8] = include_bytes!("../assets/fonts/Selawik-Regular.ttf");
        const BOLD: &[u8] = include_bytes!("../assets/fonts/Selawik-Bold.ttf");
        const VARIABLE: &[u8] = include_bytes!("../../../crates/text/testdata/Quicksand-VF.ttf");
        let here = tracedraw_text::FontSystem::empty();
        here.add_fonts(vec![REGULAR.to_vec(), BOLD.to_vec(), VARIABLE.to_vec()]);
        let mut doc = tracedraw_core::Document::default();
        let runs = [
            ("Selawik SemiBold", false, false),
            ("Selawik", true, true),
            ("Selawik", false, true),
            ("Quicksand", true, false),
        ];
        for (n, (family, bold, italic)) in runs.into_iter().enumerate() {
            let mut span = TextSpan::new("Hello", family, 24.0);
            span.bold = bold;
            span.italic = italic;
            doc.pages[0].layers[0]
                .shapes
                .push(tracedraw_core::Shape::new(
                    ShapeId(n as u64 + 1),
                    ShapeKind::Text {
                        spans: vec![span],
                        origin: Point::new(10.0, 20.0 + 30.0 * n as f64),
                        frame: None,
                        align: tracedraw_core::TextAlign::Left,
                        para: Default::default(),
                        on_path: None,
                    },
                ));
        }
        let faces = cdr_font_faces_from(&doc, &here);
        assert!(faces.iter().all(|f| f.data.is_some()), "{faces:?}");
        let previews = tracedraw_cdr::write::Previews {
            fonts: faces,
            embed_fonts: true,
            ..Default::default()
        };
        let bytes = tracedraw_cdr::write::document_to_cdr_version_with(
            &doc,
            tracedraw_cdr::write::NEWEST_VERSION,
            &previews,
        );
        let (back, report) = tracedraw_cdr::open_bytes(&bytes, "fonts").expect("opens");
        let mut carried: Vec<usize> = back.fonts.iter().map(|f| f.data.len()).collect();
        carried.sort_unstable();
        let mut want = vec![REGULAR.len(), BOLD.len(), VARIABLE.len()];
        want.sort_unstable();
        assert_eq!(carried, want, "{:?}", report.warnings);
        // Another machine, without these fonts.
        let there = tracedraw_text::FontSystem::empty();
        let added = there.add_document_fonts(&back.fonts);
        for family in ["Selawik", "Quicksand"] {
            assert!(added.iter().any(|f| f == family), "{added:?}");
            assert!(there.is_document_family(family), "{family}");
            assert!(there.family_info(family).is_some_and(|i| i.embedded));
        }
        let spans: Vec<TextSpan> = back
            .pages
            .iter()
            .flat_map(|p| &p.layers)
            .flat_map(|l| &l.shapes)
            .filter_map(|s| match &s.kind {
                ShapeKind::Text { spans, .. } => spans.first().cloned(),
                _ => None,
            })
            .collect();
        assert_eq!(spans.len(), 4);
        for span in &spans {
            // Drawn with the embedded file, not a stand-in.
            let file = there.face_file(&span.font_family, span.bold, span.italic);
            assert!(
                file.is_some_and(|d| back.fonts.iter().any(|f| f.data == d)),
                "{} bold {} italic {}",
                span.font_family,
                span.bold,
                span.italic
            );
            assert_eq!(
                there.substitute(&span.font_family),
                None,
                "{}",
                span.font_family
            );
        }
    }

    /// First start: no update check runs before the user answers; the
    /// question opens instead, and waits for another start-up dialog.
    #[test]
    fn no_update_check_before_the_first_start_question() {
        let mut app = App::headless();
        app.settings.update_check_asked = false;
        app.settings.check_updates = true;
        app.dialog = crate::ui::dialogs::Dialog::ConfirmClose;
        app.update_tick_desktop(10 * crate::updates::DAILY, None);
        assert!(matches!(
            app.dialog,
            crate::ui::dialogs::Dialog::ConfirmClose
        ));
        app.dialog = crate::ui::dialogs::Dialog::None;
        app.update_tick_desktop(10 * crate::updates::DAILY, None);
        assert!(matches!(
            app.dialog,
            crate::ui::dialogs::Dialog::UpdatePolicy
        ));
        assert_eq!(app.updates.get(), crate::updates::UpdateState::Idle);
        assert_eq!(app.settings.last_update_check, 0);
    }

    /// Never check: the daily check stays off and the question is not
    /// asked again; Always check turns it on.
    #[test]
    fn the_first_start_answer_sets_the_update_option() {
        let mut app = App::headless();
        app.set_update_policy(false);
        assert!(app.settings.update_check_asked);
        assert!(!app.settings.check_updates);
        app.update_tick_desktop(10 * crate::updates::DAILY, None);
        assert!(matches!(app.dialog, crate::ui::dialogs::Dialog::None));
        assert_eq!(app.updates.get(), crate::updates::UpdateState::Idle);
        app.set_update_policy(true);
        assert!(app.settings.check_updates);
    }

    /// What a check finds is remembered, so that every start asks again
    /// (and the update card shows) until it is installed or skipped; a
    /// check that finds this version the latest forgets it.
    #[test]
    fn a_found_update_is_remembered_until_it_is_gone() {
        use crate::updates::{Release, UpdateState};
        let mut app = App::headless();
        app.settings.update_check_asked = true;
        app.settings.check_updates = false;
        assert!(app.settings.pending_update.is_empty());
        *app.updates.state.lock().expect("lock") = UpdateState::Available(Release {
            version: "9.0.0".into(),
            page: String::new(),
            download: None,
            installer: None,
        });
        app.update_tick_desktop(10 * crate::updates::DAILY, None);
        assert_eq!(app.settings.pending_update, "9.0.0");
        *app.updates.state.lock().expect("lock") = UpdateState::Latest;
        app.update_tick_desktop(10 * crate::updates::DAILY, None);
        assert!(app.settings.pending_update.is_empty());
        // Older settings have none.
        let s: crate::settings::Settings = serde_json::from_str("{}").expect("defaults");
        assert!(s.pending_update.is_empty());
    }

    /// Settings saved by older versions have no answer yet, so the
    /// question is asked once after updating.
    #[test]
    fn older_settings_have_not_answered_the_update_question() {
        let s: crate::settings::Settings = serde_json::from_str("{}").expect("defaults");
        assert!(!s.update_check_asked);
        assert!(s.check_updates);
    }
}

#[cfg(test)]
mod closed_format_tests {
    use super::*;

    /// #2589: a native file of a closed format is not read as a drawing
    /// (it gave a reading error); opening or importing it says to export
    /// it as PDF or SVG, and nothing changes.
    #[test]
    fn closed_formats_say_how_to_bring_the_drawing_in() {
        let dir = std::env::temp_dir().join(format!("td-closed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["card.af", "logo.afdesign", "Photo.AFPHOTO"] {
            let path = dir.join(name);
            std::fs::write(&path, b"\x00\x01binary").unwrap();
            let mut app = App::headless();
            let tabs = app.docs.len();
            app.open_path(path.clone());
            assert_eq!(app.docs.len(), tabs);
            let want = crate::i18n::trf("status.closed_format", &[("name", name)]);
            assert_eq!(app.status, want);
            let count = |app: &App| -> usize {
                let pg = app.doc().page(app.page).unwrap();
                pg.layers.iter().map(|l| l.shapes.len()).sum()
            };
            let shapes = count(&app);
            app.import_path(&path);
            assert_eq!(app.status, want);
            assert_eq!(shapes, count(&app));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Whether a start of `version` follows an update from `last` (the
/// version of the start before): never on the first start of all.
pub(crate) fn whats_new_after(last: &str, version: &str) -> bool {
    !last.is_empty() && crate::updates::is_newer(version, last)
}

#[cfg(test)]
mod whats_new_tests {
    /// What's New opens on the first start of a newer version only: not
    /// on the very first start, nor again on the same version (#4325).
    #[test]
    fn whats_new_follows_an_update_only() {
        assert!(super::whats_new_after("0.52.0", "0.52.1"));
        assert!(!super::whats_new_after("0.52.1", "0.52.1"));
        assert!(!super::whats_new_after("", "0.52.1"));
        assert!(!super::whats_new_after("0.53.0", "0.52.1"));
    }
}

#[cfg(test)]
mod undo_selection_tests {
    use super::*;
    use tracedraw_core::geometry::{Rect, Vec2};

    fn rect(app: &mut App, x: f64) -> ShapeId {
        app.new_shape(ShapeKind::Rect {
            rect: Rect::new(x, 10.0, x + 20.0, 30.0),
            radius: 0.0,
            corners: None,
        })
        .expect("rectangle made")
    }

    /// #4658: Undo and Redo select the object the step changed, also when
    /// something else was selected meanwhile or nothing was; a deleted
    /// object brought back by Undo comes back selected. The option turns
    /// it off.
    #[test]
    fn undo_and_redo_select_what_the_step_changed() {
        let mut app = App::headless();
        app.settings.undo_selects_changed = true;
        let a = rect(&mut app, 10.0);
        let b = rect(&mut app, 60.0);
        app.select(vec![a]);
        app.nudge(Vec2::new(5.0, 0.0));
        app.select(vec![b]);
        app.undo();
        assert_eq!(app.selection, vec![a], "the moved object, not the one clicked");
        app.select(vec![]);
        app.redo();
        assert_eq!(app.selection, vec![a]);

        app.select(vec![b]);
        app.delete_selection();
        assert!(app.selection.is_empty());
        app.undo();
        assert_eq!(app.selection, vec![b], "the deleted object comes back selected");

        app.settings.undo_selects_changed = false;
        app.select(vec![]);
        app.undo();
        assert!(app.selection.is_empty(), "off: Undo leaves the selection alone");
    }
}

#[cfg(test)]
mod open_on_start_tests {
    use super::*;

    /// #5514: "Nothing" on start opens no drawing and no Welcome Screen;
    /// the other choices still open what they did.
    #[test]
    fn nothing_on_start_opens_nothing() {
        let mut app = App::headless();
        app.close_document();
        assert!(!app.has_document());
        app.settings.startup = crate::settings::Startup::Nothing;
        app.open_on_start();
        assert!(!app.has_document());
        assert!(!app.show_welcome);
        app.settings.startup = crate::settings::Startup::WelcomeScreen;
        app.open_on_start();
        assert!(app.show_welcome);
        app.show_welcome = false;
        app.settings.startup = crate::settings::Startup::NewDocument;
        app.open_on_start();
        assert!(app.has_document());
    }
}

#[cfg(test)]
mod watch_fonts_tests {
    use super::*;

    /// #5550: with the option on, the window getting the focus back reads
    /// the system's fonts again once (not while a reading runs, not with
    /// the option off, not every frame the window keeps the focus).
    #[test]
    fn focus_back_reads_the_fonts_again_with_the_option_on() {
        let mut app = App::headless();
        let _ = tracedraw_text::fonts();
        assert!(!app.watch_installed_fonts(false));
        assert!(!app.watch_installed_fonts(true), "the option is off at first");
        app.settings.watch_fonts = true;
        assert!(!app.watch_installed_fonts(true), "it kept the focus");
        assert!(!app.watch_installed_fonts(false));
        assert!(app.watch_installed_fonts(true), "the focus came back");
        assert!(app.fonts_focus.1);
        assert!(!app.watch_installed_fonts(false));
        assert!(!app.watch_installed_fonts(true), "a reading still runs");
        let start = std::time::Instant::now();
        while app.poll_font_installs() && start.elapsed().as_secs() < 120 {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(!app.fonts_focus.1, "the reading ended");
        assert!(!app.watch_installed_fonts(false));
        assert!(app.watch_installed_fonts(true));
    }
}
