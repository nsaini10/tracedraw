//! Pointer and keyboard handling on the canvas, per tool.

use crate::app::{App, CurveInProgress, Drag, Handle};

/// How near the drawing window's edge (interface points) a drag starts
/// scrolling the view (#2051).
pub const EDGE_SCROLL_BAND: f32 = 24.0;
/// The fastest the view scrolls during a drag, interface points a
/// second, with the pointer at the edge or past it.
pub const EDGE_SCROLL_SPEED: f32 = 900.0;

/// How far the view scrolls this frame (`dt` seconds) for a drag with the
/// pointer at `p` in the drawing window `rect`: toward each edge the
/// pointer is within [`EDGE_SCROLL_BAND`] of, faster the nearer, at most
/// [`EDGE_SCROLL_SPEED`]. Nothing in a window too small to have room for
/// the bands.
pub fn edge_scroll_step(rect: egui::Rect, p: egui::Pos2, dt: f32) -> egui::Vec2 {
    if !rect.is_positive()
        || rect.width() < 4.0 * EDGE_SCROLL_BAND
        || rect.height() < 4.0 * EDGE_SCROLL_BAND
    {
        return egui::Vec2::ZERO;
    }
    let axis = |lo: f32, hi: f32, v: f32| -> f32 {
        let toward_lo = ((lo + EDGE_SCROLL_BAND - v) / EDGE_SCROLL_BAND).clamp(0.0, 1.0);
        let toward_hi = ((v - (hi - EDGE_SCROLL_BAND)) / EDGE_SCROLL_BAND).clamp(0.0, 1.0);
        // Near the left (top) edge the drawing moves right (down) to show
        // what lies beyond it.
        (toward_lo - toward_hi) * EDGE_SCROLL_SPEED * dt
    };
    egui::Vec2::new(
        axis(rect.left(), rect.right(), p.x),
        axis(rect.top(), rect.bottom(), p.y),
    )
}

/// What a Pen or Bezier press would edit on the selected curve.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PenEdit {
    /// One of its nodes (curve, element index): dragged like with the
    /// Shape tool; with the Pen's automatic adding and deleting, a click
    /// deletes it.
    Node(tracedraw_core::ShapeId, usize),
    /// A segment (curve, segment index, place along it): a click adds a
    /// node there.
    Segment(tracedraw_core::ShapeId, usize, f64),
}
use crate::tools::Tool;
use egui::{Key, Modifiers, PointerButton, Response};
use tracedraw_core::{
    document::ShapeKind,
    geometry::{Affine, Point, Rect, Shape as _, Vec2},
    Command, Fill, ShapeId,
};

/// How far out of the selection box the rotate and skew arrows' centres
/// stand (rotate mode), interface points.
pub(crate) const ROTATE_HANDLE_OFFSET: f32 = 9.0;
/// The least room between two handles of one side of the selection box,
/// interface points (#3523).
pub(crate) const HANDLE_GAP: f32 = 3.0;
/// How many groups, clip frames and symbols deep a click looks for the
/// object under it; deeper containers count anywhere in their box.
const MAX_HIT_DEPTH: usize = 64;
/// The rotate and skew arrows take a press this close to their centre.
const ROTATE_HANDLE_PX: f32 = 9.0;

/// The point of the selection box `b` a handle stands for (page space).
pub(crate) fn handle_point(b: Rect, h: Handle) -> Point {
    let c = b.center();
    match h {
        Handle::N => Point::new(c.x, b.y1),
        Handle::S => Point::new(c.x, b.y0),
        Handle::E => Point::new(b.x1, c.y),
        Handle::W => Point::new(b.x0, c.y),
        Handle::NE => Point::new(b.x1, b.y1),
        Handle::NW => Point::new(b.x0, b.y1),
        Handle::SE => Point::new(b.x1, b.y0),
        Handle::SW => Point::new(b.x0, b.y0),
    }
}
/// How near the centre of rotation the pointer grabs it, screen pixels.
const PIVOT_PX: f32 = 8.0;

/// How far past the pick distance, in screen pixels, a press beside the
/// selection still moves it rather than the object behind (#4167).
const SELECTION_EDGE_PX: f64 = 5.0;

/// `p` turned about `from` onto the nearest multiple of `step_deg`,
/// keeping how far it reaches along that direction (Ctrl while drawing
/// lines and curves).
pub fn constrain_from(from: Point, p: Point, step_deg: f64) -> Point {
    let d = p - from;
    if d.hypot() < 1e-9 || !(d.x.is_finite() && d.y.is_finite()) {
        return p;
    }
    let step = step_deg.max(0.1).to_radians();
    let a = (d.y.atan2(d.x) / step).round() * step;
    let dir = Vec2::new(a.cos(), a.sin());
    from + dir * d.dot(dir).max(0.0)
}

/// The skew a side handle in rotate mode makes when dragged by `d` (page
/// millimetres): the top and bottom handles slant the selection sideways,
/// the left and right ones up or down. The opposite side stays put (with
/// Shift the centre line); with Ctrl the slant goes in steps of
/// `constrain_deg`.
pub fn skew_transform(
    handle: Handle,
    b: Rect,
    d: Vec2,
    mods: crate::app::HandleMods,
    constrain_deg: f64,
) -> Option<Affine> {
    let horizontal = matches!(handle, Handle::N | Handle::S);
    // Only the side across the slant needs a size: a perfectly vertical
    // line slants sideways from its top or bottom handle, a horizontal one
    // up or down from its side handles (#4213); `span` below checks it.
    if handle.is_corner() {
        return None;
    }
    // The fixed line and how far the dragged side is from it, signed.
    let (fixed, span, moved) = match handle {
        Handle::N => (
            if mods.from_center { b.center().y } else { b.y0 },
            b.y1,
            d.x,
        ),
        Handle::S => (
            if mods.from_center { b.center().y } else { b.y1 },
            b.y0,
            d.x,
        ),
        Handle::E => (
            if mods.from_center { b.center().x } else { b.x0 },
            b.x1,
            d.y,
        ),
        _ => (
            if mods.from_center { b.center().x } else { b.x1 },
            b.x0,
            d.y,
        ),
    };
    let span = span - fixed;
    if span.abs() < 1e-9 {
        return None;
    }
    let mut k = moved / span;
    if mods.steps {
        let step = constrain_deg.max(0.1).to_radians();
        let a = (k.atan() / step).round() * step;
        // Never a right angle: that slant has no inverse.
        k = a.clamp(-1.5, 1.5).tan();
    }
    if !k.is_finite() {
        return None;
    }
    Some(if horizontal {
        // x' = x + k (y - fixed)
        Affine::new([1.0, 0.0, k, 1.0, -k * fixed, 0.0])
    } else {
        // y' = y + k (x - fixed)
        Affine::new([1.0, k, 0.0, 1.0, 0.0, -k * fixed])
    })
}

/// Whether `events` hold a copy, a cut and a paste request (the forms the
/// windowing layer gives Ctrl+C, Ctrl+X and Ctrl+V), with the pasted text.
pub(crate) fn clipboard_events(events: &[egui::Event]) -> (bool, bool, Option<String>) {
    let mut out = (false, false, None);
    for e in events {
        match e {
            egui::Event::Copy => out.0 = true,
            egui::Event::Cut => out.1 = true,
            egui::Event::Paste(t) => out.2 = Some(t.clone()),
            _ => {}
        }
    }
    out
}

/// Shift+Delete cuts and Ctrl+Insert copies everywhere, in a text being
/// typed as on the drawing. The windowing layer turns them into a cut and
/// a copy request on Windows only; elsewhere Shift+Delete came as Delete,
/// so the text or the objects were deleted and nothing reached the
/// clipboard (#6306). `windows`: the layer already did it.
pub fn clipboard_keys(raw: &mut egui::RawInput, windows: bool) {
    if windows {
        return;
    }
    for e in raw.events.iter_mut() {
        if let egui::Event::Key {
            key,
            pressed: true,
            modifiers: m,
            ..
        } = e
        {
            let ctrl = m.ctrl || m.command;
            let cut = *key == egui::Key::Delete && m.shift && !ctrl && !m.alt;
            let copy = *key == egui::Key::Insert && ctrl && !m.shift && !m.alt;
            if cut {
                *e = egui::Event::Cut;
            } else if copy {
                *e = egui::Event::Copy;
            }
        }
    }
}

/// The modifiers when a paste event arrived, before later key releases in
/// the same frame. Shift+Insert is a normal paste, not a pointer paste.
fn paste_event_modifiers(events: &[egui::Event], fallback: Modifiers) -> Modifiers {
    let mut modifiers = fallback;
    let mut pasted = fallback;
    for event in events {
        match event {
            egui::Event::ModifiersChanged(now) => modifiers = *now,
            egui::Event::Key { modifiers: now, .. } => modifiers = *now,
            egui::Event::Paste(_) => pasted = modifiers,
            _ => {}
        }
    }
    pasted
}

/// The paste shortcuts: Ctrl+V (Cmd+V), Shift+Insert and the Paste key.
pub(crate) fn is_paste_key(key: egui::Key, mods: Modifiers) -> bool {
    key == Key::Paste || (mods.command && key == Key::V) || (mods.shift && key == Key::Insert)
}

/// The presses of the align and distribute keys (L, R, T, B, E, C, P,
/// plain or with Shift, and Shift+A) that come after a press or release
/// of a pointer button among `events` (see D#5149), with their releases.
fn align_keys_after_click(events: &[egui::Event]) -> Vec<egui::Event> {
    use egui::{Event, Key};
    const KEYS: [Key; 8] = [Key::L, Key::R, Key::T, Key::B, Key::E, Key::C, Key::P, Key::A];
    let mut clicked = false;
    let mut late: Vec<egui::Event> = Vec::new();
    for e in events {
        match e {
            Event::PointerButton { .. } => clicked = true,
            Event::Key {
                key, modifiers, ..
            } if KEYS.contains(key)
                && (modifiers.is_none() || *modifiers == egui::Modifiers::SHIFT) =>
            {
                // A release goes with its press, so the key is not left
                // held in the next frame.
                let pressed_late = matches!(e, Event::Key { pressed: true, .. }) && clicked;
                let released_late = matches!(e, Event::Key { pressed: false, .. })
                    && late.iter().any(|l| matches!(l, Event::Key { key: k, .. } if k == key));
                if pressed_late || released_late {
                    late.push(e.clone());
                }
            }
            _ => {}
        }
    }
    late
}

/// Whether a paste shortcut went up without a paste event or a press
/// before it. The windowing layer turns the shortcut into a paste event
/// only while the system clipboard holds text and drops the key press
/// otherwise (a picture or files copied in another application), so its
/// release is all that is left of it. `seen` keeps a paste event or press
/// across frames until the key goes up. The result says whether the paste
/// belongs at the pointer (Ctrl+Shift+V), preserving the release's modifiers.
pub(crate) fn paste_without_text(events: &[egui::Event], seen: &mut bool) -> Option<bool> {
    let mut out = None;
    for e in events {
        match e {
            egui::Event::Paste(_) => *seen = true,
            egui::Event::Key {
                key,
                pressed,
                modifiers,
                ..
            } if is_paste_key(*key, *modifiers) => {
                if *pressed {
                    *seen = true;
                } else {
                    if !*seen {
                        out = Some(*key == Key::V && modifiers.command && modifiers.shift);
                    }
                    *seen = false;
                }
            }
            // The modifier was let go before V or Insert: the press was
            // already handled, and the next one starts afresh.
            egui::Event::Key {
                key: Key::V | Key::Insert,
                pressed: false,
                ..
            } => *seen = false,
            _ => {}
        }
    }
    out
}

thread_local! {
    /// A right button pressed while the left one is held, reported by the
    /// windowing layer outside egui's events (see [`note_chorded_right_press`]).
    static CHORDED_RIGHT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether a mouse button event is the right button going down while the
/// left one is held: `button` and `buttons` as the browser's mouse events
/// give them (button 2 is the right one, bit 1 of `buttons` the left one
/// held).
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub fn is_chorded_right_press(button: i16, buttons: u16) -> bool {
    button == 2 && buttons & 1 != 0
}

/// Note a right button pressed during a left drag. A browser reports a
/// button pressed while another is held as a pointer move, so egui never
/// sees it; the browser build listens for the mouse event itself
/// (`web.rs`) and the next frame takes the press as the right click that
/// makes a move, scale, rotation or skew leave the original.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub fn note_chorded_right_press() {
    CHORDED_RIGHT.with(|c| c.set(true));
}

/// The noted press, once.
fn take_chorded_right_press() -> bool {
    CHORDED_RIGHT.with(|c| c.replace(false))
}

thread_local! {
    /// The left button let go while the right one is still held, reported
    /// by the windowing layer outside egui's events (see
    /// [`note_chorded_left_release`]).
    static CHORDED_LEFT_UP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether a mouse button event is the left button going up while the
/// right one is still held: `button` and `buttons` as the browser's mouse
/// events give them (button 0 is the left one, bit 2 of `buttons` the
/// right one held, bit 1 the left one).
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub fn is_chorded_left_release(button: i16, buttons: u16) -> bool {
    button == 0 && buttons & 1 == 0 && buttons & 2 != 0
}

/// Note the left button let go while the right one is held. A browser
/// sends the pointer's release only when its last button goes up, so the
/// left release of a right click made during a drag never reached egui:
/// it took the left button for held, and the moved object stayed on the
/// pointer until Esc (#1334). The browser build listens for the mouse
/// event itself (`web.rs`); [`release_chorded_left`] gives egui the
/// release.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub fn note_chorded_left_release() {
    CHORDED_LEFT_UP.with(|c| c.set(true));
}

/// The raw input hook's part: a noted left release (see
/// [`note_chorded_left_release`]) becomes egui's release of the primary
/// button, at the latest pointer position, while egui still has it held.
pub fn release_chorded_left(ctx: &egui::Context, raw: &mut egui::RawInput) {
    if !CHORDED_LEFT_UP.with(|c| c.replace(false)) {
        return;
    }
    if !ctx.input(|i| i.pointer.primary_down()) {
        return;
    }
    let pos = raw
        .events
        .iter()
        .rev()
        .find_map(|e| match e {
            egui::Event::PointerMoved(p) => Some(*p),
            _ => None,
        })
        .or_else(|| ctx.pointer_latest_pos());
    let Some(pos) = pos else {
        return;
    };
    raw.events.push(egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: ctx.input(|i| i.modifiers),
    });
}

/// How far the outline of `s` reaches from its path on the page, as it
/// is drawn: half its width, all of it for a closed object whose outline
/// lies inside or outside the path, the widest side of a variable-width
/// outline's nodes; scaled by `to_page` (the object's transform to the
/// page) when the outline scales with the object, as the renderer draws
/// it; 0 without an outline. A click within this, plus the pick
/// distance, picks the object (#1678, #1935).
pub(crate) fn outline_reach(s: &tracedraw_core::Shape, to_page: Affine) -> f64 {
    let Some(stroke) = &s.stroke else {
        return 0.0;
    };
    let scale = if stroke.scale_with_object {
        let c = to_page.as_coeffs();
        (c[0] * c[3] - c[1] * c[2]).abs().sqrt()
    } else {
        1.0
    };
    let open = matches!(s.kind, ShapeKind::Path { closed: false, .. });
    let mut reach = match stroke.position {
        tracedraw_core::OutlinePosition::Center => stroke.width / 2.0,
        _ if open => stroke.width / 2.0,
        _ => stroke.width,
    };
    for n in &stroke.widths {
        reach = reach.max(n.left).max(n.right);
    }
    let r = reach * scale;
    if r.is_finite() {
        r.max(0.0)
    } else {
        0.0
    }
}

impl App {
    /// The Distribute keys, each pressed with Shift: the letters of the
    /// Align keys for the same edge or centre, P and A for the gaps.
    pub const DISTRIBUTE_KEYS: [(Key, crate::ops::Distribute); 8] = {
        use crate::ops::Distribute;
        [
            (Key::L, Distribute::Left),
            (Key::E, Distribute::CentersH),
            (Key::P, Distribute::SpacingH),
            (Key::R, Distribute::Right),
            (Key::T, Distribute::Top),
            (Key::C, Distribute::CentersV),
            (Key::A, Distribute::SpacingV),
            (Key::B, Distribute::Bottom),
        ]
    };

    pub fn hit_test(&self, p: Point) -> Option<ShapeId> {
        self.hit_test_where(p, |_| false)
    }

    /// The topmost visible object at `p` (on a visible, unlocked layer)
    /// when that object is locked: what a right click there unlocks.
    pub fn locked_at(&self, p: Point) -> Option<ShapeId> {
        if self.focus_shape_on_page().is_some() {
            return None;
        }
        let tol = self.object_pick_tol();
        self.page_layers()
            .into_iter()
            .rev()
            .filter(|l| l.visible && !l.locked && self.layer_in_reach(l.id))
            .flat_map(|l| l.shapes.iter().rev())
            .find(|s| s.visible && !self.outside_clip_edit(s.id) && self.shape_hit(s, p, tol))
            .filter(|s| s.locked)
            .map(|s| s.id)
    }

    /// The topmost visible object at `p` to read from, locked or not and
    /// on a locked layer too (the eyedroppers: reading a colour or the
    /// attributes leaves the object as it is, #365). In focus mode, as
    /// [`Self::hit_test`].
    pub fn hit_test_to_read(&self, p: Point) -> Option<ShapeId> {
        if self.focus_shape_on_page().is_some() {
            return self.hit_test(p);
        }
        let tol = self.object_pick_tol();
        self.page_layers()
            .into_iter()
            .rev()
            .filter(|l| l.visible)
            .flat_map(|l| l.shapes.iter().rev())
            .find(|s| s.visible && self.shape_hit(s, p, tol))
            .map(|s| s.id)
    }

    /// The object [`Self::hit_test_to_read`] finds, opened down to the
    /// innermost part under `p`: a group's child, a clip frame's content
    /// (inside the frame) or the frame, their transforms composed. What a
    /// colour is read from.
    pub fn leaf_to_read(&self, p: Point) -> Option<tracedraw_core::Shape> {
        let id = self.hit_test_to_read(p)?;
        let (_, s) = self.doc().shape(id).ok()?;
        let tol = self.object_pick_tol();
        Some(self.leaf_at(s, p, tol).unwrap_or_else(|| s.clone()))
    }

    /// The part a colour is read from at `p`: as [`Self::leaf_to_read`],
    /// but an unfilled object hit only because Treat All Objects as Filled
    /// counts its inside lets the objects beneath be read: its inside
    /// shows them, not a colour of its own (#3856).
    pub fn leaf_to_read_color(&self, p: Point) -> Option<tracedraw_core::Shape> {
        if self.focus_shape_on_page().is_some() || !self.settings.treat_all_filled {
            return self.leaf_to_read(p);
        }
        let tol = self.object_pick_tol();
        let fill_open = self.doc().metadata.fill_open_curves;
        self.page_layers()
            .into_iter()
            .rev()
            .filter(|l| l.visible)
            .flat_map(|l| l.shapes.iter().rev())
            .filter(|s| s.visible && self.shape_hit(s, p, tol))
            .map(|s| self.leaf_at(s, p, tol).unwrap_or_else(|| s.clone()))
            .find(|leaf| {
                let plain = leaf.effects.is_empty()
                    && !matches!(
                        leaf.kind,
                        ShapeKind::Text { .. }
                            | ShapeKind::Table(_)
                            | ShapeKind::Bitmap { .. }
                            | ShapeKind::Group { .. }
                            | ShapeKind::ClipFrame { .. }
                            | ShapeKind::SymbolInstance { .. }
                    );
                let unfilled =
                    matches!(leaf.fill, Fill::None) || (leaf.kind.is_open_curve() && !fill_open);
                if !(plain && unfilled) {
                    return true;
                }
                let half = outline_reach(leaf, leaf.transform);
                crate::canvas::path_within(&leaf.page_path(), p, (tol * 1.5).max(half + tol))
            })
    }

    /// The innermost part of the object `id` under `p` (see
    /// [`Self::leaf_to_read`]), its transforms composed; `None` when
    /// `p` is on no part of it.
    pub fn leaf_of(&self, id: tracedraw_core::ShapeId, p: Point) -> Option<tracedraw_core::Shape> {
        let (_, s) = self.doc().shape(id).ok()?;
        self.leaf_at(s, p, self.object_pick_tol())
    }

    /// The text object inside the object `id` under `p`, for the Text
    /// tool (#2169): a text in a group, a clip frame or a grouped blend
    /// is reached as it is drawn, through an envelope, a perspective or
    /// another warp on the group. With it, whether a warp moved it from
    /// where its letters are laid out (no caret placed by the point then).
    pub fn text_inside_at(&self, id: ShapeId, p: Point) -> Option<(ShapeId, bool)> {
        let (_, s) = self.doc().shape(id).ok()?;
        if !matches!(
            s.kind,
            ShapeKind::Group { .. } | ShapeKind::ClipFrame { .. }
        ) {
            return None;
        }
        self.text_inside(s, p, self.object_pick_tol(), false, 0)
    }

    fn text_inside(
        &self,
        s: &tracedraw_core::Shape,
        p: Point,
        tol: f64,
        warped: bool,
        depth: usize,
    ) -> Option<(ShapeId, bool)> {
        if depth > MAX_HIT_DEPTH {
            return None;
        }
        let is_text = |id: ShapeId| {
            matches!(
                self.doc().find_shape(id).map(|t| &t.kind),
                Some(ShapeKind::Text { .. })
            )
        };
        // A container drawn through a warp: its parts as they are drawn
        // (each keeps its id).
        let warps = s.effects.iter().any(|e| e.warps_outline());
        let drawn;
        let s = if warps {
            drawn = tracedraw_core::live::evaluate(s).main;
            &drawn
        } else {
            s
        };
        let warped = warped || warps;
        let open = |children: &[tracedraw_core::Shape]| {
            children.iter().rev().filter(|c| c.visible).find_map(|c| {
                let mut c = c.clone();
                c.transform_by(s.transform);
                self.text_inside(&c, p, tol, warped, depth + 1)
            })
        };
        match &s.kind {
            ShapeKind::Group { children } => open(children),
            ShapeKind::ClipFrame { contents, .. } => open(contents),
            _ => (is_text(s.id) && self.shape_hit(s, p, tol)).then_some((s.id, warped)),
        }
    }

    /// A Text tool click at `p` on the container `id`: the text inside it
    /// there (see [`Self::text_inside_at`]) is edited, the caret by the
    /// letter clicked, through a warp too (#3010); whether there was one.
    pub fn edit_text_inside(&mut self, id: ShapeId, p: Point) -> bool {
        let Some((text, warped)) = self.text_inside_at(id, p) else {
            return false;
        };
        self.begin_text_edit(text);
        let at = if warped {
            self.unwarped_text_point(id, text, p)
        } else {
            Some(p)
        };
        if let Some(idx) = at.and_then(|q| self.text_hit_char(q)) {
            self.text_set_caret_at(idx, false);
        }
        true
    }

    /// Where a click at `p` on the text `text`, drawn through a warp on
    /// the container `id` (an envelope, a perspective), falls among its
    /// letters as they are laid out (#3010): a grid of points over the
    /// text is drawn through the same warp beside it, and the grid point
    /// drawn nearest `p` is taken. `None` when the warp loses the grid.
    pub fn unwarped_text_point(&self, id: ShapeId, text: ShapeId, p: Point) -> Option<Point> {
        use tracedraw_core::geometry::{BezPath, PathEl};
        const N: usize = 48;
        let (_, s) = self.doc().shape(id).ok()?;
        let t = self.doc().find_shape(text)?;
        let bb = t.page_path().bounding_box();
        if !(bb.width() > 0.0 && bb.height() > 0.0) {
            return None;
        }
        let step = Vec2::new(bb.width() / (N - 1) as f64, bb.height() / (N - 1) as f64);
        let tiny = Vec2::new(step.x * 1e-3, 0.0);
        let mut grid = Vec::with_capacity(N * N);
        let mut marks = BezPath::new();
        for j in 0..N {
            for i in 0..N {
                let q = Point::new(bb.x0 + step.x * i as f64, bb.y0 + step.y * j as f64);
                marks.move_to(q);
                marks.line_to(q + tiny);
                grid.push(q);
            }
        }
        let marker = ShapeId(u64::MAX);
        let mut probe = tracedraw_core::Shape::new(
            marker,
            ShapeKind::Path {
                path: marks,
                closed: false,
            },
        );
        probe.fill = tracedraw_core::Fill::None;
        let mut copy = s.clone();
        if !insert_beside(&mut copy, text, &probe, 0) {
            return None;
        }
        let drawn = drawn_path_of(&copy, marker, 0)?;
        let starts: Vec<Point> = drawn
            .elements()
            .iter()
            .filter_map(|e| match e {
                PathEl::MoveTo(q) => Some(*q),
                _ => None,
            })
            .collect();
        if starts.len() != grid.len() {
            return None;
        }
        let nearest = starts
            .iter()
            .enumerate()
            .min_by(|a, b| a.1.distance_squared(p).total_cmp(&b.1.distance_squared(p)))?
            .0;
        // The grid is in the space of the groups around the text; the
        // letters are found on the page (#4037).
        let parent = self.doc().parent_transform(text).unwrap_or(Affine::IDENTITY);
        Some(parent * grid[nearest])
    }

    fn leaf_at(
        &self,
        s: &tracedraw_core::Shape,
        p: Point,
        tol: f64,
    ) -> Option<tracedraw_core::Shape> {
        let open = |children: &[tracedraw_core::Shape]| {
            children.iter().rev().filter(|c| c.visible).find_map(|c| {
                let mut c = c.clone();
                c.transform_by(s.transform);
                self.leaf_at(&c, p, tol)
            })
        };
        match &s.kind {
            ShapeKind::Group { children } => open(children),
            ShapeKind::ClipFrame { frame, contents } => {
                let mut f = (**frame).clone();
                f.transform_by(s.transform);
                if !f.page_path().contains(p) && !self.shape_hit(&f, p, tol) {
                    return None;
                }
                open(contents).or_else(|| self.shape_hit(&f, p, tol).then_some(f))
            }
            _ => self.shape_hit(s, p, tol).then(|| s.clone()),
        }
    }

    /// How far from an object's outline a click still picks it, page
    /// units: Options > Nodes and Handles, Object click distance (#1679).
    pub fn object_pick_tol(&self) -> f64 {
        self.settings.nodes.object_pick_px() / self.view.zoom.max(1e-6) as f64
    }

    /// The object a click of Place Inside Frame takes as the frame
    /// (#6449): the topmost one at `p` other than the objects going
    /// inside, else the topmost unfilled closed one whose inside holds
    /// `p`, as the paint bucket finds it. With Treat all objects as
    /// filled off (its start since 0.61.0) a click inside an empty frame
    /// found nothing, and a click where the contents lay over the frame
    /// took the contents, so Place Inside seemed to do nothing.
    pub fn clip_frame_target(&self, p: Point) -> Option<ShapeId> {
        let going = |id: ShapeId| self.selection.contains(&id);
        if let Some(id) = self.hit_test_where(p, going) {
            return Some(id);
        }
        if self.focus_shape_on_page().is_some() {
            return None;
        }
        self.page_layers()
            .into_iter()
            .rev()
            .filter(|l| l.visible && !l.locked && self.layer_in_reach(l.id))
            .flat_map(|l| l.shapes.iter().rev())
            .filter(|s| !s.locked && s.visible && !going(s.id) && s.bounds().contains(p))
            .find(|s| crate::tools2::point_in_path(&s.page_path(), p))
            .map(|s| s.id)
    }

    /// The topmost object at `p` that `skip` does not rule out.
    pub fn hit_test_where(&self, p: Point, skip: impl Fn(ShapeId) -> bool) -> Option<ShapeId> {
        let tol = self.object_pick_tol();
        // Focus mode: only the parts of the object in focus (or itself).
        // A clip frame's parts are its contents, where the frame shows
        // them (#2157): a click in a focused clip frame took the clip
        // frame itself, so nothing inside it could be picked or edited.
        if let Some(f) = self.focus_shape_on_page() {
            return match &f.kind {
                ShapeKind::Group { .. } | ShapeKind::ClipFrame { .. } => self
                    .children_hit(&f, p, tol)
                    .into_iter()
                    .find(|c| !skip(c.id))
                    .map(|c| c.id),
                _ => (!skip(f.id) && self.shape_hit(&f, p, tol)).then_some(f.id),
            };
        }
        // Editing a symmetry group: its members are picked, not the
        // group, and never through a copy.
        let members = self.symmetry_members_on_page();
        for s in self
            .page_layers()
            .into_iter()
            .rev()
            .filter(|l| l.visible && !l.locked && self.layer_in_reach(l.id))
            .flat_map(|l| l.shapes.iter().rev())
            .filter(|s| !s.locked && s.visible && !self.outside_clip_edit(s.id))
        {
            if let Some((g, inside)) = &members {
                if s.id == *g {
                    if let Some(c) = inside
                        .iter()
                        .rev()
                        .find(|c| !skip(c.id) && self.shape_hit(c, p, tol))
                    {
                        return Some(c.id);
                    }
                    continue;
                }
            }
            if skip(s.id) {
                continue;
            }
            // The cheap reject first, from boxes measured once per change
            // of the drawing (#3559): `shape_hit` starts with the same
            // ask but works the box out per object per pointer move. Not
            // while a symmetry group is edited: its members are picked,
            // and their boxes are not the group's.
            if members.is_none() {
                if let Some(b) = self.plain_bounds_cached(s) {
                    let half = self.hit_outline_reach(s, s.transform);
                    if !b.inflate(tol + half, tol + half).contains(p) {
                        continue;
                    }
                }
            }
            if self.shape_hit(s, p, tol) {
                return Some(self.blend_end_under_steps(s, p, tol, &skip).unwrap_or(s.id));
            }
        }
        None
    }

    /// A press on the steps of the blend that `s` starts, away from `s`
    /// itself, over the blend's end object: that end object, as it is
    /// what shows there. The steps are drawn by the start object above
    /// the end and a text step is picked anywhere in its box, so the
    /// steps of a text blend covered nearly all of the end text, and a
    /// click on it picked the start text (the colour then went to the
    /// other end, #1739). Elsewhere on the steps the start is picked.
    /// The end object counts when it is a visible, unlocked object of
    /// the page, as the objects a click picks.
    fn blend_end_under_steps(
        &self,
        s: &tracedraw_core::Shape,
        p: Point,
        tol: f64,
        skip: &impl Fn(ShapeId) -> bool,
    ) -> Option<ShapeId> {
        let end = s.effects.iter().find_map(|e| match e {
            tracedraw_core::live::Effect::Blend {
                end_id: Some(end), ..
            } => Some(*end),
            _ => None,
        })?;
        if skip(end) {
            return None;
        }
        // The start object itself, without its steps, under the press:
        // it stays the pick.
        let mut own = s.clone();
        own.effects
            .retain(|e| !matches!(e, tracedraw_core::live::Effect::Blend { .. }));
        if self.shape_hit(&own, p, tol) {
            return None;
        }
        self.page_layers()
            .into_iter()
            .filter(|l| l.visible && !l.locked && self.layer_in_reach(l.id))
            .flat_map(|l| l.shapes.iter())
            .find(|e| e.id == end)
            .filter(|e| {
                !e.locked && e.visible && !self.outside_clip_edit(e.id) && self.shape_hit(e, p, tol)
            })
            .map(|e| e.id)
    }

    /// What a click at `p` picks: the topmost object there, or an object
    /// whose drop shadow lies at `p` over whatever is beneath it (a
    /// shadow draws above the objects under its own), so a shadow is
    /// picked for editing with its object (#935). An object that casts a
    /// drop shadow of its own is never lost to another one's shadow over
    /// it: a click on it picks it, so picking one shadowed object after
    /// another never jumps to a neighbour. In focus mode and while a
    /// symmetry is edited, as [`Self::hit_test`].
    pub fn pick_at(&self, p: Point) -> Option<ShapeId> {
        let hit = self.hit_test(p);
        if self.focus_shape_on_page().is_some() || self.symmetry_edit.is_some() {
            return hit;
        }
        let shadowed = |id: ShapeId| {
            let top = self.doc().top_level_of(id).unwrap_or(id);
            self.doc()
                .find_shape(top)
                .is_some_and(|s| s.shadow.is_some_and(|sh| sh.opacity > 0.0))
        };
        if hit.is_some_and(shadowed) {
            return hit;
        }
        self.page_layers()
            .into_iter()
            .rev()
            .filter(|l| l.visible && !l.locked && self.layer_in_reach(l.id))
            .flat_map(|l| l.shapes.iter().rev())
            .filter(|s| !s.locked && s.visible && !self.outside_clip_edit(s.id))
            .find_map(|s| {
                if Some(s.id) == hit {
                    hit
                } else {
                    crate::shadow_tool::shadow_covers(s, p).then_some(s.id)
                }
            })
            .or(hit)
    }

    /// How far past its line an object's outline is picked: its width
    /// as drawn, or none in Wireframe, where every line is drawn thin and
    /// the width shows nowhere (#6818).
    pub(crate) fn hit_outline_reach(&self, s: &tracedraw_core::Shape, to_page: Affine) -> f64 {
        if self.wireframe {
            0.0
        } else {
            outline_reach(s, to_page)
        }
    }

    /// `s` (in page space) is under `p` within `tol` page units: text,
    /// tables and bitmaps anywhere in their box; groups and symbols only
    /// where one of their objects is (#885), clip frames on their frame
    /// and where their contents show inside it; filled objects inside
    /// their shape (an open curve only when the document fills open
    /// curves, unfilled ones too with "Treat all objects as filled");
    /// otherwise near the outline.
    pub(crate) fn shape_hit(&self, s: &tracedraw_core::Shape, p: Point, tol: f64) -> bool {
        self.shape_hit_in(s, p, tol, 0)
    }

    /// [`Self::shape_hit`] for an object `depth` groups, clip frames or
    /// symbols deep. Past [`MAX_HIT_DEPTH`] a container counts anywhere in
    /// its box, so a file nesting symbols in themselves cannot recurse
    /// for ever.
    fn shape_hit_in(&self, s: &tracedraw_core::Shape, p: Point, tol: f64, depth: usize) -> bool {
        if let Some(own) = self.without_edited_symmetry(s) {
            return self.shape_hit_in(&own, p, tol, depth);
        }
        // A thick outline is picked anywhere it shows, out to the
        // tolerance beyond its visible edge, not only near its centre
        // line (#1678); a thin one within the tolerance as before.
        let half = self.hit_outline_reach(s, s.transform);
        if !self
            .visual_bounds(s)
            .inflate(tol + half, tol + half)
            .contains(p)
        {
            return false;
        }
        // Effects the renderer draws (a lens, a transparency, shadows, a
        // glow, a blur, a halftone, Blend If) leave the object's outline
        // as it is: it is picked as it stands, without working the effects
        // out and copying the object at every move of the pointer (#3756).
        // Groups, clip frames and symbols keep the full path below.
        let renderer_only = !s.effects.is_empty()
            && s.effects.iter().all(|e| e.drawn_by_renderer())
            && !matches!(
                s.kind,
                ShapeKind::Group { .. }
                    | ShapeKind::ClipFrame { .. }
                    | ShapeKind::SymbolInstance { .. }
            );
        if renderer_only
            && s.effects
                .iter()
                .any(|e| matches!(e, tracedraw_core::live::Effect::Lens(_)))
            && tracedraw_core::command::close_subpaths(&s.page_path()).contains(p)
        {
            return true;
        }
        if !s.effects.is_empty() && !renderer_only {
            // What the object draws: its warped outline and the objects
            // its effects add.
            let ev = tracedraw_core::live::evaluate(s);
            // A lens shows over its whole inside, filled or not: a closed
            // shape with a Transparency lens lying over other objects is
            // picked (and its colour read) there, not the objects beneath
            // (#2549).
            if s.effects
                .iter()
                .any(|e| matches!(e, tracedraw_core::live::Effect::Lens(_)))
                && tracedraw_core::command::close_subpaths(&ev.main.page_path()).contains(p)
            {
                return true;
            }
            return std::iter::once(ev.main)
                .chain(ev.below)
                .chain(ev.above)
                .any(|mut part| {
                    part.effects.clear();
                    self.shape_hit_in(&part, p, tol, depth)
                });
        }
        // A dimension is picked on its lines, arrowheads and label only,
        // never in the empty part of its box: an object under it (the
        // circle a diameter is measured across) is picked there (#1493).
        // "Treat all objects as filled" leaves its lines as lines.
        if crate::dimensions::is_dimension(s) {
            return self.dimension_hit(s, p, tol);
        }
        // "Pick text only on its letters": on a letter or near its
        // outline, so what shows through the counter of an O or between
        // the letters is picked there instead (#4956).
        if matches!(s.kind, ShapeKind::Text { .. }) && self.settings.text_on_letters {
            return self.letters_hit(s, p, tol);
        }
        if matches!(
            s.kind,
            ShapeKind::Text { .. } | ShapeKind::Table(_) | ShapeKind::Bitmap { .. }
        ) {
            return true;
        }
        // A group, clip frame or symbol is picked where one of its
        // objects is, not in the empty part of its box: a group lying on
        // top let nothing inside or behind it be clicked (#885).
        if matches!(
            s.kind,
            ShapeKind::Group { .. }
                | ShapeKind::ClipFrame { .. }
                | ShapeKind::SymbolInstance { .. }
        ) {
            if depth >= MAX_HIT_DEPTH {
                return true;
            }
            return self.container_hit(s, p, tol, depth + 1);
        }
        let path = s.page_path();
        // A curve left open, or an ellipse made an arc.
        let open = s.kind.is_open_curve();
        // In Wireframe no fill shows: a fill is no reason to pick the
        // object there, so a marquee can start inside a large filled shape
        // round the objects lying in it (#6561).
        let filled = !self.wireframe
            && !matches!(s.fill, Fill::None)
            && (!open || self.doc().metadata.fill_open_curves);
        // The fill of an open curve shown runs across its open ends, as
        // drawn.
        // The inside of an open curve is that of the curve closed across
        // its open ends, as its fill is drawn: the raw path took one side
        // of a slanted line's box as inside, so a click in the empty half
        // of that box picked the line over the objects there (#4032). A
        // straight line closed has no inside.
        // Inside by the shape's own fill rule, as it is drawn: a hole cut
        // by a contour turning the same way as the outside (even-odd) is
        // empty, so what shows through it is picked there (#4956).
        let even_odd = s.fill_rule == tracedraw_core::shaping::FillRule::EvenOdd;
        let within = |path: &tracedraw_core::geometry::BezPath| {
            let w = path.winding(p);
            if even_odd {
                w % 2 != 0
            } else {
                w != 0
            }
        };
        let inside = || {
            if open {
                within(&tracedraw_core::command::close_subpaths(&path))
            } else {
                within(&path)
            }
        };
        if (filled || self.settings.treat_all_filled) && inside() {
            return true;
        }
        crate::canvas::path_within(&path, p, (tol * 1.5).max(half + tol))
    }

    /// The text `s` (in page space) has a letter at `p`, or a letter's
    /// outline within `tol`. The letters as curves are worked out once per
    /// change of the drawing.
    fn letters_hit(&self, s: &tracedraw_core::Shape, p: Point, tol: f64) -> bool {
        let revision = self.engine.revision();
        let Ok(mut cache) = self.letters_cache.try_borrow_mut() else {
            return true;
        };
        if cache.0 != revision {
            cache.0 = revision;
            cache.1.clear();
        }
        let path = cache.1.entry(s.id).or_insert_with(|| letters_path(self, s));
        if path.elements().is_empty() {
            return true;
        }
        path.contains(p) || crate::canvas::distance_to_path(path, p) <= tol
    }

    /// A part of the group, clip frame or symbol `s` (in page space) is
    /// under `p`: one of a group's visible objects; a clip frame's frame,
    /// or one of its contents where the frame shows it; the symbol's
    /// object. The parts are tested in page space with the container's
    /// transform; a group with none is tested without copying its parts.
    fn container_hit(&self, s: &tracedraw_core::Shape, p: Point, tol: f64, depth: usize) -> bool {
        let placed = |c: &tracedraw_core::Shape| {
            if s.transform == Affine::IDENTITY {
                self.shape_hit_in(c, p, tol, depth)
            } else {
                // Placed on the page, a blend's end and path with it: left
                // in the group's space, the steps of a copied blend along a
                // path were picked where the original lies (#6650).
                let mut c = c.clone();
                c.absorb(s.transform);
                self.shape_hit_in(&c, p, tol, depth)
            }
        };
        match &s.kind {
            ShapeKind::Group { children } => {
                children.iter().rev().filter(|c| c.visible).any(placed)
            }
            ShapeKind::ClipFrame { frame, contents } => {
                let mut f = (**frame).clone();
                f.transform_by(s.transform);
                if self.shape_hit_in(&f, p, tol, depth) {
                    return true;
                }
                f.page_path().contains(p) && contents.iter().rev().filter(|c| c.visible).any(placed)
            }
            ShapeKind::SymbolInstance { index } => match self.doc().symbols.get(*index) {
                Some(def) => {
                    let mut c = def.shape.clone();
                    c.transform_by(s.transform);
                    self.shape_hit_in(&c, p, tol, depth)
                }
                None => true,
            },
            _ => true,
        }
    }

    /// A part of dimension `s` (in page space) is under `p`: its label
    /// anywhere in its box, its arrowheads inside, its lines near them.
    fn dimension_hit(&self, s: &tracedraw_core::Shape, p: Point, tol: f64) -> bool {
        let ShapeKind::Group { children } = &s.kind else {
            return false;
        };
        children.iter().filter(|c| c.visible).any(|c| {
            let mut c = c.clone();
            c.transform_by(s.transform);
            if matches!(c.kind, ShapeKind::Text { .. }) {
                return self.visual_bounds(&c).inflate(tol, tol).contains(p);
            }
            let path = c.page_path();
            let closed = !matches!(c.kind, ShapeKind::Path { closed: false, .. });
            (closed && !matches!(c.fill, Fill::None) && path.contains(p))
                || crate::canvas::path_within(&path, p, tol * 1.5)
        })
    }

    /// The children of a group (`g` in page space) that are under `p`, top
    /// first, each in page space; a child group counts only where one of
    /// its own objects is. The children of a clip frame are its contents,
    /// and only where they show: inside the frame.
    pub(crate) fn children_hit(
        &self,
        g: &tracedraw_core::Shape,
        p: Point,
        tol: f64,
    ) -> Vec<tracedraw_core::Shape> {
        let children = match &g.kind {
            ShapeKind::Group { children } => children,
            ShapeKind::ClipFrame { frame, contents } => {
                let mut f = (**frame).clone();
                f.transform_by(g.transform);
                if !f.page_path().contains(p) {
                    return Vec::new();
                }
                contents
            }
            _ => return Vec::new(),
        };
        children
            .iter()
            .rev()
            .filter(|c| c.visible && !c.locked)
            .map(|c| {
                let mut c = c.clone();
                c.transform_by(g.transform);
                c
            })
            .filter(|c| {
                if matches!(c.kind, ShapeKind::Group { .. }) {
                    !self.children_hit(c, p, tol).is_empty()
                } else {
                    self.shape_hit(c, p, tol)
                }
            })
            .collect()
    }

    /// The objects of selection group `n` that are still in the drawing.
    pub fn selection_group(&self, n: u8) -> Vec<ShapeId> {
        self.doc()
            .selection_groups
            .get(&n)
            .map(|ids| {
                ids.iter()
                    .copied()
                    .filter(|id| self.doc().find_shape(*id).is_some())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Store `ids` as selection group `n`.
    pub fn set_selection_group(&mut self, n: u8, ids: Vec<ShapeId>) {
        self.run(Command::SetSelectionGroup {
            number: n,
            shapes: ids,
        });
    }

    /// Select selection group `n` (its objects on the current page); when
    /// it is selected already, zoom to it.
    pub fn recall_selection_group(&mut self, n: u8) {
        // Objects on the layers the current page shows (one inside a group
        // counts by the group it is in).
        let shown: Vec<ShapeId> = self
            .page_layers()
            .into_iter()
            .flat_map(|l| l.shapes.iter().map(|s| s.id))
            .collect();
        let ids: Vec<ShapeId> = self
            .selection_group(n)
            .into_iter()
            .filter(|id| {
                let top = self.doc().top_level_of(*id).unwrap_or(*id);
                shown.contains(&top)
            })
            .collect();
        if ids.is_empty() {
            return;
        }
        let same =
            ids.len() == self.selection.len() && ids.iter().all(|id| self.selection.contains(id));
        if same {
            self.zoom_to_selection();
        } else {
            self.select(ids);
        }
    }

    /// Ctrl+click with the Pick tool on a clip frame on a layer: its
    /// contents are taken out for editing (Edit Contents), the object of
    /// the contents under the pointer selected (all of them when the
    /// click is off them). Nothing happens while contents are edited
    /// already, or off a clip frame; then `false` (#982).
    pub fn ctrl_click_edits_clip_frame(&mut self, p: Point) -> bool {
        // While a clip frame's contents are edited, a clip frame among
        // them is edited inside it (#4110), as one among a symbol's
        // objects is (#6916).
        if self.clip_frame_edit.is_some() && !self.editing_clip_contents() && self.symbol_edit.is_none() {
            return false;
        }
        let chain = self.hit_chain(p);
        let Some(&clip) = chain.first() else {
            return false;
        };
        let doc = self.doc();
        let on_layer = doc.top_level_of(clip) == Some(clip);
        let is_clip = doc
            .find_shape(clip)
            .is_some_and(|s| matches!(s.kind, ShapeKind::ClipFrame { .. }));
        if !on_layer || !is_clip || self.outside_clip_edit(clip) {
            return false;
        }
        let edited = self.clip_frame_edit.as_ref().map(|(f, _)| *f);
        let under = chain.get(1).copied();
        self.select(vec![clip]);
        self.edit_clip_frame();
        if self.clip_frame_edit.as_ref().map(|(f, _)| *f) == edited {
            return false;
        }
        if let Some(id) = under.filter(|id| self.doc().find_shape(*id).is_some()) {
            self.select(vec![id]);
        }
        true
    }

    /// The object of a clip frame's contents under `p`, when the topmost
    /// object there is a clip frame and none of what lies inside it there
    /// is selected yet (#4470).
    pub fn clip_content_at(&self, p: Point) -> Option<ShapeId> {
        let chain = self.hit_chain(p);
        let top = *chain.first()?;
        let frame = self.doc().find_shape(top)?;
        if !matches!(frame.kind, ShapeKind::ClipFrame { .. }) {
            return None;
        }
        if chain[1..].iter().any(|id| self.selection.contains(id)) {
            return None;
        }
        chain.get(1).copied()
    }

    /// Ctrl+click: one group level further in at `p` than what is selected
    /// there (the first level inside the topmost group when nothing of it
    /// is), down to the innermost object.
    pub fn hit_test_step(&self, p: Point) -> Option<ShapeId> {
        let chain = self.hit_chain(p);
        let next = match chain.iter().rposition(|id| self.selection.contains(id)) {
            Some(k) => k + 1,
            None => 1,
        };
        chain.get(next.min(chain.len().saturating_sub(1))).copied()
    }

    /// The topmost object at `p` (or the one whose drop shadow is there,
    /// see [`Self::pick_at`]) and the objects inside it under `p`, one
    /// group level further in each, down to the innermost one.
    fn hit_chain(&self, p: Point) -> Vec<ShapeId> {
        let Some(top) = self.pick_at(p) else {
            return Vec::new();
        };
        let tol = self.object_pick_tol();
        let mut chain = vec![top];
        let Ok((_, s)) = self.doc().shape(top) else {
            return chain;
        };
        let mut current = s.clone();
        while let Some(c) = self.children_hit(&current, p, tol).into_iter().next() {
            chain.push(c.id);
            current = c;
        }
        chain
    }

    /// Whether a Pick press at `p` on a guideline takes the guideline
    /// rather than what lies under it. Guidelines lie above the layers, so
    /// one over an object that is not selected takes the press, as in
    /// CorelDRAW (#2640: over a picture first, then over any object, a
    /// shape or a group too); over what is selected the press still moves
    /// the selection. A line or an object with no fill, hit on its
    /// outline, takes the press too: it lies on the guideline, and the
    /// guideline can still be taken anywhere else along it (#4651). The
    /// rotation handles of a guideline in rotate mode win over everything.
    pub fn guide_wins_press(&self, p: Point) -> bool {
        // Only the rotation handles and centre win: elsewhere a guideline
        // in rotate mode is picked like any other, so a line lying on it
        // can still be clicked (#4651: once the guideline showed its
        // handles, every click went to it).
        if self.guide_rotate.is_some() && (self.guide_rotate_handle_at(p) || self.guide_pivot_at(p)) {
            return true;
        }
        if self.over_selection(p) == Some(true) {
            return false;
        }
        let fill_open = self.doc().metadata.fill_open_curves;
        // As far from the outline as the guideline itself is picked: a
        // line on a guideline is taken wherever the guideline would be
        // (#4651: a click just beside a thin line took the guideline).
        let tol = self.object_pick_tol().max(crate::guides::GUIDE_PICK_PX / self.view.zoom.max(1e-6) as f64);
        let near = self.hit_chain(p).last().copied().or_else(|| {
            self.page_layers()
                .into_iter()
                .rev()
                .filter(|l| l.visible && !l.locked && self.layer_in_reach(l.id))
                .flat_map(|l| l.shapes.iter().rev())
                .find(|s| {
                    !s.locked && s.visible && !self.outside_clip_edit(s.id) && self.shape_hit(s, p, tol)
                })
                .map(|s| s.id)
        });
        let on_outline = near
            .and_then(|id| self.doc().find_shape(id).map(|s| (id, s)))
            .is_some_and(|(id, s)| {
                let unfilled = (s.kind.is_open_curve() && !fill_open)
                    || (matches!(s.fill, Fill::None)
                        && matches!(
                            s.kind,
                            ShapeKind::Path { .. }
                                | ShapeKind::Rect { .. }
                                | ShapeKind::Ellipse { .. }
                                | ShapeKind::Polygon { .. }
                        ));
                if !unfilled {
                    return false;
                }
                use tracedraw_core::geometry::ParamCurveNearest as _;
                let to_page = self.doc().parent_transform(id).unwrap_or_default();
                (to_page * s.page_path())
                    .segments()
                    .any(|seg| seg.nearest(p, 1e-6).distance_sq.sqrt() <= tol)
            });
        !on_outline
    }

    /// Whether a Pick press at `p` lands on what is selected: `None`
    /// where no object is, else whether the topmost object there, or one
    /// of its parts under `p`, is in the selection (a drag then moves the
    /// selection as it is, see [`Self::press_target`]).
    pub fn over_selection(&self, p: Point) -> Option<bool> {
        if self.selection.is_empty() {
            return self.hit_test(p).map(|_| false);
        }
        let chain = self.hit_chain(p);
        (!chain.is_empty()).then(|| chain.iter().any(|id| self.selection.contains(id)))
    }

    /// Whether every selected object is hidden (its eye off in the
    /// Objects docker): chosen there, it shows no handles on the drawing
    /// and no press there moves it (#6826).
    pub fn selection_all_hidden(&self) -> bool {
        if self.selection.is_empty() {
            return false;
        }
        self.selection
            .iter()
            .all(|&id| self.doc().shape_on_page(id).is_none_or(|s| !s.visible))
    }

    /// Whether a selected object lies under `p`, also one hidden behind
    /// another object there (a right click on it keeps the selection and
    /// opens the selection's menu, #1684): the objects at `p` on the
    /// layers, or inside groups and clip frames for one chosen in there.
    pub fn selection_under(&self, p: Point) -> bool {
        if self.selection.is_empty() {
            return false;
        }
        self.hits_at(p, false)
            .iter()
            .chain(self.hits_at(p, true).iter())
            .any(|id| self.selection.contains(id))
    }

    /// What a Pick click or press at `p` on the top-level object `id`
    /// selects: `id` and its blend's end object when `id` starts a blend
    /// and `p` is on the steps between them, away from both objects, so
    /// the whole blend is selected and dragged as one (#2692); otherwise
    /// `id` alone, so a click on the start or end object still picks it
    /// by itself for editing.
    pub fn whole_blend_at(&self, id: ShapeId, p: Point) -> Vec<ShapeId> {
        let alone = vec![id];
        let Some(s) = self
            .page_layers()
            .into_iter()
            .flat_map(|l| l.shapes.iter())
            .find(|s| s.id == id)
        else {
            return alone;
        };
        let Some(end) = s.effects.iter().find_map(|e| match e {
            tracedraw_core::live::Effect::Blend {
                end_id: Some(end), ..
            } => Some(*end),
            _ => None,
        }) else {
            return alone;
        };
        let tol = self.object_pick_tol();
        let mut own = s.clone();
        own.effects
            .retain(|e| !matches!(e, tracedraw_core::live::Effect::Blend { .. }));
        if self.shape_hit(&own, p, tol) {
            return alone;
        }
        let end_shape = self
            .page_layers()
            .into_iter()
            .filter(|l| l.visible && !l.locked && self.layer_in_reach(l.id))
            .flat_map(|l| l.shapes.iter())
            .find(|e| e.id == end && e.visible && !e.locked)
            .cloned();
        match end_shape {
            Some(e) if !self.shape_hit(&e, p, tol) => vec![id, end],
            _ => alone,
        }
    }

    /// The selection is one blend, its start and end objects and nothing
    /// else, as a click on its steps selects it (#2692): a click on one
    /// of the two then picks that object alone for editing.
    fn selection_is_whole_blend(&self) -> bool {
        let [x, y] = self.selection[..] else {
            return false;
        };
        let ends = |a: ShapeId, b: ShapeId| {
            self.doc().find_shape(a).is_some_and(|s| {
                s.effects.iter().any(|e| {
                    matches!(e, tracedraw_core::live::Effect::Blend { end_id: Some(end), .. } if *end == b)
                })
            })
        };
        ends(x, y) || ends(y, x)
    }

    /// What a Pick press at `p` takes: a selected object under `p` (an
    /// object chosen inside a group stays chosen, so a drag moves it alone,
    /// #849), else with `ctrl` the object one group level in, else the
    /// topmost object.
    /// The selected object whose edge `p` lies on or just beside (within
    /// [`SELECTION_EDGE_PX`] screen pixels past the pick distance), when
    /// `top`, the object the press hits, is drawn behind it or there is
    /// none (#4167).
    fn selection_just_beside(&self, p: Point, top: Option<ShapeId>) -> Option<ShapeId> {
        if self.selection.is_empty() {
            return None;
        }
        let reach = self.object_pick_tol() + SELECTION_EDGE_PX / self.view.zoom.max(1e-6) as f64;
        self.selection.iter().copied().find(|&id| {
            top.is_none_or(|t| t != id && self.stacked_below(t, id))
                && self
                    .doc()
                    .shape_on_page(id)
                    .is_some_and(|s| !s.locked && s.visible && self.shape_hit(&s, p, reach))
        })
    }

    pub fn press_target(&self, p: Point, ctrl: bool) -> Option<ShapeId> {
        let chain = self.hit_chain(p);
        if let Some(id) = chain.iter().rev().find(|id| self.selection.contains(id)) {
            return Some(*id);
        }
        // A press just beside the selection, on its edge or a few pixels
        // off it, moves the selection and not the object behind it: the
        // pointer that missed a picture's edge by a pixel dragged the
        // background under it away (#4167). An object in front of the
        // selection still takes the press.
        if let Some(id) = self.selection_just_beside(p, chain.first().copied()) {
            return Some(id);
        }
        if ctrl {
            self.hit_test_step(p)
        } else {
            chain.first().copied()
        }
    }

    /// Every object at `p`, top first: the objects on the layers, or with
    /// `deep` the innermost objects inside groups (Alt+click digs through
    /// these, Ctrl+Alt+click through the deep ones).
    pub fn hits_at(&self, p: Point, deep: bool) -> Vec<ShapeId> {
        let tol = self.object_pick_tol();
        let mut out = Vec::new();
        fn leaves(
            app: &App,
            s: &tracedraw_core::Shape,
            p: Point,
            tol: f64,
            out: &mut Vec<ShapeId>,
        ) {
            let inner = app.children_hit(s, p, tol);
            for c in &inner {
                leaves(app, c, p, tol, out);
            }
            // A clip frame is an object of its own under its contents.
            if inner.is_empty() || matches!(s.kind, ShapeKind::ClipFrame { .. }) {
                out.push(s.id);
            }
        }
        for s in self
            .page_layers()
            .into_iter()
            .rev()
            .filter(|l| l.visible && !l.locked && self.layer_in_reach(l.id))
            .flat_map(|l| l.shapes.iter().rev())
            .filter(|s| {
                !s.locked && s.visible && !self.outside_clip_edit(s.id) && self.shape_hit(s, p, tol)
            })
        {
            if deep {
                leaves(self, s, p, tol, &mut out);
            } else {
                out.push(s.id);
            }
        }
        out
    }

    /// Add the objects `region` takes (wholly inside, or with `touching`
    /// those it touches) to the selection: on unlocked, visible layers,
    /// not locked or hidden. With `toggle` (Shift) a taken object that is
    /// selected already is deselected instead.
    pub fn select_in_region(
        &mut self,
        region: crate::select_region::Region,
        touching: bool,
        toggle: bool,
    ) {
        let doc = self.doc();
        let fill_open = doc.metadata.fill_open_curves;
        let all_filled = self.settings.treat_all_filled;
        let fill_counts = |s: &tracedraw_core::Shape| {
            all_filled || (!matches!(s.fill, Fill::None) && (fill_open || !s.kind.is_open_curve()))
        };
        let before = self.selection.clone();
        let mut ids = before.clone();
        // Editing a symmetry group: its members are taken, not the group.
        let members = self.symmetry_members_on_page();
        let mut candidates: Vec<tracedraw_core::Shape> = Vec::new();
        // A group in focus (entered with a double click): the box takes
        // the objects inside it, not the whole group (#4600).
        let focused = if members.is_none() {
            self.focus_group_members_on_page()
        } else {
            None
        };
        if let Some(inside) = &focused {
            candidates.extend(inside.iter().cloned());
        }
        for s in self
            .page_layers()
            .into_iter()
            .filter(|l| l.visible && !l.locked && self.layer_in_reach(l.id))
            .flat_map(|l| &l.shapes)
            .filter(|s| s.visible && !s.locked && !self.outside_clip_edit(s.id))
            .filter(|_| focused.is_none())
        {
            match &members {
                Some((g, inside)) if s.id == *g => candidates.extend(inside.iter().cloned()),
                _ => candidates.push(s.clone()),
            }
        }
        for i in crate::select_region::taken(region, &candidates, touching, &fill_counts) {
            let Some(s) = candidates.get(i) else {
                continue;
            };
            if !before.contains(&s.id) {
                if !ids.contains(&s.id) {
                    ids.push(s.id);
                }
            } else if toggle {
                ids.retain(|id| *id != s.id);
            }
        }
        self.select(ids);
        self.marquee_selection = Some(self.selection.clone());
    }

    /// A click that selects with a tool other than Pick (see
    /// [`Tool::click_selects`]): the object under `p` becomes the
    /// selection, Shift adds it or takes it away, Ctrl reaches one group
    /// level further in, and a click on empty space (without Shift) lets
    /// go of the selection. The tool stays.
    pub fn click_select(&mut self, p: Point, mods: Modifiers) {
        let hit = if mods.ctrl {
            self.hit_test_step(p)
        } else {
            self.pick_at(p)
        };
        match hit {
            Some(id) if mods.shift => {
                if let Some(i) = self.selection.iter().position(|s| *s == id) {
                    self.selection.remove(i);
                    self.rotate_mode = false;
                } else {
                    self.select_add(id);
                }
            }
            Some(id) => self.select(vec![id]),
            None if mods.shift => {}
            None => self.select(Vec::new()),
        }
    }

    /// Add `id` to the selection, taking out the groups holding it and the
    /// objects inside it, so nothing is selected twice over.
    pub fn select_add(&mut self, id: ShapeId) {
        // Shift+click adds no locked object either (#2901).
        if self.locked_ids().contains(&id) {
            return;
        }
        let above = self.doc().ancestors(id);
        let doc = self.doc();
        let keep: Vec<ShapeId> = self
            .selection
            .iter()
            .copied()
            .filter(|s| *s != id && !above.contains(s) && !doc.ancestors(*s).contains(&id))
            .collect();
        self.selection = keep;
        self.selection.push(id);
        self.rotate_mode = false;
    }

    /// The selection handles' size, interface points: Options > Nodes
    /// and Handles > Handle size (Small 6, Medium 8, Large 10, the
    /// default; #1285).
    pub fn handle_size(&self) -> f32 {
        self.settings.nodes.handles.px()
    }

    /// How far out of the selection box the handles' centres stand,
    /// interface points: a gap of 1.5 points between handle and box.
    pub fn handle_offset(&self) -> f32 {
        self.handle_size() / 2.0 + 1.5
    }

    /// A press this close to a handle's centre takes it: within the
    /// handle, short of the selection box (the handles stand outside it).
    fn handle_reach(&self) -> f32 {
        (self.handle_size() / 2.0 + 1.0).max(4.0)
    }

    /// Screen-space handle positions for the selection box.
    ///
    /// The handles of one side stand at least [`HANDLE_GAP`] points
    /// apart, however thin the box is on screen.
    pub fn handle_positions(&self, b: Rect) -> [(Handle, egui::Pos2); 8] {
        if let Some((f, lb)) = self.turned_frame() {
            return self.turned_handle_positions(f, lb);
        }
        let off = if self.rotate_mode {
            ROTATE_HANDLE_OFFSET
        } else {
            self.handle_offset()
        };
        let mut r = self.view.rect_to_screen(b).expand(off);
        // A straight line, or anything as thin on screen: the three
        // handles of a side stay apart, a gap between each, instead of
        // lying on top of each other (#3523).
        let min = 2.0 * (self.handle_size() + HANDLE_GAP);
        if r.width() < min {
            r = r.expand2(egui::vec2((min - r.width()) / 2.0, 0.0));
        }
        if r.height() < min {
            r = r.expand2(egui::vec2(0.0, (min - r.height()) / 2.0));
        }
        [
            (Handle::NW, r.left_top()),
            (Handle::N, r.center_top()),
            (Handle::NE, r.right_top()),
            (Handle::W, r.left_center()),
            (Handle::E, r.right_center()),
            (Handle::SW, r.left_bottom()),
            (Handle::S, r.center_bottom()),
            (Handle::SE, r.right_bottom()),
        ]
    }

    /// With Options > Nodes and Handles > "Selection handles turn with a turned object"
    /// on (#4535), one turned object picked with a Pick tool, outside
    /// rotate mode: the map from its own space to the page, and its box
    /// there. Its handles then stand on that turned box and scale it
    /// along its own axes. `None` for an object square to the page (its
    /// own box is the page box), several objects, texts (their frames
    /// resize in their own way) and the other tools.
    pub fn turned_frame(&self) -> Option<(Affine, Rect)> {
        if !self.settings.handles_turn_with_object
            || self.rotate_mode
            || !matches!(self.tool, Tool::Pick | Tool::FreeformPick)
            || self.selection.len() != 1
        {
            return None;
        }
        let shapes = self.selected_rc();
        let shape = shapes.first()?;
        if matches!(shape.kind, ShapeKind::Text { .. }) {
            return None;
        }
        // The selected objects come with their groups' transforms.
        let f = shape.transform;
        let lb = shape.local_bounds();
        turned_box(f, lb).then_some((f, lb))
    }

    /// The handles of a turned object's own box `lb` (in the space `f`
    /// maps to the page), each pushed out from the box by the handle
    /// offset along the box's own sides, on the screen (#4535).
    fn turned_handle_positions(&self, f: Affine, lb: Rect) -> [(Handle, egui::Pos2); 8] {
        let off = self.handle_offset();
        let screen = |p: Point| self.view.to_screen(f * p);
        let c = screen(lb.center());
        let out = |h: Handle| {
            let p = screen(handle_point(lb, h));
            let d = p - c;
            let len = d.length();
            let reach = if h.is_corner() { off * std::f32::consts::SQRT_2 } else { off };
            if len > 1e-3 {
                p + d / len * reach
            } else {
                p
            }
        };
        [
            Handle::NW,
            Handle::N,
            Handle::NE,
            Handle::W,
            Handle::E,
            Handle::SW,
            Handle::S,
            Handle::SE,
        ]
        .map(|h| (h, out(h)))
    }

    /// The centre of rotation of the selection: where it was moved to in
    /// rotate mode (now or the last time these objects were selected),
    /// else the middle of the selection.
    pub fn rotation_center(&self) -> Option<Point> {
        let b = self.selection_bounds()?;
        Some(self.moved_pivot(b).unwrap_or(b.center()))
    }

    /// The centre of rotation the user moved for the selection (page
    /// space), if one was moved.
    pub fn moved_rotation_center(&self) -> Option<Point> {
        self.moved_pivot(self.selection_bounds()?)
    }

    /// The centre of rotation moved for the selection, in page space.
    fn moved_pivot(&self, b: Rect) -> Option<Point> {
        let p = match self.selection.as_slice() {
            [] => return None,
            [one] => {
                let local = self.pivots.single.get(one)?;
                self.doc().shape_on_page(*one)?.transform * *local
            }
            // Most selections have no centre of rotation of their own:
            // no copy and sort of thousands of ids a frame for them.
            _ if self.pivots.several.is_empty() => return None,
            many => {
                let mut key = many.to_vec();
                key.sort();
                let (u, v) = self.pivots.several.get(&key)?;
                Point::new(b.x0 + u * b.width(), b.y0 + v * b.height())
            }
        };
        (p.x.is_finite() && p.y.is_finite()).then_some(p)
    }

    /// Put the selection's centre of rotation at `p` (page space), kept
    /// with the object (or the objects) for the next time.
    pub fn set_pivot(&mut self, p: Point) {
        match self.selection.clone().as_slice() {
            [] => {}
            [one] => {
                let Some(t) = self.doc().shape_on_page(*one).map(|s| s.transform) else {
                    return;
                };
                let det = t.determinant();
                if det.is_finite() && det.abs() > 1e-12 {
                    self.pivots.single.insert(*one, t.inverse() * p);
                }
            }
            many => {
                let Some(b) = self.selection_bounds() else {
                    return;
                };
                let (w, h) = (b.width().max(1e-9), b.height().max(1e-9));
                let mut key = many.to_vec();
                key.sort();
                self.pivots
                    .several
                    .insert(key, ((p.x - b.x0) / w, (p.y - b.y0) / h));
            }
        }
    }

    /// The selection's centre of rotation goes back to its middle.
    pub fn reset_pivot(&mut self) {
        match self.selection.as_slice() {
            [] => {}
            [one] => {
                self.pivots.single.remove(one);
            }
            many => {
                let mut key = many.to_vec();
                key.sort();
                self.pivots.several.remove(&key);
            }
        }
    }

    /// The pointer is on the centre of rotation (rotate mode).
    pub fn pivot_at(&self, screen: egui::Pos2) -> bool {
        self.rotate_mode
            && self
                .rotation_center()
                .is_some_and(|c| self.view.to_screen(c).distance(screen) <= PIVOT_PX)
    }

    /// The pointer is on the selection's centre mark, the "x" (outside
    /// rotate mode): a drag there moves the selection, a click toggles the
    /// rotate and skew handles.
    pub fn center_mark_at(&self, screen: egui::Pos2) -> bool {
        !self.rotate_mode
            && matches!(self.tool, Tool::Pick | Tool::FreeformPick)
            && !self.selection_all_hidden()
            && self
                .selection_bounds()
                .is_some_and(|b| self.view.to_screen(b.center()).distance(screen) <= PIVOT_PX)
    }

    /// Start moving the selection from `p` (page).
    /// The selection's own point under `p` that a drag in rotate mode
    /// turns the selection by: a node, a segment's midpoint or an
    /// ellipse's quadrant (as the pointer marks it), away from the centre
    /// of rotation (#933).
    pub(crate) fn grab_turn_point(&self, p: Point) -> Option<Point> {
        use crate::snap_points::SnapMode;
        if !self.rotate_mode || !matches!(self.tool, Tool::Pick | Tool::FreeformPick) {
            return None;
        }
        let t = self.selection_hover_target(p)?;
        if !matches!(
            t.mode,
            SnapMode::Node | SnapMode::Midpoint | SnapMode::Quadrant
        ) {
            return None;
        }
        let c = self.rotation_center()?;
        ((t.point - c).hypot() > self.snap_tolerance()).then_some(t.point)
    }

    /// Rotate mode: a press on a node of the selection (see
    /// [`App::grab_turn_point`]) starts turning it about the centre of
    /// rotation, the node following the pointer round its circle.
    fn start_grab_turn(&mut self, p: Point) -> bool {
        let Some(g) = self.grab_turn_point(p) else {
            return false;
        };
        let Some(c) = self.rotation_center() else {
            return false;
        };
        let a = (g - c).atan2();
        self.drag = Drag::Rotate {
            center: c,
            start_angle: a,
            current_angle: a,
            grab: Some(g),
            start_radius: (p - c).hypot(),
            scale: 1.0,
        };
        true
    }

    pub(crate) fn start_move(&mut self, p: Point) {
        // A text fitted to a path slides along it instead; one bent by
        // Curve Text has no path object to slide along, so it moves as a
        // whole (#5438).
        if self
            .fitted_text()
            .is_some_and(|ft| ft.on_path.preset.is_none())
        {
            self.drag = Drag::AlongPath {
                start: p,
                current: p,
            };
            return;
        }
        self.drop_colour = None;
        self.drop_colour_target = None;
        self.drag = Drag::Move {
            start: p,
            last: p,
            total: Vec2::ZERO,
            start_bounds: self.selection_bounds().unwrap_or(Rect::ZERO),
            source: self.selection_snap_source(p),
            start_geometry: None,
        };
    }

    /// Where the next node of the curve being drawn goes for the pointer
    /// at `p`: with `ctrl` in steps of the constrain angle from the last
    /// node.
    /// The constrain key (Options > Tools > Curve tools; Ctrl at first)
    /// is among the modifiers held.
    pub fn constrain_held(&self, mods: &Modifiers) -> bool {
        let c = &self.settings.curves;
        if !c.shift_straight {
            self.constrain_straight.set(false);
            return c.constrain_key.held(mods);
        }
        // Options > Tools > Curve tools > Shift keeps segments straight
        // (#5774): Shift holds the segment level, upright or diagonal;
        // the constrain key steps the angle once a base line exists.
        let base = self.curve.as_ref().is_some_and(|c| c.nodes.len() >= 2)
            || self.three_point_base.is_some()
            || self.three_point_first.is_some();
        let stepped =
            c.constrain_key != crate::prefs::ConstrainKey::Shift && c.constrain_key.held(mods) && base;
        let straight = mods.shift && !stepped;
        self.constrain_straight.set(straight);
        straight || stepped
    }

    /// The angle step the curve tools keep to while constrained: 45
    /// degrees when Shift alone holds the segment straight (#5774), else
    /// the constrain angle of Options.
    pub fn constrain_step(&self) -> f64 {
        if self.constrain_straight.get() {
            45.0
        } else {
            self.settings.constrain_angle
        }
    }

    pub fn curve_point(&self, p: Point, ctrl: bool) -> Point {
        match self.curve.as_ref().and_then(|c| c.nodes.last()) {
            Some((last, _)) if ctrl => {
                let q = constrain_from(*last, p, self.constrain_step());
                self.grid_along_line(*last, q)
            }
            _ => p,
        }
    }

    /// Options > Snapping > "Snap to the grid along constrained lines"
    /// (#5401): a point `q` held to an angle from `from` (Ctrl) moves
    /// along that line to where it meets the grid line nearest it, so
    /// lines at 0, 45, 90 degrees and every other step end on the grid.
    /// `q` itself with the option off (the start), the grid snap off or
    /// an angled grid.
    pub fn grid_along_line(&self, from: Point, q: Point) -> Point {
        if !(self.settings.grid_along_constrained && self.snap.grid && self.snap_enabled()) {
            return q;
        }
        let d = q - from;
        let len = d.hypot();
        if len < 1e-9 {
            return q;
        }
        let dir = d / len;
        let geom = self.grid_geom();
        // Along the axis the line runs more along: its nearest grid line.
        let t = if dir.x.abs() >= dir.y.abs() {
            let x = geom
                .snap_axis_value(q.x, true, f64::INFINITY)
                .unwrap_or_else(|| geom.nearest_edge(q.x, true));
            (x - from.x) / dir.x
        } else {
            let y = geom
                .snap_axis_value(q.y, false, f64::INFINITY)
                .unwrap_or_else(|| geom.nearest_edge(q.y, false));
            (y - from.y) / dir.y
        };
        if !t.is_finite() || t < 0.0 {
            return q;
        }
        from + dir * t
    }

    /// The pointer is over the document palette.
    pub fn over_document_palette(&self) -> bool {
        self.doc_palette_rect
            .zip(self.pointer_screen)
            .is_some_and(|(r, p)| r.contains(p))
    }

    /// `p` (screen) lies on a palette bar (the document palette among
    /// them) or a page tab: drop targets beside the drawing window.
    pub(crate) fn over_drop_bar(&self, p: egui::Pos2) -> bool {
        self.doc_palette_rect.is_some_and(|r| r.contains(p))
            || self.palette_strip_rects.iter().any(|(_, r)| r.contains(p))
            || self.page_tab_at(p).is_some()
            // The Objects docker: the drag goes to one of its layer rows
            // and the drawing stays put; it scrolled away under the
            // docker while the row was aimed at (#4838).
            || (matches!(self.drag, Drag::Move { .. })
                && self.objects_docker_rect.is_some_and(|r| r.contains(p)))
            // The Color Styles docker the same: objects held there to
            // become styles left the view scrolling away (#6022).
            || (matches!(self.drag, Drag::Move { .. })
                && self.color_styles_rect.is_some_and(|r| r.contains(p)))
    }

    /// The modifier keys as the Pick tool reads them. With the Windows
    /// standard keys (Options > Tools > Pick, #1436) Ctrl no longer
    /// constrains a move (Shift does; Ctrl leaves the original, see
    /// `note_drop_keys`), and Ctrl and Shift trade places while the
    /// selection is scaled, turned or slanted: Shift keeps steps and
    /// proportions, Ctrl works from the centre.
    pub fn pick_mods(&self, mods: Modifiers) -> Modifiers {
        if !self.settings.pick_windows_keys {
            return mods;
        }
        let mut m = mods;
        match self.drag {
            Drag::Move { .. } => {
                m.ctrl = false;
                m.command = false;
            }
            Drag::Scale { .. } | Drag::Rotate { .. } | Drag::Skew { .. } => {
                let ctrl = mods.ctrl || mods.command;
                m.ctrl = mods.shift;
                m.command = mods.shift && cfg!(target_os = "macos");
                m.shift = ctrl;
            }
            _ => {}
        }
        m
    }

    /// A move, scale, rotation or skew of the selection is being dragged.
    pub fn transforming(&self) -> bool {
        matches!(
            self.drag,
            Drag::Move { .. }
                | Drag::Scale { .. }
                | Drag::Rotate { .. }
                | Drag::Skew { .. }
                | Drag::MoveGuide { .. }
        ) && matches!(self.tool, Tool::Pick | Tool::FreeformPick)
            || (matches!(self.drag, Drag::Scale { .. }) && self.tool.resizes_by_handles())
    }

    /// [`App::copy_dimension_label`] when a move from `start` by `total`
    /// is let go as a copy and began on the selected dimension's label.
    fn label_copy_on_release(&mut self, start: Point, total: Vec2) -> bool {
        if !(self.drag_copy || self.ctrl_copy) || total.hypot() <= 1e-6 {
            return false;
        }
        let Some(g) = self.selected_dimension_label_at(start) else {
            return false;
        };
        self.drag_copy = false;
        self.ctrl_copy = false;
        self.copy_dimension_label(g, Affine::translate(total))
    }

    /// The end of a move, scale, rotation or skew: on the selection, or on
    /// copies of it (which become the selection) after a right click
    /// during the drag.
    pub(crate) fn finish_transform(&mut self, t: Affine) {
        if std::mem::take(&mut self.drag_copy) {
            self.copy_selection_by(t);
            return;
        }
        // A handle dragged across mirrors (with Ctrl, Ctrl+Shift about the
        // middle): texts fitted to a path flip their letters and stay on
        // their path, and mirrored back they are where they were (#4588).
        let c = t.as_coeffs();
        if t.determinant() < 0.0
            && c[1].abs() < 1e-9
            && c[2].abs() < 1e-9
            && self.mirror_with_fitted_letters(t, c[0] < 0.0)
        {
            return;
        }
        self.transform_selection(t);
    }

    /// The pointer moved in this frame (a move and a release can come in
    /// one frame when the window is busy, #4462).
    pub(crate) fn pointer_moved_this_frame(&self, response: &Response) -> bool {
        response.ctx.input(|i| {
            i.events
                .iter()
                .any(|e| matches!(e, egui::Event::PointerMoved(_)))
        })
    }

    /// Space during a move leaves a copy where the selection is now.
    /// Space while the selection is moved, scaled, turned or slanted drops
    /// a copy where the outline is, and the drag goes on.
    fn stamp_on_space(&mut self, response: &Response) {
        // One copy a press: a key held sends its press again and again
        // (`repeat`), which left a trail of copies (#1502).
        let pressed = response.ctx.input(|i| {
            i.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::Key {
                        key: egui::Key::Space,
                        pressed: true,
                        repeat: false,
                        ..
                    }
                )
            })
        });
        if !pressed {
            return;
        }
        // Guidelines being dragged leave copies where they are now, the
        // drag going on with the originals (#4421).
        if matches!(self.drag, Drag::MoveGuide { .. }) {
            self.stamp_guide_copies();
            return;
        }
        let t = match &self.drag {
            Drag::Move { total, .. } => Some(Affine::translate(*total)),
            d @ (Drag::Scale { .. } | Drag::Rotate { .. } | Drag::Skew { .. }) => {
                self.preview_transform_of(d)
            }
            _ => None,
        };
        if let Some(t) = t {
            self.stamp_copies(t);
        }
    }

    /// Copies of the selection moved by `t`, left where they are while the
    /// drag goes on (Space during a move), as one undo step.
    pub fn stamp_copies(&mut self, t: Affine) {
        let Some(layer) = self.active_layer() else {
            return;
        };
        let mut cmds = Vec::new();
        for s in self.selected_shapes() {
            let id = self.engine.new_shape_id();
            let mut shape = crate::app::reid_pub(s, id, &mut self.engine);
            shape.transform_by(t);
            cmds.push(Command::AddShape { layer, shape });
        }
        if cmds.is_empty() {
            return;
        }
        if let Err(e) = self.engine.run_batch("Copy", &cmds) {
            self.status = e.to_string();
        }
    }

    /// A selection box or freehand selection of the Pick tools, or one of
    /// the Shape tool's over nodes, is being dragged.
    pub fn selecting(&self) -> bool {
        (matches!(self.drag, Drag::Marquee { .. } | Drag::Lasso { .. })
            && matches!(self.tool, Tool::Pick | Tool::FreeformPick))
            || matches!(self.drag, Drag::NodeMarquee { .. } | Drag::NodeLasso { .. })
    }

    /// A selection box (or freehand selection) runs from the press until
    /// the left button goes up, whatever the right button does meanwhile:
    /// a right press is ignored. egui takes the right press for the start
    /// of a new click or drag and never reported the left release as the
    /// end of the drag, so the box stayed on the canvas, frozen, until the
    /// next one replaced it (#1015). While the left button is held the box
    /// follows the latest pointer position even when egui reports no
    /// hover after the right press. The Shape tool's selection box and
    /// freehand selection over nodes go the same way: the right press
    /// opened the node menu during the drag and left the box on the
    /// canvas (#1848).
    /// While the right button is held as well, a selection box (of
    /// objects or of nodes) moves with the pointer instead of changing
    /// its size, and takes up its sizing again when the right button
    /// goes up (#2050).
    fn selection_drag_input(
        &mut self,
        response: &Response,
        hover: Option<egui::Pos2>,
        mods: Modifiers,
    ) {
        let (held, right) = response
            .ctx
            .input(|i| (i.pointer.primary_down(), i.pointer.secondary_down()));
        let at = hover.or(if held { self.pointer_screen } else { None });
        if let Some(s) = at {
            let p = self.view.to_page(s);
            self.pointer_page = Some(p);
            let boxed = matches!(self.drag, Drag::Marquee { .. } | Drag::NodeMarquee { .. });
            if held && right && boxed {
                if let Some(last) = self.marquee_moved_from {
                    let d = p - last;
                    if let Drag::Marquee { start, current, .. }
                    | Drag::NodeMarquee { start, current } = &mut self.drag
                    {
                        *start += d;
                        *current += d;
                    }
                }
                self.marquee_moved_from = Some(p);
            } else if held {
                self.marquee_moved_from = None;
                // Shift pressed during a node marquee adds too (#2331).
                if mods.shift
                    && matches!(self.drag, Drag::NodeMarquee { .. } | Drag::NodeLasso { .. })
                {
                    self.node_lasso_keeps = true;
                }
                let step = 0.2 / self.view.zoom as f64;
                match &mut self.drag {
                    Drag::NodeMarquee { current, .. } => *current = p,
                    Drag::NodeLasso { points } => {
                        if points.last().is_none_or(|q| (*q - p).hypot() > step) {
                            points.push(p);
                        }
                    }
                    _ => self.pick_drag_to(p, mods),
                }
            }
        }
        if !held {
            self.marquee_moved_from = None;
            self.end_drag();
        }
    }

    /// Whether a node, segment or handle is being dragged and the right
    /// button went down during it (#4541). egui takes the right press for
    /// the start of a new click or drag, so the drag never heard the left
    /// release when the right button went up first: the node stayed on the
    /// pointer and the window answered no click until it was closed.
    fn node_drag_with_right(&mut self, response: &Response) -> bool {
        let node_drag = matches!(
            self.drag,
            Drag::NodeMove { .. }
                | Drag::KindNode { .. }
                | Drag::SegmentBend { .. }
                | Drag::PolygonEdge { .. }
                | Drag::Handle { .. }
        );
        if !node_drag {
            self.right_in_node_drag = false;
            return false;
        }
        if response.ctx.input(|i| i.pointer.button_pressed(PointerButton::Secondary)) {
            self.right_in_node_drag = true;
        }
        self.right_in_node_drag
    }

    /// The drag of [`App::node_drag_with_right`]: it follows the pointer
    /// while the left button is held, whatever the right one does, and
    /// ends when the left button goes up.
    fn node_drag_held_input(
        &mut self,
        response: &Response,
        hover: Option<egui::Pos2>,
        mods: Modifiers,
    ) {
        let held = response.ctx.input(|i| i.pointer.primary_down());
        let at = hover.or(if held { self.pointer_screen } else { None });
        if held {
            if let Some(s) = at {
                let p = self.view.to_page(s);
                self.pointer_page = Some(p);
                if matches!(self.drag, Drag::NodeMove { .. }) {
                    self.node_move_to(p, mods);
                } else {
                    self.pick_drag_to(p, mods);
                }
            }
            return;
        }
        self.right_in_node_drag = false;
        self.end_drag();
    }

    /// Whether the drag running scrolls the view when the pointer nears
    /// the window's edge (#2051): moving and sizing objects, drawing,
    /// selecting, dragging nodes and handles, connectors and text frames.
    /// Options > Display can turn it off (#4479).
    pub(crate) fn scrolls_at_edge(&self) -> bool {
        self.settings.auto_pan && self.drag_goes_past_edge()
    }

    /// Whether the drag running goes on with the pointer past the
    /// window's edge: the drags of [`Self::scrolls_at_edge`].
    pub(crate) fn drag_goes_past_edge(&self) -> bool {
        matches!(
            self.drag,
            Drag::Box { .. }
                | Drag::ThreePointBase { .. }
                | Drag::Move { .. }
                | Drag::Scale { .. }
                | Drag::Marquee { .. }
                | Drag::Lasso { .. }
                | Drag::Freehand { .. }
                | Drag::Node { .. }
                | Drag::Handle { .. }
                | Drag::KindNode { .. }
                | Drag::NodeMove { .. }
                | Drag::SegmentBend { .. }
                | Drag::PolygonEdge { .. }
                | Drag::NodeLasso { .. }
                | Drag::NodeMarquee { .. }
                | Drag::Connector { .. }
                | Drag::TextFrame { .. }
        )
    }

    /// A dimension tool has the first point (or points) of a dimension
    /// and waits for the click of the next one.
    pub(crate) fn placing_dimension(&self) -> bool {
        use crate::tools::Tool;
        matches!(
            self.tool,
            Tool::ParallelDimension
                | Tool::HorizontalVerticalDimension
                | Tool::AngularDimension
                | Tool::SegmentDimension
        ) && !self.dimension_points.is_empty()
    }

    /// Auto-scroll (#2051): while a drag that [`App::scrolls_at_edge`]
    /// has the left button held within [`EDGE_SCROLL_BAND`] of the
    /// drawing window's edge, or past it, the view scrolls toward that
    /// edge, faster the nearer it is, and the frame after is asked for so
    /// it goes on while the pointer rests. A few comparisons a frame; the
    /// drag then follows the pointer in the scrolled view.
    ///
    /// A dimension scrolls too (#2051): dragged from its first point to
    /// its second, and between its clicks, with the pointer resting near
    /// the edge inside the window, so its far end can be put on a part of
    /// the drawing out of view.
    fn edge_scroll(&mut self, response: &Response) {
        if !self.settings.auto_pan {
            return;
        }
        let dragging = self.scrolls_at_edge() || self.dimension_dragging;
        // A curve drawn click by click (B-spline, Bezier, Pen, Polyline)
        // waiting for its next point scrolls the same way (#5493).
        let placing_curve = self.curve.as_ref().is_some_and(|c| !c.nodes.is_empty());
        if !dragging && !self.placing_dimension() && !placing_curve {
            return;
        }
        let (held, dt) = response
            .ctx
            .input(|i| (i.pointer.primary_down(), i.stable_dt));
        let over = response.hovered();
        let Some(p) = self
            .pointer_screen
            .filter(|_| if dragging { held } else { over && !held })
        else {
            return;
        };
        // Over a palette bar or a page tab the drag is bound for that
        // drop target, not for more of the drawing: the view stays put
        // however long the button is held there (#2697).
        if self.over_drop_bar(p) {
            return;
        }
        let step = edge_scroll_step(response.rect, p, dt.clamp(0.0, 0.05));
        if step != egui::Vec2::ZERO {
            self.view.pan(step);
            response.ctx.request_repaint();
        }
    }

    /// A scale of the selection by handle `h` of its box `b`, pressed at
    /// `p`: the opposite side or corner stays put.
    fn start_handle_scale(&mut self, h: Handle, b: Rect, p: Point, mods: Modifiers) {
        // One turned object: its own box, in its own space (#4535).
        let frame = self.turned_frame();
        let (b, p) = match frame {
            Some((f, lb)) => (lb, f.inverse() * p),
            None => (b, p),
        };
        // The point of the box the handle stands for, and how far the
        // pointer is from it.
        let grab = p - handle_point(b, h);
        let anchor = match h {
            Handle::N => Point::new(b.center().x, b.y0),
            Handle::S => Point::new(b.center().x, b.y1),
            Handle::E => Point::new(b.x0, b.center().y),
            Handle::W => Point::new(b.x1, b.center().y),
            Handle::NE => Point::new(b.x0, b.y0),
            Handle::NW => Point::new(b.x1, b.y0),
            Handle::SE => Point::new(b.x0, b.y1),
            Handle::SW => Point::new(b.x1, b.y1),
        };
        self.drag = Drag::Scale {
            handle: h,
            anchor,
            start_bounds: b,
            current: p - grab,
            grab,
            mods: crate::app::HandleMods::of(mods),
            snapped: (false, false),
            flat: if frame.is_some() {
                (b.width().abs() <= 1e-9, b.height().abs() <= 1e-9)
            } else {
                self.selection_flat_axes()
            },
            start_geometry: None,
            frame: frame.map(|(f, _)| f),
        };
    }

    /// The axes, x and y, on which the selected objects' own geometry has
    /// no size: a perfectly vertical line has a box only as wide as its
    /// outline, which a handle must not scale (#4173).
    fn selection_flat_axes(&self) -> (bool, bool) {
        const FLAT: f64 = 1e-9;
        let Some(g) = self
            .selected_rc()
            .iter()
            .map(|s| s.bounds())
            .reduce(|a, b| a.union(b))
        else {
            return (false, false);
        };
        (g.width().abs() <= FLAT, g.height().abs() <= FLAT)
    }

    pub(crate) fn handle_at(&self, screen: egui::Pos2) -> Option<Handle> {
        // A drop shadow chosen on its own shows its box, not the object's
        // handles (#2545).
        if self.picked_shadow().is_some() || self.selection_all_hidden() {
            return None;
        }
        let b = self.selection_bounds()?;
        let reach = if self.rotate_mode {
            ROTATE_HANDLE_PX
        } else {
            self.handle_reach()
        };
        self.handle_positions(b)
            .iter()
            .find(|(_, p)| p.distance(screen) <= reach)
            .map(|(h, _)| *h)
    }

    pub fn canvas_input(&mut self, response: &Response, mods: Modifiers) {
        if self.active_plugin_canvas_tool().is_none() {
            self.plugin_canvas_tool = None;
        }
        self.snap_mark.set(None);
        self.clear_live_guides();
        self.pointer_screen = response.ctx.pointer_latest_pos();
        self.edge_scroll(response);
        // egui ends a drag when the right button of a right click goes up
        // and then hovers nothing while the left one is held: the
        // transform goes on with the latest pointer position.
        // A Pen or Bezier handle pulled out of the drawing window goes on
        // following the pointer, and its release ends it there (#1014).
        // A shape being drawn after a middle-button pan: egui counts no
        // drag of the held left button any more and hovers nothing (#1923).
        // A drag taken past the window's edge goes on with the pointer
        // while the view scrolls (#2051).
        let hover = response.hover_pos().or_else(|| {
            let held = response.ctx.input(|i| i.pointer.primary_down());
            let boxing = matches!(self.drag, Drag::Box { .. })
                || self.drag_goes_past_edge()
                || self.dimension_dragging;
            if ((self.transforming() || boxing) && held) || self.curve_drag_running(response) {
                self.pointer_screen
            } else {
                None
            }
        });
        // A finger's tap: the windowing layer lets the pointer go with the
        // finger (the release comes with PointerGone), so the frame of the
        // click has no hover position and no tool saw the tap: the Text
        // tool placed no text and the keyboard never came (#1496, #1489).
        // Where the click happened stands in.
        let hover = hover.or_else(|| {
            let clicked = response.ctx.input(|i| i.pointer.any_click());
            response.interact_pointer_pos().filter(|_| clicked)
        });
        let pointer = hover.map(|h| self.view.to_page(h));
        self.pointer_page = pointer;
        // The Color Eyedropper pressed in the window and let go outside
        // it: the colour shown there, on the desktop or another program's
        // window, where the system lets it be read (#4083).
        if self.tool == Tool::ColorEyedropper
            && (!self.eyedropper_apply || mods.ctrl)
            && !self.mask.picking
            && response.drag_stopped_by(PointerButton::Primary)
            && crate::screen_sample::let_go_outside(&response.ctx)
        {
            self.sample_desktop(mods.shift);
            return;
        }
        // A colour picker's eyedropper waits for a click: the colour there
        // goes to it, and no tool sees the click (#814). Esc stops it.
        if crate::ui::color_picker::picking(&response.ctx) {
            response.ctx.set_cursor_icon(egui::CursorIcon::Crosshair);
            if response.ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                crate::ui::color_picker::finish_pick(&response.ctx, None);
            } else if let (true, Some(p)) = (response.clicked(), pointer) {
                let c = self
                    .sample_color_at(p, false)
                    .or_else(|| self.sample_color_at(p, true))
                    .unwrap_or(tracedraw_core::Color::WHITE);
                crate::ui::color_picker::finish_pick(&response.ctx, Some(c));
            }
            return;
        }
        // A picture edited in place takes the pointer; the middle button
        // still pans there, as everywhere (#3855).
        if self.pixel_edit.is_some() {
            if self.middle_pan(response) {
                return;
            }
            self.pixel_edit_input(response, pointer, mods);
            return;
        }
        if self.node_drag_with_right(response) {
            self.node_drag_held_input(response, hover, mods);
            return;
        }
        if self.selecting() {
            self.selection_drag_input(response, hover, mods);
            return;
        }
        let Some(p) = pointer else {
            let up = !response.ctx.input(|i| i.pointer.primary_down());
            let boxing = matches!(self.drag, Drag::Box { .. });
            let released = (self.transforming() || boxing) && up;
            // A finger lifted from a guideline it dragged takes the
            // pointer with it (PointerGone), so the release seemed to be
            // outside the window and the guideline went (#3867): where it
            // let go stands in.
            let guide = matches!(
                self.drag,
                Drag::MoveGuide { .. } | Drag::RotateGuide { .. } | Drag::GuidePivot
            );
            if guide && response.drag_stopped() {
                if let Some(at) = response.interact_pointer_pos() {
                    self.pointer_page = Some(self.view.to_page(at));
                }
            }
            if response.drag_stopped() || released {
                self.end_drag();
            }
            if up {
                self.end_curve_drag_outside();
            }
            return;
        };
        let mut screen = hover.unwrap_or_default();
        // A drag starts after the pointer moved a few pixels; hit-test at the
        // press position so small targets like nodes and handles are caught.
        let mut p = p;
        // (Not during a transform: a right press there restarts egui's drag
        // and its origin is that press.)
        if response.drag_started() && !self.transforming() {
            if let Some(origin) = response.ctx.input(|i| i.pointer.press_origin()) {
                screen = origin;
                p = self.view.to_page(origin);
            }
        }

        // Middle button always pans. A shape being drawn with the left
        // button held follows the pointer over the moving page (#1923).
        if self.middle_pan(response) {
            if matches!(self.drag, Drag::Box { .. })
                && response.ctx.input(|i| i.pointer.primary_down())
            {
                if let Some(s) = response.hover_pos() {
                    let now = self.snap_point(self.view.to_page(s));
                    self.box_follow(now, mods);
                }
            }
            return;
        }
        if self.active_plugin_canvas_tool().is_some() {
            if response.clicked_by(PointerButton::Primary) {
                if let Some(at) = response.interact_pointer_pos().filter(|p| response.rect.contains(*p)) {
                    self.plugin_canvas_click(self.view.to_page(at));
                }
            }
            return;
        }
        // The Symbol Scatter panel's brush, while ticked, takes drags
        // over the selected group.
        if !self.transforming() && self.symbol_brush_input(response, p, mods) {
            return;
        }
        // File > Import's file waiting for a click, a drag or Space to
        // place it (#1936).
        if self.import_placement_input(response, p) {
            return;
        }
        // A right click during a move, scale, rotation or skew: the change
        // goes to copies on release, the originals stay (again: not).
        if self.transforming() {
            let right_pressed = response
                .ctx
                .input(|i| i.pointer.button_pressed(PointerButton::Secondary));
            if right_pressed || take_chorded_right_press() {
                self.drag_copy = !self.drag_copy;
                self.status = crate::i18n::tr(if self.drag_copy {
                    "status.drag_copy_on"
                } else {
                    "status.drag_copy_off"
                });
            }
            // The transform runs from the press until the left button goes
            // up, whatever the right button does meanwhile. egui takes a
            // press of either button for the start of a new click or drag:
            // after a right press it reports the left release as a click
            // (which picked, or emptied the selection on bare canvas,
            // before the copy was made) and a held right press as a new
            // drag. Neither reaches the tools here.
            if response.ctx.input(|i| i.pointer.primary_down()) {
                self.note_drop_keys(&response.ctx);
                self.pick_drag_to(p, mods);
                self.stamp_on_space(response);
            } else {
                // The last move can come in the frame of the release: it
                // counts, or the change ended where the frame before had
                // it (#4462).
                if self.pointer_moved_this_frame(response) {
                    self.pick_drag_to(p, mods);
                }
                self.end_drag();
            }
            return;
        } else if matches!(self.tool, Tool::Pick | Tool::FreeformPick)
            && self.right_drag_input(response, p)
        {
            // Right-button drags of objects end in the drop menu.
            return;
        }

        // The tab ruler over the paragraph frame being edited (#1852);
        // the rulers take it when it is the horizontal ruler (#1912).
        if self.tool == Tool::Text
            && !self.tab_ruler_docked()
            && self.tab_ruler_input(response, screen)
        {
            return;
        }
        // With the Zoom tool a right click zooms out by default; with the
        // Pan tool when Options > Tools > Zoom/Pan says so.
        if response.secondary_clicked()
            && ((self.tool == Tool::Zoom && self.settings.zoom_right_click_out)
                || (self.tool == Tool::Pan && self.settings.pan_right_click_out))
        {
            if self.tool == Tool::Zoom {
                self.zoom_tool_click(screen, 0.5);
            } else {
                self.view.zoom_at(screen, 0.5);
            }
            self.end_zoom_one_shot();
            return;
        }
        // A right click while a B-spline is drawn places a fixed point
        // there, where the curve turns a sharp corner, and the curve goes
        // on (#4076); no context menu then.
        if response.secondary_clicked() && self.curve.as_ref().is_some_and(|c| c.bspline) {
            // On the first point it closes the curve there with a sharp
            // corner, as a click with C held does (#4313).
            let reach = self.curve_end_reach_px() / self.view.zoom as f64;
            let on_first = self.curve.as_ref().is_some_and(|c| {
                c.closes_at_first() && c.nodes.first().is_some_and(|n| (n.0 - p).hypot() <= reach)
            });
            if on_first {
                self.curve_step();
                if let Some(mut c) = self.curve.take() {
                    c.closing = None;
                    c.spline_fixed.resize(c.nodes.len(), false);
                    c.spline_fixed[0] = true;
                    self.close_curve(c);
                }
                return;
            }
            self.bspline_point_at(p, true);
            return;
        }
        // Right click: context menu (drawn by the UI at this position);
        // none while a transform is dragged.
        if response.secondary_clicked()
            && !self.pending_clip_frame
            && self.pending_text_link.is_none()
            && !self.transforming()
        {
            if self.pending_click(response, p) || self.coords_pick_input(response, p) {
                return;
            }
            self.open_context_menu(screen, p);
            return;
        }
        if self.pending_click(response, p) {
            return;
        }
        // The Coordinates docker waits for a click or a drag.
        if self.coords_pick_input(response, p) {
            return;
        }

        if self.pending_text_link.is_some() {
            // A drag that began on the tab: the release says where the
            // text flows, as a click there would.
            if self.text_link_from_tab {
                if response.drag_stopped_by(PointerButton::Primary) {
                    let now = self.pointer_page.unwrap_or(p);
                    self.finish_text_link(now, None);
                } else if !response.ctx.input(|i| i.pointer.primary_down()) {
                    // Let go without a drag: the next click says.
                    self.text_link_from_tab = false;
                }
                return;
            }
            if response.drag_started_by(PointerButton::Primary) {
                self.text_link_drag = Some(p);
            } else if response.drag_stopped_by(PointerButton::Primary) {
                if let Some(a) = self.text_link_drag.take() {
                    let now = self.pointer_page.unwrap_or(p);
                    self.finish_text_link(now, Some(Rect::from_points(a, now)));
                }
            } else if response.clicked_by(PointerButton::Primary) {
                self.finish_text_link(p, None);
            }
            if response.secondary_clicked() {
                self.cancel_text_link();
            }
            return;
        }
        if self.pending_clip_frame {
            if response.clicked_by(PointerButton::Primary) {
                self.pending_clip_frame = false;
                if let Some(frame) = self.clip_frame_target(p) {
                    let contents: Vec<ShapeId> = self
                        .selection
                        .iter()
                        .copied()
                        .filter(|id| *id != frame)
                        .collect();
                    if contents.is_empty() {
                        self.status = crate::i18n::tr("status.clip_frame_select_contents");
                    } else {
                        self.place_inside(contents, frame);
                        self.select(vec![frame]);
                    }
                } else {
                    self.status = crate::i18n::tr("status.clip_frame_cancelled");
                }
            }
            if response.secondary_clicked() {
                self.pending_clip_frame = false;
            }
            return;
        }
        // Speech Balloon tool: the diamond at a selected balloon's tail
        // tip takes a drag before the selection's handles (#2179).
        if self.tool == Tool::Balloon
            && matches!(self.drag, Drag::None)
            && self.balloon_tip_input(response, p, screen)
        {
            return;
        }
        // Right after a shape is drawn its handles show with the drawing
        // tool still chosen: a drag from one resizes the selection, as
        // with the Pick tool, and a click on one leaves it as it is,
        // instead of starting a new shape or picking.
        if self.tool.resizes_by_handles()
            && matches!(self.drag, Drag::None)
            && self.three_point_base.is_none()
            && self.three_point_first.is_none()
            && !self.rotate_mode
        {
            if let Some(h) = self.handle_at(screen) {
                if response.drag_started_by(PointerButton::Primary) {
                    let b = self.selection_bounds().unwrap_or(Rect::ZERO);
                    self.drag_copy = false;
                    self.start_handle_scale(h, b, p, mods);
                    if let Some(now) = self.pointer_page {
                        self.pick_drag_to(now, mods);
                    }
                    return;
                }
                if response.clicked_by(PointerButton::Primary) {
                    return;
                }
            }
        }
        // A frame's flow tab takes a press with any tool, as with the Pick
        // and Text tools (which look for it themselves, after their
        // handles): its text flows where the next click says (#1986).
        if !matches!(self.tool, Tool::Pick | Tool::FreeformPick | Tool::Text)
            && matches!(self.drag, Drag::None)
            && (response.clicked_by(PointerButton::Primary)
                || response.drag_started_by(PointerButton::Primary))
            && self.press_flow_tab(screen, response.drag_started_by(PointerButton::Primary))
        {
            return;
        }
        // A click with a tool whose click has no job of its own selects;
        // a drag goes on to the tool below.
        if self.tool.click_selects() && response.clicked_by(PointerButton::Primary) {
            // A click on a slider of the selected blend keeps the blend.
            if self.tool == Tool::Blend && self.blend_handle_at(p).is_some() {
                return;
            }
            self.click_select(p, mods);
            return;
        }
        match self.tool {
            Tool::Pick | Tool::FreeformPick => self.pick_input(response, p, screen, mods),
            Tool::Shape => {
                if !self.envelope_input(response, p) && !self.effect_node_input(response, p) {
                    self.shape_input(response, p, mods)
                }
            }
            Tool::FreeTransform
            | Tool::AttractRepel
            | Tool::Smudge
            | Tool::Roughen
            | Tool::VariableOutline
            | Tool::Join
            | Tool::SegmentDelete
            | Tool::ShapeRecognition
            | Tool::Sketch
            | Tool::HorizontalVerticalDimension
            | Tool::AngularDimension
            | Tool::SegmentDimension
            | Tool::Callout
            | Tool::RightAngleConnector
            | Tool::RoundedConnector
            | Tool::AnchorEditing
            | Tool::BlockShadow
            | Tool::InnerShadow
            | Tool::Envelope
            | Tool::Extrude
            | Tool::Distort
            | Tool::AreaFill
            | Tool::MeshFill
            | Tool::OutlinePen
            | Tool::OutlineColor => self.tools3_input(response, p, mods),
            Tool::ShapeBuilder => self.shape_builder_input(response, p, mods),
            Tool::Zoom => self.zoom_input(response, p, screen, mods),
            Tool::Pan => {
                if response.dragged() {
                    self.pan_drag(response.drag_delta(), &response.ctx);
                }
            }
            t if t.is_box_tool() => self.box_input(response, p, mods),
            // The 2-Point Line tool drawing arcs drags them out as a box.
            Tool::TwoPointLine if self.line_arc && self.curve.is_none() => {
                self.box_input(response, p, mods)
            }
            Tool::ThreePointRectangle | Tool::ThreePointEllipse | Tool::ThreePointCurve => {
                self.three_point_input(response, p, mods)
            }
            Tool::Freehand => self.freehand_input(response, p, mods),
            Tool::Bezier
            | Tool::Pen
            | Tool::Polyline
            | Tool::TwoPointLine
            | Tool::BSpline
            | Tool::CurvaturePen => self.curve_input(response, p, mods),
            Tool::Text => self.text_input(response, p, mods),
            Tool::ColorEyedropper | Tool::AttributesEyedropper => {
                // A press let go counts as a click also when the pointer
                // moved a little (a pen, a shaky hand) or the button was
                // held a moment, which the window takes for a drag: such
                // a click sampled or applied nothing (#2897).
                if response.clicked() || response.drag_stopped_by(PointerButton::Primary) {
                    let attrs = self.tool == Tool::AttributesEyedropper;
                    // Options > Edit: from the object clicked straight
                    // onto the selection (#5666).
                    if !attrs
                        && !mods.ctrl
                        && self.eyedropper_to_selection_click(p, mods.shift, mods.alt)
                    {
                        return;
                    }
                    let sampling = !self.eyedropper_apply || mods.ctrl;
                    // Alt+click reads the picture under the shapes drawn
                    // over it, as when tracing a photo by hand (#4083).
                    let beneath = (!attrs && mods.alt && sampling)
                        .then(|| self.sample_picture_beneath(p))
                        .flatten();
                    if let Some(c) = beneath {
                        self.took_sampled_color(c, false);
                    } else if !attrs && self.eyedropper_wants_screen(p, mods.shift, mods.ctrl) {
                        // No object gives a colour here (the desk, the
                        // empty page): the colour shown there (#3040).
                        let at = response.interact_pointer_pos().unwrap_or(screen);
                        self.ask_screen_sample(at, mods.shift);
                    } else {
                        // Ctrl samples again in Apply mode (#1302).
                        self.eyedropper_click(p, attrs, mods.shift, mods.ctrl);
                    }
                }
            }
            Tool::InteractiveFill => self.fill_input(response, p, mods),
            Tool::Crop => self.crop_input(response, p),
            Tool::Contour => self.contour_input(response, p),
            Tool::Knife
            | Tool::Spiral
            | Tool::CommonShapes
            | Tool::Table
            | Tool::BrushStrokes
            | Tool::PainterlyBrush
            | Tool::ParallelDimension
            | Tool::Connector => self.tools2_input(response, p, mods),
            Tool::Blend | Tool::Smooth | Tool::Smear | Tool::Twirl => {
                self.effects_input(response, p, mods)
            }
            Tool::DropShadow => {
                let mut first = false;
                if response.drag_started_by(PointerButton::Primary) {
                    // The press point, not where the drag was noticed.
                    let press = response
                        .ctx
                        .input(|i| i.pointer.press_origin())
                        .map(|o| self.view.to_page(o))
                        .unwrap_or(p);
                    if let Some(handle) = self.shadow_handle_at(press) {
                        self.drag = Drag::ShadowHandle {
                            handle,
                            grab: Vec2::ZERO,
                            begun: false,
                        };
                    } else if self.shadow_on_line(press) {
                        // On the line between the handles: the whole
                        // shadow moves with the pointer.
                        if let Some((_, sh, b)) = self.selected_shadow() {
                            self.drag = Drag::ShadowLine {
                                press,
                                end: sh.end_point(b),
                                begun: false,
                            };
                        }
                    } else if let Some(grab) = self.grab_shadow(press) {
                        // On the shadow itself: it moves with the pointer.
                        self.drag = Drag::ShadowHandle {
                            handle: crate::shadow_tool::ShadowHandle::End,
                            grab,
                            begun: false,
                        };
                    } else if let Some((id, _)) = self.shadow_drag_start(press) {
                        // On an object or just outside its edge. A press
                        // on one of several selected objects keeps them
                        // all: each takes the shadow (#2218).
                        if !self.selection.contains(&id) {
                            self.select(vec![id]);
                        }
                        self.drag = Drag::Shadow {
                            shape: id,
                            start: press,
                        };
                        first = true;
                    }
                }
                if response.dragged_by(PointerButton::Primary) {
                    match self.drag.clone() {
                        Drag::Shadow { shape, start } => {
                            self.drag_new_shadow(shape, start, p, first);
                            self.drag = Drag::Shadow { shape, start };
                        }
                        Drag::ShadowHandle {
                            handle,
                            grab,
                            begun,
                        } => {
                            self.drag_shadow_handle(handle, p + grab, begun);
                            self.drag = Drag::ShadowHandle {
                                handle,
                                grab,
                                begun: true,
                            };
                        }
                        Drag::ShadowLine { press, end, begun } => {
                            self.drag_shadow_line(press, end, p, mods.ctrl || mods.command, begun);
                            self.drag = Drag::ShadowLine {
                                press,
                                end,
                                begun: true,
                            };
                        }
                        _ => {}
                    }
                }
                if response.clicked_by(PointerButton::Primary) {
                    if self.shadow_handle_at(p).is_some() || self.shadow_on_line(p) {
                        return;
                    }
                    match self.pick_at(p) {
                        Some(id) => self.select(vec![id]),
                        None => self.select(Vec::new()),
                    }
                }
            }
            Tool::Transparency => {
                // The on-page slider under the selection (an option,
                // #6412): a click or a drag on it sets the amount; it wins
                // over the rest.
                let at = self.view.to_screen(p);
                if response.drag_started_by(PointerButton::Primary) {
                    let press = response.ctx.input(|i| i.pointer.press_origin()).unwrap_or(at);
                    self.transparency_slider_drag = self.transparency_slider_at(press).is_some();
                }
                if self.transparency_slider_drag {
                    if response.dragged_by(PointerButton::Primary) || response.drag_started() {
                        let amount = self.transparency_slider_amount(at);
                        self.set_object_transparency(amount);
                    }
                    if response.drag_stopped() {
                        self.transparency_slider_drag = false;
                    }
                    return;
                }
                if response.clicked_by(PointerButton::Primary) {
                    if let Some(amount) = self.transparency_slider_at(at) {
                        self.set_object_transparency(amount);
                        return;
                    }
                }
                // The mask's nodes, as the Interactive Fill tool edits a
                // fill's: a double click on the line adds a node, on a node
                // removes it; a drag moves the start, the end, the skew, a
                // node or a midpoint slider (#448).
                if response.double_clicked_by(PointerButton::Primary) {
                    match self.fountain_handle_at(p) {
                        Some(crate::fill_tool::FountainHandle::Stop(i)) => {
                            self.remove_fountain_stop(i);
                            return;
                        }
                        Some(_) => return,
                        None => {
                            if let Some(t) = self.fountain_line_at(p) {
                                self.add_fountain_stop(t);
                                return;
                            }
                        }
                    }
                }
                if response.drag_started_by(PointerButton::Primary) {
                    // A node, a slider, or the line (the whole mask moves).
                    let press = response
                        .ctx
                        .input(|i| i.pointer.press_origin())
                        .map(|o| self.view.to_page(o))
                        .unwrap_or(p);
                    if self.begin_fountain_drag(p, press) {
                        return;
                    }
                    // The selection takes the mask; an unselected object
                    // pressed outside it is picked and takes it (#1661).
                    // In the Uniform way a drag lays no gradient, unless
                    // the tool does both ways (#4809).
                    if self.transparency_uniform_mode && !self.settings.one_transparency_tool {
                        return;
                    }
                    if let Some(shape) = self.transparency_drag_target(p) {
                        // The mask's start snaps (#2004).
                        let start = self.snap_point(p);
                        self.drag = Drag::FillGradient {
                            shape,
                            start,
                            current: start,
                        };
                    }
                }
                if response.dragged_by(PointerButton::Primary) {
                    if self.fountain_drag_to(p, mods.ctrl || mods.command || mods.shift) {
                        return;
                    }
                    self.fill_gradient_drag_to(p, mods);
                }
                if response.clicked() {
                    if let Some(h) = self.fountain_handle_at(p) {
                        if let Some(i) = self.fountain_stop_of(h) {
                            self.fill_node = Some(i);
                        }
                        return;
                    }
                    if self.fountain_line_at(p).is_some() {
                        return;
                    }
                    match self.hit_test(p) {
                        Some(id) => {
                            if !self.selection.contains(&id) {
                                self.select(vec![id]);
                            }
                            // The Uniform way: the click makes the whole
                            // object (the selection it is in) evenly
                            // transparent by the bar's amount.
                            if self.transparency_uniform_mode {
                                self.tool_uniform_transparency();
                            } else if self.settings.one_transparency_tool
                                && !self.has_transparency(id)
                            {
                                // The tool doing both ways: a click on an
                                // object without transparency makes it
                                // evenly transparent; one that has a mask
                                // keeps it (#4809).
                                self.tool_uniform_transparency();
                            }
                        }
                        None => self.select(Vec::new()),
                    }
                }
            }
            Tool::Eraser => {
                // Drag erases a band; a click erases a dot (double-click
                // on an object deletes it whole).
                if response.double_clicked_by(PointerButton::Primary) {
                    if let Some(id) = self.hit_test(p) {
                        self.run(Command::DeleteShapes { shapes: vec![id] });
                        self.selection.retain(|s| *s != id);
                    }
                } else if response.drag_started_by(PointerButton::Primary) {
                    self.drag = Drag::Freehand { points: vec![p] };
                    // A pen's pressure sets the width along the drag (#883).
                    self.pen_stroke = crate::pen::PenStroke::start(self.pen_pressure);
                } else if response.dragged_by(PointerButton::Primary) {
                    if let Drag::Freehand { points } = &mut self.drag {
                        if points
                            .last()
                            .map(|l| (*l - p).hypot() > 0.3)
                            .unwrap_or(true)
                        {
                            points.push(p);
                            let n = points.len();
                            self.pen_stroke.record(n, self.pen_pressure);
                        }
                    }
                } else if response.clicked_by(PointerButton::Primary) {
                    self.erase_along(&[p]);
                }
            }
            _ => {
                if response.clicked() {
                    self.status = crate::i18n::trf(
                        "status.tool_not_implemented",
                        &[("t", &self.tool.name())],
                    );
                }
            }
        }

        if response.drag_stopped_by(PointerButton::Primary) {
            self.end_drag();
        }
    }

    fn pick_input(&mut self, response: &Response, p: Point, screen: egui::Pos2, mods: Modifiers) {
        // Options > Tools > Table (#6359): a click on a table's row or
        // column pointer, just outside its left or top edge, selects the
        // row or column with the Table tool.
        if response.clicked_by(PointerButton::Primary) && self.handle_at(screen).is_none() {
            if let Some((id, h)) = self.any_table_header_at(p) {
                self.set_tool(crate::tools::Tool::Table);
                self.select(vec![id]);
                self.table_header_select(id, h, mods.shift);
                return;
            }
        }
        // Ctrl+click on a table chooses the cell under the pointer, and
        // with a cell chosen Shift+click adds another; any other click
        // lets the cells go (#2434).
        if response.clicked_by(PointerButton::Primary) {
            use crate::table_tool::CellPick;
            let chosen = self.table_edit.is_some();
            let how = if mods.command || mods.ctrl {
                Some(CellPick::One)
            } else if mods.shift && chosen {
                Some(CellPick::Toggle)
            } else {
                None
            };
            if how.is_some_and(|h| self.handle_at(screen).is_none() && self.pick_table_cell(p, h)) {
                return;
            }
            self.table_edit = None;
            // Ctrl+click on a live fill chooses it on its own (#4300);
            // any other click lets it go.
            if (mods.command || mods.ctrl)
                && !mods.shift
                && self.handle_at(screen).is_none()
                && self.pick_live_fill(p)
            {
                return;
            }
            self.live_fill_pick = None;
        }
        // A press on a frame's flow tab: where its text flows on is the
        // next click (#371).
        if response.clicked_by(PointerButton::Primary)
            || response.drag_started_by(PointerButton::Primary)
        {
            // A handle comes first: the tab never takes a drag of one.
            // A drag from the tab ends where the text flows.
            let from_tab = response.drag_started_by(PointerButton::Primary);
            if self.handle_at(screen).is_none() {
                if let Some(id) = self.flow_tab_at(screen) {
                    self.start_text_link(id);
                    self.text_link_from_tab = from_tab;
                    return;
                }
                if let Some(id) = self.flow_in_tab_at(screen) {
                    self.start_text_link_in(id);
                    self.text_link_from_tab = from_tab;
                    return;
                }
            }
        }
        // Resting over the selection (not over a handle or the centre of
        // rotation), the pointer shows the snap point or edge a drag
        // would carry, with its name.
        if matches!(self.drag, Drag::None)
            && response.hovered()
            && self.handle_at(screen).is_none()
            && !self.pivot_at(screen)
        {
            if let Some(t) = self.selection_hover_target(p) {
                self.snap_mark.set(Some(t));
            }
        }
        if response.drag_started_by(PointerButton::Primary) {
            self.drag_copy = false;
            // Editing a symmetry: its mirror lines move or turn.
            if self.symmetry_edit.is_some() && self.symmetry_press(p) {
                return;
            }
            // A live fit's spacing or turn handle.
            if self.begin_live_fit_handle(p) {
                return;
            }
            // A Grid effect's handles: its gaps and how many cells.
            if self.grid_press(p) {
                return;
            }
            // The document grid's axis controls (#4395).
            if self.grid_axis_press(p) {
                return;
            }
            // Rotate mode: the centre of rotation moves.
            if self.pivot_at(screen) {
                self.drag = Drag::Pivot;
                return;
            }
            if !self.rotate_mode && self.start_tracked_node_drag(p) {
                return;
            }
            if let Some(h) = self.handle_at(screen) {
                let b = self.selection_bounds().unwrap_or(Rect::ZERO);
                if self.rotate_mode {
                    if h.is_corner() {
                        let c = self.rotation_center().unwrap_or(b.center());
                        let a = (p - c).atan2();
                        self.drag = Drag::Rotate {
                            center: c,
                            start_angle: a,
                            current_angle: a,
                            grab: None,
                            start_radius: (p - c).hypot(),
                            scale: 1.0,
                        };
                    } else {
                        self.drag = Drag::Skew {
                            handle: h,
                            start_bounds: b,
                            start: p,
                            current: p,
                            mods: crate::app::HandleMods::of(mods),
                        };
                    }
                } else {
                    self.start_handle_scale(h, b, p, mods);
                }
                // The drag starts once the pointer has gone a few pixels
                // from the press: the handle catches up with it now, not
                // in one jump at the next move (#383).
                if let Some(now) = self.pointer_page {
                    self.pick_drag_to(now, mods);
                }
                return;
            }
            // Rotate mode: a node of the selection (a midpoint, a quadrant)
            // turns it about the centre of rotation, carried onto other
            // objects' points and edges (#933).
            if !mods.shift && self.start_grab_turn(p) {
                return;
            }
            // The centre mark moves the selection, whatever lies under it.
            if self.center_mark_at(screen) && !mods.shift {
                self.start_move(p);
                return;
            }
            // Guidelines lie above the layers: one over an object that is
            // not selected takes the press (#2640); over the selection the
            // press moves it. The rotation handles of a guideline in rotate
            // mode win over objects.
            // Shift with objects selected adds objects only: a guideline
            // under the pointer is passed over, so a slip onto one does not
            // drop the selection being built (#5168).
            let guide_ok = !(mods.shift && !self.selection.is_empty());
            if guide_ok && self.guide_wins_press(p) && self.press_guide(p, mods.shift) {
                return;
            }
            // Ctrl takes the object inside a group, unless the press is on
            // what is selected already (Ctrl then keeps the move straight);
            // an object chosen inside a group moves alone (#849).
            // Alt starts a selection by touching anywhere, also over an
            // object, selected or not (the object in front of a hidden
            // one, a background under the objects to pick), as a press
            // beside it would; a drag moves the selection without Alt
            // (#1341, #1350).
            let hit = if mods.alt {
                None
            } else {
                self.press_target(p, mods.ctrl)
            };
            match hit {
                Some(id) => {
                    // A drag on the chosen drop shadow, away from its
                    // object, moves the shadow: its box has no handles
                    // to resize it, the shadow itself is what moves
                    // (#2711).
                    if !mods.shift && self.start_picked_shadow_move(id, p) {
                        return;
                    }
                    if mods.shift {
                        if !self.selection.contains(&id) {
                            self.select_add(id);
                        }
                    } else if !self.selection.contains(&id) {
                        // A press on a blend's steps drags the whole
                        // blend (#2692).
                        let whole = if mods.ctrl {
                            vec![id]
                        } else {
                            self.whole_blend_at(id, p)
                        };
                        self.select(whole);
                    }
                    self.start_move(p);
                }
                None => {
                    if !mods.shift {
                        self.select(Vec::new());
                    }
                    self.deselect_guides();
                    self.drag = if self.tool == Tool::FreeformPick {
                        Drag::Lasso {
                            points: vec![p],
                            touching: mods.alt != self.settings.marquee_touching,
                            toggle: mods.shift,
                        }
                    } else {
                        Drag::Marquee {
                            start: p,
                            current: p,
                            touching: mods.alt != self.settings.marquee_touching,
                            toggle: mods.shift,
                        }
                    };
                }
            }
        }
        // The frame of the release counts its move too (#4462).
        let last_move = response.drag_stopped_by(PointerButton::Primary)
            && self.pointer_moved_this_frame(response);
        if response.dragged_by(PointerButton::Primary) || last_move {
            if matches!(self.drag, Drag::NodeMove { .. }) {
                self.node_move_to(p, mods);
                if !last_move {
                    return;
                }
            } else {
                self.note_drop_keys(&response.ctx);
                self.pick_drag_to(p, mods);
            }
        }
        self.stamp_on_space(response);
        // The second click of a double click on the middle of the selection
        // is the double click's alone: as a click on the centre it turned
        // the rotate handles on, and the double click was never looked at.
        let double_on_centre = response.double_clicked_by(PointerButton::Primary)
            && self.handle_at(screen).is_none()
            && (self.pivot_at(screen) || self.center_mark_at(screen));
        if response.clicked_by(PointerButton::Primary) && !double_on_centre {
            // A click on the centre of rotation keeps rotate mode.
            if self.handle_at(screen).is_some() || self.pivot_at(screen) {
                return;
            }
            // Editing a symmetry: a click on a mirror line shows or hides
            // the handles that turn the lines.
            if self.symmetry_edit.is_some() && self.symmetry_click(p) {
                return;
            }
            // A click on the centre mark: like a click on the selection.
            if self.center_mark_at(screen) && !mods.shift && !mods.alt {
                self.toggle_rotate_mode();
                return;
            }
            // A guideline over an object takes the click as it takes the
            // press, unless the object is selected (#3424).
            // Shift with objects selected passes guidelines over (#5168).
            let guide_ok = !(mods.shift && !self.selection.is_empty());
            if !guide_ok && self.pick_guide_at(p).is_some() && self.pick_at(p).is_none() {
                // Nothing but the guideline there: the selection stays.
                return;
            }
            if guide_ok && self.guide_wins_press(p) && self.click_guide(p, mods.shift) {
                // The second click of a double click: the Guidelines panel
                // on it. The click took the guideline and the double click
                // further down was never reached, so it only selected the
                // guideline (#3008).
                if response.double_clicked_by(PointerButton::Primary) && !mods.shift {
                    if let Some(i) = self.pick_guide_at(p) {
                        self.open_guide_properties(i);
                    }
                }
                return;
            }
            self.deselect_guides();
            // Alt digs: the object beneath the selected one there, or,
            // with none of the selection under the pointer, beneath the
            // topmost one (the hidden object behind the one clicked,
            // #1350); after the bottom one, the top again (with Ctrl
            // among the objects inside groups).
            // Alt+click on a clip frame: the object of its contents under
            // the pointer, without editing the frame (#4470); Alt+click
            // again digs on as below.
            // Alt+click on one of several selected objects marks it as
            // the key object, which stays put when aligning and spacing
            // (#5033); a second Alt+click on it clears the mark.
            if mods.alt && !mods.ctrl && !mods.shift && self.selection.len() >= 2 {
                let top = self.pick_at(p);
                if let Some(id) = top.filter(|id| self.selection.contains(id)) {
                    if self.toggle_key_object(id) {
                        return;
                    }
                }
            }
            if mods.alt && !mods.ctrl && !mods.shift {
                if let Some(id) = self.clip_content_at(p) {
                    self.select(vec![id]);
                    return;
                }
            }
            if mods.alt {
                let hits = self.hits_at(p, mods.ctrl);
                if !hits.is_empty() {
                    let from = match self.selection.as_slice() {
                        [one] => hits.iter().position(|h| h == one),
                        _ => None,
                    };
                    let id = hits[(from.unwrap_or(0) + 1) % hits.len()];
                    if mods.shift {
                        self.select_add(id);
                    } else {
                        self.select(vec![id]);
                    }
                    return;
                }
            }
            // Editing a clip frame's contents: a Ctrl+click off them
            // finishes (#1337).
            if mods.ctrl && !mods.shift && self.ctrl_click_finishes_clip_edit(p) {
                self.finish_clip_frame_edit();
                return;
            }
            // Ctrl+click on a clip frame: editing its contents (#982).
            if mods.ctrl && !mods.shift && self.ctrl_click_edits_clip_frame(p) {
                return;
            }
            // Ctrl: one group level further in.
            let hit = if mods.ctrl {
                self.hit_test_step(p)
            } else {
                self.pick_at(p)
            };
            // A plain click on a live fill, away from the group's lines,
            // chooses that fill as an object of its own would be: its
            // group selected, the fill marked, a colour going to it alone
            // (#5064; before, only Ctrl+click did, #4300).
            if !mods.shift
                && !mods.ctrl
                && hit.is_some_and(|id| self.has_live_paint(id))
                && self.pick_live_fill(p)
            {
                if hit.is_some_and(|id| self.selection == [id]) {
                    return;
                }
                self.live_fill_pick = None;
            }
            match hit {
                Some(id) if mods.shift => {
                    if let Some(i) = self.selection.iter().position(|s| *s == id) {
                        self.selection.remove(i);
                        self.rotate_mode = false;
                    } else {
                        self.select_add(id);
                    }
                }
                Some(id) if !mods.ctrl && self.hit_test(p) != Some(id) => {
                    // On the drop shadow, away from the object: the shadow
                    // alone (#2545).
                    self.pick_shadow(id);
                }
                Some(id) => {
                    // On a blend's steps: the whole blend (#2692).
                    let whole = if mods.ctrl {
                        vec![id]
                    } else {
                        self.whole_blend_at(id, p)
                    };
                    if self.picked_shadow() == Some(id) {
                        // The object of the chosen shadow: the object.
                        self.select(whole);
                    } else if whole.iter().all(|w| self.selection.contains(w))
                        && !(whole.len() == 1 && self.selection_is_whole_blend())
                    {
                        // A click on what is selected: toggle the rotate and
                        // skew handles.
                        self.toggle_rotate_mode();
                    } else {
                        self.select(whole);
                    }
                }
                None => self.select(Vec::new()),
            }
        }
        if response.double_clicked_by(PointerButton::Primary) {
            // The centre of rotation, where it was moved to, goes back to
            // the middle. In the middle already it is no reason to stop:
            // the first click of a double click on a selected group shows
            // it under the pointer, and a double click on the middle of a
            // group (a text, a curve) did nothing.
            if self.pivot_at(screen) && self.moved_rotation_center().is_some() {
                self.reset_pivot();
                return;
            }
            // Options > Text > Paragraph Text: a double click on the
            // bottom handle of one paragraph text fits its frame to the
            // text (#5477).
            if self.settings.text_fit_frame_double_click
                && self.selection.len() == 1
                && self.handle_at(screen) == Some(Handle::S)
            {
                let id = self.selection[0];
                if self.fit_frame_to_text(id) {
                    return;
                }
            }
            // A drop shadow (away from its object, or over one it draws
            // above): the Drop Shadow tool on its object.
            if let Some(id) = self.pick_at(p).filter(|id| Some(*id) != self.hit_test(p)) {
                self.select(vec![id]);
                self.edit_shadow();
                return;
            }
            // The page border or its shadow: the page size options.
            let on_frame = response
                .interact_pointer_pos()
                .is_some_and(|s| crate::canvas::on_page_frame(self, s));
            if on_frame && self.hit_test(p).is_none() {
                self.open_page_options();
                return;
            }
            // A guideline where no object is: the Guidelines panel on it.
            if self.hit_test(p).is_none() {
                if let Some(i) = self.pick_guide_at(p) {
                    self.open_guide_properties(i);
                    return;
                }
            }
            // Focus mode: a double click on an empty place outside the
            // object in focus leaves focus mode (#4322). A double click
            // on a group (a Combine Live result is one) went into focus
            // mode, and clicks outside it did nothing to bring it back.
            if self.hit_test(p).is_none() {
                if let Some(f) = self.focus_shape_on_page() {
                    if !self.shape_hit(&f, p, self.object_pick_tol()) {
                        self.exit_focus();
                        self.select(Vec::new());
                        return;
                    }
                }
            }
            if let Some(id) = self.hit_test(p) {
                // An embedded file's object: the file opens in its
                // program (#4491).
                let top = self.doc().top_level_of(id).unwrap_or(id);
                if self.clip_frame_edit.is_none() && self.open_embedded(top) {
                    return;
                }
                // An object with a symmetry (or inside one): editing the
                // symmetry, as in the reference program.
                if self.symmetry_edit.is_none() {
                    let top = self.doc().top_level_of(id).unwrap_or(id);
                    let has = self.doc().find_shape(top).is_some_and(|s| {
                        s.effects
                            .iter()
                            .any(|e| matches!(e, tracedraw_core::live::Effect::Symmetry { .. }))
                    });
                    if has {
                        self.select(vec![top]);
                        self.edit_symmetry();
                        return;
                    }
                }
                // A dimension's label: editing it in place (#644).
                if self.edit_dimension_label_at(p) {
                    return;
                }
                // A symbol instance: editing its symbol's objects in
                // place (#1980).
                if self.clip_frame_edit.is_none()
                    && self
                        .doc()
                        .find_shape(id)
                        .is_some_and(|s| matches!(s.kind, ShapeKind::SymbolInstance { .. }))
                {
                    self.edit_symbol_instance(id);
                    return;
                }
                // A picture: editing its pixels in place.
                if self.clip_frame_edit.is_none()
                    && self
                        .doc()
                        .find_shape(id)
                        .is_some_and(|s| matches!(s.kind, ShapeKind::Bitmap { .. }))
                    && self.edit_bitmap_inside(id)
                {
                    return;
                }
                // A group bent by an envelope holding a blend: the blend's
                // options, the group in focus (#3968).
                if self.edit_bent_blend(id) {
                    return;
                }
                // A blend's steps, or the group of a blend and its path:
                // the Blend tool on the whole blend, its acceleration
                // guide showing (#5039).
                if self.edit_blend_on_double_click(id, p) {
                    return;
                }
                // A group or clip frame: into focus mode.
                if self.focus_on_double_click(id) {
                    self.focus_on(id);
                    // The part under the pointer comes selected (#2157):
                    // the double click left nothing selected, as if it
                    // had only deselected the object.
                    if let Some(part) = self.hit_test(p).filter(|part| *part != id) {
                        self.select(vec![part]);
                    }
                    return;
                }
                if let Some(s) = self.doc().find_shape(id).cloned() {
                    if matches!(s.kind, ShapeKind::Text { .. }) {
                        // Straight into editing that text, the caret where
                        // the double click was (#5884); it went to the end.
                        self.select(vec![id]);
                        self.edit_selected_text();
                        if let Some(idx) = self.text_hit_char(p) {
                            self.text_set_caret_at(idx, false);
                        }
                    } else {
                        self.select(vec![id]);
                        self.set_tool(Tool::Shape);
                    }
                }
            }
        }
    }

    /// A Pick tool drag goes on with the pointer at `p` (page) and the
    /// modifier keys `mods`.
    /// W and K held while the selection is moved: what a drop on a clip
    /// frame does (they are not tool shortcuts then).
    fn note_drop_keys(&mut self, ctx: &egui::Context) {
        if matches!(self.drag, Drag::Move { .. }) {
            // Windows standard keys: Ctrl held at the drop leaves the
            // original (#1436).
            self.ctrl_copy = self.settings.pick_windows_keys
                && ctx.input(|i| i.modifiers.ctrl || i.modifiers.command);
            // Alt adds to the frame as W does (#1337).
            self.drop_keys =
                ctx.input(|i| (i.key_down(Key::W) || i.modifiers.alt, i.key_down(Key::K)));
            // W itself (not Alt, which copies the fill onto an object):
            // any closed object takes the selection as a new clip frame.
            self.drop_new_frame = ctx.input(|i| i.key_down(Key::W));
            // Alt copies the fill onto the object the selection is let go
            // over, Alt+Shift its outline (discussion #2066).
            let m = ctx.input(|i| i.modifiers);
            self.drop_colour = match (m.alt, m.shift) {
                (true, true) => Some(crate::drop_menu::DropAction::CopyOutline),
                (true, false) => Some(crate::drop_menu::DropAction::CopyFill),
                _ => None,
            };
        }
    }

    fn pick_drag_to(&mut self, p: Point, mods: Modifiers) {
        // The Windows standard keys (Options > Tools > Pick, #1436).
        let mods = self.pick_mods(mods);
        if let Drag::Scale {
            mods: scale_mods, ..
        } = &mut self.drag
        {
            *scale_mods = crate::app::HandleMods::of(mods);
        }
        if let Drag::ShadowHandle {
            handle,
            grab,
            begun,
        } = self.drag.clone()
        {
            // The chosen drop shadow dragged with the Pick tool (#2711).
            self.drag_shadow_handle(handle, p + grab, begun);
            self.drag = Drag::ShadowHandle {
                handle,
                grab,
                begun: true,
            };
            return;
        }
        if matches!(self.drag, Drag::SymmetryLines { .. }) {
            self.symmetry_drag_to(p, mods.ctrl || mods.command);
            return;
        }
        if matches!(self.drag, Drag::FitPathHandle(_)) {
            self.live_fit_handle_drag_to(p, mods.ctrl || mods.command);
            return;
        }
        if matches!(self.drag, Drag::GridHandle { .. }) {
            self.grid_drag_to(p);
            return;
        }
        if matches!(self.drag, Drag::GridAxis { .. }) {
            self.grid_axis_drag_to(p, mods.shift);
            return;
        }
        if matches!(
            self.drag,
            Drag::MoveGuide { .. } | Drag::RotateGuide { .. } | Drag::GuidePivot
        ) {
            // Shift held turns a guideline to any angle, not whole
            // degrees (#5847).
            if mods.shift
                && self.settings.guide_rotate_shift_free
                && matches!(self.drag, Drag::RotateGuide { .. })
            {
                self.rotate_guide_to(p, false);
            } else {
                self.drag_guide_to(p);
            }
            return;
        }
        // Once the pointer has left the snapping radius of where the move
        // began, the selection's start geometry attracts it (#1765); not
        // before, or every move begun on a node would stick to it.
        let away = match &self.drag {
            Drag::Move {
                start,
                start_geometry: None,
                ..
            } => {
                self.snap_enabled()
                    && self.snap.objects
                    && (p - *start).hypot() > self.snap_tolerance()
            }
            // A scale handle likewise, once the point it stands for has
            // left where it started (#3074).
            Drag::Scale {
                handle,
                start_bounds,
                grab,
                start_geometry: None,
                frame: None,
                ..
            } => {
                self.snap_enabled()
                    && self.snap.objects
                    && (p - *grab - handle_point(*start_bounds, *handle)).hypot()
                        > self.snap_tolerance()
            }
            _ => false,
        };
        if away {
            let g = std::rc::Rc::new(self.selection_start_geometry());
            if let Drag::Move { start_geometry, .. } | Drag::Scale { start_geometry, .. } =
                &mut self.drag
            {
                *start_geometry = Some(g);
            }
        }
        let snapped_move = match &self.drag {
            Drag::Move {
                start,
                start_bounds,
                source,
                start_geometry,
                ..
            } => {
                // The pointer's way since the press, snapped; Ctrl (Cmd
                // on macOS) or Shift keeps it horizontal or vertical,
                // whichever is longer (#2480: Shift snapped it to objects
                // instead). Alt+Shift copies an outline on the drop, so
                // Shift with Alt does not.
                let mut d = p - *start;
                let straight = mods.ctrl || mods.command || (mods.shift && !mods.alt);
                let axis = straight.then_some(d.x.abs() >= d.y.abs());
                match axis {
                    Some(true) => d.y = 0.0,
                    Some(false) => d.x = 0.0,
                    None => {}
                }
                let mut t =
                    self.snap_move_from(*source, *start_bounds, d, start_geometry.as_deref());
                match axis {
                    Some(true) => t.y = 0.0,
                    Some(false) => t.x = 0.0,
                    None => {}
                }
                Some((p, t))
            }
            _ => None,
        };
        // Handles snap to other objects, guidelines, the grid and the
        // page, never to the selection's own points: the point of the box
        // a scale or skew handle stands for. The pointer turning the
        // selection (unless Ctrl turns it in steps) snaps to points only
        // (#933, see `snap_turn_point`).
        // A scale handle's moving side also stops on the points and lines
        // of other objects it meets, and a corner keeping the proportions
        // follows the axis that snapped (#2004).
        let mut scale_snapped = (false, false);
        let snapped_handle = match &self.drag {
            // A turned object's own box: the pointer in its space, not
            // snapped (#4535).
            Drag::Scale {
                grab,
                frame: Some(f),
                ..
            } => f.inverse() * p - *grab,
            Drag::Scale { grab, .. } => {
                let (q, axes) = self.snap_scale_handle(p - *grab);
                scale_snapped = axes;
                q
            }
            Drag::Skew {
                handle,
                start_bounds,
                start,
                ..
            } => {
                let grab = *start - handle_point(*start_bounds, *handle);
                self.snap_point_excluding(p - grab, &self.selection) + grab
            }
            Drag::Rotate {
                center,
                grab: Some(g),
                ..
            } if !mods.ctrl => self.snap_turn_grab(*center, *g, p, &self.selection),
            Drag::Rotate { .. } if !mods.ctrl => self.snap_turn_point(p, &self.selection),
            _ => p,
        };
        match &mut self.drag {
            Drag::AlongPath { current, .. } => *current = p,
            Drag::Move { last, total, .. } => {
                if let Some((np, nt)) = snapped_move {
                    *last = np;
                    *total = nt;
                }
                // Over a clip frame that is not being moved: a drop
                // target (W adds to it, K replaces its contents).
                self.drop_frame = self.frame_under_pointer(p);
                // With Alt (Alt+Shift) held: the object that would take
                // the fill (outline), looked for only then.
                self.drop_colour_target = if self.drop_colour.is_some() {
                    let moving = self.selection.clone();
                    self.hit_test_where(p, |id| moving.contains(&id))
                } else {
                    None
                };
            }
            Drag::Marquee {
                start,
                current,
                touching,
                ..
            } => {
                // Ctrl keeps the marquee square.
                let mut q = p;
                if mods.ctrl || mods.command {
                    let d = p - *start;
                    let side = d.x.abs().max(d.y.abs());
                    q = *start + Vec2::new(side * d.x.signum(), side * d.y.signum());
                }
                *current = q;
                *touching = mods.alt != marquee_touches(&self.settings, *start, q);
            }
            Drag::Lasso {
                points, touching, ..
            } => {
                // Ctrl keeps the freehand selection a rectangle.
                if (mods.ctrl || mods.command) && !points.is_empty() {
                    let s = points[0];
                    *points = vec![s, Point::new(p.x, s.y), p, Point::new(s.x, p.y)];
                } else {
                    points.push(p);
                }
                *touching = mods.alt != self.settings.marquee_touching;
            }
            Drag::Scale {
                current, snapped, ..
            } => {
                // The handle snaps to other objects, guidelines, the grid
                // and the page, and to where the selection stood once away
                // from its start (#3074), never to the selection as it
                // changes.
                *current = snapped_handle;
                *snapped = scale_snapped;
            }
            Drag::Skew {
                current, mods: m, ..
            } => {
                *current = snapped_handle;
                *m = crate::app::HandleMods::of(mods);
            }
            Drag::Pivot => {
                // It snaps: a corner of the selection, a node, the grid.
                let q = self.snap_pivot(p);
                self.set_pivot(q);
            }
            Drag::Rotate {
                center,
                start_angle,
                current_angle,
                start_radius,
                scale,
                ..
            } => {
                let mut a = (snapped_handle - *center).atan2();
                // Ctrl turns in steps of the constrain angle.
                if mods.ctrl {
                    let step = self.settings.constrain_angle.max(0.1).to_radians();
                    a = *start_angle + ((a - *start_angle) / step).round() * step;
                }
                *current_angle = a;
                // Shift scales while turning, keeping the proportions:
                // the pointer's distance from the centre against where
                // the turn started (#3772).
                *scale = rotate_drag_scale(mods.shift, *start_radius, (p - *center).hypot());
            }
            _ => {}
        }
    }

    fn shape_input(&mut self, response: &Response, p: Point, mods: Modifiers) {
        // A dividing line of the selected table resizes its rows and
        // columns, as with the Table tool (#4686).
        if self.shape_tool_table_drag(response, p) {
            return;
        }
        // On a table a click chooses the cell under the pointer, with
        // Ctrl one more or less and with Shift the block from the active
        // cell, as the Table tool chooses them (which edits the text on
        // a plain click); a click anywhere else lets the cells go
        // (#2436).
        if response.clicked_by(PointerButton::Primary) {
            use crate::table_tool::CellPick;
            let how = if mods.command || mods.ctrl {
                CellPick::Toggle
            } else if mods.shift {
                CellPick::Range
            } else {
                CellPick::One
            };
            if self.pick_table_cell(p, how) {
                return;
            }
            self.table_edit = None;
        }
        self.shape_tool_input(response, p, mods);
    }

    /// The table under page point `p`, if any.
    fn table_at(&self, p: Point) -> Option<ShapeId> {
        let id = self.hit_test(p)?;
        let (_, s) = self.doc().shape(id).ok()?;
        matches!(s.kind, ShapeKind::Table(_)).then_some(id)
    }

    fn text_input(&mut self, response: &Response, p: Point, mods: Modifiers) {
        // A drag selecting the characters of a table cell (#5484).
        if let Some(d) = self.table_ui.drag {
            let primary_down = response.ctx.input(|i| i.pointer.primary_down());
            let tf = self
                .doc()
                .shape(d.shape)
                .map(|(_, s)| s.transform)
                .unwrap_or(Affine::IDENTITY);
            if response.dragged_by(PointerButton::Primary) || response.drag_stopped_by(PointerButton::Primary) {
                self.table_drag_to(tf.inverse() * p);
            }
            if response.drag_stopped_by(PointerButton::Primary) || !primary_down {
                self.table_drag_end();
            }
            return;
        }
        // A frame's flow tabs link frames with the Text tool as with the
        // Pick tool: a click on one, then a click where the text flows,
        // or a drag from it there (#1914).
        if response.clicked_by(PointerButton::Primary)
            || response.drag_started_by(PointerButton::Primary)
        {
            let screen = self.view.to_screen(p);
            let from_tab = response.drag_started_by(PointerButton::Primary);
            if self.press_flow_tab(screen, from_tab) {
                return;
            }
        }
        // Inside the text being edited, the pointer places the caret and
        // drags a selection; elsewhere it starts a new text or edits
        // another one.
        // Looked up only when the button acts (a dimension's label is
        // inside its group, #644).
        let acts = response.drag_started_by(PointerButton::Primary)
            || response.clicked_by(PointerButton::Primary)
            || response.double_clicked_by(PointerButton::Primary);
        // On a table the Text tool edits the text of the cell under the
        // pointer, as the Table tool does (#2438).
        if acts && !response.double_clicked_by(PointerButton::Primary) {
            if let Some(id) = self.table_at(p) {
                if self.text_edit.is_some() {
                    self.finish_text();
                }
                let tf = self
                    .doc()
                    .shape(id)
                    .map(|(_, s)| s.transform)
                    .unwrap_or(Affine::IDENTITY);
                let local = tf.inverse() * p;
                let extend = mods.shift && self.table_edit.as_ref().is_some_and(|e| e.shape == id);
                if extend {
                    self.table_range_to(id, local);
                } else if response.drag_started_by(PointerButton::Primary) {
                    // A drag selects the characters of the cell (#5484).
                    self.table_text_drag_begin(id, local);
                } else {
                    self.table_click(id, local, false);
                }
                self.select(vec![id]);
                self.drag = Drag::None;
                return;
            }
            // Anywhere else the cell being edited lets go.
            self.table_edit = None;
        }
        // Off the text being edited the pointer shows where a new text
        // would snap, as the drawing tools show it (#6581).
        if matches!(self.drag, Drag::None)
            && !acts
            && !response.dragged()
            && self.text_edit.is_none()
            && self.snap_enabled()
        {
            let _ = self.snap_point(p);
        }
        let on_edited = acts
            && self
                .text_edit
                .as_ref()
                .map(|te| te.shape)
                .filter(|id| {
                    let hit = self.hit_test(p);
                    hit == Some(*id)
                        || self.dimension_label_at(p) == Some(*id)
                        || hit.and_then(|h| self.text_inside_at(h, p)) == Some((*id, false))
                })
                .is_some();
        if response.drag_started_by(PointerButton::Primary) {
            if on_edited {
                let hit = self.text_hit_char(p);
                // A press on the selected characters takes them along
                // (#5609, Options > Edit, off at first).
                let taken = hit.filter(|_| !mods.shift).and_then(|idx| self.text_drag_range(idx));
                if let (Some(range), Some(to)) = (taken, hit) {
                    self.drag = Drag::TextMove {
                        range,
                        to,
                        moved: false,
                    };
                } else {
                    if let Some(idx) = hit {
                        self.text_set_caret_at(idx, mods.shift);
                    }
                    self.drag = Drag::TextSelect;
                }
            } else if self.begin_text_edit_at(p) {
                // A drag that starts on a text not being edited goes into
                // it and selects from the press (#4240): it started a new
                // paragraph frame over the text.
                self.drag = Drag::TextSelect;
            } else {
                if self.text_edit.is_some() {
                    self.finish_text();
                }
                // The frame's corners snap as a rectangle's do (#6581).
                let start = self.snap_point(p);
                self.drag = Drag::TextFrame {
                    start,
                    current: start,
                };
            }
        }
        if response.dragged_by(PointerButton::Primary) {
            match &mut self.drag {
                Drag::TextFrame { .. } => {
                    let q = self.snap_point(p);
                    if let Drag::TextFrame { current, .. } = &mut self.drag {
                        *current = q;
                    }
                }
                Drag::TextSelect => {
                    if let Some(idx) = self.text_hit_char(p) {
                        self.text_set_caret_at(idx, true);
                    }
                }
                Drag::TextMove { .. } => {
                    let hit = self.text_hit_char(p);
                    if let (Some(idx), Drag::TextMove { to, moved, .. }) = (hit, &mut self.drag) {
                        *moved |= *to != idx;
                        *to = idx;
                    }
                }
                _ => {}
            }
        }
        if response.double_clicked_by(PointerButton::Primary) && on_edited {
            if let Some(idx) = self.text_hit_char(p) {
                self.text_select_word_at(idx);
            }
            return;
        }
        // A third click selects the paragraph, a fourth all the text
        // (#5884): they only put the caret down, and the word the double
        // click selected went away.
        if response.triple_clicked_by(PointerButton::Primary) && on_edited {
            if let Some(idx) = self.text_hit_char(p) {
                self.text_select_paragraph_at(idx);
            }
            return;
        }
        if response.clicked_by(PointerButton::Primary) {
            if on_edited {
                if let Some(idx) = self.text_hit_char(p) {
                    self.text_set_caret_at(idx, mods.shift);
                }
                return;
            }
            // A dimension's label is edited in place (#644).
            if self.edit_dimension_label_at(p) {
                return;
            }
            if self.begin_text_edit_at(p) {
                return;
            }
            // On a path's outline the text starts on the path; inside a
            // closed shape, with the option on, inside it (D#3238).
            if !self.start_text_on_path_at(p) && !self.start_text_inside_shape_at(p) {
                let p = self.snap_point(p);
                self.start_text(p, None);
            }
        }
    }

    /// With the Text tool, editing begins in the text at `p` (an
    /// artistic text or a paragraph frame, also inside a group, #2169),
    /// the caret where `p` is. False when no text lies there.
    pub(crate) fn begin_text_edit_at(&mut self, p: Point) -> bool {
        let hit = self.hit_test(p);
        // A text inside a group or a grouped blend, warped by an
        // envelope or a perspective on the group or not (#2169).
        if hit.is_some_and(|id| self.edit_text_inside(id, p)) {
            return true;
        }
        // In focus mode the hit is the group's own text (#6102: looked
        // for on the layer only, it was not found and a click on its
        // letters started a new frame over it).
        match hit {
            Some(id)
                if matches!(
                    self.doc().find_shape(id).map(|s| &s.kind),
                    Some(ShapeKind::Text { .. })
                ) =>
            {
                if self.text_edit.as_ref().is_some_and(|t| t.shape != id) {
                    self.finish_text();
                }
                self.begin_text_edit(id);
                if let Some(idx) = self.text_hit_char(p) {
                    self.text_set_caret_at(idx, false);
                }
                true
            }
            _ => false,
        }
    }

    fn zoom_input(&mut self, response: &Response, p: Point, screen: egui::Pos2, mods: Modifiers) {
        if response.drag_started_by(PointerButton::Primary) {
            self.drag = Drag::ZoomBox {
                start: p,
                current: p,
            };
        }
        if response.dragged_by(PointerButton::Primary) {
            if let Drag::ZoomBox { current, .. } = &mut self.drag {
                *current = p;
            }
        }
        if response.clicked_by(PointerButton::Primary) {
            self.zoom_tool_click(screen, if mods.shift { 0.5 } else { 2.0 });
            self.end_zoom_one_shot();
        }
    }

    /// A click of the Zoom tool: the zoom changes by `factor` and the
    /// point clicked comes to the middle of the window, so a click near
    /// the page's edge brings that edge into view with room round it,
    /// as the reference program does; before, the point stayed under
    /// the pointer and the page's top edge, at the window's edge after
    /// a zoom to fit, could not be zoomed into (#2898).
    pub(crate) fn zoom_tool_click(&mut self, screen: egui::Pos2, factor: f32) {
        let p = self.view.to_page(screen);
        self.view.zoom_at(screen, factor);
        let c = self.canvas_rect.center();
        let at = self.view.to_screen(p);
        self.view.pan(c - at);
    }

    /// After a zoom with the Zoom tool picked by F2, the tool before it
    /// comes back.
    fn end_zoom_one_shot(&mut self) {
        if self.zoom_one_shot && self.tool == Tool::Zoom {
            let back = match self.previous_tool {
                Tool::Zoom => Tool::Pick,
                t => t,
            };
            if self.text_edit.is_some() {
                // F2 while editing a text (#1699): the editing goes on.
                self.zoom_one_shot = false;
                self.previous_tool = Tool::Zoom;
                self.tool = back;
            } else {
                self.set_tool(back);
            }
        }
    }

    fn box_input(&mut self, response: &Response, p: Point, mods: Modifiers) {
        let p = self.snap_point(p);
        // Options > Tools > Type measures (#6290): a click leaves the
        // corner a typed size starts from.
        if self.settings.type_measures
            && matches!(self.tool, Tool::Rectangle | Tool::Ellipse)
            && response.clicked_by(PointerButton::Primary)
        {
            self.measure_anchor = Some(p);
            self.typed_measure.clear();
        }
        let mut boxing = matches!(self.drag, Drag::Box { .. });
        // A middle press while the left button is held starts a new egui
        // drag too; that is a pan, not a new shape (#1923).
        if response.drag_started_by(PointerButton::Primary) && !boxing {
            // A new shape begins: what was selected lets go at once.
            self.select(Vec::new());
            self.drag = Drag::Box {
                start: p,
                current: p,
                from_center: mods.shift,
            };
            self.box_regular = false;
            boxing = true;
        }
        if !boxing {
            self.end_drag_copies();
            return;
        }
        // The shape follows the pointer while the left button is down and
        // is made when it goes up, read from the button itself: after a
        // middle-button pan egui no longer counts the left button's drag,
        // and would never report its end (#1923).
        if response.ctx.input(|i| i.pointer.primary_down()) {
            // The pointer now: on the frame the drag starts `p` is where
            // the button went down, the pointer already a few pixels away,
            // and the corner sat behind it (#655).
            let now = response
                .hover_pos()
                .map(|s| self.snap_point(self.view.to_page(s)))
                .unwrap_or(p);
            self.box_follow(now, mods);
            // C held: a copy of the shape at each move.
            self.leave_drag_copy(&response.ctx);
        } else if !response.drag_stopped_by(PointerButton::Primary) {
            // (A drag egui still counts ends below, as every tool's does.)
            self.end_drag();
        } else if self.pointer_moved_this_frame(response) {
            // The last move came with the release: the shape takes it
            // before it is made (#4462).
            self.box_follow(p, mods);
        }
        // A page frame comes from double-clicking the tool's toolbox
        // button, not from a double click on the drawing.
    }

    /// The far corner of the shape being drawn moves to `now`.
    fn box_follow(&mut self, now: Point, mods: Modifiers) {
        self.box_regular = mods.ctrl;
        if let Drag::Box {
            start,
            current,
            from_center,
        } = &mut self.drag
        {
            let mut q = now;
            if mods.ctrl {
                // Constrain to a square/circle.
                let d = q - *start;
                let m = d.x.abs().max(d.y.abs());
                q = *start + Vec2::new(m * d.x.signum(), m * d.y.signum());
            }
            // Shift draws from the centre (checked while dragging).
            *from_center = mods.shift;
            *current = q;
        }
    }

    /// 3-point rectangle, ellipse and curve: drag the base segment, then
    /// click the third point (Esc cancels, see `keyboard`). Ctrl keeps the
    /// base to steps of the constrain angle from where it starts, as the
    /// other line tools do (the curve's chord: the constrain key of the
    /// curve tools, Ctrl by default; #934). Held at the third click of the
    /// curve, it makes the curve a bow: the arc of the circle through the
    /// three points.
    fn three_point_input(&mut self, response: &Response, p: Point, mods: Modifiers) {
        let p = self.snap_point(p);
        let constrain = if self.tool == Tool::ThreePointCurve {
            self.constrain_held(&mods)
        } else {
            mods.ctrl || mods.command
        };
        let step = if self.tool == Tool::ThreePointCurve {
            self.constrain_step()
        } else {
            self.settings.constrain_angle
        };
        if self.three_point_base.is_some() {
            if response.clicked_by(PointerButton::Primary) {
                if let Some((a, b)) = self.three_point_base.take() {
                    // Ctrl at the third click of the curve makes the bow
                    // too, as it always did, whichever key constrains
                    // lines being drawn (#6242).
                    let arc = constrain
                        || (self.tool == Tool::ThreePointCurve && (mods.ctrl || mods.command));
                    self.finish_three_point(a, b, p, arc);
                }
            }
            return;
        }
        // Options > Tools > 3-Point Curve > Chord by two clicks (#6287):
        // a click starts the chord, the next one ends it, and the third
        // click (above) bends the curve. A drag still draws the chord.
        if self.tool == Tool::ThreePointCurve
            && self.settings.curves.three_point_clicks
            && response.clicked_by(PointerButton::Primary)
        {
            match self.three_point_first.take() {
                None => {
                    let keep = self.on_join_end(p)
                        || (self.settings.curves.three_point_join_any_end
                            && self.join_candidate().is_some());
                    if !keep {
                        self.select(Vec::new());
                    }
                    self.three_point_first = Some(p);
                }
                Some(a) => {
                    let b = if constrain {
                        constrain_from(a, p, step)
                    } else {
                        p
                    };
                    if (b - a).hypot() > 0.05 {
                        self.three_point_base = Some((a, b));
                    } else {
                        // A second click on the first: still waiting.
                        self.three_point_first = Some(a);
                    }
                }
            }
            return;
        }
        if response.drag_started_by(PointerButton::Primary) {
            self.three_point_first = None;
            // A chord starting on an end node of the selected curve goes
            // on from it (the curve stays selected for the join); else
            // the selection is dropped, as a new object is about to be
            // drawn.
            // With "Join at either end" (#5342) the selected curve stays
            // too: the chord may end on one of its end nodes instead.
            let keep = self.tool == Tool::ThreePointCurve
                && (self.on_join_end(p)
                    || (self.settings.curves.three_point_join_any_end
                        && self.join_candidate().is_some()));
            if !keep {
                self.select(Vec::new());
            }
            self.drag = Drag::ThreePointBase {
                start: p,
                current: p,
            };
            self.three_point_circle = false;
        }
        if response.dragged_by(PointerButton::Primary) {
            // With Ctrl the 3-Point Ellipse draws a circle round the
            // press point, the line dragged its radius, and its turn in
            // steps of the constrain angle (#2550).
            let circle = self.tool == Tool::ThreePointEllipse && constrain;
            if let Drag::ThreePointBase { start, current } = &mut self.drag {
                *current = if circle {
                    let dir = constrain_from(*start, p, step) - *start;
                    let len = dir.hypot();
                    if len > 1e-9 {
                        *start + dir * ((p - *start).hypot() / len)
                    } else {
                        p
                    }
                } else if constrain || (mods.shift && self.tool != Tool::ThreePointCurve) {
                    // Shift keeps the base line of the 3-Point Ellipse and
                    // Rectangle to steps of the constrain angle, leaving
                    // Ctrl for the circle at the third point (#4467).
                    constrain_from(*start, p, step)
                } else {
                    p
                };
                self.three_point_circle = circle;
            }
        }
    }

    /// A last node of the Freehand line of clicks where the pointer is
    /// (snapped and constrained as a click there would be), for Space to
    /// end the line there (#3192). Nothing when no line has begun, the
    /// pointer is off the drawing or on the last node already.
    /// B-Spline (and Curvature Pen) while a curve is drawn: a control
    /// point at `at` (snapped as a click would be), the curve going on
    /// from it; `fixed` makes it a point the curve passes through with a
    /// corner. On the last point again, only `fixed` changes it. Space
    /// places a smooth point at the pointer (#4087, #4076), a right click
    /// a fixed one (#4076). One step Ctrl+Z takes back.
    pub(crate) fn bspline_point_at(&mut self, at: Point, fixed: bool) {
        if !self.curve.as_ref().is_some_and(|c| c.bspline && !c.nodes.is_empty()) {
            return;
        }
        let q = self.curve_point(self.snap_point(at), false);
        let again = self.curve.as_ref().is_some_and(|c| c.on_last_control(q));
        if again && !fixed {
            return;
        }
        self.curve_step();
        if let Some(c) = self.curve.as_mut() {
            if !again {
                c.nodes.push((q, None));
            }
            c.spline_fixed.resize(c.nodes.len(), false);
            if let Some(f) = c.spline_fixed.last_mut() {
                *f = fixed;
            }
            c.dragging_handle = false;
        }
    }

    pub(crate) fn freehand_node_at_pointer(&mut self, mods: Modifiers) {
        let Some(at) = self.pointer_page else {
            return;
        };
        if self.curve.as_ref().is_none_or(|c| c.nodes.is_empty() || c.bspline) {
            return;
        }
        let q = self.curve_point(self.snap_point(at), self.constrain_held(&mods));
        let zoom = self.view.zoom as f64;
        if let Some(c) = self.curve.as_mut() {
            if c.nodes.last().is_some_and(|n| (n.0 - q).hypot() * zoom > 2.0) {
                c.nodes.push((q, None));
            }
        }
    }

    fn freehand_input(&mut self, response: &Response, p: Point, mods: Modifiers) {
        // Resting before the first click: the pointer shows the point the
        // line would start at, as it does for the next node once the line
        // has begun (the preview snaps it then) (#1538).
        if self.tool == Tool::Freehand
            && self.curve.is_none()
            && matches!(self.drag, Drag::None)
            && response.hovered()
        {
            let _ = self.snap_point(p);
        }
        // Clicks draw straight segments, one to each click (Ctrl keeps
        // each to steps of the constrain angle), and a double-click ends
        // the line where it is (#2339): the first click of the pair
        // placed that node. Esc drops a lone first click; Space, Enter
        // and Esc end a longer line at its last node.
        // (egui counts the pair as a triple click when the click before
        // it came less than two double-click times earlier.)
        // A quick click somewhere else is the next node, not the end:
        // egui counts clicks as a pair by time alone.
        let double = response.double_clicked_by(PointerButton::Primary)
            || response.triple_clicked_by(PointerButton::Primary);
        let on_last = self
            .curve
            .as_ref()
            .and_then(|c| c.nodes.last())
            .is_some_and(|n| {
                let q = self.curve_point(self.snap_point(p), self.constrain_held(&mods));
                (n.0 - p).hypot().min((n.0 - q).hypot()) * self.view.zoom as f64 <= 6.0
            });
        if double && on_last && self.tool == Tool::Freehand {
            self.finish_curve();
            return;
        }
        if response.clicked_by(PointerButton::Primary) && self.tool == Tool::Freehand {
            // A click on the first node of a line of three nodes or more
            // closes it, as the pointer's close mark says; it added a
            // node there and the line went on (#2339). The second click
            // of a double-click on it starts nothing.
            let reach = self.curve_end_reach_px() / self.view.zoom as f64;
            let closes = self.curve.as_ref().is_some_and(|c| {
                c.closes_at_first() && c.nodes.first().is_some_and(|n| (n.0 - p).hypot() <= reach)
            });
            if closes {
                if let Some(c) = self.curve.take() {
                    self.close_curve(c);
                }
                return;
            }
            if double && self.curve.is_none() {
                return;
            }
            let p = self.curve_point(self.snap_point(p), self.constrain_held(&mods));
            let c = self.curve.get_or_insert_with(|| CurveInProgress {
                nodes: Vec::new(),
                smooth: false,
                dragging_handle: false,
                bspline: false,
                ..Default::default()
            });
            c.nodes.push((p, None));
            // Options > Tools > Freehand/Bézier: the second click ends
            // the line, one straight segment (#3848).
            if self.settings.curves.freehand_click_ends && c.nodes.len() >= 2 {
                self.finish_curve();
            }
            return;
        }
        if response.drag_started_by(PointerButton::Primary) {
            // A drag while a line of clicks is being drawn goes on from
            // it in the same curve: the press is the line's next node
            // (its last one when pressed on it) and the freehand stroke
            // starts there, so it joins the line once drawn. The line
            // ended at its last click and the stroke became a curve of
            // its own (#6647).
            let mut p = p;
            if self.tool == Tool::Freehand
                && self.curve.as_ref().is_some_and(|c| !c.nodes.is_empty())
            {
                // (`p` is where the press was, at the drag's start.)
                let press = p;
                let reach = self.curve_end_reach_px() / self.view.zoom as f64;
                let next = self.curve_point(self.snap_point(press), self.constrain_held(&mods));
                if let Some(c) = self.curve.as_mut() {
                    match c.nodes.last() {
                        Some(last) if (last.0 - press).hypot() <= reach => p = last.0,
                        _ => {
                            c.nodes.push((next, None));
                            p = next;
                        }
                    }
                }
            }
            if self.curve.as_ref().is_some_and(|c| c.nodes.len() >= 2) {
                self.finish_curve();
            }
            self.curve = None;
            self.drag = Drag::Freehand { points: vec![p] };
            self.pen_stroke = crate::pen::PenStroke::start(self.pen_pressure);
        }
        if response.dragged_by(PointerButton::Primary) {
            if let Drag::Freehand { points } = &mut self.drag {
                if points
                    .last()
                    .map(|l| (*l - p).hypot() > 0.2)
                    .unwrap_or(true)
                {
                    points.push(p);
                    let n = points.len();
                    self.pen_stroke.record(n, self.pen_pressure);
                }
            }
        }
    }

    /// The pressures a pen recorded along the freehand drag of `points`,
    /// when it had one at every point and Options > Tools > Curve tools
    /// lets the pressure set the width (#850).
    pub fn pen_pressures(&self, points: &[Point]) -> Option<&[f32]> {
        if !self.settings.curves.pen_pressure {
            return None;
        }
        self.pen_stroke.pressures(points.len())
    }

    /// The Pen's preview segment follows the pointer this frame: the
    /// canvas snaps the pointer for it (and marks the snap), so a plain
    /// hover need not be snapped again for the curve (#4776).
    pub fn pen_preview_follows_pointer(&self) -> bool {
        self.tool == Tool::Pen
            && self.settings.curves.pen_preview
            && self.curve.as_ref().is_some_and(|c| {
                c.smooth && !c.bspline && c.closing.is_none() && !c.dragging_handle
            })
    }

    /// Bezier/Pen: click places a node without a handle (the segment to
    /// it follows the handle of the node before and arrives straight),
    /// click-and-drag pulls out a smooth handle (C while
    /// pulling makes the node a cusp: only the outgoing handle follows;
    /// Alt moves the node). Clicking the last node again makes it a cusp.
    /// Polyline and 2-point line place straight segments. Double-click or
    /// Enter finishes; a press on the first node closes the curve, and
    /// dragging from it shapes the closing segment only.
    fn curve_input(&mut self, response: &Response, p: Point, mods: Modifiers) {
        // With no curve being drawn, the Pen and Bezier tools edit the
        // selected curve: a click on a segment adds a node, a node is
        // dragged like with the Shape tool.
        if self.pen_edit_input(response, p, mods) {
            return;
        }
        // A plain hover changes nothing in the curve: only a press, drag
        // or click places or pulls a point. While the Pen's preview
        // follows the pointer the canvas snaps it for the preview, so it
        // is not snapped here too (#4776).
        let pressed = response.clicked_by(PointerButton::Primary)
            || response.double_clicked_by(PointerButton::Primary)
            || response.drag_started_by(PointerButton::Primary)
            || response.dragged_by(PointerButton::Primary)
            || response.drag_stopped_by(PointerButton::Primary);
        if !pressed && self.pen_preview_follows_pointer() {
            return;
        }
        let raw = p;
        let p = self.snap_point(p);
        // Ctrl: the new node in steps of the constrain angle from the last
        // one (a dragged handle, from its node).
        let handle_from = self
            .curve
            .as_ref()
            .filter(|c| c.dragging_handle)
            .and_then(|c| c.nodes.last().map(|n| n.0));
        let constrain = self.constrain_held(&mods);
        // A 2-point line dragged from its first node pulls no handle: its
        // end is the line's second node, held to the angle and slid onto
        // the grid as a clicked one is (#5401).
        let line_drag = self.tool == Tool::TwoPointLine
            && self.curve.as_ref().is_some_and(|c| c.nodes.len() == 1);
        let p = match handle_from {
            Some(_) if line_drag => self.curve_point(p, constrain),
            Some(node) if constrain => constrain_from(node, p, self.constrain_step()),
            Some(_) => p,
            None => self.curve_point(p, constrain),
        };
        // B-Spline: each click (or the start of a drag) places a control
        // point; there are no handles to pull.
        // The Curvature Pen places its points as the B-Spline tool does;
        // its curve runs through them.
        let bspline = matches!(self.tool, Tool::BSpline | Tool::CurvaturePen);
        let curvature = self.tool == Tool::CurvaturePen;
        let smooth = matches!(self.tool, Tool::Bezier | Tool::Pen);
        if response.double_clicked_by(PointerButton::Primary) {
            self.finish_curve();
            return;
        }
        // Every press that changes the curve is a step Ctrl+Z takes back.
        if response.clicked_by(PointerButton::Primary)
            || response.drag_started_by(PointerButton::Primary)
        {
            self.curve_step();
        }
        let reach = self.curve_end_reach_px() / self.view.zoom as f64;
        let near = |q: Point| (q - raw).hypot() <= reach;
        let start_close = self
            .curve
            .as_ref()
            .is_some_and(|c| c.closes_at_first() && c.nodes.first().is_some_and(|n| near(n.0)));
        // The last node, or the one a curve going on from an end starts
        // at with that end's mirrored handle (#1138).
        let on_last = smooth
            && self.curve.as_ref().is_some_and(|c| {
                c.nodes
                    .last()
                    .is_some_and(|n| near(n.0) && (c.nodes.len() >= 2 || n.1.is_some()))
            });
        if response.clicked_by(PointerButton::Primary) {
            // A line going on from an end of the selected curve: a click
            // on that curve's other end closes it (#631).
            if let Some(end) = self.continuation_close_at(raw, reach) {
                if let Some(c) = &mut self.curve {
                    c.nodes.push((end, None));
                }
                self.finish_curve_as(true);
                return;
            }
            if start_close {
                // A click on the first node closes the curve with the
                // segment the preview showed: it leaves the last node
                // along its handle and arrives at the first node with no
                // handle (#359).
                if let Some(mut c) = self.curve.take() {
                    c.closing = None;
                    // C or V held as the B-spline closes: the first point,
                    // where it closes, is fixed, so the curve ends there
                    // with a corner however it began (#2694).
                    if c.bspline && Self::spline_fix_held(&c, &response.ctx) {
                        c.spline_fixed.resize(c.nodes.len(), false);
                        c.spline_fixed[0] = true;
                    }
                    self.close_curve(c);
                }
                return;
            }
            if on_last {
                // Clicking the last node again makes it a cusp.
                if let Some(c) = &mut self.curve {
                    c.cusp_last();
                    c.dragging_handle = false;
                }
                return;
            }
            // While a curve is drawn the Pen's automatic adding and
            // deleting is off: a click on a node or a segment, of this
            // curve or another, places the next node there (#1143).
        }
        if response.drag_started_by(PointerButton::Primary) && start_close {
            // Dragging from the first node shapes the closing segment.
            if let Some(c) = &mut self.curve {
                c.closing = Some(raw);
                c.dragging_handle = false;
            }
            return;
        }
        // The B-Spline tool's first press on an end of an open B-spline
        // takes it up again (#5332): its control points become the ones
        // being placed, so the preview shows the whole curve going on,
        // the next clicks add points after that end, and a click on its
        // other end closes it; finished, it stays that one curve.
        if self.tool == Tool::BSpline
            && self.curve.is_none()
            && (response.drag_started_by(PointerButton::Primary)
                || response.clicked_by(PointerButton::Primary))
        {
            if let Some((id, points, fixed)) = self.open_spline_end_at(raw) {
                if self.selection != [id] {
                    self.select(vec![id]);
                }
                self.curve = Some(CurveInProgress {
                    nodes: points.into_iter().map(|q| (q, None)).collect(),
                    bspline: true,
                    spline_fixed: fixed,
                    continues: Some(id),
                    ..Default::default()
                });
                return;
            }
        }
        // The Pen or Bezier tool's first press on an end node of an open
        // curve (selected or not) goes on from it as if it had never
        // stopped: the curve is selected, so the new line joins it, and
        // the next segment leaves along the mirror of the end's handle,
        // curving the preview (#630). A drag pulls a new handle instead.
        // The Curvature Pen goes on from an end node the same way, its
        // curve running on through the points placed after it (#4245).
        if (smooth || curvature)
            && self.curve.is_none()
            && (response.drag_started_by(PointerButton::Primary)
                || response.clicked_by(PointerButton::Primary))
        {
            if let Some((id, end, handle)) = self.open_end_at(raw) {
                if self.selection != [id] {
                    self.select(vec![id]);
                }
                self.curve = Some(if curvature {
                    CurveInProgress {
                        nodes: vec![(end, None)],
                        bspline,
                        curvature,
                        spline_fixed: vec![false],
                        ..Default::default()
                    }
                } else {
                    CurveInProgress {
                        nodes: vec![(end, handle)],
                        smooth,
                        dragging_handle: response.drag_started_by(PointerButton::Primary),
                        ..Default::default()
                    }
                });
                return;
            }
        }
        if response.drag_started_by(PointerButton::Primary)
            || response.clicked_by(PointerButton::Primary)
        {
            let c = self.curve.get_or_insert_with(|| CurveInProgress {
                nodes: Vec::new(),
                smooth,
                dragging_handle: false,
                bspline,
                curvature,
                ..Default::default()
            });
            c.smooth = smooth;
            c.bspline = bspline;
            c.curvature = curvature;
            let drag = response.drag_started_by(PointerButton::Primary);
            // A click places a node without a handle: the segment to it
            // is the one the preview showed, shaped by the handle of the
            // node before (straight when that node has none), arriving
            // straight at the new node (#314).
            // A B-Spline point on the last one is not placed twice: the
            // curve would bend at its end where the preview showed none.
            let again = bspline && c.on_last_control(p);
            // A B-Spline point has no handle to pull, so a press that
            // drifted into a drag never holds back the next click: that
            // click was lost when the drag's release did not reach here
            // (#4076).
            if (drag || !c.dragging_handle || bspline) && !again {
                c.nodes.push((p, None));
                // C or V held: a fixed point, which the curve passes
                // through with a corner (#2060).
                if bspline {
                    let fixed = Self::spline_fix_held(c, &response.ctx);
                    c.spline_fix_key = false;
                    c.spline_fixed.resize(c.nodes.len() - 1, false);
                    c.spline_fixed.push(fixed);
                }
            } else if again && bspline {
                // C or V on the last point again makes it fixed.
                if Self::spline_fix_held(c, &response.ctx) {
                    c.spline_fixed.resize(c.nodes.len(), false);
                    if let Some(f) = c.spline_fixed.last_mut() {
                        *f = true;
                    }
                }
            }
            c.dragging_handle = drag && !bspline;
            c.alt_from = None;
            if self.tool == Tool::TwoPointLine && c.nodes.len() == 2 {
                self.finish_curve();
            }
        }
        // The closing drag's handle, from the first node, kept to the
        // constrain angle like any other handle (#473).
        let closing_at = |c: &CurveInProgress, step: f64| match c.nodes.first() {
            Some(first) if constrain => constrain_from(first.0, raw, step),
            _ => raw,
        };
        let step = self.constrain_step();
        if response.dragged_by(PointerButton::Primary) {
            // C held (pressed before or during the pull): a cusp; it stays
            // one after C is let go.
            let c_pressed = response.ctx.input(|i| i.key_down(egui::Key::C));
            // Polyline: a drag draws freehand, a node every few pixels
            // along the pointer's way, as a click places a straight
            // segment (#2074).
            let polyline = self.tool == Tool::Polyline;
            let spacing = 2.0 / self.view.zoom.max(1e-6) as f64;
            if let Some(c) = &mut self.curve {
                if polyline && c.dragging_handle && c.closing.is_none() {
                    if c.nodes.last().is_none_or(|n| (n.0 - p).hypot() >= spacing) {
                        c.nodes.push((p, None));
                    }
                } else if c.closing.is_some() {
                    c.closing = Some(closing_at(c, step));
                } else if c.dragging_handle && smooth {
                    if c_pressed {
                        c.freeze_last_in();
                    }
                    if mods.alt {
                        // Alt: the node moves with its handles.
                        let from = c.alt_from.unwrap_or(p);
                        let d = p - from;
                        let i = c.nodes.len() - 1;
                        if let Some(last) = c.nodes.last_mut() {
                            last.0 += d;
                            last.1 = last.1.map(|h| h + d);
                        }
                        if let Some(Some(h)) = c.in_handles.get_mut(&i) {
                            *h += d;
                        }
                        c.alt_from = Some(p);
                    } else {
                        c.alt_from = None;
                        if let Some(last) = c.nodes.last_mut() {
                            // A slight tremor on a trackpad tap starts a
                            // drag in egui without an intentional handle
                            // pull: keep the node a crisp corner until the
                            // handle is pulled at least 3 screen pixels out.
                            let pulled =
                                (p - last.0).hypot() * self.view.zoom.max(1e-6) as f64 >= 3.0;
                            last.1 = pulled.then_some(p);
                        }
                    }
                }
            }
        }
        if response.drag_stopped_by(PointerButton::Primary) {
            if self.curve.as_ref().is_some_and(|c| c.closing.is_some()) {
                if let Some(mut c) = self.curve.take() {
                    c.closing = Some(closing_at(&c, step));
                    self.close_curve(c);
                }
                return;
            }
            // 2-point line: a drag ends the line where it is let go. It
            // waited for another press before, so on a touch screen,
            // with no pointer to follow after the finger left, the
            // second node landed wherever the next tap was (#2594).
            if self.tool == Tool::TwoPointLine
                && self
                    .curve
                    .as_ref()
                    .is_some_and(|c| c.dragging_handle && c.nodes.len() == 1)
            {
                let far = self
                    .curve
                    .as_ref()
                    .and_then(|c| c.nodes.first())
                    .is_some_and(|n| (n.0 - p).hypot() * self.view.zoom as f64 > 1.0);
                if far {
                    if let Some(c) = &mut self.curve {
                        c.nodes.push((p, None));
                    }
                    self.finish_curve();
                    return;
                }
            }
            if let Some(c) = &mut self.curve {
                c.dragging_handle = false;
                c.alt_from = None;
            }
        }
    }

    /// A handle of the curve being drawn is pulled (or its closing
    /// segment shaped) by the drawing window's own primary drag, this
    /// frame or in the release that ends it.
    fn curve_drag_running(&self, response: &Response) -> bool {
        self.curve
            .as_ref()
            .is_some_and(|c| c.dragging_handle || c.closing.is_some())
            && (response.dragged_by(PointerButton::Primary)
                || response.drag_stopped_by(PointerButton::Primary))
    }

    /// The button went up with the pointer nowhere over the drawing (out
    /// of the window): a handle pull of the curve being drawn ends where
    /// it was last seen, and a closing drag closes the curve. Otherwise
    /// the curve waited for a release it never saw, the preview stopped
    /// following the pointer and the next click only ended the pull
    /// instead of placing a node (#1014).
    pub(crate) fn end_curve_drag_outside(&mut self) {
        if self.curve.as_ref().is_some_and(|c| c.closing.is_some()) {
            if let Some(c) = self.curve.take() {
                self.close_curve(c);
            }
            return;
        }
        if let Some(c) = &mut self.curve {
            c.dragging_handle = false;
            c.alt_from = None;
        }
    }

    /// B-Spline: C or V held, or pressed with Ctrl still held (which
    /// the window gives as copy or paste): the point placed is fixed
    /// (#2060, #2694).
    fn spline_fix_held(c: &CurveInProgress, ctx: &egui::Context) -> bool {
        ctx.input(|i| {
            i.key_down(egui::Key::C)
                || i.key_down(egui::Key::V)
                || (c.spline_fix_key && i.modifiers.command)
                // Curvature Pen: Alt held makes the point a corner.
                || (c.curvature && i.modifiers.alt)
        })
    }

    /// The curve being drawn, closed onto its first node, becomes a
    /// curve object and is selected.
    pub(crate) fn close_curve(&mut self, c: CurveInProgress) {
        let history = std::mem::take(&mut self.curve_steps.undo);
        self.curve_steps.clear();
        if let Some(id) = c.continues {
            self.end_continued_spline(id, &c, true);
            return;
        }
        let path = c.path_closed(None, true);
        // The anchors stay in the history, the closing last (#360).
        let prior = if c.bspline {
            Vec::new()
        } else {
            Self::anchor_paths(&history, Some(&c))
        };
        if let Some(id) = self.new_curve_in_steps(
            prior,
            c.nodes.first().copied(),
            None,
            ShapeKind::Path {
                path: path.clone(),
                closed: true,
            },
        ) {
            if c.bspline && !c.curvature {
                let points = c.nodes.iter().map(|n| n.0).collect();
                self.keep_spline(id, &path, points, c.spline_fixed_flags());
            }
            self.select(vec![id]);
            if !c.bspline {
                self.add_parallel_lines(id);
            }
        }
    }

    /// The Pen and Bezier tools with no curve being drawn and one curve
    /// selected: a click on one of its segments adds a node there, and a
    /// press on one of its nodes (not an end node, which continues the
    /// curve) drags it as the Shape tool does. True when it took the
    /// input.
    fn pen_edit_input(&mut self, response: &Response, p: Point, mods: Modifiers) -> bool {
        if self.pen_editing {
            self.shape_input(response, p, mods);
            // The drag ends with the button (`canvas_input` ends it).
            if response.drag_stopped() || !response.ctx.input(|i| i.pointer.primary_down()) {
                self.pen_editing = false;
            }
            return true;
        }
        if !matches!(self.tool, Tool::Bezier | Tool::Pen) || self.curve.is_some() {
            return false;
        }
        match self.pen_edit_at(p) {
            Some(PenEdit::Node(..)) if response.drag_started_by(PointerButton::Primary) => {
                self.pen_editing = true;
                self.shape_input(response, p, mods);
                true
            }
            Some(PenEdit::Node(id, index)) if response.clicked_by(PointerButton::Primary) => {
                if self.pen_deletes_nodes() {
                    self.pen_delete_node(id, index);
                }
                true
            }
            Some(PenEdit::Segment(id, index, t)) if response.clicked_by(PointerButton::Primary) => {
                if let Some(ShapeKind::Path { path, closed }) =
                    self.doc().find_shape(id).map(|s| s.kind.clone())
                {
                    let np = tracedraw_core::nodes::add_node(&path, index, t);
                    if self
                        .engine
                        .run_with_label(
                            &Command::SetShapeKind {
                                shape: id,
                                kind: ShapeKind::Path { path: np, closed },
                            },
                            "Add Node",
                        )
                        .is_ok()
                    {
                        self.node_selection = vec![(id, index)];
                    }
                }
                true
            }
            _ => false,
        }
    }

    /// What a Pen or Bezier press at `p` would edit on the selected curve
    /// when no curve is being drawn: a node (not an end node of an open
    /// curve, where a new line continues it) or a segment.
    pub(crate) fn pen_edit_at(&self, p: Point) -> Option<PenEdit> {
        if !matches!(self.tool, Tool::Bezier | Tool::Pen) || self.curve.is_some() {
            return None;
        }
        let [id] = self.selection.as_slice() else {
            return None;
        };
        let shape = self.doc().shape_on_page(*id)?;
        let ShapeKind::Path { path, .. } = &shape.kind else {
            return None;
        };
        if self.on_join_end(p) {
            return None;
        }
        let tol = self.settings.nodes.pick_px() / self.view.zoom as f64;
        let lp = shape.transform.inverse() * p;
        if let Some(n) = tracedraw_core::nodes::nodes(path)
            .iter()
            .map(|n| (n.index, (n.pos - lp).hypot()))
            .filter(|(_, d)| *d <= tol)
            .min_by(|a, b| a.1.total_cmp(&b.1))
        {
            return Some(PenEdit::Node(*id, n.0));
        }
        // The Pen adds nodes only with automatic adding and deleting on;
        // the Bezier tool always does.
        if self.tool == Tool::Pen && !self.settings.curves.pen_auto_add_delete {
            return None;
        }
        let (index, t, d) = tracedraw_core::nodes::nearest_segment(path, lp)?;
        (d <= tol).then_some(PenEdit::Segment(*id, index, t))
    }

    /// The Pen with automatic adding and deleting on: a click on a node
    /// of the selected curve deletes it.
    pub(crate) fn pen_deletes_nodes(&self) -> bool {
        self.tool == Tool::Pen && self.settings.curves.pen_auto_add_delete
    }

    /// Delete node `index` of curve `id` (one undo step), keeping at least
    /// two nodes.
    fn pen_delete_node(&mut self, id: tracedraw_core::ShapeId, index: usize) {
        let Some(ShapeKind::Path { path, closed }) =
            self.doc().find_shape(id).map(|s| s.kind.clone())
        else {
            return;
        };
        if tracedraw_core::nodes::nodes(&path).len() <= 2 {
            return;
        }
        let np = tracedraw_core::nodes::delete_node(&path, index);
        if self
            .engine
            .run_with_label(
                &Command::SetShapeKind {
                    shape: id,
                    kind: ShapeKind::Path { path: np, closed },
                },
                "Delete Node",
            )
            .is_ok()
        {
            self.node_selection.clear();
        }
    }

    fn fill_input(&mut self, response: &Response, p: Point, mods: Modifiers) {
        // A mesh fill's nodes are picked and dragged here too, as with the
        // Mesh Fill and Shape tools; a palette colour then goes to the
        // chosen nodes, the fill staying a mesh (#2506).
        if (self.selected_mesh().is_some() || self.has_color_points())
            && self.effect_node_input(response, p)
        {
            return;
        }
        // A double click on a colour node removes it; on the line, it adds
        // one there.
        if response.double_clicked_by(PointerButton::Primary) {
            match self.fountain_handle_at(p) {
                Some(crate::fill_tool::FountainHandle::Stop(i)) => {
                    self.remove_fountain_stop(i);
                    return;
                }
                Some(_) => return,
                None => {
                    if let Some(t) = self.fountain_line_at(p) {
                        self.add_fountain_stop(t);
                        return;
                    }
                }
            }
        }
        if response.drag_started_by(PointerButton::Primary) {
            // A node, a slider, or the line (the whole fill moves); Alt
            // copies the node pressed and drags the copy.
            let press = response
                .ctx
                .input(|i| i.pointer.press_origin())
                .map(|o| self.view.to_page(o))
                .unwrap_or(p);
            if self.begin_fountain_drag_with(p, press, mods.alt) {
                return;
            }
            if let Some(id) = self.hit_test_inside(p) {
                self.select(vec![id]);
                // The fill's start snaps (#2004).
                let start = self.snap_point(p);
                self.drag = Drag::FillGradient {
                    shape: id,
                    start,
                    current: start,
                };
            }
        }
        if response.dragged_by(PointerButton::Primary) {
            if self.fountain_drag_to(p, mods.ctrl || mods.command || mods.shift) {
                return;
            }
            self.fill_gradient_drag_to(p, mods);
        }
        if response.clicked_by(PointerButton::Primary) {
            // A click on a node picks it (the node bar opens under it).
            if let Some(h) = self.fountain_handle_at(p) {
                if let Some(i) = self.fountain_stop_of(h) {
                    self.fill_node = Some(i);
                }
                return;
            }
            self.fill_node = None;
            let under = self.hit_test_inside(p);
            // A click on the selected fill's line keeps it, unless another
            // object lies on top there: that one is picked (#2508).
            let other = under.is_some_and(|id| !self.selection.contains(&id));
            if self.fountain_line_at(p).is_some() && !other {
                return;
            }
            if let Some(id) = under {
                self.fill_tool_click(id);
            }
        }
    }

    /// The gradient line of an Interactive Fill or Transparency drag
    /// follows the pointer to `p`; with Ctrl (Cmd) or Shift it turns in
    /// steps of the constrain angle about where the drag began (#1661,
    /// #2373).
    fn fill_gradient_drag_to(&mut self, p: Point, mods: Modifiers) {
        let step = self.settings.constrain_angle;
        // The end of the new fill's line snaps as the pointer does
        // (#2004); kept to the constrain angle, it does not.
        let constrained = mods.ctrl || mods.command || mods.shift;
        let q = if constrained || !matches!(self.drag, Drag::FillGradient { .. }) {
            p
        } else {
            self.snap_point(p)
        };
        if let Drag::FillGradient { start, current, .. } = &mut self.drag {
            *current = if constrained {
                constrain_from(*start, p, step)
            } else {
                q
            };
        }
    }

    /// The object a Transparency drag starting at `p` puts its mask on,
    /// picking it when it was not selected: with a selection, the
    /// selection (pressed on a selected object, even where another one
    /// covers it, or on no object); an unselected object pressed outside
    /// the selected ones is picked alone; with nothing selected, the
    /// object under the press (#1661).
    /// Whether `id` has a transparency mask (uniform or a gradient).
    pub(crate) fn has_transparency(&self, id: ShapeId) -> bool {
        self.doc().find_shape(id).is_some_and(|s| {
            s.effects
                .iter()
                .any(|e| matches!(e, tracedraw_core::live::Effect::Transparency { .. }))
        })
    }

        fn transparency_drag_target(&mut self, p: Point) -> Option<ShapeId> {
        let on_selected = self.selection.iter().copied().find(|id| {
            self.doc()
                .shape_on_page(*id)
                .is_some_and(|s| s.bounds().contains(p))
        });
        if let Some(id) = on_selected {
            return Some(id);
        }
        match self.hit_test(p) {
            Some(id) => {
                self.select(vec![id]);
                Some(id)
            }
            None => self.selection.first().copied(),
        }
    }

    pub fn end_drag(&mut self) {
        let drag = std::mem::replace(&mut self.drag, Drag::None);
        // The page shows the drawing as it is now (#1259).
        self.node_drag_shown = None;
        if !matches!(drag, Drag::Box { .. }) {
            self.end_drag_copies();
        }
        if !matches!(drag, Drag::Move { .. }) {
            self.drop_frame = None;
        }
        match drag {
            Drag::Anchor { .. } => {}
            Drag::Box {
                start,
                current,
                from_center,
            } => {
                let r = App::box_rect(start, current, from_center);
                // The knife cuts along the dragged line, in its direction,
                // and Segment Delete needs the press (a slipped click is
                // taken there); shape tools take the normalised box.
                let (a, b) = if matches!(self.tool, Tool::Knife | Tool::SegmentDelete) {
                    (start, current)
                } else {
                    (Point::new(r.x0, r.y0), Point::new(r.x1, r.y1))
                };
                if self.draws_arcs() {
                    self.create_arc(start, current);
                } else if !self.finish_tools2_box(a, b) {
                    self.create_box_shape(a, b);
                }
                self.end_drag_copies();
            }
            Drag::Connector { from, current, .. } if self.tool == Tool::Blend => {
                if let Some(to) = self.hit_test_inside(current).filter(|id| *id != from) {
                    self.selection = vec![from, to];
                    let (steps, o, c, r) = (
                        self.blend_steps,
                        self.blend_accel_objects,
                        self.blend_accel_colors,
                        self.blend_rotation,
                    );
                    self.blend_selection(steps, o, c, r);
                }
            }
            Drag::Connector {
                from,
                start,
                current,
            } if self.tool == Tool::RightAngleConnector => {
                self.finish_elbow_connector(from, start, current, false)
            }
            Drag::Connector {
                from,
                start,
                current,
            } if self.tool == Tool::RoundedConnector => {
                self.finish_elbow_connector(from, start, current, true)
            }
            Drag::Connector {
                from,
                start,
                current,
            } => self.finish_connector(from, start, current),
            Drag::Freehand { points } if self.tool == Tool::Eraser => self.erase_along(&points),
            Drag::Freehand { points } if self.tool == Tool::Knife => self.knife_cut(&points),
            Drag::Freehand { points } if self.tool == Tool::Join => self.join_along(&points),
            Drag::Freehand { points } if self.tool == Tool::ShapeBuilder => {
                self.builder_drag_end(&points);
            }
            Drag::Freehand { points } if self.tool == Tool::SegmentDelete => {
                // A click that slipped into a little stroke reaching
                // nothing still deletes as a click at the press.
                if !self.delete_virtual_segments_along(&points) {
                    if let Some(first) = points.first().copied() {
                        let zoom = self.view.zoom.max(1e-6) as f64;
                        let far = points.iter().any(|q| (*q - first).hypot() * zoom >= 8.0);
                        if !far {
                            self.delete_virtual_segment_at(first);
                        }
                    }
                }
            }
            Drag::Freehand { points } if self.tool == Tool::ShapeRecognition => {
                self.finish_shape_recognition(points)
            }
            Drag::Freehand { points } if self.tool == Tool::Sketch => self.finish_sketch(points),
            Drag::ThreePointBase { start, current } => {
                if std::mem::take(&mut self.three_point_circle)
                    && self.tool == Tool::ThreePointEllipse
                {
                    self.finish_three_point_circle(start, current);
                } else if (current - start).hypot() > 0.05 {
                    self.three_point_base = Some((start, current));
                }
            }
            Drag::TextSelect => {}
            Drag::TextMove { range, to, moved } => {
                if moved {
                    self.text_move_chars(range, to);
                } else {
                    // A press let go where it was: the caret goes there.
                    self.text_set_caret_at(to, false);
                }
            }
            Drag::TextFrame { start, current } => {
                let r = Rect::from_points(start, current);
                if r.width() > 2.0 && r.height() > 2.0 {
                    self.start_text(
                        Point::new(r.x0, r.y0),
                        Some(tracedraw_core::geometry::Size::new(r.width(), r.height())),
                    );
                } else if (current - start).hypot() * self.view.zoom as f64 <= 3.0 {
                    // A press held past a click's time with no movement is
                    // a drag to the window: it goes into the text there, or
                    // starts a text, as a click does (#4240).
                    if !self.begin_text_edit_at(start) && !self.start_text_on_path_at(start) {
                        let s = self.snap_point(start);
                        self.start_text(s, None);
                    }
                }
            }
            // Let go over another drawing's window: copies go there and
            // the objects stay where they were (discussion #5215).
            Drag::Move { .. } if self.window_drop_target().is_some() => {
                self.drag_copy = false;
                self.ctrl_copy = false;
                self.drop_frame = None;
                self.end_page_drag_group();
                if let Some((i, at)) = self.window_drop_target() {
                    self.copy_selection_to_drawing(i, at);
                }
            }
            // Objects let go on the Color Styles docker: a window makes
            // colour styles of their colours, and they stay where they
            // were (#2625).
            Drag::Move { .. } if self.color_styles_drop_target() => {
                self.drag_copy = false;
                self.drop_frame = None;
                self.open_color_styles_from_selection();
                self.end_page_drag_group();
            }
            // A picture let go on a palette bar: a window offers its
            // colours to that palette, and the picture stays where it was
            // (#2137).
            Drag::Move { .. } if self.picture_drop_target().is_some() => {
                self.drag_copy = false;
                self.drop_frame = None;
                if let Some(target) = self.picture_drop_target() {
                    self.open_picture_colors(target);
                }
                self.end_page_drag_group();
            }
            // Let go on a layer row of the Objects docker: the selection
            // goes to the top of that layer, where it was on the page
            // (#4838).
            Drag::Move { .. } if self.objects_layer_drop_target().is_some() => {
                self.drag_copy = false;
                self.drop_frame = None;
                if let Some(layer) = self.objects_layer_drop_target() {
                    let ids = self.selection.clone();
                    crate::ui::objects_docker::move_to_layer(self, &ids, layer);
                }
                self.end_page_drag_group();
            }
            // Dropped on a page tab: the selection goes to that page, at
            // its place there (#1346).
            Drag::Move { .. } if self.page_tab_under_pointer().is_some() => {
                if let Some(i) = self.page_tab_under_pointer() {
                    self.drop_on_page_tab(i);
                }
            }
            // Dropped on the document palette: the selection's colours
            // join it and the objects stay where they were.
            Drag::Move { .. } if self.over_document_palette() => {
                self.drag_copy = false;
                self.palette_from_selection();
                self.end_page_drag_group();
            }
            // Let go over another object with Alt (Alt+Shift) held: it
            // takes the selection's fill (outline), as Copy Fill Here and
            // Copy Outline Here of the right-button drag do, and the
            // selection stays where it was. Alt alone over a clip frame
            // still puts the selection into it (#1337) (discussion #2066).
            Drag::Move { .. }
                if self.drop_colour_target.is_some()
                    && !(self.drop_colour == Some(crate::drop_menu::DropAction::CopyFill)
                        && self.drop_frame.is_some()) =>
            {
                let action = self.drop_colour.take();
                let target = self.drop_colour_target.take();
                self.drag_copy = false;
                self.drop_frame = None;
                if let (Some(action), Some(target)) = (action, target) {
                    self.copy_style_onto(target, action);
                }
                self.end_page_drag_group();
            }
            // A move that began on a selected dimension's label, let go
            // as a copy (a right click during it, or Ctrl): only the
            // label is copied, as plain text (#4405).
            Drag::Move { total, start, .. } if self.label_copy_on_release(start, total) => {
                self.drop_frame = None;
                self.drop_new_frame = false;
                self.end_page_drag_group();
            }
            Drag::Move { total, .. } => {
                let rev_before = self.engine.revision();
                // Let go over another page of the Multipage View: the
                // objects become that page's, in the same undo step
                // (#2055).
                let to_page = (self.drop_frame.is_none() && self.page_drag_group.is_none())
                    .then(|| self.multipage_drop_page(total))
                    .flatten();
                let mark = to_page.map(|_| self.engine.begin_group());
                if std::mem::take(&mut self.ctrl_copy) {
                    self.drag_copy = true;
                }
                let before_move = self.engine.last_step_id();
                if total.hypot() > 1e-6 {
                    self.finish_transform(Affine::translate(total));
                    // Drawing in perspective: onto the active plane, or
                    // along it (in the move's step).
                    if to_page.is_none() && self.drop_frame.is_none() {
                        self.perspective_after_move(total);
                        self.displace_after_move();
                        // A circle text let go on a round object fits it.
                        self.fit_curved_text_to_round();
                    }
                }
                if let Some((idx, r)) = to_page {
                    self.give_selection_to_shown_page(idx, r);
                } else if self.drop_frame.is_none() && self.page_drag_group.is_none() {
                    // Let go beside the page, or back on it from the
                    // desktop, with the desktop taking such objects:
                    // they change layer in the move's step (#3100).
                    self.settle_beside_page(before_move);
                }
                if let Some(mark) = mark {
                    self.engine.end_group(mark, "Move to Page");
                }
                // Dropped on a clip frame with W: into it; with K: in
                // place of its contents. Without a key the objects just
                // land there, over the frame, unless the frame holds
                // nothing: an empty frame takes them as it is (it was
                // shown as the target and offered K, yet a plain release
                // left the objects over it, #2703).
                let (w, k) = self.drop_keys;
                self.drop_new_frame = false;
                if let Some(frame) = self.drop_frame.take() {
                    let moved = self.selection.clone();
                    let w = w || self.clip_frame_is_empty(frame);
                    if k && !moved.is_empty() {
                        self.replace_clip_contents(moved, frame);
                    } else if w && !moved.is_empty() {
                        self.place_inside(moved, frame);
                        self.select(vec![frame]);
                    }
                }
                // A move that went to another page on the way: one step.
                self.end_page_drag_group();
                // The next picture may draw again only what the move
                // changed (#4556).
                let rev_after = self.engine.revision();
                if rev_after != rev_before {
                    self.raster.borrow_mut().move_commit = Some((rev_before, rev_after));
                }
            }
            Drag::AlongPath { start, current } => self.finish_along_path(start, current),
            Drag::Pivot => {}
            // A Free Transform drag applied its steps as the pointer
            // moved (a release off the canvas ends it here): nothing is
            // left to apply, its undo step is closed (#1342).
            Drag::Rotate { .. } if self.tool == Tool::FreeTransform => {
                self.end_free_transform_group();
            }
            Drag::Scale { .. } | Drag::Rotate { .. } | Drag::Skew { .. } => {
                if let Some(t) = self.preview_transform_of(&drag) {
                    // A side handle with Alt scales the letters of
                    // paragraph texts and tables too (#1553).
                    self.glyph_scale = crate::text_frames::glyph_scale_drag(&drag);
                    self.finish_transform(t);
                    self.glyph_scale = false;
                }
            }
            Drag::Marquee {
                start,
                current,
                touching,
                toggle,
            } => {
                let r = Rect::from_points(start, current);
                if r.width() > 0.1 || r.height() > 0.1 {
                    // The facing page's objects in it too (#3488).
                    self.adopt_spread_objects_in(r, touching);
                    self.select_in_region(crate::select_region::Region::Rect(r), touching, toggle);
                }
            }
            Drag::Lasso {
                points,
                touching,
                toggle,
            } => {
                if points.len() >= 3 {
                    self.select_in_region(
                        crate::select_region::Region::Polygon(&points),
                        touching,
                        toggle,
                    );
                }
            }
            Drag::Freehand { points } if self.tool == Tool::PainterlyBrush => {
                self.add_painterly_stroke(&points);
            }
            Drag::Freehand { points }
                if self.tool == Tool::BrushStrokes
                    && self.media_mode == crate::media::MediaMode::Merge =>
            {
                self.merge_brush_stroke(&points);
            }
            Drag::Freehand { points } if self.tool == Tool::BrushStrokes => {
                // A pen's pressure along the drag sets the width (#850).
                let pen = self
                    .pen_pressures(&points)
                    .and_then(|pr| crate::pen::PressureProfile::new(&points, pr));
                let shapes = self.media_shapes_pen(&points, pen.as_ref());
                if let Some(layer) = self.active_layer() {
                    let ids: Vec<ShapeId> = shapes.iter().map(|s| s.id).collect();
                    let cmds: Vec<Command> = shapes
                        .into_iter()
                        .map(|s| Command::AddShape { layer, shape: s })
                        .collect();
                    if !cmds.is_empty() {
                        let _ = self.engine.run_batch("Brush Strokes", &cmds);
                        self.selection = ids;
                    }
                }
            }
            Drag::Freehand { points } => {
                // Smoothing (Options > Tools > Curves, the property bar)
                // sets how far the stroke may be simplified, on screen.
                // Corners and straight stretches (Options > Tools >
                // Curves, #1436); as few nodes as fit (#2887).
                let tol = self.settings.curves.freehand_tolerance_px() / self.view.zoom as f64;
                let c = self.settings.curves;
                let px = 1.0 / self.view.zoom as f64;
                // High smoothing evens the drawn points out first (#4068).
                let smoothed = c
                    .freehand_presmooth_px()
                    .map(|sigma| crate::tools2::smooth_stroke(&points, sigma * px));
                if let Some(path) = crate::tools2::freehand_path(
                    smoothed.as_deref().unwrap_or(&points),
                    tol,
                    c.corner_turn_deg(),
                    (c.straight_threshold > 0)
                        .then(|| (f64::from(c.straight_threshold.min(10)) * px, 20.0 * px)),
                ) {
                    // Drawn with a pen: the outline follows its pressure
                    // along the stroke (#850); the mouse keeps it even.
                    let widths = self
                        .pen_pressures(&points)
                        .and_then(|pr| crate::pen::PressureProfile::new(&points, pr))
                        .zip(self.default_stroke())
                        .map(|(pen, st)| pen.freehand_widths(st.width))
                        .unwrap_or_default();
                    let joined = self.join_candidate().map(|c| c.id);
                    // From the selected curve back to it: the stroke
                    // changes it (#4852).
                    if self.tool == Tool::Freehand
                        && joined.is_none()
                        && self.reshape_selected_with(&path)
                    {
                        return;
                    }
                    if let Some(id) = self.add_drawn_line_with_widths(path, widths) {
                        if joined != Some(id) {
                            self.add_parallel_lines(id);
                        }
                    }
                }
            }
            Drag::FillGradient {
                shape,
                start,
                current,
            } if self.tool == Tool::Transparency => {
                if (current - start).hypot() > 0.5 {
                    // The whole selection when the drag began on it (#1661).
                    let ids = if self.selection.contains(&shape) {
                        self.selection.clone()
                    } else {
                        vec![shape]
                    };
                    self.transparency_from_drag_on(&ids, start, current);
                }
            }
            Drag::FillGradient {
                shape,
                start,
                current,
            } => {
                if (current - start).hypot() > 0.5 {
                    self.fill_from_drag(shape, start, current);
                }
            }
            Drag::ZoomBox { start, current } => {
                let r = Rect::from_points(start, current);
                if r.width() > 0.5 && r.height() > 0.5 {
                    self.view.fit_tight(r, self.canvas_rect);
                    self.end_zoom_one_shot();
                }
            }
            Drag::NodeMarquee { start, current } => self.finish_node_marquee(start, current),
            Drag::NodeLasso { points } => self.finish_node_lasso(&points),
            Drag::NodeMove { begun: true, .. } => self.join_dropped_end_node(),
            Drag::NodeMove { .. }
            | Drag::NodeTransform { .. }
            | Drag::SegmentBend { .. }
            | Drag::PolygonEdge { .. }
            | Drag::TextChars { .. }
            | Drag::TextSpacing { .. } => {}
            Drag::NewGuide { .. } => self.finish_guide_drag(),
            Drag::GridAxis { .. } => self.finish_grid_axis(),
            d @ (Drag::MoveGuide { .. } | Drag::RotateGuide { .. } | Drag::GuidePivot) => {
                // Released outside the window (no pointer): dropped off.
                let at = self
                    .pointer_page
                    .map(|p| self.view.to_screen(p))
                    .unwrap_or(egui::pos2(f32::NAN, f32::NAN));
                self.drag = d;
                self.finish_guide_move(at);
            }
            Drag::FountainHandle { .. }
            | Drag::PatternHandle { .. }
            | Drag::SymmetryLines { .. }
            | Drag::GridHandle { .. }
            | Drag::ContourDrag { .. }
            | Drag::OffsetShadow { .. }
            | Drag::Shadow { .. }
            | Drag::ShadowHandle { .. }
            | Drag::ShadowLine { .. }
            | Drag::FountainLine { .. }
            | Drag::RulerOrigin { .. }
            | Drag::Node { .. }
            | Drag::KindNode { .. }
            | Drag::FitPathHandle(_)
            | Drag::Handle { .. }
            | Drag::None => {}
            Drag::CornerWidget(d) => self.end_corner_drag(&d),
        }
    }

    /// Transform the selection would get if the drag ended now (for preview
    /// and for commit). Translation is handled separately by `Drag::Move`.
    pub fn preview_transform_of(&self, drag: &Drag) -> Option<Affine> {
        match drag {
            Drag::Scale {
                handle,
                anchor,
                start_bounds,
                current,
                mods,
                snapped,
                flat,
                frame,
                ..
            } => {
                let b = *start_bounds;
                // From the centre (Shift) the handle's side is half as far
                // from the fixed point.
                let (anchor, half) = if mods.from_center {
                    (b.center(), 0.5)
                } else {
                    (*anchor, 1.0)
                };
                let (w, h) = ((b.width() * half).max(1e-6), (b.height() * half).max(1e-6));
                let (mut sx, mut sy) = (1.0, 1.0);
                match handle {
                    Handle::E | Handle::W => {
                        sx = (current.x - anchor.x) / (if *handle == Handle::E { w } else { -w })
                    }
                    Handle::N | Handle::S => {
                        sy = (current.y - anchor.y) / (if *handle == Handle::N { h } else { -h })
                    }
                    Handle::NE => {
                        sx = (current.x - anchor.x) / w;
                        sy = (current.y - anchor.y) / h;
                    }
                    Handle::NW => {
                        sx = (anchor.x - current.x) / w;
                        sy = (current.y - anchor.y) / h;
                    }
                    Handle::SE => {
                        sx = (current.x - anchor.x) / w;
                        sy = (anchor.y - current.y) / h;
                    }
                    Handle::SW => {
                        sx = (anchor.x - current.x) / w;
                        sy = (anchor.y - current.y) / h;
                    }
                }
                let even = handle.is_corner() && !self.rotate_mode && mods.even;
                if even {
                    // Ctrl+Alt: the width and the height change by the
                    // same distance, where the pointer falls along the
                    // diagonal, so the selection gains (or loses) an even
                    // border, on every side from the centre (#3330).
                    let d = ((sx.abs() - 1.0) * w + (sy.abs() - 1.0) * h) / 2.0;
                    if w + d <= 1e-6 || h + d <= 1e-6 {
                        return None;
                    }
                    sx = sx.signum() * (w + d) / w;
                    sy = sy.signum() * (h + d) / h;
                } else if handle.is_corner() && !self.rotate_mode && !mods.free {
                    // Corners scale proportionally (Alt: freely): by where
                    // the pointer falls along the box's diagonal, so the
                    // corner follows the pointer and a wide, low box (a
                    // line of text) does not grow with the short side's
                    // pace (#383). A corner snapped on one axis only (onto
                    // a guideline, a line, another object's side) scales
                    // by that axis, so it stays on what it snapped to
                    // whichever way the pointer drifts along it (#2004).
                    // The sign comes from the same diagonal: the image
                    // mirrors (both ways) only once the pointer crosses
                    // the anchor along it, not when it slips past one
                    // side of a low box, which turned a line of text
                    // upside down while it was made smaller (#6847).
                    let (w2, h2) = (w * w, h * h);
                    let s = match snapped {
                        (true, false) => sx,
                        (false, true) => sy,
                        _ => (sx * w2 + sy * h2) / (w2 + h2),
                    };
                    sx = s;
                    sy = s;
                }
                if mods.steps && !even {
                    // Ctrl: whole steps of 100 %, so crossing the other
                    // side gives the mirror image at the same size.
                    let step = |v: f64| v.signum() * v.abs().round().max(1.0);
                    sx = step(sx);
                    sy = step(sy);
                }
                // An axis the objects have no size on stays at 100 %; a
                // side handle on it leaves them where they are (#4173).
                if flat.0 {
                    sx = 1.0;
                }
                if flat.1 {
                    sy = 1.0;
                }
                if !(sx.is_finite() && sy.is_finite()) || sx.abs() < 1e-3 || sy.abs() < 1e-3 {
                    return None;
                }
                let local = Affine::translate(anchor.to_vec2())
                    * Affine::scale_non_uniform(sx, sy)
                    * Affine::translate(-anchor.to_vec2());
                // On a turned object's own box the scale is along its own
                // axes, carried onto the page (#4535).
                Some(match frame {
                    Some(f) => *f * local * f.inverse(),
                    None => local,
                })
            }
            Drag::Rotate {
                center,
                start_angle,
                current_angle,
                scale,
                ..
            } => {
                let a = current_angle - start_angle;
                let s = if scale.is_finite() && *scale > 0.0 {
                    *scale
                } else {
                    1.0
                };
                Some(
                    Affine::translate(center.to_vec2())
                        * Affine::rotate(a)
                        * Affine::scale(s)
                        * Affine::translate(-center.to_vec2()),
                )
            }
            Drag::Skew {
                handle,
                start_bounds,
                start,
                current,
                mods,
            } => skew_transform(
                *handle,
                *start_bounds,
                *current - *start,
                *mods,
                self.settings.constrain_angle,
            ),
            _ => None,
        }
    }

    /// Pick `t` by its key. The Pick tool's key (Space) on the Pick tool
    /// goes back to the tool used before it, not during a drag, where
    /// Space drops a copy; true then, the key having done its work.
    /// With Options > Customization "A tool's key pressed again keeps the
    /// tool" (#5478) only Space goes back: another key set for the Pick
    /// tool, pressed on it, leaves it chosen.
    fn pick_tool_by_key(&mut self, t: Tool, pointer_busy: bool, space: bool) -> bool {
        if t == Tool::Pick && pointer_busy {
            return false;
        }
        if t == Tool::Pick && self.tool == Tool::Pick && self.settings.tool_key_keeps_tool && !space
        {
            return true;
        }
        if t == Tool::Pick && self.tool == Tool::Pick {
            if self.previous_tool != Tool::Pick {
                self.choose_tool(self.previous_tool);
            }
            return true;
        }
        // The Text tool's key with one text selected goes straight into
        // it, the caret after its last character (#5581, Options > Edit,
        // off at first).
        let text = (t == Tool::Text && self.settings.text_key_edits_selected_text)
            .then(|| self.one_selected_text())
            .flatten();
        self.choose_tool(t);
        if let Some(id) = text {
            self.begin_text_edit(id);
        }
        false
    }

    /// The selection when it is one text object and no text is being
    /// edited.
    fn one_selected_text(&self) -> Option<ShapeId> {
        if self.text_edit.is_some() {
            return None;
        }
        let &[id] = self.selection.as_slice() else {
            return None;
        };
        matches!(
            self.doc().find_shape(id).map(|s| &s.kind),
            Some(ShapeKind::Text { .. })
        )
        .then_some(id)
    }

    /// The zoom keys while a text is being edited, which type nothing
    /// (#1699): F3 zooms out, F4 to fit all objects, Shift+F4 to the
    /// page, Shift+F2 to the selection, and F2 picks the Zoom tool for one
    /// zoom, after which the text is edited on where it was. Each key
    /// taken is consumed, so the typing does not see it; one the user
    /// gave another command or removed (Options > Customization >
    /// Commands) is left alone.
    pub(crate) fn text_view_keys(&mut self, ctx: &egui::Context) {
        // With the option on, Alt+arrows scroll the view as on the page,
        // Alt+Shift further, and the typing cursor stays where it is; off,
        // they move the cursor (#5954).
        if self.settings.alt_arrows_scroll_typing {
            let mut pan = egui::Vec2::ZERO;
            ctx.input_mut(|i| {
                i.events.retain(|e| match e {
                    egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } if modifiers.matches_exact(Modifiers::ALT)
                        || modifiers.matches_exact(Modifiers::ALT | Modifiers::SHIFT) =>
                    {
                        let step = arrow_pan(*key, modifiers.shift);
                        pan += step;
                        step == egui::Vec2::ZERO
                    }
                    _ => true,
                });
            });
            if pan != egui::Vec2::ZERO {
                self.view.pan(pan);
            }
        }
        let keys = [
            (Key::F2, Modifiers::SHIFT),
            (Key::F2, Modifiers::NONE),
            (Key::F3, Modifiers::NONE),
            (Key::F4, Modifiers::SHIFT),
            (Key::F4, Modifiers::NONE),
        ];
        for (key, mods) in keys {
            // Exact modifiers: Shift+F3 (Change Case) is not F3.
            let hit = ctx.input_mut(|i| {
                let before = i.events.len();
                i.events.retain(|e| {
                    !matches!(e, egui::Event::Key { key: k, pressed: true, modifiers, .. }
                        if *k == key && modifiers.matches_exact(mods))
                });
                i.events.len() != before
            });
            if !hit || self.builtin_key_overridden(ctx, key, mods) {
                continue;
            }
            match (key, mods.shift) {
                (Key::F2, true) => self.zoom_to_selection(),
                (Key::F2, false) => {
                    if self.tool != Tool::Zoom {
                        // Not `set_tool`, which would end the editing.
                        self.previous_tool = self.tool;
                        self.tool = Tool::Zoom;
                        self.zoom_one_shot = true;
                        self.flyout_open = None;
                    }
                }
                (Key::F3, _) => self.zoom_step(false),
                (Key::F4, true) => self.zoom_to_page(),
                _ => self.zoom_to_fit(),
            }
        }
    }

    /// The command keys while a text is being edited, which type nothing
    /// and which the typing has no use for (see [`text_command_key`]):
    /// Undo (Ctrl+Z, Alt+Backspace) and Redo (Ctrl+Shift+Z) of the
    /// typing, after which the text is edited on (#3108), Edit Text
    /// (Ctrl+Shift+T, #3266), Save (Ctrl+S) and Save As (Ctrl+Shift+S),
    /// and the commands and tools the user gave such a key (Options >
    /// Customization > Commands), the keys F13 to F24 of a large keyboard
    /// among them (#3251). The typing saw none of them and they did
    /// nothing. The keys are taken from the input; true when one ran, and
    /// the typing then waits for the next frame.
    pub(crate) fn text_command_keys(&mut self, ctx: &egui::Context) -> bool {
        // An Alt combination given to a command in Options > Customization
        // runs it while typing too (Alt without Ctrl types nothing on
        // Windows and Linux): Alt+Shift+T set for Change Case typed a "T"
        // over the chosen word (#4871).
        let own_alt = |key: Key, mods: Modifiers| {
            mods.alt
                && !mods.command
                && !crate::shortcuts::is_modifier(key)
                && self.own_shortcut(&crate::shortcuts::format(mods, key)).is_some()
        };
        let is_command = |key: Key, mods: Modifiers| text_command_key(key, mods) || own_alt(key, mods);
        let presses: Vec<(Key, Modifiers)> = ctx.input(|i| {
            i.events
                .iter()
                .filter_map(|e| match e {
                    egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } if is_command(*key, *modifiers) => Some((*key, *modifiers)),
                    _ => None,
                })
                .collect()
        });
        if presses.is_empty() {
            return false;
        }
        // The letter an Alt combination also sent is not typed.
        let alt_letters: Vec<String> = presses
            .iter()
            .filter(|(k, m)| own_alt(*k, *m))
            .map(|(k, _)| k.name().to_lowercase())
            .collect();
        ctx.input_mut(|i| {
            i.events.retain(|e| match e {
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => !is_command(*key, *modifiers),
                egui::Event::Text(t) => !alt_letters.iter().any(|l| t.to_lowercase() == *l),
                _ => true,
            })
        });
        let cmd = Modifiers::COMMAND;
        for (key, mods) in presses {
            let text = crate::shortcuts::format(mods, key);
            if let Some(id) = self.own_shortcut(&text) {
                if id.starts_with("menu.") && id != crate::ui::NAVIGATOR_KEY {
                    self.pending_command = Some(id);
                    return true;
                }
                if id.starts_with(crate::ui::propbar::BAR_COMMAND) {
                    crate::ui::propbar::fire_bar_command(&id);
                    return true;
                }
                if let Some(t) = Tool::ALL.iter().find(|t| t.id() == id) {
                    self.choose_tool(*t);
                    return true;
                }
                continue;
            }
            if self.builtin_key_overridden(ctx, key, mods) {
                continue;
            }
            let is = |k: Key, m: Modifiers| key == k && mods.matches_exact(m);
            if is(Key::Z, cmd) || is(Key::Backspace, Modifiers::ALT) {
                self.text_undo_redo(false);
            } else if is(Key::Z, cmd | Modifiers::SHIFT) {
                self.text_undo_redo(true);
            } else if is(Key::T, cmd | Modifiers::SHIFT) {
                self.open_edit_text_dialog();
            } else if is(Key::L, cmd | Modifiers::SHIFT) {
                // Text > Bullets On/Off at the caret (#3593).
                self.toggle_bullets();
            } else if is(Key::S, cmd) {
                self.save_showing_progress(false);
            } else if is(Key::S, cmd | Modifiers::SHIFT) {
                self.save_showing_progress(true);
            } else {
                continue;
            }
            return true;
        }
        false
    }

    /// Undo (`redo` false) or Redo while a text is being edited: the step
    /// goes as Edit > Undo takes it, and the text is edited on. When the
    /// step changed the characters, the caret goes where they changed:
    /// after the characters that came back, or where those that went
    /// were (#5613). A step that changed only the looks leaves the caret
    /// where it was (at the end of the text when it was at its end, or
    /// when the text got shorter than its place). A new text with no
    /// characters yet goes, which is its undo; a text the step took away
    /// ends the editing.
    pub(crate) fn text_undo_redo(&mut self, redo: bool) {
        let Some(te) = self.text_edit.clone() else {
            return;
        };
        let before: Vec<char> = self.edit_text().chars().collect();
        let at_end = te.caret == te.anchor && te.caret == before.len();
        // An autocorrect step changes the word just typed: the caret stays
        // after the typing (with its space), so typing goes on (#5816).
        let correction = if redo {
            self.engine.redo_label()
        } else {
            self.engine.undo_label()
        } == Some(crate::text_editing::AUTOCORRECT_STEP);
        if redo {
            self.finish_text();
        } else {
            self.leave_text_for_undo();
        }
        if self.doc().find_shape(te.shape).is_none() {
            return;
        }
        if redo {
            self.redo();
        } else {
            self.undo();
        }
        let (len, after): (usize, Vec<char>) =
            match self.doc().find_shape(te.shape).map(|s| &s.kind) {
                Some(tracedraw_core::document::ShapeKind::Text { spans, .. }) => (
                    tracedraw_core::spans_char_count(spans),
                    tracedraw_core::spans_text(spans).chars().collect(),
                ),
                _ => return,
            };
        // The characters changed: the caret goes to the end of what the
        // step put in their place (where the step took some out when it
        // put none in).
        let changed_at = (before != after).then(|| {
            let prefix = before.iter().zip(&after).take_while(|(a, b)| a == b).count();
            let room = before.len().min(after.len()) - prefix;
            let suffix = before
                .iter()
                .rev()
                .zip(after.iter().rev())
                .take(room)
                .take_while(|(a, b)| a == b)
                .count();
            (after.len() - suffix).min(len)
        });
        // After an autocorrect step the caret keeps its place from the
        // end of the text.
        let changed_at = if correction && te.caret == te.anchor {
            let from_end = before.len().saturating_sub(te.caret);
            Some(len.saturating_sub(from_end))
        } else {
            changed_at
        };
        // A caret at the end stays at the end (typing goes on after what
        // came back); elsewhere it stays where it was.
        self.text_edit = Some(if let Some(at) = changed_at {
            crate::app::TextEdit {
                caret: at,
                anchor: at,
                ..crate::app::TextEdit::at_end(te.shape, len)
            }
        } else if at_end {
            crate::app::TextEdit::at_end(te.shape, len)
        } else {
            crate::app::TextEdit {
                caret: te.caret.min(len),
                anchor: te.anchor.min(len),
                ..crate::app::TextEdit::at_end(te.shape, len)
            }
        });
        self.select(vec![te.shape]);
        self.sync_text_defaults_from(te.shape);
    }

    /// The command or tool the user gave the keys `text` (Options >
    /// Customization > Commands): with the Shape tool, the Node editing
    /// table's first, then the main table's (#3243).
    fn own_shortcut(&self, text: &str) -> Option<String> {
        let find = |table: &[(String, String)]| {
            table
                .iter()
                .find(|(_, v)| crate::shortcuts::same(v, text))
                .map(|(id, _)| id.clone())
        };
        if let Some(table) = self.settings.tool_shortcuts(self.tool) {
            if let Some(id) = find(table) {
                return Some(id);
            }
        }
        find(&self.settings.shortcuts)
    }

    /// The built-in shortcut `key` with `mods` is another command's by
    /// the user's choice, or was removed (Options > Customization >
    /// Commands).
    fn builtin_key_overridden(&mut self, ctx: &egui::Context, key: Key, mods: Modifiers) -> bool {
        let text = crate::shortcuts::format(mods, key);
        if self
            .settings
            .shortcuts
            .iter()
            .any(|(_, v)| crate::shortcuts::same(v, &text))
        {
            return true;
        }
        if !self.settings.shortcuts.iter().any(|(_, v)| v.is_empty()) {
            return false;
        }
        if self.shortcut_editor.entries.is_empty() {
            self.shortcut_editor.entries = crate::ui::menus::commands(self, ctx);
        }
        self.shortcut_editor.entries.iter().any(|e| {
            crate::shortcuts::same(&e.shortcut, &text)
                && self
                    .settings
                    .shortcuts
                    .iter()
                    .any(|(id, v)| id == &e.key && v.is_empty())
        })
    }

    pub fn keyboard(&mut self, ctx: &egui::Context) {
        // The pen's pressure, which the raw input hook read from this
        // frame's touch events, before the tools see the pointer (#850).
        self.pen_pressure = crate::pen::pressure(ctx);
        // A press on the drawing takes the arrow keys back from the
        // Objects panel (#6239).
        if self.objects_panel_focus
            && ctx.input(|i| {
                i.pointer.any_pressed()
                    && i.pointer.interact_pos().is_some_and(|p| self.canvas_rect.contains(p))
            })
        {
            self.objects_panel_focus = false;
        }
        // Releases still end a paste while a menu, dialog or field owns
        // the keyboard, so they cannot suppress a later drawing paste.
        let pasted_without_text =
            ctx.input(|i| paste_without_text(&i.events, &mut self.paste_seen));
        // Q held on its own: snapping off for as long as it is held,
        // set again below when the drawing has the keyboard (#3072).
        self.snap_held_off = false;
        // A macro's message, input box, modal form or error owns the
        // keyboard (see ui/macros_ui.rs); Esc stops a running macro.
        if self.macros.modal() {
            return;
        }
        if self.macros.run.is_some()
            && !ctx.egui_wants_keyboard_input()
            && ctx.input(|i| i.key_pressed(Key::Escape))
        {
            self.stop_macro();
            return;
        }
        // An open menu or list, or the menu bar with the keyboard, takes
        // the keys: its rows' access keys, arrows, Enter, Esc. The arrows
        // move its highlight, never the selection, a node or the caret
        // of the text being edited (#1839).
        if crate::ui::keynav::takes_keys(ctx) {
            return;
        }
        if self.sprayer_library.open && matches!(self.dialog, crate::ui::dialogs::Dialog::None) {
            return;
        }
        let dialog_open = !matches!(self.dialog, crate::ui::dialogs::Dialog::None);
        // Table cell typing has priority while a cell is active (not
        // behind a dialog, which owns the keyboard, nor while a field has
        // the keyboard: a font size typed into the property bar went into
        // the cell, in place of its selected text, #2328).
        if !dialog_open
            && !ctx.egui_wants_keyboard_input()
            && self.table_edit.is_some()
            // The Shape tool picks cells too and shows the caret in
            // the one it picked: what is typed goes there (#5697).
            && matches!(self.tool, Tool::Table | Tool::Text | Tool::Shape)
            && self.table_keyboard(ctx)
        {
            return;
        }
        // A picture edited in place has the keys while no field has them.
        if !dialog_open && !ctx.egui_wants_keyboard_input() && self.pixel_edit.is_some() {
            self.pixel_edit_keys(ctx);
            return;
        }
        // Command shortcuts the field gave up last frame run now, on
        // what the field applied.
        if !self.deferred_keys.is_empty() {
            let keys = std::mem::take(&mut self.deferred_keys);
            ctx.input_mut(|i| i.events.extend(keys));
        }
        // A command shortcut (Ctrl+K, Ctrl+G...) pressed while a field of
        // a bar or a docker has the keyboard: the field applies what was
        // typed in it and gives the keyboard back to the drawing, and the
        // command runs in the next frame, on what the field changed. The
        // video of #2893 typed in the bar, then pressed Ctrl+K, and
        // nothing happened. The keys that edit the field's text stay its
        // own (see `field_editing_key`), and Ctrl itself, which arrives
        // as a key press too (on Windows with Ctrl already held), is no
        // command: it took the keyboard from the field, and the Ctrl+V
        // after it pasted on the drawing (#3198). The code of the macro
        // editor keeps the keyboard and its own Ctrl+S, which saves the
        // macro (see ui/macros_ui.rs).
        let in_macro_code = ctx.memory(|m| m.focused()) == Some(egui::Id::new("macro_code_edit"));
        if !dialog_open && !in_macro_code && ctx.egui_wants_keyboard_input() {
            let commands: Vec<egui::Event> = ctx.input(|i| {
                i.events
                    .iter()
                    .filter(|e| match e {
                        egui::Event::Key {
                            key,
                            pressed: true,
                            modifiers,
                            ..
                        } => {
                            // A function key types nothing in a field
                            // either: F4 with the zoom box or a docker's
                            // number field holding the keyboard did
                            // nothing (#3931). It goes to the drawing.
                            (modifiers.command || function_key(*key))
                                && !modifiers.alt
                                && !field_editing_key(*key)
                                && !crate::shortcuts::is_modifier(*key)
                        }
                        _ => false,
                    })
                    .cloned()
                    .collect()
            });
            if !commands.is_empty() {
                if let Some(id) = ctx.memory(|m| m.focused()) {
                    ctx.memory_mut(|m| m.surrender_focus(id));
                }
                ctx.input_mut(|i| i.events.retain(|e| !commands.contains(e)));
                self.deferred_keys = commands;
                ctx.request_repaint();
                return;
            }
        }
        // A field with the keyboard (the font search field of the
        // property bar, a docker's box) keeps what is typed in it, even
        // while a text is being edited (#342).
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        // Measures typed while a shape or line is drawn (#6290): before
        // the keys pick tools or nudge.
        if !dialog_open && self.text_edit.is_none() {
            self.measure_keys(ctx);
        }
        // An align or distribute key pressed right after a click, both
        // in this frame: the click (Shift+click adding an object) is
        // handled with the drawing, after the keys, so the key would
        // align what was selected before it, one object to the page.
        // It waits for the next frame, when the click has selected
        // (D#5149: two objects selected quickly and C pressed at once
        // sent one to the page's centre).
        if self.text_edit.is_none() && !dialog_open && self.curve.is_none() {
            let late = ctx.input(|i| align_keys_after_click(&i.events));
            if !late.is_empty() {
                ctx.input_mut(|i| i.events.retain(|e| !late.contains(e)));
                self.deferred_keys.extend(late);
                ctx.request_repaint();
            }
        }
        // Q held with no modifier while the drawing has the keyboard (no
        // text being typed, no dialog): snapping is off until it is let
        // go, for one move or node drag placed freely without turning
        // Alt+Q on and off (#3072).
        // Only a Q pressed here and still repeating counts: a release
        // that went to another window, or was lost when the window lost
        // the focus, left Q down for good and every snap off until the
        // program was restarted (#4466).
        self.snap_hold_seen = ctx.input(|i| snap_hold_update(self.snap_hold_seen, i));
        self.snap_held_off = self.text_edit.is_none()
            && !dialog_open
            && self.snap_hold_seen.is_some()
            && ctx.input(|i| i.key_down(Key::Q) && i.modifiers.is_none());
        // Text typing has priority; the zoom keys, which type nothing,
        // still zoom (#1699).
        if self.text_edit.is_some() && !dialog_open {
            // Shift+F3 while typing: Text > Change Case for the text being
            // edited, which the editing ends and selects first (#2059);
            // characters selected in it stay selected and only they change,
            // as from the Text menu (#4705).
            if ctx.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::F3)) {
                crate::ui::context::open_change_case(self);
                return;
            }
            self.text_view_keys(ctx);
            if self.text_command_keys(ctx) {
                return;
            }
            // Ctrl+V let go with no paste event and no press before it
            // (the windowing layer could not read the clipboard, #5526):
            // the text is read from the system here, as on the page.
            if pasted_without_text.is_some() {
                self.text_paste(None);
            }
            self.text_keyboard(ctx);
            return;
        }
        // A modal dialog owns the keyboard: Esc closes it, the rest is
        // not interpreted as shortcuts.
        // A colour picker's eyedropper waiting for a click: Esc stops
        // it, and no dialog closes (#814).
        if crate::ui::color_picker::picking(ctx)
            && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
        {
            crate::ui::color_picker::finish_pick(ctx, None);
            return;
        }
        if matches!(self.dialog, crate::ui::dialogs::Dialog::None)
            && self.active_plugin_canvas_tool().is_some()
            && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))
        {
            self.plugin_canvas_tool = None;
            return;
        }
        if !matches!(self.dialog, crate::ui::dialogs::Dialog::None) {
            // A command waiting for its shortcut (Options > Customization >
            // Commands): Esc stops waiting, other keys are the shortcut.
            if self.shortcut_editor.capture.is_some() {
                // Taken from the input so the dialog does not close too.
                if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                    self.shortcut_editor.capture = None;
                }
                return;
            }
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                self.dialog = crate::ui::dialogs::Dialog::None;
                // A dialog opened from another one (Edit Line Style from
                // the Outline Pen dialog) goes back to it, as its Close
                // does. The key is taken, or the dialog come back closed
                // on the same Esc (#4289).
                if let Some(back) = self.dialog_return.take() {
                    ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
                    self.dialog = *back;
                }
                // Esc is Cancel for the options dialogs.
                if let Some(s) = self.options_snapshot.take() {
                    s.restore(self);
                }
            }
            return;
        }
        // An import waiting for its place: Enter centres it on the page,
        // Space puts it where the file has it (#4532), Esc calls it off
        // (#1936).
        if self.import_placement_keys(ctx) {
            return;
        }
        // Space over the Shape Generator's growth starts or pauses it.
        if crate::ui::shape_gen_docker::growth_keys(self, ctx) {
            return;
        }
        // Esc during a move, scale, rotation or skew cancels it: nothing
        // changes and the selection stays.
        if (self.pending_shaping.is_some() || self.pending_merge_frame)
            && ctx.input(|i| i.key_pressed(Key::Escape))
        {
            self.pending_shaping = None;
            self.pending_merge_frame = false;
            self.status = crate::i18n::tr("status.cancelled");
            return;
        }
        if self.pending_text_link.is_some() && ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.cancel_text_link();
            return;
        }
        if self.transforming() && ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.drag = Drag::None;
            self.drag_copy = false;
            return;
        }
        let input = ctx.input(|i| i.clone());
        // Each key press with the modifiers held when it happened (a quick
        // Ctrl+E can be released before the frame that sees it). Shortcuts
        // match the modifiers exactly, so Ctrl+Shift+Z is not also Ctrl+Z;
        // only + and - ignore Shift, which some layouts need to type them.
        // A key held sends its press again and again (`repeat`); the
        // presses a held key makes are kept apart for what must happen
        // once a press, such as picking a tool (#1502).
        // In the browser version a key that stands in for one the browser
        // keeps (Alt+PgUp for Ctrl+PgUp, #1409) also counts as that key.
        // In the macOS desktop app so does the key that stands in for a
        // Command key macOS keeps (Alt+Shift+C for Convert to Curves'
        // Command+Q, the system's Quit), and such a Command key does
        // nothing here should it arrive.
        let web_keys = crate::shortcuts::web_keys();
        // Ctrl is missing from C, X and V's own key event on Windows (their
        // copy/cut/paste translation strips it, #4284): the frame's own
        // modifiers, kept from the separate ModifiersChanged event their
        // Ctrl key-down still sends, has it, so a combination that adds
        // Shift or Alt to Ctrl+C/X/V (Ctrl+Shift+V for Paste in View) is
        // not silently seen as missing Ctrl. The key's own modifiers are
        // kept too: a quick release in the same frame leaves the frame's
        // modifiers empty while the key still carries them.
        let real_mods = |key: Key, modifiers: Modifiers| {
            if matches!(key, Key::C | Key::X | Key::V) {
                modifiers | input.modifiers
            } else {
                modifiers
            }
        };
        let presses: Vec<(Key, Modifiers)> = input
            .events
            .iter()
            .flat_map(|e| match e {
                egui::Event::Key {
                    key,
                    physical_key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    let modifiers = real_mods(*key, *modifiers);
                    if crate::shortcuts::mac_kept_press(*key, modifiers) {
                        return [None, None];
                    }
                    let kept = web_keys
                        .then(|| crate::shortcuts::browser_key_for(*key, *physical_key, modifiers))
                        .flatten()
                        .or_else(|| crate::shortcuts::mac_key_for(*key, modifiers))
                        .map(|(m, k)| (k, m));
                    [Some((*key, modifiers)), kept]
                }
                _ => [None, None],
            })
            .flatten()
            .collect();
        let first_presses: Vec<(Key, Modifiers)> = input
            .events
            .iter()
            .filter_map(|e| match e {
                egui::Event::Key {
                    key,
                    pressed: true,
                    repeat: false,
                    modifiers,
                    ..
                } => Some((*key, real_mods(*key, *modifiers))),
                _ => None,
            })
            .collect();
        let matches = |presses: &[(Key, Modifiers)], k: Key, m: Modifiers| {
            presses.iter().any(|(key, mods)| {
                *key == k
                    && if matches!(k, Key::Plus | Key::Equals | Key::Minus) {
                        mods.matches_logically(m)
                    } else {
                        mods.matches_exact(m)
                    }
            })
        };
        let pressed = |k: Key, m: Modifiers| matches(&presses, k, m);
        let first_pressed = |k: Key, m: Modifiers| matches(&first_presses, k, m);
        let cmd = Modifiers::COMMAND;

        let pointer_busy = !matches!(self.drag, Drag::None) || input.pointer.any_down();
        // Menu commands and tools with a shortcut of the user's (Options >
        // Customization > Commands) come first: they may take a built-in
        // shortcut over (#1595).
        for (key, mods) in &presses {
            // Space given to a command (D#5056) still finishes the curve
            // being drawn and drops a copy during a move.
            if *key == Key::Space
                && !(mods.command || mods.ctrl || mods.alt)
                && (pointer_busy || self.curve.is_some())
            {
                continue;
            }
            let text = crate::shortcuts::format(*mods, *key);
            let Some(id) = self.own_shortcut(&text) else {
                continue;
            };
            // The Navigator's key works while held (`ui::view_navigator`).
            if id == crate::ui::NAVIGATOR_KEY {
                return;
            }
            if id.starts_with("menu.") {
                self.pending_command = Some(id);
                return;
            }
            // A property bar button (#5040).
            if id.starts_with(crate::ui::propbar::BAR_COMMAND) {
                crate::ui::propbar::fire_bar_command(&id);
                return;
            }
            if let Some(t) = Tool::ALL.iter().find(|t| t.id() == id) {
                // A key held picks its tool once (#1502); W and K during a
                // move say what a drop on a clip frame does and pick none.
                let drop_key = matches!(self.drag, Drag::Move { .. })
                    && mods.is_none()
                    && matches!(key, Key::W | Key::K);
                if first_pressed(*key, *mods) && !drop_key {
                    self.pick_tool_by_key(*t, pointer_busy, *key == Key::Space);
                }
                return;
            }
        }
        // Built-in shortcuts the user removed (Options > Customization >
        // Commands, Delete): their keys do nothing.
        if self.settings.shortcuts.iter().any(|(_, v)| v.is_empty()) {
            if self.shortcut_editor.entries.is_empty() {
                self.shortcut_editor.entries = crate::ui::menus::commands(self, ctx);
            }
            let removed = presses.iter().any(|(key, mods)| {
                let text = crate::shortcuts::format(*mods, *key);
                self.shortcut_editor.entries.iter().any(|e| {
                    crate::shortcuts::same(&e.shortcut, &text)
                        && self
                            .settings
                            .shortcuts
                            .iter()
                            .any(|(id, v)| id == &e.key && v.is_empty())
                })
            });
            if removed {
                return;
            }
        }

        // Tools > Macros > Run Macro (Alt+Shift+F8: Alt+F8 is the
        // Transformations panel's Rotate) and Macro Editor.
        if pressed(Key::F8, Modifiers::ALT | Modifiers::SHIFT) {
            self.open_run_macro();
            return;
        }
        if pressed(Key::F11, Modifiers::ALT) {
            self.open_macro_editor();
            return;
        }
        // Help > Search Commands, with or without a drawing open.
        if first_pressed(Key::P, cmd | Modifiers::SHIFT) {
            self.command_search.open();
            return;
        }
        // The Welcome Screen alone (no drawing open): only the commands
        // that need no drawing.
        if !self.has_document() {
            if pressed(Key::N, cmd) {
                self.request_new_document();
            }
            if pressed(Key::O, cmd) {
                self.open_dialog();
            }
            if pressed(Key::J, cmd) {
                self.dialog = crate::ui::dialogs::Dialog::Options;
            }
            if pressed(Key::F4, Modifiers::ALT) {
                self.request_exit();
            }
            return;
        }

        // Alt+Backspace undoes too, the older key for it (#2201).
        if pressed(Key::Z, cmd) || pressed(Key::Backspace, Modifiers::ALT) {
            self.undo();
        }
        if pressed(Key::Z, cmd | Modifiers::SHIFT) {
            self.redo();
        }
        if pressed(Key::S, cmd) {
            self.save_showing_progress(false);
        }
        if pressed(Key::S, cmd | Modifiers::SHIFT) {
            self.save_showing_progress(true);
        }
        if pressed(Key::S, Modifiers::ALT) && self.symmetry_edit.is_none() {
            self.create_symmetry();
        }
        if pressed(Key::E, Modifiers::ALT) {
            self.edit_symmetry();
        }
        if pressed(Key::E, Modifiers::ALT | Modifiers::SHIFT) {
            self.finish_symmetry_edit();
        }
        if pressed(Key::S, Modifiers::ALT | Modifiers::SHIFT) {
            self.remove_symmetry();
        }
        if pressed(Key::X, Modifiers::ALT) && self.selected_symmetry().is_some() {
            self.break_symmetry_link();
        }
        // Docker shortcuts (Ctrl+F9 Contour, Alt+F3 Lens, Alt+Enter
        // Properties, ...): toggle.
        for tab in crate::app::DockerTab::ALL {
            let label = tab.shortcut();
            // Transformations opens on a page, below.
            if label.is_empty() || tab == crate::app::DockerTab::Transformations {
                continue;
            }
            let Some((k, shift)) = Tool::parse_shortcut(label) else {
                continue;
            };
            let mut m = Modifiers::NONE;
            if label.contains("Ctrl+") {
                m |= cmd;
            }
            if label.contains("Alt+") {
                m |= Modifiers::ALT;
            }
            if shift {
                m |= Modifiers::SHIFT;
            }
            if pressed(k, m) {
                self.toggle_docker(tab);
            }
        }
        // Alt+F7 to Alt+F10: the Transformations docker on Position,
        // Rotate, Scale and Mirror or Size.
        for (k, tab) in [
            (Key::F7, crate::app::TransformTab::Position),
            (Key::F8, crate::app::TransformTab::Rotate),
            (Key::F9, crate::app::TransformTab::Scale),
            (Key::F10, crate::app::TransformTab::Size),
        ] {
            if pressed(k, Modifiers::ALT) {
                crate::ui::transform_docker::open(self, tab, true);
            }
        }
        if pressed(Key::O, cmd) {
            self.open_dialog();
        }
        if pressed(Key::N, cmd) {
            self.request_new_document();
        }
        if pressed(Key::E, cmd) {
            self.export();
        }
        // File > Export with Options: the options whatever the setting.
        // Unless the user gave the key to something else, such as the
        // Color Eyedropper for quick colour capture (#5049).
        if pressed(Key::E, cmd | Modifiers::SHIFT)
            && !crate::shortcuts::taken_by_other(
                &self.settings.shortcuts,
                "Ctrl+Shift+E",
                "menu.file.export_with_options",
            )
        {
            self.export_with_options();
        }
        if pressed(Key::I, cmd) {
            self.import();
        }
        if pressed(Key::G, cmd) {
            self.group_selection();
        }
        // Ctrl+Shift+G: unselected nodes filled or hollow.
        if pressed(Key::G, cmd | Modifiers::SHIFT) {
            self.settings.nodes.unselected_filled = !self.settings.nodes.unselected_filled;
        }
        if pressed(Key::U, cmd) {
            self.ungroup_selection();
        }
        // Bitmap adjustments of the Effects menu.
        if self
            .selected_rc()
            .iter()
            .any(|s| matches!(s.kind, ShapeKind::Bitmap { .. }))
        {
            for (key, mods, id) in [
                (Key::B, cmd, "brightness_contrast_intensity"),
                (Key::B, cmd | Modifiers::SHIFT, "color_balance"),
                (Key::U, cmd | Modifiers::SHIFT, "hue_saturation_lightness"),
            ] {
                if pressed(key, mods) {
                    crate::ui::effect_dialog::choose_effect(self, id);
                }
            }
        }
        if pressed(Key::Q, cmd | Modifiers::SHIFT) {
            self.convert_outline_to_object();
        } else if pressed(Key::Q, cmd) {
            self.convert_to_curves();
        }
        if pressed(Key::A, cmd) {
            // With a guideline selected: every guideline of the page, as
            // Edit > Select All > Guidelines (#1753).
            if !self.selected_guides.is_empty() && self.selection.is_empty() {
                self.select_all_guides();
            } else if self.tool == Tool::Shape && !self.selection.is_empty() {
                self.select_all_nodes();
            } else if !self.select_all_same_kind() {
                self.select_all();
            }
        }
        if pressed(Key::L, cmd) {
            self.combine();
        }
        // Copy Properties From: its dialog, then a click on the object
        // to copy from (#1345).
        if pressed(Key::A, cmd | Modifiers::SHIFT) {
            self.open_copy_properties();
        }
        if pressed(Key::J, cmd) {
            self.dialog = crate::ui::dialogs::Dialog::Options;
        }
        // Ctrl+Tab and Ctrl+Shift+Tab: the next and the previous document
        // tab, round the end (#2068, #2058).
        if self.docs.len() > 1 {
            let n = self.docs.len();
            if pressed(Key::Tab, Modifiers::CTRL) {
                self.switch_document((self.active_doc + 1) % n);
            } else if pressed(Key::Tab, Modifiers::CTRL | Modifiers::SHIFT) {
                self.switch_document((self.active_doc + n - 1) % n);
            }
        }
        // With the Shape tool, Tab steps through the nodes of the curve.
        let shape_tool = self.tool == Tool::Shape;
        if pressed(Key::Tab, Modifiers::NONE) && !(shape_tool && self.cycle_node(true)) {
            self.cycle_selection(true);
        }
        if pressed(Key::Tab, Modifiers::SHIFT) && !(shape_tool && self.cycle_node(false)) {
            self.cycle_selection(false);
        }
        if pressed(Key::K, cmd) {
            self.break_apart();
        }
        // Selection groups 0 to 9: Ctrl+number stores the selection under
        // the number, Alt+number adds the selection to it, the number
        // selects the group again (a second time also zooms to it). With
        // text selected Ctrl+8 and Ctrl+2 (and Ctrl+4 and Ctrl+6, #5203)
        // keep changing the text size.
        let text_selected = self
            .selected_rc()
            .iter()
            .any(|s| matches!(s.kind, ShapeKind::Text { .. }));
        for (n, k) in [
            Key::Num0,
            Key::Num1,
            Key::Num2,
            Key::Num3,
            Key::Num4,
            Key::Num5,
            Key::Num6,
            Key::Num7,
            Key::Num8,
            Key::Num9,
        ]
        .into_iter()
        .enumerate()
        {
            let n = n as u8;
            if pressed(k, cmd)
                && !self.selection.is_empty()
                && !(text_selected && matches!(n, 2 | 4 | 6 | 8))
            {
                self.set_selection_group(n, self.selection.clone());
            }
            if pressed(k, Modifiers::ALT) && !self.selection.is_empty() {
                let mut ids = self.selection_group(n);
                for id in self.selection.clone() {
                    if !ids.contains(&id) {
                        ids.push(id);
                    }
                }
                self.set_selection_group(n, ids);
            }
            if pressed(k, Modifiers::NONE) {
                self.recall_selection_group(n);
            }
        }
        // With the Shape tool and nodes selected, the segments between
        // them are copied, cut or duplicated.
        let segments = shape_tool && !self.node_selection.is_empty();
        // The windowing layer turns Ctrl+C, Ctrl+X and Ctrl+V (and
        // Ctrl+Insert, Shift+Delete and Shift+Insert) into copy, cut and
        // paste events instead of key presses; a paste event comes only
        // while the system clipboard holds text, which a copy here puts
        // there. Either form counts, once per frame.
        let (copy_event, cut_event, paste_text) = clipboard_events(&input.events);
        let paste_event = paste_text.is_some();
        let paste_modifiers = paste_event_modifiers(&input.events, input.modifiers);
        let pointer_paste = pressed(Key::V, cmd | Modifiers::SHIFT)
            || pasted_without_text == Some(true)
            || (paste_event && paste_modifiers.command && paste_modifiers.shift);
        // While a B-spline is drawn with Ctrl held (a straight line),
        // Ctrl+C and Ctrl+V make the next point fixed, as C and V alone
        // do, and copy or paste nothing (#2694).
        let mut spline_key = false;
        if let Some(c) = self.curve.as_mut().filter(|c| c.bspline) {
            if !input.modifiers.command {
                c.spline_fix_key = false;
            }
            spline_key = pressed(Key::C, cmd)
                || pressed(Key::V, cmd)
                || copy_event
                || paste_event
                || pasted_without_text.is_some();
            c.spline_fix_key |= spline_key;
        }
        if !spline_key
            && (pressed(Key::C, cmd) || copy_event)
            && !(segments && self.copy_segments())
        {
            self.copy_with_system();
        }
        if (pressed(Key::X, cmd) || cut_event) && !(segments && self.cut_segments()) {
            self.cut();
        }
        if spline_key {
            // The press made the next B-spline point fixed.
        } else if pressed(Key::V, cmd)
            || pressed(Key::V, cmd | Modifiers::SHIFT)
            || pressed(Key::Insert, Modifiers::SHIFT)
            || pressed(Key::Paste, Modifiers::NONE)
            || paste_event
            || pasted_without_text.is_some()
        {
            if pointer_paste {
                // Ctrl+Shift+V is Paste in View: the middle of the visible
                // area, taken at the press so a picture still being read
                // lands there (Paste at Pointer is in the page's menu).
                let at = self.view_center();
                self.paste_with_event_text_at(paste_text, Some(at));
            } else {
                self.paste_with_event_text(paste_text);
            }
        }
        if pressed(Key::D, cmd) && !(segments && self.duplicate_segments()) {
            self.duplicate_again();
        }
        // Ctrl+Space: the Pick tool, whatever tool is active; on the
        // Pick tool, back to the tool used before it, as Space does
        // (D#5059).
        if pressed(Key::Space, cmd) {
            if self.tool != Tool::Pick {
                self.set_tool(Tool::Pick);
            } else if self.previous_tool != Tool::Pick {
                self.choose_tool(self.previous_tool);
            }
        }
        // Order: Ctrl+Home/End to the front/back of the page, Shift+PgUp/PgDn
        // within the layer, Ctrl+PgUp/PgDn one step.
        if pressed(Key::Home, cmd) {
            self.order_page(true);
        } else if pressed(Key::PageUp, Modifiers::SHIFT) {
            self.order(0);
        }
        if pressed(Key::End, cmd) {
            self.order_page(false);
        } else if pressed(Key::PageDown, Modifiers::SHIFT) {
            self.order(3);
        }
        if pressed(Key::PageUp, cmd) {
            self.order(1);
        }
        if pressed(Key::PageDown, cmd) {
            self.order(2);
        }
        // The bracket keys order too (#2201): Ctrl+] and Ctrl+[ one step,
        // with Shift to the front and the back of the layer.
        if pressed(Key::CloseBracket, cmd) {
            self.order(1);
        }
        if pressed(Key::OpenBracket, cmd) {
            self.order(2);
        }
        if pressed(Key::CloseBracket, cmd | Modifiers::SHIFT) {
            self.order(0);
        }
        if pressed(Key::OpenBracket, cmd | Modifiers::SHIFT) {
            self.order(3);
        }
        // The rest of the menu shortcuts.
        if pressed(Key::P, cmd) {
            self.print();
        }
        if pressed(Key::R, cmd) {
            self.repeat_last();
        }
        if pressed(Key::M, cmd) {
            self.table_op(crate::table::TableOp::Merge);
        }
        if pressed(Key::W, cmd) {
            self.raster.borrow_mut().invalidate();
        }
        if pressed(Key::F4, cmd) {
            self.close_document();
        }
        if pressed(Key::F4, Modifiers::ALT) {
            self.request_exit();
        }
        if pressed(Key::F12, Modifiers::ALT) {
            self.align_chars_to_baseline();
        }
        // F9: View > Full-Screen Preview (#2195). The press is taken so
        // that the preview, drawn later this frame, does not see it as
        // its own F9 and close at once; while it shows, its F9 closes it.
        if !self.fullscreen_preview && first_pressed(Key::F9, Modifiers::NONE) {
            ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F9));
            crate::ui::preview::begin(self, ctx, false);
        }
        // F11: the Edit Fill dialog. F3: zoom out.
        if pressed(Key::F11, Modifiers::NONE) {
            self.open_edit_fill();
        }
        if pressed(Key::F3, Modifiers::NONE) {
            self.zoom_step(false);
        }
        // Shift+F3: Text > Change Case for the selected text (#801).
        if pressed(Key::F3, Modifiers::SHIFT)
            && self
                .selected_shapes()
                .iter()
                .any(|s| matches!(s.kind, ShapeKind::Text { .. }))
        {
            self.dialog = crate::ui::dialogs::Dialog::ChangeCase(crate::ops2::CaseMode::Sentence);
        }
        // Into the selected clip frame's contents, and out again.
        if pressed(Key::F3, cmd | Modifiers::SHIFT) {
            self.toggle_clip_frame_edit();
        }
        if pressed(Key::T, cmd | Modifiers::SHIFT) {
            self.open_edit_text_dialog();
        }
        if pressed(Key::Q, Modifiers::ALT) {
            self.snap.off = !self.snap.off;
        }
        if pressed(Key::Z, Modifiers::ALT) {
            self.snap.objects = !self.snap.objects;
        }
        if pressed(Key::Y, cmd) {
            self.snap.grid = !self.snap.grid;
        }
        if pressed(Key::A, Modifiers::ALT | Modifiers::SHIFT) {
            self.snap.alignment_guides = !self.snap.alignment_guides;
        }
        if pressed(Key::D, Modifiers::ALT | Modifiers::SHIFT) {
            self.snap.dynamic_guides = !self.snap.dynamic_guides;
        }
        if pressed(Key::R, Modifiers::ALT | Modifiers::SHIFT) {
            self.show_rulers = !self.show_rulers;
        }
        // View > Guidelines and View > Grid > Document Grid (#2201).
        if pressed(Key::Semicolon, cmd) {
            self.show_guides = !self.show_guides;
        }
        if pressed(Key::Quote, cmd) {
            self.show_grid = !self.show_grid;
        }
        // Edit > Invert Selection (#2201).
        if pressed(Key::I, cmd | Modifiers::SHIFT) {
            self.invert_selection();
        }
        // Text > Bullets On/Off (#3593).
        if pressed(Key::L, cmd | Modifiers::SHIFT) {
            self.toggle_bullets();
        }
        // Ctrl+8 and Ctrl+2: selected text one keyboard text increment
        // larger or smaller (Options > Text).
        if self
            .selected_rc()
            .iter()
            .any(|s| matches!(s.kind, ShapeKind::Text { .. }))
        {
            if pressed(Key::Num8, cmd) {
                self.step_text_size(true);
            }
            if pressed(Key::Num2, cmd) {
                self.step_text_size(false);
            }
            // Ctrl+6 and Ctrl+4 (keypad right and left): the next or
            // previous size of the font size list (#5203).
            if pressed(Key::Num6, cmd) {
                self.step_text_size_list(true);
            }
            if pressed(Key::Num4, cmd) {
                self.step_text_size_list(false);
            }
            // Ctrl+Shift+> and Ctrl+Shift+<: the letters further apart
            // or closer (#193).
            if pressed(Key::Period, cmd | Modifiers::SHIFT) {
                self.step_char_spacing(true);
            }
            if pressed(Key::Comma, cmd | Modifiers::SHIFT) {
                self.step_char_spacing(false);
            }
        }
        if pressed(Key::Plus, cmd) || pressed(Key::Equals, cmd) {
            self.zoom_step(true);
        }
        if pressed(Key::Minus, cmd) {
            self.zoom_step(false);
        }
        if pressed(Key::Delete, Modifiers::NONE) || pressed(Key::Backspace, Modifiers::NONE) {
            // A node marquee still open (Delete pressed before or with the
            // release) first takes its nodes, so the key deletes those
            // rather than the whole object (#6386).
            if self.tool == Tool::Shape {
                match std::mem::replace(&mut self.drag, Drag::None) {
                    Drag::NodeMarquee { start, current } => {
                        self.finish_node_marquee(start, current)
                    }
                    Drag::NodeLasso { points } => self.finish_node_lasso(&points),
                    other => self.drag = other,
                }
            }
            if self.curve.is_some() {
                // While a curve is drawn the keys take its last node back,
                // never the selection (#1527).
                self.curve_remove_last_node();
            } else if matches!(self.tool, Tool::MeshFill | Tool::Shape)
                && self.selected_mesh_node().is_some()
            {
                self.delete_mesh_lines();
            } else if matches!(self.tool, Tool::InteractiveFill | Tool::Shape)
                && self.selected_color_point().is_some()
            {
                // The chosen colour point goes, while two stay.
                self.delete_color_point();
            } else if matches!(self.tool, Tool::Envelope | Tool::Shape)
                && self.selected_envelope_node().is_some()
            {
                // The node goes; a corner stays (the status bar says so).
                self.delete_selected_envelope_node();
            } else if self.tool == Tool::Shape && self.delete_chosen_segment() {
                // A segment clicked on went; its nodes stay.
            } else if self.tool == Tool::Shape && !self.node_selection.is_empty() {
                self.delete_selected_nodes();
            } else if self.tool == Tool::VariableOutline && self.delete_variable_outline_node() {
                // The width node went, the object stays.
            } else if self.tool == Tool::AnchorEditing && self.delete_selected_anchor() {
                // The anchor went, the object stays.
            } else if self.delete_picked_shadow() {
                // The chosen drop shadow went, its object stays (#2545).
            } else if !self.selected_guides.is_empty() {
                if !self.delete_selected_guides() {
                    self.status = crate::i18n::tr("status.guideline_locked");
                }
            } else if first_pressed(Key::Delete, Modifiers::NONE)
                || first_pressed(Key::Backspace, Modifiers::NONE)
            {
                // Whole objects go only on a press of their own, never on
                // the repeats of a key held down: the press that took the
                // chosen nodes (or the last node of a curve being drawn)
                // must not run on into the drawing itself (#1982).
                self.delete_selection();
            }
        }
        if first_pressed(Key::Delete, cmd)
            && self.curve.is_none()
            && self.tool != Tool::Shape
            && !self.editing_text()
        {
            self.delete_unselected();
        }
        if pressed(Key::F4, Modifiers::SHIFT) {
            self.zoom_to_page();
        }
        if pressed(Key::F4, Modifiers::NONE) {
            self.zoom_to_fit();
        }
        if pressed(Key::F2, Modifiers::SHIFT) {
            self.zoom_to_selection();
        }
        // Over the Objects panel's list, F2 renames the selected layer or
        // object there, in place (#4472).
        let over_objects = self
            .objects_hover_frame
            .is_some_and(|f| f + 1 >= ctx.cumulative_frame_nr());
        if over_objects && pressed(Key::F2, Modifiers::NONE) {
            crate::ui::objects_docker::rename_selected_in_place(self, ctx);
        } else if pressed(Key::F2, Modifiers::NONE) && self.tool != Tool::Zoom {
            // One zoom, then back to the tool before (#1039); Z keeps
            // the Zoom tool.
            self.set_tool(Tool::Zoom);
            self.zoom_one_shot = true;
        }
        // + and -: with the Shape tool and nodes chosen, a node in the
        // middle of each segment ending at them, and deleting them; with a
        // Pick tool and a selection, + duplicates it in place; otherwise
        // a zoom step about the window's centre.
        let node_keys = self.tool == Tool::Shape && !self.node_selection.is_empty();
        let pick_selection =
            matches!(self.tool, Tool::Pick | Tool::FreeformPick) && !self.selection.is_empty();
        if pressed(Key::Plus, Modifiers::NONE) || pressed(Key::Equals, Modifiers::NONE) {
            if node_keys {
                self.add_node_midpoints();
            } else if pick_selection && pressed(Key::Plus, Modifiers::NONE) {
                self.duplicate_in_place();
                self.status = crate::i18n::tr("status.duplicated_in_place");
            } else {
                let c = self.canvas_rect.center();
                self.view.zoom_at(c, 1.25);
            }
        }
        if pressed(Key::Minus, Modifiers::NONE) {
            if node_keys {
                self.delete_selected_nodes();
            } else {
                let c = self.canvas_rect.center();
                self.view.zoom_at(c, 0.8);
            }
        }
        if pressed(Key::Enter, Modifiers::NONE) {
            let crop = self.tool == Tool::Crop && self.crop_area.is_some();
            let drawing = self.curve.is_some();
            if crop {
                self.apply_crop();
            }
            self.finish_curve();
            // Nothing for Enter to finish: the tool's options (#5667).
            if !crop && !drawing {
                self.enter_opens_tool_options();
            }
        }
        // Space while a B-spline is drawn: a control point where the
        // pointer is, and the curve goes on (#4087); it neither ends the
        // curve nor picks the Pick tool then.
        if pressed(Key::Space, Modifiers::NONE) && self.curve.as_ref().is_some_and(|c| c.bspline) {
            if let Some(at) = self.pointer_page {
                self.bspline_point_at(at, false);
            }
        }
        // Space finishes a Bezier curve, or a Freehand line of clicks
        // (#2339), too (then, as the Pick tool's key, it switches to Pick).
        if pressed(Key::Space, Modifiers::NONE)
            && matches!(self.tool, Tool::Bezier | Tool::Freehand)
        {
            // A Freehand line of clicks ends where the pointer is: a last
            // node there, unless the pointer is on the last node or off
            // the drawing (#3192).
            if self.tool == Tool::Freehand {
                self.freehand_node_at_pointer(ctx.input(|i| i.modifiers));
            }
            self.finish_curve();
        }
        // Esc with a menu or a list open only closes it.
        // Esc with a crop area waiting only clears it.
        if pressed(Key::Escape, Modifiers::NONE)
            && !egui::Popup::is_any_open(ctx)
            && self.crop_area.take().is_none()
        {
            // A curve being drawn is finished as it stands, the segment
            // to the pointer dropped; the tool stays (#314). A lone first
            // node is dropped.
            if self.curve.as_ref().is_some_and(|c| c.nodes.len() >= 2) {
                self.finish_curve();
                return;
            }
            // Editing a symbol with nothing selected: Finish (#1980).
            if self.selection.is_empty() && self.symbol_edit_index().is_some() {
                self.finish_clip_frame_edit();
                return;
            }
            // In focus mode with nothing selected: one level out.
            if self.selection.is_empty() && self.focus_target().is_some() {
                self.focus_up();
            }
            self.curve = None;
            self.curve_steps.clear();
            self.dimension_points.clear();
            self.eyedropper_reset();
            self.pending_palette_sample = false;
            self.palette_shades = None;
            self.palette_expanded = None;
            self.select(Vec::new());
            self.deselect_guides();
            if self.tool != Tool::Pick {
                self.set_tool(Tool::Pick);
            }
        }
        // Page Down and Page Up go to the next and the previous page; past
        // the last or the first page they offer a new one there: the
        // Insert Page dialog, after or before it (#1752).
        if pressed(Key::PageDown, Modifiers::NONE) {
            let i = self.page_index();
            if i + 1 < self.doc().pages.len() {
                self.goto_page(i + 1);
            } else {
                self.dialog = crate::ui::dialogs::Dialog::InsertPage {
                    count: 1,
                    after: true,
                };
            }
        }
        if pressed(Key::PageUp, Modifiers::NONE) {
            let i = self.page_index();
            if i > 0 {
                self.goto_page(i - 1);
            } else {
                self.dialog = crate::ui::dialogs::Dialog::InsertPage {
                    count: 1,
                    after: false,
                };
            }
        }
        // While a curve with handles is drawn (Bezier, Pen) C, S and Y
        // set the last node's type, as with the Shape tool, and pick no
        // tool: S and Y switched to the Sketch and Polygon tools and the
        // curve was dropped (#2876).
        if self
            .curve
            .as_ref()
            .is_some_and(|c| c.smooth && !c.bspline && !c.nodes.is_empty())
        {
            use tracedraw_core::nodes::NodeType;
            for (k, ty) in [
                (Key::C, NodeType::Cusp),
                (Key::S, NodeType::Smooth),
                (Key::Y, NodeType::Symmetrical),
            ] {
                if pressed(k, Modifiers::NONE) {
                    if let Some(c) = &mut self.curve {
                        c.set_last_node_type(ty);
                    }
                    return;
                }
            }
        }
        // The Shape tool with nodes chosen: C makes them cusp, S smooth
        // and Y symmetrical (before the alignment and tool letters).
        // Each key names one type: C used to turn a cusp node smooth
        // and S to make nodes symmetrical, so neither key gave the type
        // it stands for on the node it was pressed on (#2210).
        let nodes_chosen = self.tool == Tool::Shape && !self.node_selection.is_empty();
        if nodes_chosen {
            // The node commands' own keys (Object > Nodes, Shift and a
            // letter: To Line Shift+L, To Curve Shift+U, Cusp Shift+C,
            // Smooth Shift+M, Symmetrical Shift+Y, Break Shift+B, Join
            // Shift+J; #2001).
            if let Some(id) = presses
                .iter()
                .find_map(|(k, m)| App::node_command_key(*k, *m))
            {
                self.run_node_command(id);
                return;
            }
            use tracedraw_core::nodes::NodeType;
            // A B-spline's control point has two states, so C still
            // switches a fixed one back to floating (#1758).
            let cusp = if self.chosen_spline_points() == Some(true) {
                NodeType::Smooth
            } else {
                NodeType::Cusp
            };
            for (k, ty) in [
                (Key::C, cusp),
                (Key::S, NodeType::Smooth),
                (Key::Y, NodeType::Symmetrical),
            ] {
                if pressed(k, Modifiers::NONE) {
                    self.set_selected_node_type(ty);
                    return;
                }
            }
            // Home and End: the curve's first and last node.
            if pressed(Key::Home, Modifiers::NONE) && self.select_end_node(true) {
                return;
            }
            if pressed(Key::End, Modifiers::NONE) && self.select_end_node(false) {
                return;
            }
        }
        // Align shortcuts: plain letters with a selection; with the Shape
        // tool and two or more nodes chosen they align the nodes (C stays
        // the node's cusp key there, P has no node version).
        // (Not while a curve is drawn: C there makes a cusp.)
        if nodes_chosen && self.node_selection.len() >= 2 && self.curve.is_none() {
            use crate::ops::Align;
            for (k, a) in [
                (Key::L, Align::Left),
                (Key::R, Align::Right),
                (Key::T, Align::Top),
                (Key::B, Align::Bottom),
                (Key::E, Align::CenterH),
            ] {
                if pressed(k, Modifiers::NONE) && self.align_nodes_to(a) {
                    return;
                }
            }
        }
        // With guidelines selected and no object, C, E and P put them on
        // the middle of the page (#5594). Only with the Pick tool, the
        // one that selects and edits guidelines: with another tool the
        // keys stay its shortcuts, whatever guideline was selected last.
        if matches!(self.tool, Tool::Pick | Tool::FreeformPick)
            && self.selection.is_empty()
            && !self.selected_guides.is_empty()
            && !nodes_chosen
            && self.curve.is_none()
        {
            use crate::ops::Align;
            for (k, a) in [
                (Key::C, Align::CenterV),
                (Key::E, Align::CenterH),
                (Key::P, Align::CenterPage),
            ] {
                // The key is used even when no guideline moved, so it
                // never falls through to a tool shortcut.
                if pressed(k, Modifiers::NONE) {
                    self.center_selected_guides(a);
                    return;
                }
            }
        }
        if !self.selection.is_empty() && !nodes_chosen && self.curve.is_none() {
            use crate::ops::Align;
            for (k, a) in [
                (Key::L, Align::Left),
                (Key::R, Align::Right),
                (Key::T, Align::Top),
                (Key::B, Align::Bottom),
                (Key::E, Align::CenterH),
                (Key::C, Align::CenterV),
                (Key::P, Align::CenterPage),
            ] {
                if pressed(k, Modifiers::NONE) {
                    self.align(a);
                    return;
                }
            }
            // Distribute: Shift and the letter that aligns the same way,
            // Shift+P and Shift+A for equal gaps across and down (#2147).
            // The Distribute commands had no keys at all, so Shift+E and
            // Shift+C did nothing.
            for (k, d) in App::DISTRIBUTE_KEYS {
                if pressed(k, Modifiers::SHIFT) {
                    self.distribute(d);
                    return;
                }
            }
        }
        // Options > Edit: X, Shift+X and D for the fill and outline
        // (#5666), before the tools those keys pick.
        if self.settings.fill_outline_keys {
            if first_pressed(Key::X, Modifiers::NONE) {
                self.toggle_color_target();
                return;
            }
            if first_pressed(Key::X, Modifiers::SHIFT) {
                self.swap_colors();
                return;
            }
            if first_pressed(Key::D, Modifiers::NONE) {
                self.default_fill_outline();
                return;
            }
        }
        // Tool shortcuts: user overrides from Options, then the defaults.
        for group in crate::tools::GROUPS {
            for t in group.tools {
                // Every key the tool has (#822).
                let labels =
                    crate::shortcuts::keys_for(&self.settings.shortcuts, t.id(), t.shortcut());
                for label in labels {
                    // Any of Ctrl, Alt and Shift with a key, as menu commands.
                    let keys = crate::shortcuts::parse(&label).or_else(|| {
                        Tool::parse_shortcut(&label).map(|(k, shift)| {
                            let mods = if shift {
                                Modifiers::SHIFT
                            } else {
                                Modifiers::NONE
                            };
                            (mods, k)
                        })
                    });
                    if let Some((mods, k)) = keys {
                        // W and K during a move say what a drop on a clip
                        // frame does; they pick no tool then.
                        let drop_key = matches!(self.drag, Drag::Move { .. })
                            && mods.is_none()
                            && matches!(k, Key::W | Key::K);
                        // C and V while a B-spline is drawn make the next
                        // point fixed (#2060); they pick no tool then.
                        let drop_key = drop_key
                            || (self.curve.as_ref().is_some_and(|c| c.bspline)
                                && mods.is_none()
                                && matches!(k, Key::C | Key::V | Key::Space));
                        // C while a shape is dragged leaves copies of it.
                        let drop_key = drop_key
                            || (self.trail_key_busy()
                                && mods.is_none()
                                && k == crate::drag_copies::TRAIL_KEY);
                        // A key held picks its tool once: the presses it
                        // repeats would send Space back and forth between
                        // the Pick tool and the tool before it (#1502).
                        if first_pressed(k, mods) && !drop_key {
                            if *t == Tool::Pick && pointer_busy {
                                continue;
                            }
                            if self.pick_tool_by_key(*t, pointer_busy, k == Key::Space) {
                                return;
                            }
                        }
                    }
                }
            }
        }
        // Options > Edit: with the Objects panel clicked last, Up and Down
        // move the selection to the row above or below, Ctrl+Up and
        // Ctrl+Down move the object up or down the stack (#6239). The
        // arrows nudge again once the drawing is clicked.
        let presses: Vec<(Key, Modifiers)> = if self.objects_panel_arrows() {
            let mut rest = Vec::new();
            for (key, mods) in presses {
                let up = match key {
                    Key::ArrowUp => true,
                    Key::ArrowDown => false,
                    _ => {
                        rest.push((key, mods));
                        continue;
                    }
                };
                if mods.matches_exact(Modifiers::NONE) {
                    self.select_neighbour_row(up);
                } else if mods.matches_exact(Modifiers::COMMAND) {
                    self.order(if up { 1 } else { 2 });
                } else {
                    rest.push((key, mods));
                }
            }
            rest
        } else {
            presses
        };
        // Arrow nudge: plain, Shift super nudge, Ctrl micro nudge
        // (Document Setup > Rulers).
        let mut d = Vec2::ZERO;
        let mut pan = egui::Vec2::ZERO;
        for (key, mods) in &presses {
            // Alt+arrows scroll the view, Alt+Shift+arrows further (#5607).
            if mods.matches_exact(Modifiers::ALT) || mods.matches_exact(Modifiers::ALT | Modifiers::SHIFT) {
                pan += arrow_pan(*key, mods.shift);
                continue;
            }
            let step = if mods.matches_exact(Modifiers::NONE) {
                self.nudge_mm
            } else if mods.matches_exact(Modifiers::SHIFT) {
                self.settings.super_nudge_mm.max(1e-6)
            } else if mods.matches_exact(Modifiers::COMMAND) {
                self.settings.micro_nudge_mm.max(1e-6)
            } else {
                continue;
            };
            match key {
                Key::ArrowLeft => d.x -= step,
                Key::ArrowRight => d.x += step,
                Key::ArrowUp => d.y += step,
                Key::ArrowDown => d.y -= step,
                _ => {}
            }
        }
        if pan != egui::Vec2::ZERO {
            self.view.pan(pan);
        }
        if d.hypot() > 0.0 {
            // With the Shape tool a chosen control handle moves (#2819),
            // else the chosen nodes.
            let shape = self.tool == Tool::Shape;
            if shape && self.nudge_chosen_handle(d) {
                // The handle moved.
            } else if shape && self.nudge_text_chars(d) {
                // Chosen characters of a text moved (#4542).
            } else if shape && !self.node_selection.is_empty() {
                self.nudge_nodes(d);
            } else {
                self.nudge(d);
            }
        }
    }
}

/// Whether a key press is a command while a text is being edited: it
/// types nothing and the typing has no use for it. The function keys
/// (F1 to F35, with any modifiers; F2 to F4 zoom first, see
/// `text_view_keys`), Alt+Backspace, and Ctrl (Cmd) with a key the
/// typing does not take (the typing keeps Ctrl+Space, the size and
/// spacing keys, the caret keys, select all, the alignment and style
/// keys, the clipboard keys and the editing keys). AltGr (Ctrl+Alt)
/// types characters and is never a command.
fn text_command_key(key: Key, mods: Modifiers) -> bool {
    if crate::shortcuts::is_modifier(key) {
        return false;
    }
    let function = matches!(
        key,
        Key::F1
            | Key::F2
            | Key::F3
            | Key::F4
            | Key::F5
            | Key::F6
            | Key::F7
            | Key::F8
            | Key::F9
            | Key::F10
            | Key::F11
            | Key::F12
            | Key::F13
            | Key::F14
            | Key::F15
            | Key::F16
            | Key::F17
            | Key::F18
            | Key::F19
            | Key::F20
            | Key::F21
            | Key::F22
            | Key::F23
            | Key::F24
            | Key::F25
            | Key::F26
            | Key::F27
            | Key::F28
            | Key::F29
            | Key::F30
            | Key::F31
            | Key::F32
            | Key::F33
            | Key::F34
            | Key::F35
    );
    if function {
        return true;
    }
    if key == Key::Backspace && mods.matches_exact(Modifiers::ALT) {
        return true;
    }
    let ctrl = mods.command && !crate::text_editing::altgr(&mods);
    // Ctrl+Shift+L turns bullets on or off (#3593); Ctrl+L aligns left.
    if ctrl && key == Key::L && mods.matches_exact(Modifiers::COMMAND | Modifiers::SHIFT) {
        return true;
    }
    ctrl && !matches!(
        key,
        Key::Space
            | Key::Num8
            | Key::Num2
            // The next and previous size of the size list (#5738): taken
            // as commands, they never reached the text being edited.
            | Key::Num6
            | Key::Num4
            | Key::Period
            | Key::Comma
            | Key::A
            | Key::L
            | Key::E
            | Key::R
            | Key::J
            | Key::H
            | Key::N
            | Key::B
            | Key::I
            | Key::U
            | Key::C
            | Key::V
            | Key::X
            | Key::Backspace
            | Key::Delete
            | Key::ArrowLeft
            | Key::ArrowRight
            | Key::ArrowUp
            | Key::ArrowDown
            | Key::Home
            | Key::End
            | Key::Insert
            | Key::Enter
            | Key::Tab
            | Key::Escape
    )
}

/// How far Alt+arrow moves the view, in screen points: the drawing
/// slides the other way, so Alt+Left shows what is left of the window
/// (#5607). Shift moves four times as far.
pub(crate) fn arrow_pan(key: Key, far: bool) -> egui::Vec2 {
    let step = if far { 240.0 } else { 60.0 };
    match key {
        Key::ArrowLeft => egui::vec2(step, 0.0),
        Key::ArrowRight => egui::vec2(-step, 0.0),
        Key::ArrowUp => egui::vec2(0.0, step),
        Key::ArrowDown => egui::vec2(0.0, -step),
        _ => egui::Vec2::ZERO,
    }
}

/// A key that, with Ctrl (Command on macOS), edits the text of a field:
/// select all, copy, cut, paste, undo, redo, and the moves and deletes by
/// word. A field with the keyboard keeps these; other Ctrl shortcuts are
/// commands for the drawing.
/// F1 to F12, which no field types or edits with (#3931).
fn function_key(key: Key) -> bool {
    matches!(
        key,
        Key::F1
            | Key::F2
            | Key::F3
            | Key::F4
            | Key::F5
            | Key::F6
            | Key::F7
            | Key::F8
            | Key::F9
            | Key::F10
            | Key::F11
            | Key::F12
    )
}

fn field_editing_key(key: Key) -> bool {
    matches!(
        key,
        Key::A
            | Key::C
            | Key::V
            | Key::X
            | Key::Z
            | Key::Y
            | Key::Backspace
            | Key::Delete
            | Key::ArrowLeft
            | Key::ArrowRight
            | Key::ArrowUp
            | Key::ArrowDown
            | Key::Home
            | Key::End
            | Key::Insert
            | Key::Enter
            | Key::Tab
    )
}

/// Put `probe` next to the object `text` inside the container `s` (in
/// the same group or clip frame, so the same warps draw it); whether
/// `text` was found.
fn insert_beside(
    s: &mut tracedraw_core::Shape,
    text: ShapeId,
    probe: &tracedraw_core::Shape,
    depth: usize,
) -> bool {
    if depth > MAX_HIT_DEPTH {
        return false;
    }
    let list = match &mut s.kind {
        ShapeKind::Group { children } => children,
        ShapeKind::ClipFrame { contents, .. } => contents,
        _ => return false,
    };
    if let Some(i) = list.iter().position(|c| c.id == text) {
        list.insert(i + 1, probe.clone());
        return true;
    }
    list.iter_mut()
        .any(|c| insert_beside(c, text, probe, depth + 1))
}

/// The page outline of the part `id` of `s` as `s` draws it, through the
/// warps on `s` and on the containers inside it.
fn drawn_path_of(
    s: &tracedraw_core::Shape,
    id: ShapeId,
    depth: usize,
) -> Option<tracedraw_core::geometry::BezPath> {
    if depth > MAX_HIT_DEPTH {
        return None;
    }
    let drawn;
    let s = if s.effects.iter().any(|e| e.warps_outline()) {
        drawn = tracedraw_core::live::evaluate(s).main;
        &drawn
    } else {
        s
    };
    if s.id == id {
        return Some(s.page_path());
    }
    let list = match &s.kind {
        ShapeKind::Group { children } => children,
        ShapeKind::ClipFrame { contents, .. } => contents,
        _ => return None,
    };
    list.iter().find_map(|c| {
        let mut c = c.clone();
        c.transform_by(s.transform);
        drawn_path_of(&c, id, depth + 1)
    })
}

/// The scale factor of a rotate drag: with Shift, the pointer's distance
/// from the centre of rotation against its distance when the turn
/// started, kept away from zero; 1 without Shift or when the turn
/// started on the centre itself (#3772).
pub(crate) fn rotate_drag_scale(shift: bool, start_radius: f64, radius: f64) -> f64 {
    if !shift || !(start_radius > 1e-6) || !radius.is_finite() {
        return 1.0;
    }
    (radius / start_radius).max(0.01)
}

#[cfg(test)]
mod paste_shortcut_tests {
    use super::*;

    /// #5738: the typing keeps every key that sizes the text being
    /// edited. Ctrl+6 and Ctrl+4 (the keypad's right and left with Num
    /// Lock on, the next and previous size of the size list) were taken
    /// as commands before the text saw them, so they did nothing with a
    /// word selected in the Text tool; Ctrl+8 and Ctrl+2 worked. A key
    /// the typing has no use for stays a command.
    #[test]
    fn the_typing_keeps_the_keys_that_size_the_text() {
        let cmd = Modifiers::COMMAND;
        for key in [Key::Num8, Key::Num2, Key::Num6, Key::Num4] {
            assert!(!text_command_key(key, cmd), "{key:?}");
        }
        assert!(text_command_key(Key::Num5, cmd));
        assert!(text_command_key(Key::S, cmd));
    }

    fn key_event(key: Key, pressed: bool, modifiers: Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        }
    }

    fn frame(ctx: &egui::Context, app: &mut App, events: Vec<egui::Event>) {
        let input = egui::RawInput {
            screen_rect: Some(app.canvas_rect),
            events,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |_| app.keyboard(ctx));
        output.textures_delta.clear();
    }

    fn picture() -> crate::clipboard::Handed {
        let image = image::RgbaImage::from_pixel(4, 2, image::Rgba([25, 80, 140, 255]));
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .expect("PNG");
        crate::clipboard::Handed {
            files: vec![crate::clipboard::PastedFile {
                name: "pasted.png".into(),
                mime: "image/png".into(),
                bytes: png,
            }],
            ..Default::default()
        }
    }

    /// #5607: Alt+arrows scroll the view and move no object.
    #[test]
    fn alt_arrows_scroll_the_view() {
        let ctx = egui::Context::default();
        let mut app = App::headless();
        app.canvas_rect = egui::Rect::from_min_max(egui::pos2(50.0, 50.0), egui::pos2(850.0, 650.0));
        let before = app.view.origin;
        frame(
            &ctx,
            &mut app,
            vec![
                key_event(Key::ArrowLeft, true, Modifiers::ALT),
                key_event(Key::ArrowLeft, false, Modifiers::ALT),
            ],
        );
        assert!(app.view.origin.x > before.x, "the drawing slid right");
        let before = app.view.origin;
        frame(
            &ctx,
            &mut app,
            vec![
                key_event(Key::ArrowDown, true, Modifiers::ALT | Modifiers::SHIFT),
                key_event(Key::ArrowDown, false, Modifiers::ALT | Modifiers::SHIFT),
            ],
        );
        assert!(app.view.origin.y < before.y);
        assert_eq!(arrow_pan(Key::ArrowUp, true).y, 4.0 * arrow_pan(Key::ArrowUp, false).y);
    }

    /// D#5056: Space given to a command runs it, and the tool stays.
    #[test]
    fn space_given_to_a_command_runs_it() {
        let ctx = egui::Context::default();
        let mut app = App::headless();
        app.canvas_rect = egui::Rect::from_min_max(egui::pos2(50.0, 50.0), egui::pos2(850.0, 650.0));
        app.settings.space_shortcut = true;
        app.settings.shortcuts = vec![("menu.view.zoom_selected".into(), "Space".into())];
        app.set_tool(Tool::Rectangle);
        frame(
            &ctx,
            &mut app,
            vec![
                key_event(Key::Space, true, Modifiers::NONE),
                key_event(Key::Space, false, Modifiers::NONE),
            ],
        );
        assert_eq!(app.pending_command.as_deref(), Some("menu.view.zoom_selected"));
        assert_eq!(app.tool, Tool::Rectangle, "Space did not pick the Pick tool");
    }

    #[test]
    fn paste_in_view_uses_the_event_modifiers_and_pastes_only_once() {
        let mods = Modifiers::COMMAND | Modifiers::SHIFT;
        for zoom in [0.75, 3.0, 10.0] {
            for kind in 0..4 {
                let ctx = egui::Context::default();
                let mut app = App::headless();
                app.canvas_rect =
                    egui::Rect::from_min_max(egui::pos2(50.0, 50.0), egui::pos2(850.0, 650.0));
                app.view.zoom = zoom;
                app.view.origin = egui::pos2(128.0, 540.0);
                let pointer = egui::pos2(326.0, 210.0);
                let target = app.view_center();
                // Neither the pointer nor the last canvas hover decides.
                app.pointer_page = Some(Point::new(-100.0, -200.0));
                let mut events = vec![
                    egui::Event::ModifiersChanged(mods),
                    egui::Event::PointerMoved(pointer),
                ];
                match kind {
                    0 => events.push(egui::Event::Paste(String::new())),
                    1 => events.push(key_event(Key::V, false, mods)),
                    2 => events.push(key_event(Key::V, true, mods)),
                    _ => {
                        events.push(key_event(Key::V, true, mods));
                        events.push(egui::Event::Paste(String::new()));
                    }
                }
                // A quick release before the next frame still uses Shift.
                events.push(egui::Event::ModifiersChanged(Modifiers::NONE));
                crate::clipboard::expect_handed();
                frame(&ctx, &mut app, events);
                assert!(app.selection.is_empty());
                // The pointer and view move while the browser reads the file.
                app.view.pan(egui::vec2(120.0, -70.0));
                frame(
                    &ctx,
                    &mut app,
                    vec![egui::Event::PointerMoved(egui::pos2(700.0, 580.0))],
                );
                crate::clipboard::hand_over(picture());
                app.take_handed_pastes();
                let bounds = app.selection_bounds().expect("pasted picture");
                assert!(
                    (bounds.center() - target).hypot() < 1e-6,
                    "{bounds:?} {target:?}"
                );
                let revision = app.engine.revision();
                frame(
                    &ctx,
                    &mut app,
                    vec![key_event(
                        Key::V,
                        false,
                        if kind == 1 { Modifiers::NONE } else { mods },
                    )],
                );
                assert_eq!(
                    app.engine.revision(),
                    revision,
                    "no second paste on release"
                );
            }
        }
    }

    #[test]
    fn paste_in_view_without_a_canvas_pointer_uses_the_view_center() {
        let ctx = egui::Context::default();
        let mut app = App::headless();
        app.canvas_rect =
            egui::Rect::from_min_max(egui::pos2(80.0, 70.0), egui::pos2(780.0, 570.0));
        let target = app.view_center();
        crate::clipboard::expect_handed();
        frame(
            &ctx,
            &mut app,
            vec![
                egui::Event::ModifiersChanged(Modifiers::COMMAND | Modifiers::SHIFT),
                egui::Event::PointerMoved(egui::pos2(15.0, 15.0)),
                egui::Event::Paste(String::new()),
            ],
        );
        crate::clipboard::hand_over(picture());
        app.take_handed_pastes();
        let bounds = app.selection_bounds().expect("pasted picture");
        assert!((bounds.center() - target).hypot() < 1e-6);
    }

    #[test]
    fn a_browser_picture_ready_before_the_shortcut_frame_keeps_its_place() {
        let ctx = egui::Context::default();
        let mut app = App::headless();
        app.canvas_rect =
            egui::Rect::from_min_max(egui::pos2(50.0, 50.0), egui::pos2(850.0, 650.0));
        let pointer = egui::pos2(530.0, 240.0);
        let target = app.view_center();
        crate::clipboard::expect_handed();
        crate::clipboard::hand_over(picture());
        frame(
            &ctx,
            &mut app,
            vec![
                egui::Event::ModifiersChanged(Modifiers::COMMAND | Modifiers::SHIFT),
                egui::Event::PointerMoved(pointer),
                egui::Event::Paste(String::new()),
            ],
        );
        assert!(
            app.selection.is_empty(),
            "the shortcut waits for the handed picture"
        );
        app.take_handed_pastes();
        let bounds = app.selection_bounds().expect("pasted picture");
        assert!((bounds.center() - target).hypot() < 1e-6);
        let layer = app
            .doc()
            .page(app.page)
            .expect("page")
            .layers
            .first()
            .expect("layer");
        assert_eq!(layer.shapes.len(), 1, "one picture per paste");
    }

    #[test]
    fn paste_on_press_survives_releasing_ctrl_first_in_one_or_separate_frames() {
        for pointer_paste in [false, true] {
            for separate_frames in [false, true] {
                let ctx = egui::Context::default();
                let mut app = App::headless();
                app.canvas_rect =
                    egui::Rect::from_min_max(egui::pos2(50.0, 50.0), egui::pos2(850.0, 650.0));
                app.view.zoom = 3.0;
                app.view.origin = egui::pos2(128.0, 540.0);
                let pointer = egui::pos2(326.0, 210.0);
                let target = if pointer_paste {
                    app.view_center()
                } else {
                    app.page_rect().center()
                };
                let modifiers = if pointer_paste {
                    Modifiers::COMMAND | Modifiers::SHIFT
                } else {
                    Modifiers::COMMAND
                };
                let press = vec![
                    egui::Event::ModifiersChanged(modifiers),
                    egui::Event::PointerMoved(pointer),
                    key_event(Key::V, true, modifiers),
                ];
                let mut release = vec![
                    egui::Event::ModifiersChanged(Modifiers::NONE),
                    egui::Event::PointerMoved(egui::pos2(700.0, 580.0)),
                ];
                crate::clipboard::expect_handed();
                if separate_frames {
                    frame(&ctx, &mut app, press);
                    assert!(app.paste_seen);
                    frame(&ctx, &mut app, release);
                    release = vec![key_event(Key::V, false, Modifiers::NONE)];
                } else {
                    release.splice(0..0, press);
                    release.push(key_event(Key::V, false, Modifiers::NONE));
                }
                frame(&ctx, &mut app, release);
                assert!(!app.paste_seen, "a modifier-free release clears the press");
                assert!(app.selection.is_empty(), "the press waits for its picture");
                // Completion must keep the press's position and not the release's.
                app.view.pan(egui::vec2(120.0, -70.0));
                crate::clipboard::hand_over(picture());
                app.take_handed_pastes();
                let bounds = app.selection_bounds().expect("pasted picture");
                assert!((bounds.center() - target).hypot() < 1e-6);
                let layer = app
                    .doc()
                    .page(app.page)
                    .expect("page")
                    .layers
                    .first()
                    .expect("layer");
                assert_eq!(layer.shapes.len(), 1, "one picture per press");
                let revision = app.engine.revision();
                frame(
                    &ctx,
                    &mut app,
                    vec![key_event(Key::V, false, Modifiers::NONE)],
                );
                assert_eq!(app.engine.revision(), revision, "release never repeats it");
                assert!(app.clipboard_paste.is_none());
            }
        }
    }

    #[test]
    fn a_release_owned_by_a_dialog_clears_the_paste_press() {
        let ctx = egui::Context::default();
        let mut app = App::headless();
        app.canvas_rect =
            egui::Rect::from_min_max(egui::pos2(50.0, 50.0), egui::pos2(850.0, 650.0));
        app.paste_seen = true;
        app.dialog = crate::ui::dialogs::Dialog::Options;
        frame(
            &ctx,
            &mut app,
            vec![key_event(Key::V, false, Modifiers::NONE)],
        );
        assert!(!app.paste_seen);

        app.paste_seen = true;
        frame(
            &ctx,
            &mut app,
            vec![key_event(Key::Insert, false, Modifiers::NONE)],
        );
        assert!(
            !app.paste_seen,
            "Shift+Insert also ends after Shift was released"
        );
    }

    #[test]
    fn shift_insert_pastes_normally_and_release_preserves_its_modifiers() {
        let mut seen = false;
        assert_eq!(
            paste_without_text(
                &[key_event(Key::Insert, false, Modifiers::SHIFT)],
                &mut seen
            ),
            Some(false)
        );
        assert_eq!(
            paste_without_text(
                &[key_event(
                    Key::V,
                    false,
                    Modifiers::COMMAND | Modifiers::SHIFT
                )],
                &mut seen
            ),
            Some(true)
        );
        let modifiers = paste_event_modifiers(
            &[
                egui::Event::ModifiersChanged(Modifiers::SHIFT),
                egui::Event::Paste("text".into()),
                egui::Event::ModifiersChanged(Modifiers::NONE),
            ],
            Modifiers::NONE,
        );
        assert!(modifiers.shift && !modifiers.command);
        assert_eq!(
            paste_without_text(&[key_event(Key::V, false, Modifiers::COMMAND)], &mut seen),
            Some(false)
        );
    }
}

/// How long Q may go without a press or a key repeat and still count as
/// held (the first repeat can take up to a second on Windows).
pub(crate) const SNAP_HOLD_SILENCE: f64 = 1.5;

/// The time of the latest press or repeat of Q on its own, given the one
/// before and this frame's input; `None` once Q is let go, another key is
/// pressed, the window gains or loses the focus, or no repeat came for
/// [`SNAP_HOLD_SILENCE`] (#4466).
pub(crate) fn snap_hold_update(seen: Option<f64>, i: &egui::InputState) -> Option<f64> {
    let mut seen = seen;
    for e in &i.events {
        match e {
            egui::Event::WindowFocused(_) => seen = None,
            egui::Event::Key {
                key: Key::Q,
                pressed: true,
                modifiers,
                ..
            } if modifiers.is_none() => seen = Some(i.time),
            egui::Event::Key { key: Key::Q, pressed: false, .. } => seen = None,
            egui::Event::Key { pressed: true, .. } => seen = None,
            _ => {}
        }
    }
    seen.filter(|t| i.time - t <= SNAP_HOLD_SILENCE && i.key_down(Key::Q))
}

/// Does a marquee from `start` to `current` take the objects it only
/// touches (before Alt turns it round)? Options' Marquee selects touched
/// objects, or with the direction option (#4505) dragged leftwards yes,
/// rightwards no.
pub fn marquee_touches(settings: &crate::settings::Settings, start: Point, current: Point) -> bool {
    if settings.marquee_by_direction {
        current.x < start.x
    } else {
        settings.marquee_touching
    }
}

/// The letters of the text `s` (in page space) as one path: its curves as
/// Convert To Curves makes them, in page space.
fn letters_path(app: &App, s: &tracedraw_core::Shape) -> tracedraw_core::geometry::BezPath {
    fn add(sh: &tracedraw_core::Shape, out: &mut tracedraw_core::geometry::BezPath) {
        match &sh.kind {
            ShapeKind::Group { children } => {
                for c in children {
                    let mut c = c.clone();
                    c.transform_by(sh.transform);
                    add(&c, out);
                }
            }
            _ => out.extend(sh.page_path()),
        }
    }
    let mut n = 0u64;
    let mut next = || {
        n += 1;
        tracedraw_core::ShapeId(u64::MAX - n)
    };
    let mut out = tracedraw_core::geometry::BezPath::new();
    if let Some(kind) = s.curves_kind(&app.doc().symbols, &mut next) {
        let c = tracedraw_core::Shape {
            kind,
            ..s.clone()
        };
        add(&c, &mut out);
    }
    out
}

/// Whether the box `lb`, mapped to the page by `f`, stands turned: its
/// sides not along the page's (a turn other than a whole number of
/// quarter turns, or a slant). A box square to the page keeps the usual
/// handles (#4535).
pub fn turned_box(f: Affine, lb: Rect) -> bool {
    if lb.width() <= 1e-9 && lb.height() <= 1e-9 {
        return false;
    }
    let [a, b, c, d, ..] = f.as_coeffs();
    let off = |x: f64, y: f64| x.abs().min(y.abs()) / x.hypot(y).max(1e-12);
    // Each axis lies along the page when one of its parts is (nearly) 0.
    off(a, b) > 1e-6 || off(c, d) > 1e-6
}

#[cfg(test)]
mod turned_handle_tests {
    use super::*;

    /// A 40 x 20 rectangle turned 30 degrees about its centre, picked.
    fn turned_rect(app: &mut App) -> ShapeId {
        let id = app
            .new_shape(ShapeKind::Rect {
                rect: Rect::new(0.0, 0.0, 40.0, 20.0),
                radius: 0.0,
                corners: None,
            })
            .expect("a rectangle");
        app.select(vec![id]);
        let c = Point::new(20.0, 10.0);
        app.finish_transform(
            Affine::translate(c.to_vec2())
                * Affine::rotate(30f64.to_radians())
                * Affine::translate(-c.to_vec2()),
        );
        app.select(vec![id]);
        id
    }

    /// #4535: with the option on, a turned object's side handle widens it
    /// along its own axis: it stays a rectangle turned 30 degrees, 60
    /// wide and 20 high, its left side where it was. Off at first, and
    /// then the handles stand on the page box.
    #[test]
    fn a_turned_objects_handles_scale_it_along_its_own_axes() {
        let mut app = App::headless();
        assert!(!app.settings.handles_turn_with_object);
        let id = turned_rect(&mut app);
        assert!(app.turned_frame().is_none(), "off at first");
        app.settings.handles_turn_with_object = true;
        let (f, lb) = app.turned_frame().expect("a turned box");
        assert!((lb.width() - 40.0).abs() < 1e-6 && (lb.height() - 20.0).abs() < 1e-6);
        // The E handle stands beyond the turned box's right side, along
        // its own x axis.
        let e = app
            .handle_positions(app.selection_bounds().unwrap())
            .into_iter()
            .find(|(h, _)| *h == Handle::E)
            .unwrap()
            .1;
        let side = app.view.to_screen(f * Point::new(40.0, 10.0));
        let centre = app.view.to_screen(f * Point::new(20.0, 10.0));
        let (a, b) = (e - centre, side - centre);
        assert!((a.angle() - b.angle()).abs() < 1e-3, "{a:?} {b:?}");
        assert!(a.length() > b.length());
        // Drag the E side 20 further along the object's own axis.
        let grab_at = f * Point::new(40.0, 10.0);
        app.start_handle_scale(Handle::E, lb, grab_at, Modifiers::NONE);
        if let Drag::Scale { current, .. } = &mut app.drag {
            *current = Point::new(60.0, 10.0);
        }
        let t = app.preview_transform_of(&app.drag).expect("a scale");
        app.drag = Drag::None;
        app.finish_transform(t);
        let shape = app.doc().find_shape(id).expect("the rectangle").clone();
        let m = shape.transform.as_coeffs();
        // Still a rectangle turned 30 degrees: its axes stay square.
        let (x, y) = ((m[0], m[1]), (m[2], m[3]));
        assert!((x.0 * y.0 + x.1 * y.1).abs() < 1e-6, "no slant: {m:?}");
        let w = x.0.hypot(x.1) * shape.local_bounds().width();
        let h = y.0.hypot(y.1) * shape.local_bounds().height();
        assert!((w - 60.0).abs() < 1e-6 && (h - 20.0).abs() < 1e-6, "{w} x {h}");
        assert!((x.1.atan2(x.0).to_degrees() - 30.0).abs() < 1e-6);
        // Its left side stayed.
        let left = shape.transform * Point::new(0.0, 10.0);
        assert!((left - f * Point::new(0.0, 10.0)).hypot() < 1e-6, "{left:?}");
    }

    /// A box square to the page, or turned by a quarter turn, keeps the
    /// usual handles.
    #[test]
    fn a_box_square_to_the_page_is_not_turned() {
        let r = Rect::new(0.0, 0.0, 10.0, 5.0);
        assert!(!turned_box(Affine::IDENTITY, r));
        assert!(!turned_box(Affine::rotate(std::f64::consts::FRAC_PI_2), r));
        assert!(!turned_box(Affine::scale_non_uniform(-2.0, 3.0), r));
        assert!(turned_box(Affine::rotate(0.3), r));
        assert!(turned_box(Affine::skew(0.2, 0.0), r));
    }
}

#[cfg(test)]
mod tool_key_tests {
    use super::*;

    /// #5478: off (the start) a Pick tool key pressed on the Pick tool goes
    /// back to the tool before; with the option on only Space does.
    #[test]
    fn a_tool_key_pressed_again_keeps_the_tool_when_asked() {
        let mut app = App::headless();
        app.choose_tool(Tool::Text);
        app.choose_tool(Tool::Pick);
        app.pick_tool_by_key(Tool::Pick, false, false);
        assert_eq!(app.tool, Tool::Text, "back to the tool before");
        app.settings.tool_key_keeps_tool = true;
        app.choose_tool(Tool::Pick);
        app.pick_tool_by_key(Tool::Pick, false, false);
        assert_eq!(app.tool, Tool::Pick, "kept");
        app.pick_tool_by_key(Tool::Pick, false, true);
        assert_eq!(app.tool, Tool::Text, "Space still goes back");
    }

    /// #5401: a point held to 45 degrees slides along its line onto the
    /// grid when asked; off, it stays where the angle put it.
    #[test]
    fn a_constrained_point_meets_the_grid_when_asked() {
        let mut app = App::headless();
        app.snap.grid = true;
        let from = app.grid_geom().origin;
        let pitch = app.grid_geom().axes[0].pitch();
        assert!(pitch > 0.0);
        let q = from + Vec2::new(pitch * 2.3, pitch * 2.3);
        assert_eq!(app.grid_along_line(from, q), q, "off at first");
        app.settings.grid_along_constrained = true;
        let r = app.grid_along_line(from, q);
        let geom = app.grid_geom();
        assert!(geom.on_line(r.x, true) && geom.on_line(r.y, false), "{r:?}");
        assert!(((r.x - from.x) - (r.y - from.y)).abs() < 1e-6, "still 45 degrees");
        // Straight across: only x moves.
        let h = from + Vec2::new(pitch * 3.4, 0.0);
        let r = app.grid_along_line(from, h);
        assert!(geom.on_line(r.x, true) && (r.y - from.y).abs() < 1e-9);
    }
}

impl App {
    /// The arrow keys go to the Objects panel's rows (#6239): the option
    /// is on, the panel was clicked after the drawing, and something is
    /// selected.
    pub(crate) fn objects_panel_arrows(&self) -> bool {
        self.settings.objects_arrow_keys && self.objects_panel_focus && !self.selection.is_empty()
    }

    /// Up (`up`) or Down in the Objects panel (#6239): the object in the
    /// row above or below the selected one among the objects beside it
    /// (the same layer or group), the panel listing the front object
    /// first. At the top or bottom of the list the selection stays.
    pub(crate) fn select_neighbour_row(&mut self, up: bool) {
        let Some(&id) = self.selection.last() else {
            return;
        };
        fn list_of(shapes: &[tracedraw_core::document::Shape], id: ShapeId) -> Option<Vec<ShapeId>> {
            if shapes.iter().any(|s| s.id == id) {
                return Some(shapes.iter().map(|s| s.id).collect());
            }
            shapes.iter().find_map(|s| match &s.kind {
                ShapeKind::Group { children } => list_of(children, id),
                _ => None,
            })
        }
        let Some(list) = self
            .doc()
            .all_layers()
            .find_map(|l| list_of(&l.shapes, id))
        else {
            return;
        };
        let Some(i) = list.iter().position(|s| *s == id) else {
            return;
        };
        // The panel lists the front object (the last in the list) first.
        let next = if up { i.checked_add(1) } else { i.checked_sub(1) };
        if let Some(&n) = next.and_then(|n| list.get(n)) {
            self.select(vec![n]);
            crate::ui::objects_docker::reveal_selection(self);
        }
    }
}
