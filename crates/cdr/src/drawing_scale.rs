//! The drawing scale of the configuration record (`mcfg`): how many world
//! millimetres a page millimetre stands for, an f64 between the grid and
//! the ruler units, after the unit the page distance is given in (see
//! `docs/cdr-format.md`). Files of a 1:10 drawing hold 10.0 there, with
//! the page of its printed size; a 1:1 drawing holds 1.0.

use tracedraw_core::document::RulerSettings;

/// Where a record keeps the unit of the page distance, the scale and the
/// unit of the horizontal ruler, which the world distance is given in.
struct Places {
    page_unit: usize,
    scale: usize,
    world_unit: usize,
}

fn places(version: u16) -> Option<Places> {
    let (page_unit, scale, world_unit) = match version {
        7 => (64, 72, 80),
        8 => (48, 56, 64),
        9..=11 => (400, 408, 416),
        12 => (688, 696, 704),
        13.. => (694, 696, 704),
        _ => return None,
    };
    Some(Places {
        page_unit,
        scale,
        world_unit,
    })
}

/// The unit ids of the ruler settings and their codes in the files: the
/// ones confirmed; others are given in millimetres.
const UNITS: [(u16, &str, f64); 4] = [
    (1, "in", 25.4),
    (2, "mm", 1.0),
    (7, "ft", 304.8),
    (9, "m", 1000.0),
];

fn unit(code: Option<u16>) -> (&'static str, f64) {
    UNITS
        .iter()
        .find(|u| Some(u.0) == code)
        .map_or(("mm", 1.0), |u| (u.1, u.2))
}

/// The scale a file holds, other than 1:1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FileScale {
    world_per_page: f64,
    page_unit: (&'static str, f64),
    world_unit: &'static str,
}

impl FileScale {
    /// One page unit stands for its world distance.
    pub(crate) fn apply(self, rulers: &mut RulerSettings) {
        rulers.scale_page = self.page_unit.1;
        rulers.scale_world = self.page_unit.1 * self.world_per_page;
        rulers.scale_page_units = self.page_unit.0.to_string();
        rulers.scale_world_units = self.world_unit.to_string();
    }
}

/// The scale of the record `data` of a file of `version`; `None` for 1:1,
/// a record without one and a value no drawing has.
pub(crate) fn read(version: u16, data: &[u8]) -> Option<FileScale> {
    let at = places(version)?;
    let bytes = data.get(at.scale..at.scale.checked_add(8)?)?;
    let scale = f64::from_le_bytes(bytes.try_into().ok()?);
    if !scale.is_finite() || !(1e-6..=1e6).contains(&scale) || (scale - 1.0).abs() < 1e-9 {
        return None;
    }
    let code = |at: usize| {
        let b = data.get(at..at.checked_add(2)?)?;
        Some(u16::from_le_bytes(b.try_into().ok()?))
    };
    Some(FileScale {
        world_per_page: scale,
        page_unit: unit(code(at.page_unit)),
        world_unit: unit(code(at.world_unit)).0,
    })
}

/// Put the scale of `rulers` into the record written for `version`. A 1:1
/// drawing keeps the record as it is.
pub(crate) fn write(version: u16, record: &mut [u8], rulers: &RulerSettings) {
    if !rulers.is_scaled() {
        return;
    }
    let Some(at) = places(version) else {
        return;
    };
    if let Some(b) = record.get_mut(at.scale..at.scale + 8) {
        b.copy_from_slice(&rulers.world_per_page().to_le_bytes());
    }
    let code = UNITS
        .iter()
        .find(|u| u.1 == rulers.scale_page_units)
        .map_or(2, |u| u.0);
    if let Some(b) = record.get_mut(at.page_unit..at.page_unit + 2) {
        b.copy_from_slice(&code.to_le_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracedraw_core::{geometry::Size, Document};

    fn one_to_ten() -> Document {
        let mut doc = Document::new("Plan", Size::new(2194.56, 1574.8));
        let r = &mut doc.metadata.rulers;
        r.scale_page = 1000.0;
        r.scale_world = 10_000.0;
        r.scale_page_units = "m".into();
        r.scale_world_units = "mm".into();
        doc
    }

    /// A drawing at 1:10 keeps its scale, units and printed page size in
    /// every version, and a 1:1 drawing stays at 1:1.
    #[test]
    fn the_scale_goes_through_every_version() {
        for v in 7..=27u16 {
            let bytes = crate::write::document_to_cdr_version(&one_to_ten(), v);
            let back = crate::open_bytes(&bytes, "t").expect("opens").0;
            let r = &back.metadata.rulers;
            assert!((r.world_per_page() - 10.0).abs() < 1e-9, "{v}: {r:?}");
            assert_eq!(r.scale_page_units, "m", "{v}");
            assert_eq!(r.scale_world_units, "mm", "{v}");
            assert!((back.pages[0].size.width - 2194.56).abs() < 0.01, "{v}");

            let plain = Document::new("Plain", Size::new(210.0, 297.0));
            let bytes = crate::write::document_to_cdr_version(&plain, v);
            let back = crate::open_bytes(&bytes, "t").expect("opens").0;
            assert!(!back.metadata.rulers.is_scaled(), "{v}");
        }
    }

    /// Short records and values no scale has leave the drawing at 1:1.
    #[test]
    fn damaged_scales_are_left_out() {
        for v in 0..=30u16 {
            assert_eq!(read(v, &[]), None);
            assert_eq!(read(v, &[0; 700]), None);
        }
        for bad in [0.0, -10.0, f64::NAN, f64::INFINITY, 1e300, 1.0] {
            let mut r = vec![0u8; 760];
            r[696..704].copy_from_slice(&f64::to_le_bytes(bad));
            assert_eq!(read(17, &r), None, "{bad}");
        }
        write(17, &mut [0; 10], &one_to_ten().metadata.rulers);
    }
}
