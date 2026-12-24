//! Live dimensions from their linked groups (see `docs/cdr-format.md`).
//!
//! A linear dimension is a linked group of its lines whose own record
//! holds what it measures, with its label beside the group. Read as they
//! stand they are loose lines and a text; [`group`] puts them in one
//! group that keeps the measure in its object data (`dimension`, the
//! layout of `docs/behavior/dimensions.md`), drawn as the file draws it.

use serde_json::json;
use tracedraw_core::{
    geometry::{Point, Shape as _, Vec2},
    id::IdSource,
    style::Arrowhead,
    Affine, BezPath, Fill, Shape, ShapeKind, Stroke,
};

/// The key of the object data a live dimension keeps.
const DATA_KEY: &str = "dimension";
const UNIT_MM: f64 = 1e-4;
/// A line of the group ends this near the ends the record gives, mm.
const ENDS_TOL: f64 = 0.1;
/// Arrowheads as the Dimension tools draw them, mm.
const ARROW_LEN: f64 = 3.0;
const ARROW_HALF: f64 = 1.0;
/// The widest hairline, mm.
const HAIRLINE: f64 = 0.0763;

/// What a linear dimension's record holds: the two measured points, the
/// ends of its line and the middle of its label.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Record {
    a: Point,
    b: Point,
    line_a: Point,
    line_b: Point,
    text: Point,
}

impl Record {
    /// The record of argument 3000 (`arg`), in mm. What each end is
    /// attached to comes first and takes more room for an end snapped to
    /// an object; the record always ends with the two measured points, the
    /// ends of the line and the label's middle.
    pub(crate) fn read(arg: &[u8]) -> Option<Record> {
        const POINTS: usize = 5 * 8;
        // The shortest record seen is 168 bytes, both ends free or not.
        if arg.len() < 128 || !arg.starts_with(&[1, 0, 1, 0]) {
            return None;
        }
        let r = arg.get(arg.len() - POINTS..)?;
        let point = |i: usize| -> Option<Point> {
            let c = |at: usize| -> Option<f64> {
                let b: [u8; 4] = r.get(at..at + 4)?.try_into().ok()?;
                Some(f64::from(i32::from_le_bytes(b)) * UNIT_MM)
            };
            Some(Point::new(c(i * 8)?, c(i * 8 + 4)?))
        };
        let (a, b, line_a, line_b, text) = (point(0)?, point(1)?, point(2)?, point(3)?, point(4)?);
        let length = (line_b - line_a).hypot();
        if length < 1e-3 {
            return None;
        }
        // Each end of the line stands square off its measured point: so of
        // horizontal, vertical and slanted dimensions, and of little else.
        let dir = (line_b - line_a) / length;
        let square = |p: Point, on: Point| (p - on).dot(dir).abs() < 0.01 + length * 1e-4;
        (square(a, line_a) && square(b, line_b)).then_some(Record {
            a,
            b,
            line_a,
            line_b,
            text,
        })
    }

    pub(crate) fn transformed(self, t: Affine) -> Record {
        Record {
            a: t * self.a,
            b: t * self.b,
            line_a: t * self.line_a,
            line_b: t * self.line_b,
            text: t * self.text,
        }
    }

    fn middle(&self) -> Point {
        self.line_a.midpoint(self.line_b)
    }

    /// Whether `lines` are this dimension's: they are strokes that end
    /// where the record says its line ends.
    pub(crate) fn drawn_by(&self, lines: &[Shape]) -> bool {
        if lines.is_empty()
            || !lines
                .iter()
                .all(|s| matches!(s.kind, ShapeKind::Path { .. }) && s.stroke.is_some())
        {
            return false;
        }
        let ends: Vec<Point> = lines.iter().flat_map(|s| ends(&s.page_path())).collect();
        let near = |p: Point| ends.iter().any(|e| (*e - p).hypot() < ENDS_TOL);
        near(self.line_a) && near(self.line_b)
    }

    /// How far the middle of the text `s` is from where the label stands;
    /// `None` when it is too far to be this dimension's label.
    pub(crate) fn label_distance(&self, s: &Shape) -> Option<f64> {
        let ShapeKind::Text {
            frame: None,
            on_path: None,
            ..
        } = &s.kind
        else {
            return None;
        };
        let bb = s.page_path().bounding_box();
        if !(bb.width().is_finite() && bb.width() > 0.0) {
            return None;
        }
        let reach = bb.width().hypot(bb.height()) + 1.0;
        let d = (bb.center() - self.text).hypot();
        (d < reach).then_some(d)
    }
}

/// Every on-curve point of `path`.
fn ends(path: &BezPath) -> Vec<Point> {
    path.elements()
        .iter()
        .filter_map(|e| e.end_point())
        .collect()
}

/// How a label reads its length.
#[derive(Debug, Clone, PartialEq)]
struct Reading {
    prefix: String,
    value: String,
    suffix: String,
    precision: u8,
    /// A unit id of the ruler units.
    unit: &'static str,
    show_unit: bool,
    feet_inches: bool,
    fractional: bool,
}

/// Unit signs, ids and millimetres, longer signs first.
const UNITS: [(&str, &str, f64); 11] = [
    ("mm", "mm", 1.0),
    ("cm", "cm", 10.0),
    ("km", "km", 1e6),
    ("in", "in", 25.4),
    ("ft", "ft", 304.8),
    ("yd", "yd", 914.4),
    ("m", "m", 1000.0),
    ("\"", "in", 25.4),
    ("\u{201d}", "in", 25.4),
    ("'", "ft", 304.8),
    ("\u{2019}", "ft", 304.8),
];

/// Whether `shown`, with `decimals` decimals, is `real` rounded.
fn rounds_to(shown: f64, real: f64, step: f64) -> bool {
    (shown - real).abs() <= step * 0.5 + 0.02 * step + real.abs() * 1e-4
}

/// How `label` reads a length of `mm` world millimetres; `None` when it
/// does not (a text typed over it).
fn reading(label: &str, mm: f64) -> Option<Reading> {
    let start = label.find(|c: char| c.is_ascii_digit())?;
    let (prefix, rest) = label.split_at(start);
    if let Some(r) = feet_and_inches(rest, mm) {
        return Some(Reading {
            prefix: prefix.to_string(),
            ..r
        });
    }
    let end = rest
        .char_indices()
        .find(|(i, c)| {
            !(c.is_ascii_digit()
                || (*c == '.' && rest[i + 1..].starts_with(|d: char| d.is_ascii_digit())))
        })
        .map_or(rest.len(), |(i, _)| i);
    let (number, after) = rest.split_at(end);
    let shown: f64 = number.parse().ok()?;
    let precision = number.split_once('.').map_or(0, |(_, d)| d.len());
    if precision > 6 {
        return None;
    }
    let step = 10f64.powi(-(precision as i32));
    let sign = after.trim_start();
    let gap = after.len() - sign.len();
    let with_unit = UNITS.iter().find(|(s, _, unit)| {
        sign.strip_prefix(s)
            .is_some_and(|r| !r.starts_with(|c: char| c.is_alphanumeric()))
            && rounds_to(shown, mm / unit, step)
    });
    let (unit, show_unit, taken) = match with_unit {
        Some((s, id, _)) => (*id, true, gap + s.len()),
        None => {
            let (_, id, _) = UNITS[..7]
                .iter()
                .find(|(_, _, unit)| rounds_to(shown, mm / unit, step))?;
            (*id, false, 0)
        }
    };
    // The Dimension tools write a space and their own sign; a sign
    // written another way ("120 in", 12") is kept as the text after.
    let own_sign = match unit {
        "in" => " \"".to_string(),
        id => format!(" {id}"),
    };
    let show_unit = show_unit && after[..taken] == own_sign;
    let (sign, suffix) = after.split_at(if show_unit { taken } else { 0 });
    Some(Reading {
        prefix: prefix.to_string(),
        value: format!("{number}{sign}"),
        suffix: suffix.to_string(),
        precision: precision as u8,
        unit,
        show_unit,
        feet_inches: false,
        fractional: false,
    })
}

/// 34'-11", 34' 11 1/2" and 34' 11.5".
fn feet_and_inches(text: &str, mm: f64) -> Option<Reading> {
    let (feet, rest) = text.split_once(['\'', '\u{2019}'])?;
    let feet: f64 = feet.trim().parse().ok()?;
    let close = rest.find(['"', '\u{201d}'])?;
    let inches = rest[..close].trim_start_matches([' ', '-']).trim();
    let (inches, step, precision, fractional) = match inches.split_once('/') {
        Some((top, den)) => {
            let (whole, num) = top.split_once([' ', '-']).unwrap_or(("0", top));
            let den: u32 = den.trim().parse().ok()?;
            if !den.is_power_of_two() || den > 64 {
                return None;
            }
            let whole: f64 = whole.trim().parse().ok()?;
            let num: f64 = num.trim().parse().ok()?;
            let step = 1.0 / f64::from(den);
            (
                whole + num * step,
                step,
                den.trailing_zeros() as usize,
                true,
            )
        }
        None => {
            let decimals = inches.split_once('.').map_or(0, |(_, d)| d.len());
            let step = 10f64.powi(-(decimals.min(6) as i32));
            (inches.parse().ok()?, step, decimals, false)
        }
    };
    if precision > 6 || !rounds_to(feet * 12.0 + inches, mm / 25.4, step) {
        return None;
    }
    let sign = rest[close..].chars().next()?.len_utf8();
    let used = text.len() - rest.len() + close + sign;
    Some(Reading {
        prefix: String::new(),
        value: text[..used].to_string(),
        suffix: text[used..].to_string(),
        precision: precision as u8,
        unit: "ft",
        show_unit: true,
        feet_inches: true,
        fractional,
    })
}

/// The live dimension of `record`, drawn by `lines` and `label` (all on
/// the page): a group of its lines, its arrowheads and its label. `scale`
/// is how many world millimetres a page millimetre stands for.
pub(crate) fn group(
    record: &Record,
    lines: &[Shape],
    mut label: Shape,
    scale: f64,
    ids: &mut IdSource,
) -> Option<Shape> {
    let (la, lb) = (record.line_a, record.line_b);
    let length = (lb - la).hypot();
    let dir = (lb - la) / length;
    let n = Vec2::new(-dir.y, dir.x);
    // The measured points at one level across the line: the one nearer
    // the line's (a horizontal dimension measures points at two heights).
    let reach = |p: Point, on: Point| (on - p).dot(n);
    let (ra, rb) = (reach(record.a, la), reach(record.b, lb));
    let off = if ra.abs() <= rb.abs() { ra } else { rb };
    let (a, b) = (la - n * off, lb - n * off);

    let mut path = BezPath::new();
    for s in lines {
        path.extend(s.page_path().elements().iter().copied());
    }
    let stroke = lines.iter().find_map(|s| s.stroke.as_ref())?;
    let color = stroke.color;
    let head = lines
        .iter()
        .filter_map(|s| s.stroke.as_ref())
        .flat_map(|s| [&s.start_arrow, &s.end_arrow])
        .find(|h| **h != Arrowhead::None);
    let arrows = match head {
        None => "none",
        Some(Arrowhead::OpenArrow) => "open",
        Some(_) => "filled",
    };
    // How far the extension lines run past the line, and their gap off
    // the measured points.
    let side = if off < 0.0 { -n } else { n };
    let mut overshoot = 0.0f64;
    let mut gap = f64::INFINITY;
    for p in ends(&path) {
        for (on, from) in [(la, a), (lb, b)] {
            if (p - on).dot(dir).abs() < ENDS_TOL {
                overshoot = overshoot.max((p - on).dot(side));
                gap = gap.min((p - from).dot(side).abs());
            }
        }
    }
    let gap = if gap < off.abs() { gap } else { 0.0 };

    let mut heads = BezPath::new();
    for (tip, back) in [(la, dir), (lb, -dir)] {
        let across = Vec2::new(-back.y, back.x) * ARROW_HALF;
        let tail = tip + back * ARROW_LEN;
        match arrows {
            "filled" => {
                heads.move_to(tip);
                heads.line_to(tail + across);
                heads.line_to(tail - across);
                heads.close_path();
            }
            "open" => {
                path.move_to(tail + across);
                path.line_to(tip);
                path.line_to(tail - across);
            }
            _ => {}
        }
    }

    let centre = label.page_path().bounding_box().center();
    let turn = {
        let c = label.transform.as_coeffs();
        Vec2::new(c[0], c[1])
    };
    let size_scale = turn.hypot();
    if !(size_scale.is_finite() && size_scale > 1e-6) {
        return None;
    }
    let text_color = match &label.fill {
        Fill::Solid(c) => *c,
        _ => color,
    };
    let ShapeKind::Text { spans, .. } = &mut label.kind else {
        return None;
    };
    // The label's size is its own, not its transform's.
    if (size_scale - 1.0).abs() > 1e-6 {
        for s in spans.iter_mut() {
            s.size_pt *= size_scale;
        }
        label.transform = label.transform * Affine::scale(1.0 / size_scale);
    }
    let text: String = spans.iter().map(|s| s.text.as_str()).collect();
    let first = spans.first()?;
    let (font, size) = (first.font_family.clone(), first.size_pt);
    let read = if dir.x < -1e-9 || (dir.x.abs() <= 1e-9 && dir.y < 0.0) {
        -dir
    } else {
        dir
    };
    let above = (centre - record.middle()).dot(Vec2::new(-read.y, read.x));
    let position = if above.abs() < size * 25.4 / 72.0 * 0.5 {
        "centered"
    } else if above > 0.0 {
        "above"
    } else {
        "below"
    };
    // Upright beside a line that is not horizontal.
    let horizontal = dir.y.abs() > 0.02 && turn.y.abs() < size_scale * 1e-3;
    let how = reading(text.trim(), length * scale);
    let shown = how.clone().unwrap_or(Reading {
        prefix: String::new(),
        value: String::new(),
        suffix: String::new(),
        precision: 0,
        unit: "mm",
        show_unit: true,
        feet_inches: false,
        fractional: false,
    });
    let width = if stroke.width <= HAIRLINE {
        0.0
    } else {
        stroke.width
    };
    let point = |p: Point| json!({"x": p.x, "y": p.y});
    let data = json!({
        "measure": {"kind": "linear", "a": point(a), "b": point(b), "at": point(la)},
        "style": {
            "precision": shown.precision,
            "units": shown.unit,
            "show_units": shown.show_unit,
            "prefix": shown.prefix,
            "suffix": shown.suffix,
            "text_position": position,
            "text_size": size,
            "font": font,
            "line_color": color,
            "text_color": text_color,
            "line_width": width,
            "arrows": arrows,
            "extension_gap": gap.clamp(0.0, 100.0),
            "extension_overshoot": overshoot.clamp(0.0, 100.0),
            "horizontal_text": horizontal,
            "fractional": shown.fractional,
            "feet_inches": shown.feet_inches,
        },
        // A label that is no reading of the length shows as typed.
        "text": how.is_none().then_some(&text),
        "drawn": {"text": text, "value": shown.value, "font": font, "scale": scale},
    });

    let mut line = Shape::new(
        ids.shape(),
        ShapeKind::Path {
            path,
            closed: false,
        },
    );
    line.fill = Fill::None;
    line.stroke = Some(if width > 0.0 {
        Stroke::new(color, width)
    } else {
        Stroke::hairline(color)
    });
    let mut head = Shape::new(
        ids.shape(),
        ShapeKind::Path {
            path: heads,
            closed: true,
        },
    );
    head.fill = Fill::Solid(color);
    head.stroke = None;
    let (visible, locked) = (label.visible, label.locked);
    let mut g = Shape::new(
        ids.shape(),
        ShapeKind::Group {
            children: vec![line, head, label],
        },
    );
    g.visible = visible;
    g.locked = locked;
    g.data.push((DATA_KEY.into(), data.to_string()));
    Some(g)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracedraw_core::{Color, TextSpan};

    fn record_bytes(points: [(f64, f64); 7]) -> Vec<u8> {
        let mut d = vec![1u8, 0, 1, 0];
        d.resize(88, 0);
        let mark = [1u32, 5, 12, 1];
        let put = |d: &mut Vec<u8>, p: (f64, f64)| {
            for v in [p.0, p.1] {
                d.extend_from_slice(&((v / UNIT_MM).round() as i32).to_le_bytes());
            }
        };
        for p in &points[..2] {
            mark.iter()
                .for_each(|m| d.extend_from_slice(&m.to_le_bytes()));
            put(&mut d, *p);
        }
        for p in &points[2..] {
            put(&mut d, *p);
        }
        d
    }

    /// A dimension of 2100 mm on the page, 24 mm above its points.
    fn sample() -> Record {
        let (a, b) = ((-1050.0, 676.5), (1050.0, 676.5));
        let bytes = record_bytes([a, b, a, b, (-1050.0, 700.5), (1050.0, 700.5), (0.0, 700.5)]);
        Record::read(&bytes).expect("a record")
    }

    fn line(ids: &mut IdSource, p: (f64, f64), q: (f64, f64)) -> Shape {
        let mut path = BezPath::new();
        path.move_to(p);
        path.line_to(q);
        let mut s = Shape::new(
            ids.shape(),
            ShapeKind::Path {
                path,
                closed: false,
            },
        );
        s.fill = Fill::None;
        s.stroke = Some(Stroke::hairline(Color::BLACK));
        s
    }

    #[test]
    fn a_linear_dimension_is_live() {
        let r = sample();
        let mut ids = IdSource::default();
        let lines = vec![
            line(&mut ids, (-1050.0, 676.5), (-1050.0, 703.0)),
            line(&mut ids, (1050.0, 676.5), (1050.0, 703.0)),
            line(&mut ids, (-1050.0, 700.5), (-60.0, 700.5)),
            line(&mut ids, (60.0, 700.5), (1050.0, 700.5)),
        ];
        assert!(r.drawn_by(&lines));
        assert!(!r.drawn_by(&lines[..1]));
        let mut label = Shape::new(
            ids.shape(),
            ShapeKind::Text {
                spans: vec![TextSpan::new("21 m", "Arial", 80.0)],
                origin: Point::ZERO,
                frame: None,
                align: Default::default(),
                para: Default::default(),
                on_path: None,
            },
        );
        label.transform = Affine::translate((-20.0, 690.0));
        let g = group(&r, &lines, label, 10.0, &mut ids).expect("a dimension");
        let ShapeKind::Group { children } = &g.kind else {
            panic!("no group");
        };
        assert_eq!(children.len(), 3);
        let d: serde_json::Value = serde_json::from_str(&g.data[0].1).expect("json");
        assert_eq!(d["measure"]["a"], json!({"x": -1050.0, "y": 676.5}));
        assert_eq!(d["measure"]["b"], json!({"x": 1050.0, "y": 676.5}));
        assert_eq!(d["style"]["units"], "m");
        assert_eq!(d["style"]["precision"], 0);
        assert_eq!(d["style"]["extension_overshoot"], 2.5);
        assert_eq!(d["style"]["extension_gap"], 0.0);
        assert_eq!(d["text"], serde_json::Value::Null);
        assert_eq!(d["drawn"]["text"], "21 m");
    }

    #[test]
    fn labels_read_their_length() {
        let r = reading("14000 mm", 14_000.0).expect("mm");
        assert_eq!((r.unit, r.precision, r.show_unit), ("mm", 0, true));
        assert_eq!(r.value, "14000 mm");
        let r = reading("34'-11\"", 10_650.0).expect("feet and inches");
        assert!(r.feet_inches && !r.fractional);
        assert_eq!(r.value, "34'-11\"");
        let r = reading("8' 5 1/2\"", 2578.1).expect("fractions");
        assert!(r.feet_inches && r.fractional);
        assert_eq!(r.precision, 1);
        let r = reading("W = 3.50 m clear", 3500.0).expect("around it");
        assert_eq!((r.prefix.as_str(), r.suffix.as_str()), ("W = ", " clear"));
        assert_eq!((r.unit, r.precision), ("m", 2));
        let r = reading("750", 750.2).expect("no unit");
        assert_eq!((r.unit, r.show_unit), ("mm", false));
        let r = reading("120 in", 3048.0).expect("another sign");
        assert_eq!((r.unit, r.show_unit), ("in", false));
        assert_eq!((r.value.as_str(), r.suffix.as_str()), ("120", " in"));
        // Another length, and words, are typed over the measure.
        assert_eq!(reading("900 mm", 750.0), None);
        assert_eq!(reading("LED width", 750.0), None);
        assert_eq!(reading("", 750.0), None);
        assert_eq!(reading("5'\"", 750.0), None);
    }

    /// Ends snapped to objects hold more before the points; a slanted
    /// dimension lying on its points has no extension lines.
    #[test]
    fn snapped_and_slanted_dimensions_are_read() {
        let (a, b) = ((10.0, 20.0), (40.0, 60.0));
        let mut snapped = vec![1u8, 0, 1, 0];
        snapped.resize(168, 28);
        for p in [a, b, a, b, (25.0, 40.0)] {
            for v in [p.0, p.1] {
                let v: f64 = v / UNIT_MM;
                snapped.extend_from_slice(&(v.round() as i32).to_le_bytes());
            }
        }
        let r = Record::read(&snapped).expect("a record");
        let mut ids = IdSource::default();
        let lines = vec![
            line(&mut ids, a, (22.0, 36.0)),
            line(&mut ids, (28.0, 44.0), b),
        ];
        assert!(r.drawn_by(&lines));
        let mut label = Shape::new(
            ids.shape(),
            ShapeKind::Text {
                spans: vec![TextSpan::new("50 mm", "Arial", 12.0)],
                origin: Point::ZERO,
                frame: None,
                align: Default::default(),
                para: Default::default(),
                on_path: None,
            },
        );
        label.transform = Affine::translate((25.0, 40.0)) * Affine::rotate(0.927_295_218);
        let g = group(&r, &lines, label, 1.0, &mut ids).expect("a dimension");
        let d: serde_json::Value = serde_json::from_str(&g.data[0].1).expect("json");
        assert_eq!(d["measure"]["b"], json!({"x": 40.0, "y": 60.0}));
        assert_eq!(d["style"]["horizontal_text"], false);
        assert_eq!(d["text"], serde_json::Value::Null);
    }

    #[test]
    fn damaged_records_are_left_out() {
        let full = record_bytes([(0.0, 0.0); 7]);
        assert_eq!(Record::read(&full), None);
        let good = record_bytes([
            (0.0, 0.0),
            (10.0, 0.0),
            (0.0, 0.0),
            (10.0, 0.0),
            (0.0, 5.0),
            (10.0, 5.0),
            (5.0, 5.0),
        ]);
        assert!(Record::read(&good).is_some());
        for n in 0..128 {
            assert_eq!(Record::read(&good[..n]), None, "{n}");
        }
        // Points that no dimension's line stands square off.
        let askew = record_bytes([
            (0.0, 0.0),
            (10.0, 0.0),
            (3.0, 0.0),
            (10.0, 0.0),
            (0.0, 5.0),
            (10.0, 5.0),
            (5.0, 5.0),
        ]);
        assert_eq!(Record::read(&askew), None);
    }
}
