//! The menu bar. Items without an implementation are shown disabled so
//! the layout is complete; wiring them is tracked in docs/features.md.

use crate::app::{App, DockerTab};
use crate::i18n::tr;
use crate::theme::Tokens;
use crate::ui::dialogs::Dialog;
use crate::ui::tips::RichTip;
use egui::Ui;
use tracedraw_core::document::ShapeKind;

const MENU_WIDTH: f32 = 250.0;
/// Menu rows: 26 px tall, a 30 px grey gutter
/// for icons and check marks, labels from 38 px, shortcuts right-aligned
/// 28 px from the edge, 13 px text.
const ROW_HEIGHT: f32 = 26.0;
const GUTTER: f32 = 30.0;
const LABEL_X: f32 = 38.0;
const SHORTCUT_PAD: f32 = 28.0;
const FONT: f32 = 13.0;
const SEPARATOR_HEIGHT: f32 = 7.0;

/// The style of menu pop-ups: white, a one-pixel grey frame, square
/// corners, rows touching. With Translucent menus on (Customization >
/// Appearance) the body lets the window show through.
pub(crate) fn menu_popup_style(style: &mut egui::Style) {
    egui::containers::menu::menu_style(style);
    style.visuals.window_fill = crate::theme::menu_fill(crate::theme::Tokens::menu());
    style.visuals.window_stroke = egui::Stroke::new(1.0, crate::theme::Tokens::window_border());
    style.visuals.menu_corner_radius = egui::CornerRadius::ZERO;
    style.visuals.popup_shadow = crate::theme::shadow(egui::epaint::Shadow {
        offset: [2, 2],
        blur: 4,
        spread: 0,
        color: egui::Color32::from_black_alpha(30),
    });
    style.spacing.menu_margin = egui::Margin {
        left: 0,
        right: 0,
        top: 2,
        bottom: 2,
    };
    style.spacing.item_spacing.y = 0.0;
    style.override_font_id = Some(egui::FontId::proportional(FONT));
}

/// The grey gutter down the left of a menu body, under its rows: reserved
/// first, sized once the rows are laid out. A body taller than the window
/// scrolls (wheel, scroll bar, keyboard focus) instead of running past the
/// window's edge; the pop-up then moves to fit inside the window.
pub(crate) fn body<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let limit = screen_body_limit(ui);
    body_within(ui, limit, add)
}

/// The tallest a menu body may be anywhere in the window: the window's
/// height less the pop-up frame around the rows.
fn screen_body_limit(ui: &Ui) -> f32 {
    let frame = egui::Frame::menu(ui.style()).total_margin().sum().y;
    body_limit(ui.ctx().content_rect().height() - frame)
}

/// The tallest the body of a menu-bar menu may be: the room from its
/// title's bottom edge (`title_bottom`, last frame's) down to the window's
/// bottom edge, so the menu stays under its title instead of moving up
/// over the bar. A pixel is kept spare so rounding never makes the menu
/// miss the room below its title.
fn below_body_limit(ui: &Ui, title_bottom: Option<f32>) -> f32 {
    let Some(title_bottom) = title_bottom else {
        return screen_body_limit(ui);
    };
    let frame = egui::Frame::menu(ui.style()).total_margin().sum().y;
    body_limit(ui.ctx().content_rect().bottom() - title_bottom - frame - 1.0)
}

/// At least a few rows, however small the window.
fn body_limit(room: f32) -> f32 {
    room.max(3.0 * ROW_HEIGHT)
}

/// A menu body at most `max_height` tall; taller rows scroll.
fn body_within<R>(ui: &mut Ui, max_height: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let width_id = ui.id().with("menu_width");
    let width = ui.ctx().data(|d| d.get_temp::<f32>(width_id));
    if let Some(w) = width {
        ui.set_min_width(w);
    }
    // The pop-up's room is last frame's size (or a default on its first
    // frame); the rows may need more, up to the limit.
    ui.set_max_height(max_height);
    egui::ScrollArea::vertical()
        .id_salt("menu_scroll")
        .max_height(max_height)
        .show(ui, |ui| {
            if let Some(w) = width {
                ui.set_min_width(w);
            }
            body_rows(ui, width_id, add)
        })
        .inner
}

fn body_rows<R>(ui: &mut Ui, width_id: egui::Id, add: impl FnOnce(&mut Ui) -> R) -> R {
    let slot = ui.painter().add(egui::Shape::Noop);
    let r = {
        let _keys = access::Scope::new();
        add(ui)
    };
    // The row the keys moved to stays in view (#1839).
    crate::ui::keynav::scroll_into_view(ui);
    let rows = ui.min_rect();
    ui.ctx().data_mut(|d| d.insert_temp(width_id, rows.width()));
    let gutter = egui::Rect::from_min_max(
        egui::pos2(rows.left(), rows.top() - 2.0),
        egui::pos2(rows.left() + GUTTER, rows.bottom() + 2.0),
    );
    ui.painter().set(
        slot,
        egui::Shape::rect_filled(
            gutter,
            0.0,
            crate::theme::menu_fill(crate::theme::Tokens::menu_gutter()),
        ),
    );
    r
}

/// One menu row drawn: icon or check mark in the
/// gutter, label, shortcut right-aligned, hover box.
fn menu_row(
    ui: &mut Ui,
    label: &str,
    shortcut: &str,
    enabled: bool,
    mark: Mark,
) -> (egui::Response, egui::layers::ShapeIdx) {
    menu_row_at(ui, label, shortcut, enabled, mark, LABEL_X)
}

/// [`menu_row`] with the label starting `label_x` from the row's left
/// edge (further right than usual when a picture sits after the gutter).
fn menu_row_at(
    ui: &mut Ui,
    label: &str,
    shortcut: &str,
    enabled: bool,
    mark: Mark,
    label_x: f32,
) -> (egui::Response, egui::layers::ShapeIdx) {
    // Fixed width like a native menu; longer translations widen their row.
    // Arabic labels: their words from right to left (#5151).
    let seen = tracedraw_text::seen_word_order(label);
    let shown = seen.as_deref().unwrap_or(label);
    let needed = ui.fonts_mut(|f| {
        let l = f
            .layout_no_wrap(
                shown.to_string(),
                egui::FontId::proportional(FONT),
                crate::theme::Tokens::text(),
            )
            .size()
            .x;
        let s = if shortcut.is_empty() {
            0.0
        } else {
            f.layout_no_wrap(
                shortcut.to_string(),
                egui::FontId::proportional(FONT),
                crate::theme::Tokens::text(),
            )
            .size()
            .x + 32.0
        };
        label_x + l + s + SHORTCUT_PAD
    });
    // As wide as the widest row (remembered by `body` from the last frame).
    let width = MENU_WIDTH.max(needed).max(ui.min_rect().width());
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(width, ROW_HEIGHT),
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    let mut resp = resp;
    // The access key: underlined; pressed while this is the innermost
    // open menu, it works as a click on the row.
    let access = access::pick(label);
    if let Some((_, c)) = access {
        if enabled && access::pressed(ui, c) {
            resp.flags
                .insert(egui::response::Flags::FAKE_PRIMARY_CLICKED);
        }
    }
    // The keyboard's row (#1839) is lit like the row under the pointer;
    // while the keys move the highlight, the pointer's row is not lit.
    if enabled {
        crate::ui::keynav::note_menu_row(ui.ctx(), resp.id, mark == Mark::Submenu);
    }
    let lit = enabled
        && (resp.has_focus() || resp.hovered() && !crate::ui::keynav::keyboard_mode(ui.ctx()));
    let painter = ui.painter();
    let slot = painter.add(egui::Shape::Noop);
    if lit {
        painter.set(slot, highlight(rect));
    }
    let color = if lit {
        crate::theme::on_highlight()
    } else if enabled {
        crate::theme::Tokens::text()
    } else {
        crate::theme::Tokens::menu_text_off()
    };
    if let Some((at, _)) = access.filter(|_| seen.is_none()) {
        access::underline(
            painter,
            egui::pos2(rect.left() + label_x, rect.center().y),
            label,
            at,
            FONT,
            color,
        );
    }
    let mid = egui::pos2(rect.left() + GUTTER / 2.0, rect.center().y);
    match mark {
        Mark::Check(true) => {
            // A bold check mark.
            let s = egui::Stroke::new(2.0, color);
            painter.line_segment(
                [mid + egui::vec2(-5.0, 0.0), mid + egui::vec2(-1.5, 3.5)],
                s,
            );
            painter.line_segment(
                [mid + egui::vec2(-1.5, 3.5), mid + egui::vec2(5.0, -4.5)],
                s,
            );
        }
        Mark::Radio(true) => {
            painter.circle_filled(mid, 3.5, color);
        }
        _ => {}
    }
    painter.text(
        egui::pos2(rect.left() + label_x, rect.center().y),
        egui::Align2::LEFT_CENTER,
        shown,
        egui::FontId::proportional(FONT),
        color,
    );
    if !shortcut.is_empty() {
        painter.text(
            egui::pos2(rect.right() - SHORTCUT_PAD, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            shortcut,
            egui::FontId::proportional(FONT),
            color,
        );
    }
    if mark == Mark::Submenu {
        let c = egui::pos2(rect.right() - 13.0, rect.center().y);
        painter.add(egui::epaint::PathShape::convex_polygon(
            vec![
                c + egui::vec2(-2.0, -4.0),
                c + egui::vec2(2.0, 0.0),
                c + egui::vec2(-2.0, 4.0),
            ],
            if enabled {
                crate::theme::Tokens::text_dim()
            } else {
                crate::theme::Tokens::menu_text_off()
            },
            egui::Stroke::NONE,
        ));
    }
    (resp, slot)
}

/// The box behind a hovered row or an open submenu's row.
fn highlight(rect: egui::Rect) -> egui::Shape {
    egui::Shape::Rect(egui::epaint::RectShape::new(
        rect.shrink2(egui::vec2(2.0, 0.0)),
        0.0,
        crate::theme::Tokens::menu_hover(),
        egui::Stroke::new(1.0, crate::theme::Tokens::menu_hover_line()),
        egui::StrokeKind::Inside,
    ))
}

/// What a row shows in its gutter and at its right end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mark {
    None,
    Check(bool),
    Radio(bool),
    Submenu,
}

/// A separator: a light line from the gutter to the right edge.
pub(crate) fn sep(ui: &mut Ui) {
    if invoke::active() {
        return;
    }
    if !crate::ui::context_menu_filter::defer_separator(ui) {
        paint_separator(ui);
    }
}

/// Draws a separator after filtering has found its following visible row.
pub(crate) fn paint_separator(ui: &mut Ui) {
    let width = ui.min_rect().width().max(MENU_WIDTH);
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(width, SEPARATOR_HEIGHT), egui::Sense::hover());
    let y = rect.center().y.round() - 0.5;
    ui.painter().rect_filled(
        egui::Rect::from_min_max(
            egui::pos2(rect.left() + GUTTER + 2.0, y),
            egui::pos2(rect.right(), y + 1.0),
        ),
        0.0,
        crate::theme::Tokens::border(),
    );
}

/// A menu item; `key` is an i18n key. Returns true when clicked. Items
/// with a toolbar counterpart show its icon in the gutter.
pub(crate) fn item(ui: &mut Ui, key: &str, shortcut: &str, enabled: bool) -> bool {
    item_text(ui, &tr(key), shortcut, enabled, menu_icon(key), key)
}

/// A menu item with a hover tip shown while it is greyed (why it cannot
/// run, such as an AI service that makes drawings only).
pub(crate) fn item_tip(
    ui: &mut Ui,
    key: &str,
    shortcut: &str,
    enabled: bool,
    tip: Option<&str>,
) -> bool {
    item_text_tip(ui, &tr(key), shortcut, enabled, menu_icon(key), key, tip)
}

/// A menu item that says what it is for in a hover tip, greyed or not:
/// the description kept under `key_desc`.
pub(crate) fn item_described(ui: &mut Ui, key: &str, shortcut: &str, enabled: bool) -> bool {
    let tip = tr(&format!("{key}_desc"));
    item_row(ui, &tr(key), shortcut, enabled, menu_icon(key), key, Some(&tip), true)
}

/// A menu item with a ready label (a style name, a file).
pub(crate) fn item_label(ui: &mut Ui, label: &str, shortcut: &str, enabled: bool) -> bool {
    item_text(ui, label, shortcut, enabled, None, label)
}

/// A dynamic target with a stable visibility key and its own allocated widget ID.
pub(crate) fn item_label_keyed(
    ui: &mut Ui,
    key: &str,
    label: &str,
    shortcut: &str,
    enabled: bool,
) -> bool {
    item_text(ui, label, shortcut, enabled, None, key)
}

/// Object > Clip to Frame's Fit Contents rows, the clip bar's choices
/// (#1299).
pub(crate) const CLIP_FIT_ROWS: [(&str, crate::ui::clip_bar::FitContents); 4] = [
    (
        "menu.object.clip_frame_fit_center",
        crate::ui::clip_bar::FitContents::Center,
    ),
    (
        "menu.object.clip_frame_fit_proportional",
        crate::ui::clip_bar::FitContents::FitProportionally,
    ),
    (
        "menu.object.clip_frame_fill_proportional",
        crate::ui::clip_bar::FitContents::FillProportionally,
    ),
    (
        "menu.object.clip_frame_stretch",
        crate::ui::clip_bar::FitContents::Stretch,
    ),
];

/// Help > What's New: the Welcome Screen's history of the last releases.
pub(crate) fn open_whats_new(app: &mut App) {
    app.show_welcome = true;
    app.welcome_tab = crate::app::WelcomeTab::News;
}

/// A menu item with a ready label and an optional icon; `id` names it for
/// the test replay.
/// Help > Mark New Features: the menu rows new in this version and the
/// submenus that lead to them, by their keys. Each version replaces the
/// list with its own.
pub const NEW_IN_THIS_VERSION: &[&str] = &[
    // Object: Edit Fill and Outline Pen, Convert to Guidelines, the clip
    // frame's None and Center to Page across or down.
    "menu.object",
    "menu.object.edit_fill",
    "menu.object.outline_pen",
    "menu.object.convert_to_guidelines",
    "menu.object.clip_frame",
    "menu.object.clip_frame_none",
    "menu.object.align_distribute",
    "menu.object.center_to_page_h",
    "menu.object.center_to_page_v",
    // Text: Text Height and Sort Lines.
    "menu.text",
    "menu.text.text_height",
    "menu.text.sort_lines",
    "menu.text.sort_a_z",
    "menu.text.sort_z_a",
    "menu.text.sort_numbers_up",
    "menu.text.sort_numbers_down",
    "menu.text.number_texts",
    // Table: Edit in a spreadsheet program.
    "menu.table",
    "menu.table.edit_in_spreadsheet",
    // Bitmaps: Edit Bitmap With another program.
    "menu.bitmaps",
    "menu.bitmaps.edit_bitmap_with",
];

thread_local! {
    /// Whether Help > Mark New Features is on (set from the app each
    /// frame the menus draw).
    static HIGHLIGHT_NEW: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Whether Help > Mark TraceDraw-Only Features is on (#4680).
    static HIGHLIGHT_OWN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The menu rows of commands TraceDraw has of its own, which people used
/// to other drawing programs will not know from them. Help > Mark
/// TraceDraw-Only Features underlines them with a dashed line in the
/// TraceDraw colour (#4680).
pub const TRACEDRAW_ONLY: &[&str] = &[
    "menu.file.github",
    "menu.file.github_open",
    "menu.file.github_save",
    "menu.file.github_history",
    "menu.file.combine_files",
    "menu.file.save_pages_as_files",
    "menu.edit.copy_visible_area",
    "menu.edit.copy_without_effects",
    "menu.edit.repeat_on_similar",
    "menu.edit.repeat_similar_fill",
    "menu.edit.repeat_similar_outline",
    "menu.edit.repeat_similar_text_format",
    "menu.edit.repeat_similar_kind",
    "menu.edit.repeat_similar_size",
    "menu.edit.repeat_similar_look",
    "menu.object.ai_generate",
    "menu.object.ai_create_image",
    "menu.object.ai_remix_image",
    "menu.object.ai_create_vector",
    "menu.object.ai_draw_words",
    "menu.object.add_common_shape",
    "menu.object.shape_generator",
    "menu.object.math_shapes",
    "menu.object.insert_formula",
    "menu.object.insert_flare",
    "menu.object.insert_calendar",
    "menu.object.insert_impact",
    "menu.object.insert_serials",
    "menu.object.insert_chart",
    "menu.object.insert_table_shapes",
    "menu.object.add_dimensions",
    "menu.object.add_dimensions_each",
    "menu.object.symbol_from_copies",
    "menu.object.symbol_stretch_zones",
    "menu.object.rotate_by_lines",
    "menu.object.transform_each",
    "menu.object.envelope_from_top",
    "menu.object.arrange_in_grid",
    "menu.object.fill_with_copies",
    "menu.object.weave",
    "menu.object.group_as_one",
    "menu.object.group_knockout",
    "menu.object.break_pieces",
    "menu.object.merge_colors",
    "menu.object.cut_to_top",
    "menu.object.piece_outlines",
    "menu.object.cut_below",
    "menu.object.cut_grid",
    "menu.object.cut_sectors",
    "menu.object.remove_strays",
    "menu.object.convert_to_ellipse",
    "menu.object.node_add_every",
    "menu.text.text_statistics",
    "menu.text.font_sampler",
    "menu.text.font_size_box",
    "menu.text.text_height",
    "menu.text.sort_lines",
    "menu.text.sort_a_z",
    "menu.text.sort_z_a",
    "menu.text.sort_numbers_up",
    "menu.text.sort_numbers_down",
    "menu.text.link_content",
    "menu.text.unlink_content",
    "menu.text.frame_inside_shape",
    "menu.text.join_lines",
    "menu.table.edit_in_spreadsheet",
    "menu.bitmaps.captions",
    "menu.bitmaps.scale_known",
    "menu.bitmaps.ai_vectorize",
    "menu.bitmaps.ai_turn",
    "menu.bitmaps.ai_remove_object",
    "menu.bitmaps.ai_depth_map",
    "menu.bitmaps.ai_sketch",
    "menu.bitmaps.ai_art_styles",
    "menu.effects.all_pages",
    "menu.effects.merge_shapes",
    "menu.effects.bend_pins",
    "menu.effects.layer_effects",
    "menu.effects.symbol_scatter",
    "menu.effects.frame_generator",
    "menu.effects.mockup",
    "menu.effects.shape3d",
    "menu.effects.picker",
    "menu.layout.gather_pages",
    "menu.tools.ai_generate",
    "menu.tools.options_ai",
    "menu.tools.workflow",
    "menu.tools.sizes_areas",
    "menu.tools.tracecut",
    "menu.tools.time_tracker",
    "menu.tools.plugins",
    "menu.tools.plugin_manager",
    "menu.tools.plugin_new",
    "menu.tools.plugin_install",
    "menu.window.simple_interface",
    "menu.help.search_commands",
    "menu.help.benchmark",
];

/// The Centerline presets, as Image > Trace and a bitmap's right-click
/// menu list them.
pub const CENTERLINE_TRACES: [(&str, crate::trace::Preset); 2] = [
    (
        "menu.bitmaps.trace_technical",
        crate::trace::Preset::Technical,
    ),
    (
        "menu.bitmaps.trace_line_drawing",
        crate::trace::Preset::LineDrawing,
    ),
];

/// The Outline presets the menus list: one for each kind of picture
/// (black and white, flat colours, a photo). The Trace Bitmap dialog
/// lists the others too, and Quick Trace picks by itself.
pub const OUTLINE_TRACES: [(&str, crate::trace::Preset); 3] = [
    ("menu.bitmaps.trace_line_art", crate::trace::Preset::LineArt),
    ("menu.bitmaps.trace_logo", crate::trace::Preset::Logo),
    (
        "menu.bitmaps.trace_high_quality",
        crate::trace::Preset::HighQualityImage,
    ),
];

thread_local! {
    /// The menu row right-clicked this frame, whose properties open
    /// next (#2504).
    static PROPERTIES_OF: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
    /// The Customization pages are open this frame: a click on a menu
    /// row picks its command in the Commands list instead of running it
    /// (#4088).
    static PICK_ROWS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Each drawn row's place, for the tests.
    #[cfg(test)]
    pub(crate) static ROWS: std::cell::RefCell<Vec<(String, egui::Rect)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
thread_local! {
    static ROW_IDS: std::cell::RefCell<Vec<(String, egui::Id)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
fn record_row(response: &egui::Response, key: &str) {
    ROWS.with(|rows| rows.borrow_mut().push((key.to_owned(), response.rect)));
    ROW_IDS.with(|rows| rows.borrow_mut().push((key.to_owned(), response.id)));
}

/// A right-click on the menu row `id`, greyed or not, closes the menu and
/// asks for the row's properties: Options > Customization > Commands at
/// that command, on its Shortcut Keys tab (#2504).
fn row_properties(ui: &mut Ui, r: &egui::Response, id: &str, enabled: bool) {
    #[cfg(test)]
    record_row(r, id);
    let right = if enabled {
        r.secondary_clicked()
    } else {
        // A greyed row only senses the hover (a widget that takes clicks
        // would be lit by the arrow keys).
        r.contains_pointer()
            && ui.input(|i| i.pointer.button_clicked(egui::PointerButton::Secondary))
    };
    if right {
        PROPERTIES_OF.with(|p| *p.borrow_mut() = Some(id.to_string()));
        ui.close();
    }
}

/// A click on a menu row: true when its command is to run. While the
/// Customization pages are open the click picks the row's command in the
/// Commands list (with its Shortcut Keys tab) instead, as a click on a
/// bar's button does (#4088, #3890).
fn row_clicked(ui: &Ui, r: &egui::Response, id: &str) -> bool {
    if !r.clicked() {
        return false;
    }
    ui.close();
    if PICK_ROWS.with(std::cell::Cell::get) {
        PROPERTIES_OF.with(|p| *p.borrow_mut() = Some(id.to_string()));
        return false;
    }
    true
}

/// Opens the properties a right-click on a menu row asked for.
pub(crate) fn open_requested_properties(app: &mut App) {
    if let Some(id) = PROPERTIES_OF.with(|p| p.borrow_mut().take()) {
        open_command_properties(app, &id);
    }
}

/// Options > Customization > Commands with the command `id` (a menu key
/// or a row's label) picked, on its Shortcut Keys tab, where a key is
/// given to it (#2504).
pub(crate) fn open_command_properties(app: &mut App, id: &str) {
    let ed = &mut app.shortcut_editor;
    ed.category = None;
    ed.filter.clear();
    ed.selected = Some(id.to_string());
    ed.keys_tab = true;
    ed.capture = None;
    ed.note = None;
    ed.confirm_reset_all = false;
    ed.scroll_to_selected = true;
    app.open_options_page(crate::ui::dialogs::OptionsPage::Commands);
}

pub fn set_highlight_new(on: bool) {
    HIGHLIGHT_NEW.with(|h| h.set(on));
}

/// Whether the row `key` is marked as new now.
pub fn marked_new(key: &str) -> bool {
    HIGHLIGHT_NEW.with(|h| h.get()) && NEW_IN_THIS_VERSION.contains(&key)
}

pub fn set_highlight_own(on: bool) {
    HIGHLIGHT_OWN.with(|h| h.set(on));
}

/// Whether the row `key` is marked as a TraceDraw-only command now
/// (#4680).
pub fn marked_own(key: &str) -> bool {
    HIGHLIGHT_OWN.with(|h| h.get()) && TRACEDRAW_ONLY.contains(&key)
}

/// The mark of a TraceDraw-only row: a dashed line in the TraceDraw
/// colour under its label, which starts `label_x` from the row's left
/// edge (in the highlight's ink while the row is lit, to stay readable).
fn paint_own_mark(ui: &Ui, row: &egui::Response, label_x: f32, label: &str) {
    let width = ui.fonts_mut(|f| {
        f.layout_no_wrap(
            label.to_string(),
            egui::FontId::proportional(FONT),
            Tokens::ACCENT,
        )
        .size()
        .x
    });
    let lit = row.sense.senses_click()
        && (row.has_focus() || row.hovered() && !crate::ui::keynav::keyboard_mode(ui.ctx()));
    let color = if lit {
        crate::theme::on_highlight()
    } else {
        Tokens::ACCENT
    };
    let y = (row.rect.center().y + FONT * 0.5 + 3.5).min(row.rect.bottom() - 1.0);
    let (x0, x1) = (row.rect.left() + label_x, row.rect.left() + label_x + width);
    let mut x = x0;
    while x < x1 {
        let end = (x + 4.0).min(x1);
        ui.painter().line_segment(
            [egui::pos2(x, y), egui::pos2(end, y)],
            egui::Stroke::new(1.5, color),
        );
        x += 7.0;
    }
}

/// The mark of a new row: a small accent disc at the row's right end.
fn paint_new_mark(ui: &Ui, row: egui::Rect) {
    let c = egui::pos2(row.right() - 8.0, row.center().y);
    ui.painter().circle_filled(c, 3.5, Tokens::ACCENT);
}

pub(crate) fn item_text(
    ui: &mut Ui,
    label: &str,
    shortcut: &str,
    enabled: bool,
    icon: Option<crate::ui::icons::Action>,
    id: &str,
) -> bool {
    item_text_tip(ui, label, shortcut, enabled, icon, id, None)
}

/// [`item_text`] with a hover tip for the greyed row.
fn item_text_tip(
    ui: &mut Ui,
    label: &str,
    shortcut: &str,
    enabled: bool,
    icon: Option<crate::ui::icons::Action>,
    id: &str,
    tip: Option<&str>,
) -> bool {
    item_row(ui, label, shortcut, enabled, icon, id, tip, false)
}

/// A menu row; its `tip` shows while it is greyed, or `always`.
#[allow(clippy::too_many_arguments)]
fn item_row(
    ui: &mut Ui,
    label: &str,
    shortcut: &str,
    enabled: bool,
    icon: Option<crate::ui::icons::Action>,
    id: &str,
    tip: Option<&str>,
    always: bool,
) -> bool {
    if invoke::active() {
        return invoke::hit(id, shortcut, enabled);
    }
    if !crate::ui::context_menu_filter::show_item(ui, id) {
        return false;
    }
    let shortcut = invoke::shown_shortcut(id, shortcut);
    let (r, _) = menu_row(ui, label, &shortcut, enabled, Mark::None);
    row_properties(ui, &r, id, enabled);
    let r = match tip {
        Some(t) if always => r.rich_tip_always(t),
        Some(t) if !enabled => r.rich_tip(t),
        _ => r,
    };
    if marked_new(id) {
        paint_new_mark(ui, r.rect);
    }
    if marked_own(id) {
        paint_own_mark(ui, &r, LABEL_X, label);
    }
    #[cfg(test)]
    if replay::hit_with_label(id, label, enabled) {
        return true;
    }
    let _ = id;
    let ir = egui::Rect::from_center_size(
        egui::pos2(r.rect.left() + GUTTER / 2.0, r.rect.center().y),
        egui::vec2(16.0, 16.0),
    );
    let color = if enabled {
        Tokens::icon()
    } else {
        crate::theme::Tokens::menu_text_off()
    };
    if let Some(a) = icon {
        crate::ui::icons::draw_action(ui.painter(), ir, a, color);
    } else if let Some(p) = menu_pic(id) {
        crate::ui::propbar::draw_pic(ui.painter(), ir.expand(2.0), p, color);
    } else if let Some(g) = crate::ui::menu_glyphs::for_key(id) {
        crate::ui::menu_glyphs::draw(ui.painter(), ir, g, color);
    }
    row_clicked(ui, &r, id)
}

/// A menu item whose picture in the gutter is drawn by `pic` in the
/// row's ink (greyed with the row when it cannot run).
pub(crate) fn item_drawn(
    ui: &mut Ui,
    label: &str,
    shortcut: &str,
    enabled: bool,
    id: &str,
    pic: &dyn Fn(&egui::Painter, egui::Rect, egui::Color32),
) -> bool {
    if invoke::active() {
        return invoke::hit(id, shortcut, enabled);
    }
    let shortcut = invoke::shown_shortcut(id, shortcut);
    let (r, _) = menu_row(ui, label, &shortcut, enabled, Mark::None);
    #[cfg(test)]
    PICTURED.with(|p| p.borrow_mut().push(id.to_string()));
    #[cfg(test)]
    if replay::hit(id, enabled) {
        return true;
    }
    let ir = egui::Rect::from_center_size(
        egui::pos2(r.rect.left() + GUTTER / 2.0, r.rect.center().y),
        egui::vec2(16.0, 16.0),
    );
    let color = if enabled {
        Tokens::icon()
    } else {
        crate::theme::Tokens::menu_text_off()
    };
    pic(ui.painter(), ir, color);
    row_clicked(ui, &r, id)
}

/// A menu item with a ready label and a picture (a texture) in the
/// gutter, greyed with the row when it cannot run.
fn item_picture(
    ui: &mut Ui,
    label: &str,
    shortcut: &str,
    enabled: bool,
    picture: Option<egui::TextureId>,
) -> bool {
    if invoke::active() {
        return invoke::hit(label, shortcut, enabled);
    }
    if !crate::ui::context_menu_filter::show_item(ui, label) {
        return false;
    }
    let shortcut = invoke::shown_shortcut(label, shortcut);
    let (r, _) = menu_row(ui, label, &shortcut, enabled, Mark::None);
    row_properties(ui, &r, label, enabled);
    #[cfg(test)]
    if replay::hit(label, enabled) {
        return true;
    }
    if let Some(tex) = picture {
        let ir = egui::Rect::from_center_size(
            egui::pos2(r.rect.left() + GUTTER / 2.0, r.rect.center().y),
            egui::vec2(16.0, 16.0),
        );
        let tint = if enabled {
            egui::Color32::WHITE
        } else {
            egui::Color32::from_white_alpha(70)
        };
        ui.painter().image(
            tex,
            ir,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            tint,
        );
    }
    enabled && row_clicked(ui, &r, label)
}

/// Toolbar icon for a menu item, when it has one.
fn menu_icon(key: &str) -> Option<crate::ui::icons::Action> {
    use crate::ui::icons::Action;
    Some(match key {
        "menu.file.new" => Action::New,
        "menu.file.open" => Action::Open,
        "menu.file.new_from_template" => Action::Template,
        "menu.file.save" => Action::Save,
        "menu.file.print" => Action::Print,
        "menu.file.import" => Action::Import,
        "menu.file.export" => Action::Export,
        "menu.file.publish_to_pdf" => Action::Pdf,
        "menu.edit.cut" => Action::Cut,
        "menu.edit.copy" => Action::Copy,
        "menu.edit.paste" => Action::Paste,
        "menu.edit.undo" => Action::Undo,
        "menu.edit.redo" => Action::Redo,
        "menu.tools.options_app" => Action::Options,
        "menu.view.fullscreen_preview" => Action::Fullscreen,
        _ => return None,
    })
}

/// The top menus' title keys, in the menu bar's order.
pub(crate) fn menu_titles() -> Vec<&'static str> {
    all_menus().iter().map(|(k, _)| *k).collect()
}

thread_local! {
    /// The pictures the user chose for commands (`Settings::command_icons`).
    static COMMAND_ICONS: std::cell::RefCell<Vec<(String, String)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Keep the pictures the user chose for commands (#2100), for the menus
/// and the toolbar buttons drawn after.
pub(crate) fn set_command_icons(icons: &[(String, String)]) {
    COMMAND_ICONS.with(|c| {
        let mut c = c.borrow_mut();
        if c.as_slice() != icons {
            *c = icons.to_vec();
        }
    });
}

/// The picture the user chose for the command `key`: another command's
/// key, or a tool ("tool:" and its id).
pub(crate) fn chosen_icon(key: &str) -> Option<String> {
    COMMAND_ICONS.with(|c| {
        c.borrow()
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, src)| src.clone())
    })
}

/// Draw the picture of `source` (a command's key with a picture of its
/// own, or "tool:" and a tool's id); false when it has none.
pub(crate) fn draw_icon_source(
    painter: &egui::Painter,
    r: egui::Rect,
    source: &str,
    color: egui::Color32,
) -> bool {
    if let Some(t) = crate::ui::bar_items::tool_of(source) {
        crate::ui::icons::draw(painter, r, t, color);
        true
    } else {
        draw_own_picture(painter, r, source, color)
    }
}

/// Whether `source` names a picture [`draw_icon_source`] draws.
pub(crate) fn is_icon_source(source: &str) -> bool {
    crate::ui::bar_items::tool_of(source).is_some() || has_own_picture(source)
}

/// Draw the picture the menu row of `key` shows into `r`: the one the
/// user chose for it (#2100), else its own; false when the row has none.
pub(crate) fn draw_menu_picture(
    painter: &egui::Painter,
    r: egui::Rect,
    key: &str,
    color: egui::Color32,
) -> bool {
    if let Some(src) = chosen_icon(key).filter(|s| s != key) {
        if draw_icon_source(painter, r, &src, color) {
            return true;
        }
    }
    draw_own_picture(painter, r, key, color)
}

/// The picture the menu row of `key` has of its own.
pub(crate) fn draw_own_picture(
    painter: &egui::Painter,
    r: egui::Rect,
    key: &str,
    color: egui::Color32,
) -> bool {
    if let Some(a) = menu_icon(key) {
        crate::ui::icons::draw_action(painter, r, a, color);
        true
    } else if let Some(p) = menu_pic(key) {
        crate::ui::propbar::draw_pic(painter, r.expand(2.0), p, color);
        true
    } else if let Some(g) = crate::ui::menu_glyphs::for_key(key) {
        crate::ui::menu_glyphs::draw(painter, r, g, color);
        true
    } else {
        false
    }
}

/// Whether the menu item `key` has a picture to draw, its own or one the
/// user chose (#2100).
pub(crate) fn has_menu_picture(key: &str) -> bool {
    chosen_icon(key).is_some_and(|s| is_icon_source(&s)) || has_own_picture(key)
}

/// Whether the menu item `key` has a picture of its own.
pub(crate) fn has_own_picture(key: &str) -> bool {
    menu_icon(key).is_some()
        || menu_pic(key).is_some()
        || crate::ui::menu_glyphs::for_key(key).is_some()
}

/// Property bar picture for a menu item, when it has one.
fn menu_pic(key: &str) -> Option<crate::ui::propbar::Pic> {
    use crate::ui::propbar::Pic;
    Some(match key {
        "menu.view.zoom_in" => Pic::ZoomIn,
        "menu.view.zoom_out" => Pic::ZoomOut,
        "menu.view.zoom_to_fit" => Pic::ZoomAll,
        "menu.object.group_group" => Pic::Group,
        "menu.object.group_ungroup" => Pic::Ungroup,
        "menu.object.group_ungroup_all" => Pic::UngroupAll,
        "menu.object.add_to_group" => Pic::Group,
        "menu.object.extract_from_group" => Pic::Ungroup,
        "menu.text.highlight" | "menu.text.remove_highlight" => Pic::ChangeCase,
        "menu.object.combine" => Pic::Combine,
        "menu.object.break_apart"
        | "menu.object.break_apart_keep_holes"
        | "menu.object.break_shadow_apart"
        | "menu.object.break_shadows_apart"
        | "menu.object.break_contour_apart"
        | "menu.object.break_blend_apart"
        | "menu.object.break_extrude_apart" => Pic::BreakApart,
        "menu.object.weld" => Pic::Weld,
        "menu.object.trim" => Pic::Trim,
        "menu.object.intersect" => Pic::Intersect,
        "menu.object.simplify" => Pic::Simplify,
        "menu.object.front_minus_back" => Pic::FrontMinusBack,
        "menu.object.back_minus_front" => Pic::BackMinusFront,
        "menu.object.boundary" => Pic::Boundary,
        "menu.object.white_underbase" => Pic::Boundary,
        "menu.object.to_front_of_page" => Pic::ToFront,
        "menu.object.to_front_of_layer" => Pic::ToFront,
        "menu.object.to_back_of_page" => Pic::ToBack,
        "menu.object.to_back_of_layer" => Pic::ToBack,
        "menu.object.convert_to_curves" => Pic::ToCurves,
        "menu.object.node_add" => Pic::AddNode,
        "menu.object.node_join" => Pic::JoinNodes,
        "menu.object.node_break" => Pic::BreakCurve,
        "menu.object.node_to_line" => Pic::ToLine,
        "menu.object.node_to_curve" => Pic::ToCurve,
        "menu.object.node_cusp" => Pic::NodeCusp,
        "menu.object.node_smooth" => Pic::NodeSmooth,
        "menu.object.node_symmetrical" => Pic::NodeSymmetrical,
        "menu.object.lock_object" | "menu.object.lock" => Pic::Lock(true),
        "menu.object.group" => Pic::Group,
        "menu.object.shaping" => Pic::Weld,
        "menu.object.transformations" => Pic::Position,
        "menu.object.tf_position" => Pic::Position,
        "menu.object.tf_rotate" | "menu.object.rotate_by_lines" => Pic::Rotate,
        "menu.object.tf_scale" => Pic::ScaleMirror,
        "menu.object.tf_size" | "menu.object.object_size" => Pic::SizeBox,
        "menu.object.tf_skew" => Pic::SkewBox,
        "menu.object.mirror_h" => Pic::MirrorH,
        "menu.object.mirror_v" => Pic::MirrorV,
        "menu.object.align_distribute_docker" => Pic::AlignDistribute,
        "menu.object.convert_to_bitmap" => Pic::ConvertToBitmap,
        "menu.object.copy_envelope_from" => Pic::EnvelopeCopy,
        "menu.effects.envelope" => Pic::EnvelopeUnconstrained,
        "menu.object.shaping_docker" => Pic::Weld,
        "menu.text.tabs" => Pic::Tabs,
        "menu.text.columns" => Pic::Columns,
        "menu.text.bullets" => Pic::Bullets,
        "menu.text.toggle_bullets" => Pic::Bullets,
        "menu.text.drop_cap" => Pic::DropCap,
        "menu.text.text_statistics" => Pic::TextStatistics,
        "menu.text.edit_text" => Pic::EditText,
        "menu.text.convert" => Pic::ConvertText,
        "menu.text.fit_text_to_path" => Pic::FitTextToPath,
        "menu.text.straighten_text" => Pic::StraightenText,
        "menu.text.align_to_baseline" => Pic::AlignBaseline,
        "menu.text.change_case" => Pic::ChangeCase,
        "menu.text.encode" => Pic::Encode,
        "menu.bitmaps.convert_to_bitmap" => Pic::ConvertToBitmap,
        "menu.bitmaps.straighten_image" => Pic::StraightenImage,
        "menu.bitmaps.edit_bitmap" | "menu.bitmaps.edit_bitmap_with" | "menu.tools.image_editor" => {
            Pic::EditBitmap
        }
        "menu.bitmaps.crop_bitmap" => Pic::CropBitmap,
        "menu.bitmaps.crop_to_frame" => Pic::CropBitmap,
        "menu.bitmaps.resample" => Pic::Resample,
        "menu.bitmaps.break_link" => Pic::BreakLink,
        "menu.bitmaps.update_from_link" => Pic::UpdateLink,
        // Each trace shows the kind of result it gives (#5085).
        "menu.bitmaps.quick_trace" | "menu.bitmaps.trace_optimized" => Pic::QuickTrace,
        "menu.bitmaps.quick_silhouette_trace" => Pic::TraceSilhouette,
        "menu.bitmaps.trace_line_art" => Pic::TraceLineArt,
        "menu.bitmaps.trace_logo"
        | "menu.bitmaps.trace_detailed_logo"
        | "menu.bitmaps.trace_clipart" => Pic::TraceLogo,
        "menu.bitmaps.trace_low_quality" | "menu.bitmaps.trace_high_quality" => Pic::TracePhoto,
        "menu.bitmaps.trace_technical" => Pic::TraceTechnical,
        "menu.bitmaps.trace_line_drawing" => Pic::TraceSketch,
        "menu.window.new_window" => Pic::NewWindow,
        "menu.window.refresh_window" => Pic::RefreshWindow,
        "menu.window.close_window" => Pic::CloseWindow,
        "menu.window.close_all" => Pic::CloseAll,
        "menu.window.cascade" => Pic::Cascade,
        "menu.window.tile_horizontally" => Pic::TileHorizontally,
        "menu.window.tile_vertically" => Pic::TileVertically,
        "menu.window.combine_windows" => Pic::CombineWindows,
        "menu.window.dock_window" => Pic::DockWindow,
        _ => return None,
    })
}

/// A checkable item (check mark in the gutter when `on`).
pub(crate) fn check(ui: &mut Ui, key: &str, shortcut: &str, on: bool) -> bool {
    mark_item(ui, key, shortcut, Mark::Check(on))
}

/// A checkable item with a ready label (a palette's name); `id` names it
/// for the command list and the test replay.
pub(crate) fn check_label(ui: &mut Ui, label: &str, id: &str, on: bool) -> bool {
    if invoke::active() {
        return invoke::hit(id, "", true);
    }
    if !crate::ui::context_menu_filter::show_item(ui, id) {
        return false;
    }
    let (r, _) = menu_row(ui, label, "", true, Mark::Check(on));
    #[cfg(test)]
    record_row(&r, id);
    #[cfg(test)]
    if replay::hit(id, true) {
        return true;
    }
    row_clicked(ui, &r, id)
}

#[cfg(test)]
thread_local! {
    /// The rows [`check_pic`] drew with a picture (tests).
    static PICTURED: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The width of the picture slot of a [`check_pic`] row, between the
/// gutter and the label.
const PIC_SLOT: f32 = 22.0;

/// A checkable item with a picture after the gutter (check mark, picture,
/// name): `pic` paints the picture in a 16 px square, `None` leaves the
/// slot blank so the names of a list stay aligned.
pub(crate) fn check_pic(
    ui: &mut Ui,
    key: &str,
    shortcut: &str,
    on: bool,
    pic: Option<&dyn Fn(&egui::Painter, egui::Rect)>,
) -> bool {
    if invoke::active() {
        invoke::note_state(key, on);
        return invoke::hit(key, shortcut, true);
    }
    if !crate::ui::context_menu_filter::show_item(ui, key) {
        return false;
    }
    #[cfg(test)]
    if pic.is_some() {
        PICTURED.with(|p| p.borrow_mut().push(key.to_string()));
    }
    let shortcut = invoke::shown_shortcut(key, shortcut);
    let (r, _) = menu_row_at(
        ui,
        &tr(key),
        &shortcut,
        true,
        Mark::Check(on),
        LABEL_X + PIC_SLOT,
    );
    if marked_new(key) {
        paint_new_mark(ui, r.rect);
    }
    if marked_own(key) {
        paint_own_mark(ui, &r, LABEL_X + PIC_SLOT, &tr(key));
    }
    #[cfg(test)]
    record_row(&r, key);
    #[cfg(test)]
    if replay::hit(key, true) {
        return true;
    }
    if let Some(pic) = pic {
        let ir = egui::Rect::from_center_size(
            egui::pos2(
                r.rect.left() + LABEL_X + PIC_SLOT / 2.0 - 2.0,
                r.rect.center().y,
            ),
            egui::vec2(16.0, 16.0),
        );
        pic(ui.painter(), ir);
    }
    row_clicked(ui, &r, key)
}

/// One of a set of exclusive items (a dot in the gutter when `on`).
pub(crate) fn radio(ui: &mut Ui, key: &str, shortcut: &str, on: bool) -> bool {
    mark_item(ui, key, shortcut, Mark::Radio(on))
}

/// A checkable item that can be unavailable (greyed, not clickable).
pub(crate) fn check_if(ui: &mut Ui, key: &str, on: bool, enabled: bool) -> bool {
    mark_item_if(ui, key, "", Mark::Check(on), enabled)
}

/// An exclusive item that can be unavailable (greyed, not clickable).
pub(crate) fn radio_if(ui: &mut Ui, key: &str, shortcut: &str, on: bool, enabled: bool) -> bool {
    mark_item_if(ui, key, shortcut, Mark::Radio(on), enabled)
}

fn mark_item(ui: &mut Ui, key: &str, shortcut: &str, mark: Mark) -> bool {
    mark_item_if(ui, key, shortcut, mark, true)
}

fn mark_item_if(ui: &mut Ui, key: &str, shortcut: &str, mark: Mark, enabled: bool) -> bool {
    if invoke::active() {
        if let Mark::Check(on) | Mark::Radio(on) = mark {
            invoke::note_state(key, on);
        }
        return invoke::hit(key, shortcut, enabled);
    }
    if !crate::ui::context_menu_filter::show_item(ui, key) {
        return false;
    }
    let shortcut = invoke::shown_shortcut(key, shortcut);
    let (r, _) = menu_row(ui, &tr(key), &shortcut, enabled, mark);
    if marked_new(key) {
        paint_new_mark(ui, r.rect);
    }
    if marked_own(key) {
        paint_own_mark(ui, &r, LABEL_X, &tr(key));
    }
    #[cfg(test)]
    record_row(&r, key);
    #[cfg(test)]
    if replay::hit(key, enabled) {
        return true;
    }
    enabled && row_clicked(ui, &r, key)
}

/// A submenu that is not made yet: shown greyed, left out of the
/// commands that take shortcuts.
fn todo_sub(ui: &mut Ui, key: &str) {
    if invoke::active() {
        return;
    }
    if !crate::ui::context_menu_filter::show_item(ui, key) {
        return;
    }
    let (r, _) = menu_row(ui, &tr(key), "", false, Mark::Submenu);
    #[cfg(test)]
    record_row(&r, key);
    row_picture(ui, r.rect, key, false);
}

/// The picture of the row of `key` in its gutter, when it has one.
fn row_picture(ui: &Ui, row: egui::Rect, key: &str, enabled: bool) {
    let ir = egui::Rect::from_center_size(
        egui::pos2(row.left() + GUTTER / 2.0, row.center().y),
        egui::vec2(16.0, 16.0),
    );
    let color = if enabled {
        Tokens::icon()
    } else {
        crate::theme::Tokens::menu_text_off()
    };
    draw_menu_picture(ui.painter(), ir, key, color);
}

/// A submenu that is greyed and does not open while `enabled` is false;
/// its items still count for shortcuts and the command list.
pub(crate) fn sub_if<R>(ui: &mut Ui, key: &str, enabled: bool, add: impl FnOnce(&mut Ui) -> R) {
    #[cfg(test)]
    let replaying = replay::active();
    #[cfg(not(test))]
    let replaying = false;
    if enabled || invoke::active() || replaying {
        sub(ui, key, add);
    } else if crate::ui::context_menu_filter::submenu_visible(key, false)
        && crate::ui::context_menu_filter::show_item(ui, key)
    {
        let (r, _) = menu_row(ui, &tr(key), "", false, Mark::Submenu);
        if marked_own(key) {
            paint_own_mark(ui, &r, LABEL_X, &tr(key));
        }
        #[cfg(test)]
        record_row(&r, key);
        row_picture(ui, r.rect, key, false);
    }
}

/// A submenu row: the submenu opens beside it while it is hovered.
pub(crate) fn sub<R>(ui: &mut Ui, key: &str, add: impl FnOnce(&mut Ui) -> R) {
    let _ = sub_row(ui, key, add);
}

/// A submenu whose dynamic target list can keep its static branch available.
pub(crate) fn sub_dynamic<R>(
    ui: &mut Ui,
    key: &str,
    has_dynamic_items: bool,
    add: impl FnOnce(&mut Ui) -> R,
) {
    let _ = sub_row_dynamic(ui, key, has_dynamic_items, add);
}

/// [`sub`], returning the row when it was drawn.
fn sub_row<R>(ui: &mut Ui, key: &str, add: impl FnOnce(&mut Ui) -> R) -> Option<egui::Response> {
    sub_row_dynamic(ui, key, false, add)
}

fn sub_row_dynamic<R>(
    ui: &mut Ui,
    key: &str,
    has_dynamic_items: bool,
    add: impl FnOnce(&mut Ui) -> R,
) -> Option<egui::Response> {
    let add = |ui: &mut Ui| {
        let _branch = crate::ui::context_menu_filter::Branch::new(key);
        add(ui)
    };
    if invoke::active() {
        // Walked without the menus on screen: the submenu's items count
        // as if it were open.
        invoke::enter(key);
        let _ = add(ui);
        invoke::leave();
        return None;
    }
    if !crate::ui::context_menu_filter::submenu_visible(key, has_dynamic_items)
        || !crate::ui::context_menu_filter::show_item(ui, key)
    {
        return None;
    }
    #[cfg(test)]
    if replay::active() {
        // Replaying: submenus are laid out inline so their items count.
        let _ = add(ui);
        return None;
    }
    let (resp, slot) = menu_row(ui, &tr(key), "", true, Mark::Submenu);
    #[cfg(test)]
    record_row(&resp, key);
    row_picture(ui, resp.rect, key, true);
    if marked_new(key) {
        // Left of the submenu arrow.
        paint_new_mark(ui, resp.rect.translate(egui::vec2(-14.0, 0.0)));
    }
    if marked_own(key) {
        paint_own_mark(ui, &resp, LABEL_X, &tr(key));
    }
    let open = egui::containers::menu::MenuState::from_ui(ui, |state, _| {
        state.open_item == Some(egui::containers::menu::SubMenu::id_from_widget_id(resp.id))
    });
    if open {
        ui.painter().set(slot, highlight(resp.rect));
    }
    // A row scrolled out of a long menu's view does not open its submenu
    // from a pointer outside that view (over the menu bar, say).
    let view = ui.clip_rect();
    let pointer_in_view = ui
        .ctx()
        .pointer_hover_pos()
        .is_none_or(|p| view.contains(p));
    if !view.intersects(resp.rect) || !(open || pointer_in_view) {
        return Some(resp);
    }
    egui::containers::menu::SubMenu::new().show(ui, &resp, |ui| {
        ui.set_min_width(MENU_WIDTH);
        body(ui, add)
    });
    Some(resp)
}

/// Access keys: one letter of each menu row, underlined, that picks the
/// row from the keyboard while its menu is open; the menu bar's titles
/// open with Alt and their letter.
pub(crate) mod access {
    use egui::Ui;
    use std::cell::RefCell;

    thread_local! {
        /// The letters taken in each menu body being drawn, innermost last.
        static TAKEN: RefCell<Vec<Vec<char>>> = const { RefCell::new(Vec::new()) };
    }

    /// The letters of one menu body, for as long as it is drawn.
    pub struct Scope;

    impl Scope {
        pub fn new() -> Scope {
            TAKEN.with(|t| t.borrow_mut().push(Vec::new()));
            Scope
        }
    }

    impl Drop for Scope {
        fn drop(&mut self) {
            TAKEN.with(|t| {
                t.borrow_mut().pop();
            });
        }
    }

    /// The access key of `label` among `taken`: the first letter or digit
    /// starting a word that is free, else the first free one anywhere.
    /// Returns its char index and the letter in lower case.
    pub fn choose(label: &str, taken: &[char]) -> Option<(usize, char)> {
        let chars: Vec<char> = label.chars().collect();
        // Letters and digits a key press can give.
        let free = |c: char| c.is_ascii_alphanumeric() && !taken.contains(&c.to_ascii_lowercase());
        let lower = |c: char| c.to_lowercase().next().unwrap_or(c);
        let word_start = |i: usize| i == 0 || !chars[i - 1].is_alphanumeric();
        (0..chars.len())
            .find(|&i| word_start(i) && free(chars[i]))
            .or_else(|| (0..chars.len()).find(|&i| free(chars[i])))
            .map(|i| (i, lower(chars[i])))
    }

    /// Keep `letters` out of the rows of the menu body being drawn (the
    /// menu bar's titles, for the menus under More).
    pub fn reserve(letters: &[char]) {
        TAKEN.with(|t| {
            if let Some(taken) = t.borrow_mut().last_mut() {
                taken.extend(letters.iter().filter(|c| **c != ' '));
            }
        });
    }

    thread_local! {
        /// The letter the next row drawn takes, kept for it (#5090).
        static NEXT: std::cell::Cell<Option<char>> = const { std::cell::Cell::new(None) };
    }

    /// The next row drawn takes `c` as its access key when its label has
    /// that letter, a word's first letter before any other: the keys
    /// people type from habit (Alt+E, N for Clone) stay where they were,
    /// whatever rows are added above (#5090). Keep the letter from the
    /// rows above with [`reserve`] first.
    pub fn next_row_key(c: char) {
        NEXT.with(|n| n.set(Some(c.to_ascii_lowercase())));
    }

    /// The char index of `c` in `label`: at a word's start if it is
    /// there, else anywhere.
    fn index_of(label: &str, c: char) -> Option<usize> {
        let chars: Vec<char> = label.chars().collect();
        let is = |i: usize| chars[i].to_lowercase().next() == Some(c);
        let word_start = |i: usize| i == 0 || !chars[i - 1].is_alphanumeric();
        (0..chars.len())
            .find(|&i| word_start(i) && is(i))
            .or_else(|| (0..chars.len()).find(|&i| is(i)))
    }

    /// The access key of a row of the menu body being drawn (none outside
    /// a body).
    pub fn pick(label: &str) -> Option<(usize, char)> {
        let wanted = NEXT.with(|n| n.take());
        TAKEN.with(|t| {
            let mut t = t.borrow_mut();
            let taken = t.last_mut()?;
            if let Some(c) = wanted {
                if let Some(i) = index_of(label, c) {
                    taken.push(c);
                    return Some((i, c));
                }
            }
            let picked = choose(label, taken)?;
            taken.push(picked.1);
            Some(picked)
        })
    }

    /// The key of an ASCII letter or digit.
    pub fn key_of(c: char) -> Option<egui::Key> {
        egui::Key::from_name(&c.to_ascii_uppercase().to_string())
    }

    /// `c` was pressed without Ctrl or Alt and this menu has no submenu
    /// open (the innermost open menu takes the keys).
    pub fn pressed(ui: &Ui, c: char) -> bool {
        let Some(key) = key_of(c) else {
            return false;
        };
        let hit = ui.input(|i| {
            i.events.iter().any(|e| {
                matches!(e, egui::Event::Key { key: k, pressed: true, modifiers, .. }
                    if *k == key && !(modifiers.ctrl || modifiers.alt || modifiers.command))
            })
        });
        hit && egui::containers::menu::MenuState::from_ui(ui, |state, _| state.open_item.is_none())
    }

    /// Underline the char at `at` of `label` drawn left-centred at `pos`.
    pub fn underline(
        painter: &egui::Painter,
        pos: egui::Pos2,
        label: &str,
        at: usize,
        size: f32,
        color: egui::Color32,
    ) {
        let font = egui::FontId::proportional(size);
        let before: String = label.chars().take(at).collect();
        let this: String = label.chars().skip(at).take(1).collect();
        let (x0, w, h) = painter.fonts_mut(|f| {
            let full = f.layout_no_wrap(label.to_string(), font.clone(), color);
            (
                f.layout_no_wrap(before, font.clone(), color).size().x,
                f.layout_no_wrap(this, font.clone(), color).size().x,
                full.size().y,
            )
        });
        let y = (pos.y + h / 2.0 - 2.0).round() + 0.5;
        painter.line_segment(
            [egui::pos2(pos.x + x0, y), egui::pos2(pos.x + x0 + w, y)],
            egui::Stroke::new(1.0, color),
        );
    }

    /// A menu bar title with its access key underlined.
    pub fn title(
        label: &str,
        at: Option<usize>,
        size: f32,
        color: egui::Color32,
    ) -> egui::WidgetText {
        let mut job = egui::text::LayoutJob::default();
        let format = |underline: bool| egui::TextFormat {
            font_id: egui::FontId::proportional(size),
            color,
            underline: if underline {
                egui::Stroke::new(1.0, color)
            } else {
                egui::Stroke::NONE
            },
            ..Default::default()
        };
        // An Arabic title: its words from right to left and its letters
        // in one piece, so that they join (#5151); a letter laid out on
        // its own stood apart from the next.
        if let Some(seen) = tracedraw_text::seen_word_order(label) {
            job.append(&seen, 0.0, format(false));
            return job.into();
        }
        let chars: Vec<char> = label.chars().collect();
        let at = at.filter(|&i| i < chars.len());
        let (before, rest) = chars.split_at(at.unwrap_or(chars.len()));
        let before: String = before.iter().collect();
        if !before.is_empty() {
            job.append(&before, 0.0, format(false));
        }
        if let Some((key, after)) = rest.split_first() {
            job.append(&key.to_string(), 0.0, format(true));
            let after: String = after.iter().collect();
            if !after.is_empty() {
                job.append(&after, 0.0, format(false));
            }
        }
        job.into()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn access_keys_prefer_free_word_starts() {
            assert_eq!(choose("Save As...", &[]), Some((0, 's')));
            assert_eq!(choose("Save As...", &['s']), Some((5, 'a')));
            assert_eq!(choose("Save As...", &['s', 'a']), Some((2, 'v')));
            assert_eq!(choose("...", &[]), None);
            // Rows nest: each body keeps its own letters.
            let _outer = Scope::new();
            assert_eq!(pick("File"), Some((0, 'f')));
            {
                let _inner = Scope::new();
                assert_eq!(pick("Find"), Some((0, 'f')));
            }
            assert_eq!(pick("Find"), Some((1, 'i')));
        }
    }
}

/// Menu commands without the menus on screen. A shortcut chosen in
/// Options > Customization > Commands names a menu item by its key; the
/// menus are then walked invisibly and that item reports a click
/// ([`run_command`]). The same walk lists every command with its menus
/// and built-in shortcut ([`commands`]).
pub(crate) mod invoke {
    use std::cell::RefCell;

    /// A menu command: its i18n key, built-in shortcut and the keys of
    /// the menu and submenus it sits in.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Entry {
        pub key: String,
        pub shortcut: String,
        pub path: Vec<String>,
    }

    enum Mode {
        Collect { path: Vec<String>, out: Vec<Entry> },
        Trigger { key: String, fired: bool },
        /// The on/off state of each checkable command (#4208).
        States { out: std::collections::HashMap<String, bool> },
    }

    thread_local! {
        static MODE: RefCell<Option<Mode>> = const { RefCell::new(None) };
        /// The user's shortcuts (`Settings::shortcuts`), for the rows.
        static BINDINGS: RefCell<Vec<(String, String)>> = const { RefCell::new(Vec::new()) };
    }

    pub fn active() -> bool {
        MODE.with(|m| m.borrow().is_some())
    }

    pub fn hit(key: &str, shortcut: &str, enabled: bool) -> bool {
        MODE.with(|m| match m.borrow_mut().as_mut() {
            Some(Mode::Collect { path, out }) => {
                if key.starts_with("menu.") && !out.iter().any(|e| e.key == key) {
                    // The macOS desktop app's own key where macOS keeps
                    // the built-in one (#1409).
                    out.push(Entry {
                        key: key.to_string(),
                        shortcut: crate::shortcuts::mac_shown(shortcut.to_string()),
                        path: path.clone(),
                    });
                }
                false
            }
            Some(Mode::Trigger { key: wanted, fired }) if !*fired && enabled && wanted == key => {
                *fired = true;
                true
            }
            Some(Mode::Trigger { .. } | Mode::States { .. }) | None => false,
        })
    }

    /// A checkable row walked: its state kept while states are collected.
    pub fn note_state(key: &str, on: bool) {
        MODE.with(|m| {
            if let Some(Mode::States { out }) = m.borrow_mut().as_mut() {
                out.entry(key.to_string()).or_insert(on);
            }
        });
    }

    pub(super) fn start_states() {
        MODE.with(|m| {
            *m.borrow_mut() = Some(Mode::States {
                out: Default::default(),
            })
        });
    }

    /// End a walk of states: each checkable command's.
    pub(super) fn finish_states() -> std::collections::HashMap<String, bool> {
        MODE.with(|m| match m.borrow_mut().take() {
            Some(Mode::States { out }) => out,
            _ => Default::default(),
        })
    }

    pub fn enter(key: &str) {
        MODE.with(|m| {
            if let Some(Mode::Collect { path, .. }) = m.borrow_mut().as_mut() {
                path.push(key.to_string());
            }
        });
    }

    pub fn leave() {
        MODE.with(|m| {
            if let Some(Mode::Collect { path, .. }) = m.borrow_mut().as_mut() {
                path.pop();
            }
        });
    }

    pub fn fired() -> bool {
        MODE.with(|m| matches!(&*m.borrow(), Some(Mode::Trigger { fired: true, .. })))
    }

    pub(super) fn start_collect() {
        MODE.with(|m| {
            *m.borrow_mut() = Some(Mode::Collect {
                path: Vec::new(),
                out: Vec::new(),
            })
        });
    }

    pub(super) fn start_trigger(key: &str) {
        MODE.with(|m| {
            *m.borrow_mut() = Some(Mode::Trigger {
                key: key.to_string(),
                fired: false,
            })
        });
    }

    /// Ends a walk however it ends, so the menus never stay invisible.
    pub(super) struct Guard;

    impl Drop for Guard {
        fn drop(&mut self) {
            MODE.with(|m| m.borrow_mut().take());
        }
    }

    /// End the walk: the commands collected, or whether the item fired.
    pub(super) fn finish() -> (Vec<Entry>, bool) {
        MODE.with(|m| match m.borrow_mut().take() {
            Some(Mode::Collect { out, .. }) => (out, false),
            Some(Mode::Trigger { fired, .. }) => (Vec::new(), fired),
            Some(Mode::States { .. }) | None => (Vec::new(), false),
        })
    }

    pub fn set_bindings(bindings: &[(String, String)]) {
        BINDINGS.with(|b| {
            let mut b = b.borrow_mut();
            if b.as_slice() != bindings {
                *b = bindings.to_vec();
            }
        });
    }

    /// The shortcut a row shows: the user's for `key`, else `default`.
    pub fn shown_shortcut(key: &str, default: &str) -> String {
        // The first of its keys (a command may have several, #822).
        BINDINGS.with(|b| {
            let bindings = b.borrow();
            let shortcut = crate::shortcuts::keys_for(&bindings, key, Some(default))
                .into_iter()
                .next()
                .unwrap_or_default();
            if crate::shortcuts::mac_keys()
                && !crate::shortcuts::web_keys()
                && bindings.iter().any(|(id, _)| id == key)
            {
                // The user's binding is already the key to press.
                crate::shortcuts::display(shortcut)
            } else {
                crate::shortcuts::shown(shortcut)
            }
        })
    }
}

/// The menus of the menu bar in order, with their title keys: File, Edit,
/// View, Object, Text (with Table as a submenu), Image, Effects, Page,
/// Tools, Window, Help. The keys keep their historical names (`layout`
/// for Page, `bitmaps` for Image) so saved shortcuts keep working.
pub(crate) fn all_menus() -> [(&'static str, fn(&mut App, &mut Ui)); 11] {
    [
        ("menu.file", file_menu),
        ("menu.edit", edit_menu),
        ("menu.view", view_menu),
        ("menu.object", object_menu),
        ("menu.text", text_menu),
        ("menu.bitmaps", bitmaps_menu),
        ("menu.effects", effects_menu),
        ("menu.layout", layout_menu),
        ("menu.tools", tools_menu),
        ("menu.window", window_menu),
        ("menu.help", help_menu),
    ]
}

/// The menus the bar shows with no drawing open.
const MENUS_WITHOUT_DRAWING: [&str; 4] = ["menu.file", "menu.tools", "menu.window", "menu.help"];

/// Walk the menus without showing them, in a Ui of their own far off
/// the screen, so nothing is drawn, hit or laid out beside the real
/// widgets. `shown_only`: only the menus the bar shows now.
fn walk_invisibly(app: &mut App, ctx: &egui::Context, shown_only: bool, until_fired: bool) {
    let far = egui::Rect::from_min_size(
        egui::pos2(-100_000.0, -100_000.0),
        egui::vec2(400.0, 50_000.0),
    );
    let mut ui = Ui::new(
        ctx.clone(),
        egui::Id::new("menu_commands_walk"),
        egui::UiBuilder::new()
            .invisible()
            .max_rect(far)
            .layer_id(egui::LayerId::new(
                egui::Order::Background,
                egui::Id::new("menu_commands_walk"),
            )),
    );
    for (title, body) in all_menus() {
        if until_fired && invoke::fired() {
            break;
        }
        if shown_only && !app.has_document() && !MENUS_WITHOUT_DRAWING.contains(&title) {
            continue;
        }
        invoke::enter(title);
        body(app, &mut ui);
        invoke::leave();
    }
}

/// Every command of the menu bar: its key, its built-in shortcut and the
/// menus it sits in, in menu order.
pub fn commands(app: &mut App, ctx: &egui::Context) -> Vec<invoke::Entry> {
    let _guard = invoke::Guard;
    invoke::start_collect();
    walk_invisibly(app, ctx, false, false);
    invoke::finish().0
}

/// Whether the checkable menu command `key` is on now (Snap To Objects,
/// Show Page Border...); None for a command that is not a toggle. A bar
/// button of such a command shows it pushed in while it is on, whether
/// it has a picture or only its name (#4208). The states are read from
/// one walk of the menus, kept a quarter of a second.
pub fn command_on(app: &mut App, ctx: &egui::Context, key: &str) -> Option<bool> {
    type States = std::sync::Arc<std::collections::HashMap<String, bool>>;
    let id = egui::Id::new("menu_command_states");
    let now = ctx.input(|i| i.time);
    let kept = ctx.data(|d| d.get_temp::<(f64, States)>(id));
    let states = match kept {
        Some((at, st)) if now - at < 0.25 && now >= at => st,
        _ => {
            let st: States = {
                let _guard = invoke::Guard;
                invoke::start_states();
                walk_invisibly(app, ctx, true, false);
                std::sync::Arc::new(invoke::finish_states())
            };
            ctx.data_mut(|d| d.insert_temp(id, (now, st.clone())));
            st
        }
    };
    states.get(key).copied()
}

/// Run the menu command `key` as its item would when clicked; false when
/// the menus shown now have no enabled item with that key.
pub fn run_command(app: &mut App, ctx: &egui::Context, key: &str) -> bool {
    let _guard = invoke::Guard;
    invoke::start_trigger(key);
    walk_invisibly(app, ctx, true, true);
    invoke::finish().1
}

/// Test hook: "click" the n-th enabled menu row of a menu body without a
/// pointer, so every menu command can be exercised headlessly.
#[cfg(test)]
pub(crate) mod replay {
    use std::cell::{Cell, RefCell};

    thread_local! {
        static TARGET: Cell<Option<usize>> = const { Cell::new(None) };
        static COUNTER: Cell<usize> = const { Cell::new(0) };
        static HIT: RefCell<Option<String>> = const { RefCell::new(None) };
        static HIT_LABEL: RefCell<Option<String>> = const { RefCell::new(None) };
    }

    /// Items that would block on a native file chooser, start another
    /// program (an editor or the web browser) or close the window.
    const SKIP: [&str; 26] = [
        "menu.tools.plugin_install",
        "menu.object.insert_object_add",
        "menu.object.insert_object_file",
        "menu.object.insert_object_embed",
        "menu.object.embedded_open",
        "menu.object.embedded_save_as",
        "menu.file.send_to_mail",
        "menu.tools.macros_load",
        "menu.help.updates",
        "menu.help.community",
        "menu.help.support",
        "menu.file.open",
        "menu.file.save",
        "menu.file.save_as",
        "menu.file.save_as_template",
        "menu.file.import",
        "menu.file.combine_files",
        "menu.file.save_pages_as_files",
        "menu.file.exit",
        "menu.bitmaps.edit_bitmap",
        "menu.bitmaps.edit_bitmap_with",
        "menu.tools.scripts_run",
        "menu.window.palette_open",
        "menu.window.palette_import_library",
        "menu.window.workspace_export",
        "menu.window.workspace_import",
    ];

    pub fn start(target: usize) {
        TARGET.set(Some(target));
        COUNTER.set(0);
        HIT.replace(None);
        HIT_LABEL.replace(None);
    }

    /// Stop replaying; returns the key that was hit and how many rows were seen.
    pub fn finish() -> (Option<String>, usize) {
        let (key, _, count) = finish_labelled();
        (key, count)
    }

    /// Dynamic rows share an operation key but keep distinct displayed labels.
    pub fn finish_labelled() -> (Option<String>, Option<String>, usize) {
        TARGET.set(None);
        (HIT.take(), HIT_LABEL.take(), COUNTER.get())
    }

    pub fn active() -> bool {
        TARGET.get().is_some()
    }

    pub fn hit_with_label(key: &str, label: &str, enabled: bool) -> bool {
        if hit(key, enabled) {
            HIT_LABEL.replace(Some(label.to_owned()));
            true
        } else {
            false
        }
    }

    pub fn hit(key: &str, enabled: bool) -> bool {
        let Some(t) = TARGET.get() else {
            return false;
        };
        let i = COUNTER.get();
        COUNTER.set(i + 1);
        if i == t && enabled && !SKIP.contains(&key) {
            HIT.replace(Some(key.to_string()));
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    /// #4088: with the Customization pages open, a click on a menu row
    /// picks its command in the Commands list (Shortcut Keys tab,
    /// scrolled to it) and does not run it; closed, the click runs it.
    #[test]
    fn a_menu_click_while_customizing_picks_the_command() {
        let ctx = crate::theme::ui_context();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        let frame = |events: Vec<egui::Event>, pick: bool| {
            let mut ran = false;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    super::PICK_ROWS.with(|c| c.set(pick));
                    super::ROWS.with(|r| r.borrow_mut().clear());
                    ran = super::item(ui, "menu.view.toggle_wireframe", "", true);
                },
            );
            out.textures_delta.clear();
            ran
        };
        let click = |pick: bool| {
            frame(Vec::new(), pick);
            let at = super::ROWS
                .with(|r| r.borrow().first().map(|(_, rect)| rect.center()))
                .expect("the row");
            let press = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            let a = frame(vec![egui::Event::PointerMoved(at), press(true)], pick);
            let b = frame(vec![press(false)], pick);
            a || b
        };
        assert!(click(false), "a click runs the command");
        assert!(!click(true), "customizing, the click does not run it");
        let mut app = crate::app::App::headless();
        super::open_requested_properties(&mut app);
        let ed = &app.shortcut_editor;
        assert_eq!(ed.selected.as_deref(), Some("menu.view.toggle_wireframe"));
        assert!(ed.keys_tab && ed.scroll_to_selected);
        assert_eq!(app.options_page, crate::ui::options::OptionsPage::Commands);
        super::PICK_ROWS.with(|c| c.set(false));
    }

    /// #4847: a toolbar the user made is listed once in the toolbars'
    /// menu (the bars' right-click menu and Window > Toolbars); it came
    /// after each of the ten built-in bars.
    #[test]
    fn a_custom_toolbar_is_listed_once_in_the_toolbars_menu() {
        let ctx = crate::theme::ui_context();
        let mut app = crate::app::App::headless();
        let bar = app.settings.bars.add_custom("Mine").expect("a slot");
        let id = format!("menu.window.toolbar_{}", bar.id());
        for _ in 0..2 {
            super::ROWS.with(|r| r.borrow_mut().clear());
            let mut out = ctx.run_ui(Default::default(), |ui| {
                super::toolbars_list(&mut app, ui);
            });
            out.textures_delta.clear();
            let n = super::ROWS.with(|r| r.borrow().iter().filter(|(k, _)| *k == id).count());
            assert_eq!(n, 1, "listed once a frame");
        }
    }

    /// Window > Panels shows each panel's picture beside its name, as
    /// the panel bar's "..." list does (#3221).
    #[test]
    fn window_panels_show_the_panels_pictures() {
        use crate::app::DockerTab;
        let ctx = crate::theme::ui_context();
        let mut app = crate::app::App::headless();
        super::PICTURED.with(|p| p.borrow_mut().clear());
        run_frame(&ctx, |ui| super::panels_menu(&mut app, ui));
        let pictured = super::PICTURED.with(|p| p.borrow().clone());
        for group in DockerTab::MENU_GROUPS.iter() {
            for tab in group.iter() {
                assert!(pictured.iter().any(|k| k == tab.key()), "{}", tab.key());
            }
        }
    }

    #[test]
    fn select_same_opens_from_edit_menu_and_restores_its_panel_layout() {
        let ctx = crate::theme::ui_context();
        let mut app = App::headless();
        let id = app
            .new_shape(ShapeKind::Rect {
                rect: Rect::new(10.0, 10.0, 30.0, 30.0),
                radius: 0.0,
                corners: None,
            })
            .expect("reference rectangle");
        app.select(vec![id]);
        let mut ran = false;
        run_frame(&ctx, |ui| {
            let _guard = invoke::Guard;
            invoke::start_trigger("docker.select_same");
            edit_menu(&mut app, ui);
            ran = invoke::finish().1;
        });
        assert!(ran);
        assert_eq!(app.selection, vec![id]);
        assert!(app.docker_shown(DockerTab::SelectSame));
        let layout = app.docker_setup();
        app.close_docker(DockerTab::SelectSame);
        app.set_docker_setup(&layout);
        assert!(app.docker_shown(DockerTab::SelectSame));
    }

    #[test]
    fn the_panels_menu_lists_every_panel_once() {
        let mut listed: Vec<DockerTab> = DockerTab::MENU_GROUPS
            .iter()
            .flat_map(|g| g.iter().copied())
            .chain(DockerTab::EFFECTS_MENU)
            .collect();
        assert_eq!(listed.len(), DockerTab::ALL.len());
        listed.dedup();
        for t in DockerTab::ALL {
            assert_eq!(listed.iter().filter(|x| **x == t).count(), 1, "{t:?}");
        }
    }

    use super::*;

    /// Every trace entry of the menus and of the dialog's list has a
    /// description for its tip, and the entries of the menus each have a
    /// picture of their own (#5085).
    #[test]
    fn every_trace_entry_has_its_own_picture_and_a_description() {
        let mut keys = vec![
            "menu.bitmaps.quick_trace",
            "menu.bitmaps.quick_silhouette_trace",
        ];
        keys.extend(OUTLINE_TRACES.iter().map(|(k, _)| *k));
        keys.extend(CENTERLINE_TRACES.iter().map(|(k, _)| *k));
        let mut seen = Vec::new();
        for key in &keys {
            let pic = menu_pic(key).unwrap_or_else(|| panic!("{key} has no picture"));
            assert!(!seen.contains(&pic), "{key} shares its picture");
            seen.push(pic);
        }
        for preset in crate::trace::Preset::ALL {
            keys.push(preset.key());
        }
        for key in keys {
            assert!(menu_pic(key).is_some(), "{key} has no picture");
            let desc = format!("{key}_desc");
            assert_ne!(tr(&desc), desc, "{key} has no description");
        }
        // One preset for each kind of picture; the dialog lists the rest.
        assert_eq!(OUTLINE_TRACES.len() + CENTERLINE_TRACES.len(), 5);
        for (_, preset) in OUTLINE_TRACES {
            assert!(!preset.settings().centerline);
        }
        for (_, preset) in CENTERLINE_TRACES {
            assert!(preset.settings().centerline);
        }
    }

    /// Text > Convert says what the selected text turns into (#4570), in
    /// every language, and the two names differ.
    #[test]
    fn convert_text_names_what_the_text_becomes() {
        assert_eq!(convert_text_label(true), "menu.text.convert_to_artistic");
        assert_eq!(convert_text_label(false), "menu.text.convert_to_paragraph");
        let to_artistic = crate::i18n::tr("menu.text.convert_to_artistic");
        let to_paragraph = crate::i18n::tr("menu.text.convert_to_paragraph");
        assert_ne!(to_artistic, "menu.text.convert_to_artistic");
        assert_ne!(to_paragraph, "menu.text.convert_to_paragraph");
        assert_ne!(to_artistic, to_paragraph);
    }
    use egui::Context;
    use tracedraw_core::geometry::{Point, Rect};
    use tracedraw_core::ShapeKind;

    /// Edit > Repeat is named after what it repeats, as Undo is, and Text
    /// > Bullets On/Off says Add Bullets or Remove Bullets for the
    /// paragraphs picked (#4570).
    #[test]
    fn repeat_and_bullets_name_what_they_do() {
        crate::i18n::set_language("en");
        let mut app = App::headless();
        app.settings.autocorrect.enabled = false;
        let r = app
            .new_shape(ShapeKind::Rect {
                rect: Rect::new(10.0, 10.0, 60.0, 40.0),
                radius: 0.0,
                corners: None,
            })
            .expect("rect");
        assert_eq!(app.repeat_label(), None, "nothing to repeat yet");
        app.select(vec![r]);
        app.apply_outline_color(Some(tracedraw_core::Color::rgb8(255, 0, 0)));
        let label = app.repeat_label().expect("the outline colour repeats");
        assert_eq!(Some(label.as_str()), app.engine.undo_label());
        assert_eq!(app.bullets_shown(), None, "no paragraph text picked");
        app.start_text(Point::new(20.0, 80.0), Some(tracedraw_core::Size::new(60.0, 30.0)));
        app.text_insert("Bullets");
        app.finish_text();
        let para = app
            .doc()
            .all_layers()
            .flat_map(|l| l.shapes.iter())
            .find(|s| matches!(s.kind, ShapeKind::Text { frame: Some(_), .. }))
            .map(|s| s.id)
            .expect("paragraph text");
        app.select(vec![para]);
        assert_eq!(app.bullets_shown(), Some(false));
        app.toggle_bullets();
        assert_eq!(app.bullets_shown(), Some(true));
        assert_ne!(
            crate::i18n::tr("menu.text.bullets_add"),
            crate::i18n::tr("menu.text.bullets_remove")
        );
    }

    /// A document with one of the object kinds the menus act on.
    fn mixed_app() -> App {
        let mut app = App::headless();
        app.settings.autocorrect.enabled = false;
        let r = app
            .new_shape(ShapeKind::Rect {
                rect: Rect::new(10.0, 10.0, 60.0, 40.0),
                radius: 0.0,
                corners: None,
            })
            .expect("rect");
        app.new_shape(ShapeKind::Ellipse {
            rect: Rect::new(70.0, 10.0, 120.0, 40.0),
            arc: None,
        });
        app.start_text(Point::new(20.0, 80.0), None);
        app.text_insert("Menu test");
        app.finish_text();
        app.select(vec![r]);
        app.duplicate();
        app.convert_to_bitmap(50.0, true);
        app.create_table(Rect::new(10.0, 120.0, 80.0, 160.0));
        app.select_all();
        app
    }

    fn menus() -> Vec<(&'static str, fn(&mut App, &mut Ui))> {
        all_menus().to_vec()
    }

    /// The menu bar holds eleven menus in this order: File, Edit, View,
    /// Object, Text, Image, Effects, Page, Tools, Window, Help. Table is
    /// a submenu of Text and the trace commands sit under Image > Trace;
    /// the command keys stay as they were, so saved shortcuts still work.
    #[test]
    fn the_menu_bar_lists_eleven_menus_in_order() {
        let keys: Vec<&str> = all_menus().iter().map(|(k, _)| *k).collect();
        assert_eq!(
            keys,
            [
                "menu.file",
                "menu.edit",
                "menu.view",
                "menu.object",
                "menu.text",
                "menu.bitmaps",
                "menu.effects",
                "menu.layout",
                "menu.tools",
                "menu.window",
                "menu.help",
            ]
        );
        let titles: Vec<String> = keys.iter().map(|k| tr(k)).collect();
        assert_eq!(
            titles,
            [
                "File", "Edit", "View", "Object", "Text", "Image", "Effects", "Page", "Tools",
                "Window", "Help",
            ]
        );
        for key in MENUS_WITHOUT_DRAWING {
            assert!(keys.contains(&key), "{key} is not a menu");
        }
        let ctx = crate::theme::ui_context();
        let mut app = mixed_app();
        let mut entries = Vec::new();
        run_frame(&ctx, |ui| entries = commands(&mut app, ui.ctx()));
        let find = |key: &str| entries.iter().find(|e| e.key == key).cloned();
        assert!(
            !entries
                .iter()
                .any(|e| e.path.first() == Some(&"menu.table".to_string())),
            "Table is no menu of its own"
        );
        let table = find("menu.table.create_new_table").expect("Create New Table");
        assert_eq!(table.path, ["menu.text", "menu.table"]);
        assert_eq!(
            find("menu.table.merge_cells")
                .expect("Merge Cells")
                .shortcut,
            "Ctrl+M"
        );
        let trace = find("menu.bitmaps.quick_trace").expect("Automatic trace");
        assert_eq!(trace.path, ["menu.bitmaps", "menu.bitmaps.trace"]);
        assert_eq!(
            find("menu.bitmaps.trace_logo").expect("Logo preset").path,
            [
                "menu.bitmaps",
                "menu.bitmaps.trace",
                "menu.bitmaps.outline_trace"
            ]
        );
        assert_eq!(
            find("menu.layout.insert_page").expect("Insert Page").path,
            ["menu.layout"]
        );
        assert!(find("menu.text.grammar").is_some(), "the grammar checker");
        assert!(find("menu.text.grammatik").is_none(), "the old key is gone");
        // The commands come in menu order: a File command before an
        // Object one, that before a Text one, and Page's last but for
        // Tools, Window and Help.
        let first = |menu: &str| {
            entries
                .iter()
                .position(|e| e.path.first().map(String::as_str) == Some(menu))
                .unwrap_or_else(|| panic!("{menu} has no command"))
        };
        let order: Vec<usize> = keys.iter().map(|k| first(k)).collect();
        assert!(order.windows(2).all(|w| w[0] < w[1]), "{order:?}");
    }

    fn run_frame(ctx: &Context, f: impl FnOnce(&mut Ui)) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1400.0, 900.0),
            )),
            ..Default::default()
        };
        let mut f = Some(f);
        let mut out = ctx.run_ui(input, |ui| {
            if let Some(f) = f.take() {
                f(ui);
            }
        });
        out.textures_delta.clear();
    }

    /// A frame of the whole window with `events` as its input.
    fn root_frame(ctx: &Context, app: &mut App, events: Vec<egui::Event>) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1400.0, 900.0),
            )),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| crate::ui::root(app, ui));
        out.textures_delta.clear();
    }

    fn key(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    /// #4571: Align and Distribute keeps its align rows and puts the eight
    /// distribute rows in a submenu of their own; the Welcome Screen is
    /// only under Help, and Insert Object does not repeat Edit > Paste and
    /// Paste Special.
    #[test]
    fn shorter_menus_list_each_command_once() {
        let ctx = crate::theme::ui_context();
        let mut app = App::headless();
        let mut entries = Vec::new();
        run_frame(&ctx, |ui| entries = commands(&mut app, ui.ctx()));
        let path = |key: &str| {
            entries
                .iter()
                .find(|e| e.key == key)
                .map(|e| e.path.clone())
                .unwrap_or_else(|| panic!("{key} listed"))
        };
        let align = ["menu.object", "menu.object.align_distribute"];
        assert_eq!(path("menu.object.align_left"), align);
        assert_eq!(path("menu.object.center_to_page"), align);
        assert_eq!(path("menu.object.arrange_in_grid"), align);
        for key in [
            "menu.object.distribute_left",
            "menu.object.distribute_spacing_h",
            "menu.object.distribute_bottom",
        ] {
            assert_eq!(
                path(key),
                [
                    "menu.object",
                    "menu.object.align_distribute",
                    "menu.object.distribute"
                ]
            );
        }
        let rows_in = |sub: &str| entries.iter().filter(|e| e.path.last().map(|p| p.as_str()) == Some(sub)).count();
        assert!(rows_in("menu.object.align_distribute") <= 13);
        assert_eq!(path("menu.help.welcome_screen"), ["menu.help"]);
        for gone in [
            "menu.window.welcome_screen",
            "menu.object.insert_object_paste",
            "menu.object.insert_object_paste_special",
        ] {
            assert!(entries.iter().all(|e| e.key != gone), "{gone}");
        }
        assert_eq!(path("menu.edit.paste_special"), ["menu.edit"]);
    }

    /// #4132 #3752 #3954: No Frame, Center to Page Horizontally and
    /// Vertically and Convert to Guidelines are commands of the Object
    /// menu (so each can take a shortcut) and run by their keys.
    #[test]
    fn frame_center_and_guideline_commands_run_by_key() {
        use tracedraw_core::document::GuideLine;
        let ctx = crate::theme::ui_context();
        let mut app = App::headless();
        let mut entries = Vec::new();
        run_frame(&ctx, |ui| entries = commands(&mut app, ui.ctx()));
        let path = |key: &str| {
            entries
                .iter()
                .find(|e| e.key == key)
                .map(|e| e.path.clone())
                .unwrap_or_else(|| panic!("{key} listed"))
        };
        assert_eq!(
            path("menu.object.clip_frame_none"),
            ["menu.object", "menu.object.clip_frame"]
        );
        assert_eq!(
            path("menu.object.center_to_page_h"),
            ["menu.object", "menu.object.align_distribute"]
        );
        path("menu.object.center_to_page_v");
        assert_eq!(
            path("menu.object.convert_to_guidelines"),
            ["menu.object", "menu.object.convert"]
        );
        let mut run = |app: &mut App, key: &str| {
            let mut ran = false;
            run_frame(&ctx, |ui| ran = run_command(app, ui.ctx(), key));
            ran
        };
        // A small rectangle off the page centre moves across only, then
        // down only.
        let page = app.page_rect();
        let id = app
            .new_shape(ShapeKind::Rect {
                rect: tracedraw_core::Rect::new(1.0, 2.0, 11.0, 6.0),
                radius: 0.0,
                corners: None,
            })
            .expect("rect");
        app.select(vec![id]);
        let centre = |app: &App| app.doc().shape_on_page(id).expect("rect").bounds().center();
        assert!(run(&mut app, "menu.object.center_to_page_h"));
        let c = centre(&app);
        assert!((c.x - page.center().x).abs() < 1e-6 && (c.y - 4.0).abs() < 1e-6, "{c:?}");
        assert!(run(&mut app, "menu.object.center_to_page_v"));
        let c = centre(&app);
        assert!((c - page.center()).hypot() < 1e-6, "{c:?}");
        // An empty clip frame goes back to its object.
        app.objects_to_clip_frames();
        assert_eq!(app.empty_clip_frames(), vec![id]);
        assert!(run(&mut app, "menu.object.clip_frame_none"));
        assert!(app.empty_clip_frames().is_empty());
        assert!(matches!(
            app.doc().shape_on_page(id).expect("rect again").kind,
            ShapeKind::Rect { .. }
        ));
        // Add Guidelines keeps the rectangle and adds its four (#4459).
        app.select(vec![id]);
        let start = app.page_guides().len();
        assert!(run(&mut app, "menu.object.add_guidelines"));
        assert!(app.doc().shape_on_page(id).is_some(), "the object stays");
        assert_eq!(app.page_guides().len(), start + 4);
        assert!(run(&mut app, "menu.object.add_guidelines"));
        assert_eq!(app.page_guides().len(), start + 4, "not added twice");
        app.undo();
        assert_eq!(app.page_guides().len(), start);
        // The rectangle becomes four guidelines along its sides.
        app.select(vec![id]);
        let b = app.doc().shape_on_page(id).expect("rect").bounds();
        let before = app.page_guides().len();
        assert!(run(&mut app, "menu.object.convert_to_guidelines"));
        assert!(app.doc().shape_on_page(id).is_none(), "the object is gone");
        let lines: Vec<GuideLine> = app.page_guides()[before..].iter().map(|g| g.line).collect();
        assert_eq!(lines.len(), 4, "{lines:?}");
        for want in [
            GuideLine::Vertical { x: b.x0 },
            GuideLine::Vertical { x: b.x1 },
            GuideLine::Horizontal { y: b.y0 },
            GuideLine::Horizontal { y: b.y1 },
        ] {
            assert!(
                lines.iter().any(|l| match (l, &want) {
                    (GuideLine::Vertical { x }, GuideLine::Vertical { x: w })
                    | (GuideLine::Horizontal { y: x }, GuideLine::Horizontal { y: w }) =>
                        (x - w).abs() < 1e-6,
                    _ => false,
                }),
                "{want:?} in {lines:?}"
            );
        }
        // One undo step brings the rectangle back without the guidelines.
        app.undo();
        assert!(app.doc().shape_on_page(id).is_some());
        assert_eq!(app.page_guides().len(), before);
    }

    /// #4208: a toggle's state reads from the menus, for its bar button.
    #[test]
    fn a_toggle_command_tells_whether_it_is_on() {
        let ctx = crate::theme::ui_context();
        let mut app = App::headless();
        let key = "menu.view.snap_objects";
        let mut on = None;
        app.snap.objects = true;
        run_frame(&ctx, |ui| on = command_on(&mut app, ui.ctx(), key));
        assert_eq!(on, Some(true));
        app.snap.objects = false;
        ctx.data_mut(|d| d.remove_temp::<(f64, std::sync::Arc<std::collections::HashMap<String, bool>>)>(egui::Id::new("menu_command_states")));
        run_frame(&ctx, |ui| on = command_on(&mut app, ui.ctx(), key));
        assert_eq!(on, Some(false));
        run_frame(&ctx, |ui| on = command_on(&mut app, ui.ctx(), "menu.file.new"));
        assert_eq!(on, None);
    }

    /// The menus list their commands with the menus they sit in and their
    /// built-in shortcuts, and run one by its key with nothing shown.
    /// Page > Page Spacing: the presets and Custom... (the dialog in the
    /// drawing's units), next to Page Layout.
    #[test]
    fn the_page_menu_sets_the_page_spacing() {
        let ctx = crate::theme::ui_context();
        let mut app = App::headless();
        let mut entries = Vec::new();
        run_frame(&ctx, |ui| entries = commands(&mut app, ui.ctx()));
        let pos = |key: &str| entries.iter().position(|e| e.key == key);
        let custom = pos("menu.layout.page_spacing_custom").expect("Custom...");
        assert_eq!(
            entries[custom].path,
            ["menu.layout", "menu.layout.page_spacing"]
        );
        let layout = pos("menu.layout.page_layout").expect("Page Layout");
        assert_eq!(pos("menu.layout.page_spacing_0"), Some(layout + 1));
        for (mm, key) in crate::multipage::SPACING_PRESETS {
            let mut ran = false;
            run_frame(&ctx, |ui| ran = run_command(&mut app, ui.ctx(), key));
            assert!(ran, "{key}");
            assert_eq!(app.page_spacing(), mm, "{key}");
        }
        run_frame(&ctx, |ui| {
            run_command(&mut app, ui.ctx(), "menu.layout.page_spacing_10");
        });
        app.units = crate::app::Units::Inches;
        let mut ran = false;
        run_frame(&ctx, |ui| {
            ran = run_command(&mut app, ui.ctx(), "menu.layout.page_spacing_custom")
        });
        assert!(ran);
        match app.dialog {
            Dialog::PageSpacing { value } => assert!((value - 10.0 / 25.4).abs() < 1e-9),
            ref d => panic!("{d:?}"),
        }
    }

    /// Layout > Edit Across Layers switches the Objects panel's setting,
    /// as a command a shortcut can run (#4873).
    #[test]
    fn layout_edit_across_layers_switches_the_objects_panel_setting() {
        let ctx = crate::theme::ui_context();
        let mut app = App::headless();
        let on = app.settings.edit_across_layers;
        let mut ran = false;
        run_frame(&ctx, |ui| {
            ran = run_command(&mut app, ui.ctx(), "menu.layout.edit_across_layers")
        });
        assert!(ran, "a command a shortcut can run (#4873)");
        assert_eq!(app.settings.edit_across_layers, !on);
        run_frame(&ctx, |ui| {
            run_command(&mut app, ui.ctx(), "menu.layout.edit_across_layers");
        });
        assert_eq!(app.settings.edit_across_layers, on);
    }

    /// Page > Facing Pages and its Start On submenu (#1972): run by key,
    /// each one undo step; choosing a side turns facing pages on.
    #[test]
    fn the_page_menu_turns_facing_pages_on_and_picks_the_side() {
        use tracedraw_core::spreads::PageSide;
        let ctx = crate::theme::ui_context();
        let mut app = App::headless();
        let mut entries = Vec::new();
        run_frame(&ctx, |ui| entries = commands(&mut app, ui.ctx()));
        let pos = |key: &str| entries.iter().position(|e| e.key == key);
        let left = pos("menu.layout.facing_start_left").expect("Left Side");
        assert_eq!(
            entries[left].path,
            ["menu.layout", "menu.layout.facing_start"]
        );
        let mut ran = false;
        run_frame(&ctx, |ui| {
            ran = run_command(&mut app, ui.ctx(), "menu.layout.facing_pages")
        });
        assert!(ran);
        assert!(app.doc().metadata.facing_pages);
        assert_eq!(app.doc().metadata.facing_start, PageSide::Right);
        run_frame(&ctx, |ui| {
            run_command(&mut app, ui.ctx(), "menu.layout.facing_pages");
        });
        assert!(!app.doc().metadata.facing_pages);
        run_frame(&ctx, |ui| {
            run_command(&mut app, ui.ctx(), "menu.layout.facing_start_left");
        });
        assert!(app.doc().metadata.facing_pages);
        assert_eq!(app.doc().metadata.facing_start, PageSide::Left);
        app.undo();
        assert!(!app.doc().metadata.facing_pages);
        assert_eq!(app.doc().metadata.facing_start, PageSide::Right);
    }

    #[test]
    fn menu_commands_are_listed_and_run_by_key() {
        let ctx = crate::theme::ui_context();
        let mut app = mixed_app();
        let mut entries = Vec::new();
        run_frame(&ctx, |ui| entries = commands(&mut app, ui.ctx()));
        assert!(!invoke::active());
        let find = |key: &str| entries.iter().find(|e| e.key == key).cloned();
        let export = find("menu.file.export").expect("export listed");
        assert_eq!(export.shortcut, "Ctrl+E");
        assert_eq!(export.path, ["menu.file", "menu.file.export_group"]);
        let all = find("menu.edit.select_all_objects").expect("submenu items listed");
        assert_eq!(all.path, ["menu.edit", "menu.edit.select_all"]);
        assert_eq!(all.shortcut, "Ctrl+A");
        assert!(find("menu.window.new_window").is_some());
        assert!(find("menu.window.cascade").is_some());
        // Every row Mark New Features marks is a command, or a menu or
        // submenu on the way to one.
        // (Window > Dockers lists the panels, which are not commands.)
        for key in NEW_IN_THIS_VERSION {
            let docker =
                *key == "menu.window.dockers" || DockerTab::ALL.iter().any(|t| t.key() == *key);
            assert!(
                docker
                    || find(key).is_some()
                    || entries.iter().any(|e| e.path.iter().any(|p| p == key)),
                "{key} is not in the menus"
            );
        }
        assert!(!marked_new("menu.text.text_height"));
        set_highlight_new(true);
        assert!(marked_new("menu.text.text_height"));
        assert!(!marked_new("menu.file.export"));
        set_highlight_new(false);
        // Every row Mark TraceDraw-Only Features underlines is in the
        // menus too, and only those rows are marked, only while it is on
        // (#4680). The AI rows show once AI is turned on.
        for key in TRACEDRAW_ONLY {
            assert!(
                key.contains(".ai_")
                    || *key == "menu.tools.options_ai"
                    || find(key).is_some()
                    || entries.iter().any(|e| e.path.iter().any(|p| p == key)),
                "{key} is not in the menus"
            );
        }
        let mut seen = std::collections::HashSet::new();
        for key in TRACEDRAW_ONLY {
            assert!(seen.insert(key), "{key} is listed twice");
        }
        assert!(!marked_own("menu.tools.tracecut"));
        set_highlight_own(true);
        assert!(marked_own("menu.tools.tracecut"));
        assert!(!marked_own("menu.file.export"));
        set_highlight_own(false);
        assert!(
            find("menu.edit.select_all").is_none(),
            "submenus are not commands"
        );
        assert!(entries.len() > 200, "{} commands", entries.len());
        for (i, e) in entries.iter().enumerate() {
            assert!(e.key.starts_with("menu."), "{e:?}");
            assert!(!entries[..i].iter().any(|o| o.key == e.key), "{e:?} twice");
        }
        // Run one: nothing selected, then Select All.
        app.selection.clear();
        let mut ran = false;
        run_frame(&ctx, |ui| {
            ran = run_command(&mut app, ui.ctx(), "menu.edit.select_all_objects")
        });
        assert!(ran && !app.selection.is_empty());
        // Unknown keys and commands not available now run nothing.
        run_frame(&ctx, |ui| {
            ran = run_command(&mut app, ui.ctx(), "no.such.key")
        });
        assert!(!ran);
        app.selection.clear();
        let shapes = app.doc().pages[0]
            .layers
            .iter()
            .map(|l| l.shapes.len())
            .sum::<usize>();
        run_frame(&ctx, |ui| {
            ran = run_command(&mut app, ui.ctx(), "menu.edit.duplicate")
        });
        assert!(!ran, "Duplicate needs a selection");
        assert_eq!(
            app.doc().pages[0]
                .layers
                .iter()
                .map(|l| l.shapes.len())
                .sum::<usize>(),
            shapes
        );
        assert!(!invoke::active());
    }

    /// Window > Dockers checks every open docker, its tab in front or
    /// behind another; choosing one behind brings it to the front, and
    /// a closed column's dockers are unchecked (#3663).
    #[test]
    fn the_dockers_menu_checks_every_open_tab() {
        let mut app = App::headless();
        for tab in [DockerTab::Hints, DockerTab::Properties, DockerTab::Objects] {
            app.open_docker(tab);
        }
        assert_eq!(app.docker_tab, DockerTab::Objects);
        for tab in [DockerTab::Hints, DockerTab::Properties, DockerTab::Objects] {
            assert!(effect_docker_open(&app, tab), "{tab:?}");
        }
        assert!(!effect_docker_open(&app, DockerTab::Blend));
        app.open_docker(DockerTab::Hints);
        assert_eq!(app.docker_tab, DockerTab::Hints);
        assert!(effect_docker_open(&app, DockerTab::Objects));
        app.show_dockers = false;
        assert!(!effect_docker_open(&app, DockerTab::Objects));
    }

    /// Window > Panels ticks a floating panel too, and choosing it
    /// brings its window in front of the others (#4352).
    #[test]
    fn the_panels_menu_ticks_and_raises_a_floating_panel() {
        let ctx = crate::theme::ui_context();
        let mut app = mixed_app();
        for tab in [DockerTab::ShapeGenerator, DockerTab::Objects] {
            app.open_docker(tab);
            app.move_docker(tab, crate::app::DockerPlace::Floating, None);
        }
        let mut on = None;
        run_frame(&ctx, |ui| on = command_on(&mut app, ui.ctx(), "docker.shape_generator"));
        assert_eq!(on, Some(true));
        assert!(effect_docker_open(&app, DockerTab::Objects));
        let layer = |tab: DockerTab| {
            egui::LayerId::new(
                egui::Order::Middle,
                egui::Id::new(("floating_docker", tab.key())),
            )
        };
        let top = |ctx: &egui::Context| ctx.memory(|m| m.layer_ids().last());
        run_frame(&ctx, |ui| crate::ui::dockers::floating_dockers(&mut app, ui.ctx()));
        run_frame(&ctx, |ui| crate::ui::dockers::floating_dockers(&mut app, ui.ctx()));
        app.open_docker(DockerTab::Objects);
        assert_eq!(app.raise_docker, Some(DockerTab::Objects));
        run_frame(&ctx, |ui| crate::ui::dockers::floating_dockers(&mut app, ui.ctx()));
        run_frame(&ctx, |ui| crate::ui::dockers::floating_dockers(&mut app, ui.ctx()));
        assert_eq!(app.raise_docker, None);
        assert_eq!(top(&ctx), Some(layer(DockerTab::Objects)));
        app.open_docker(DockerTab::ShapeGenerator);
        run_frame(&ctx, |ui| crate::ui::dockers::floating_dockers(&mut app, ui.ctx()));
        run_frame(&ctx, |ui| crate::ui::dockers::floating_dockers(&mut app, ui.ctx()));
        assert_eq!(top(&ctx), Some(layer(DockerTab::ShapeGenerator)));
        // Still open: the panel stays where it floats.
        assert_eq!(
            app.docker_place(DockerTab::ShapeGenerator),
            Some(crate::app::DockerPlace::Floating)
        );
    }

    /// The long menus keep their rarely used rows one step in (#4565):
    /// the bitmap effect groups, what an object converts into, the
    /// overprint switches, the export commands and the view qualities
    /// each sit in one submenu, and every command is still there.
    #[test]
    fn long_menus_group_their_rows_into_submenus() {
        let ctx = crate::theme::ui_context();
        let mut app = mixed_app();
        let mut entries = Vec::new();
        run_frame(&ctx, |ui| entries = commands(&mut app, ui.ctx()));
        let path = |key: &str| {
            entries
                .iter()
                .find(|e| e.key == key)
                .unwrap_or_else(|| panic!("{key} is a command"))
                .path
                .clone()
        };
        for (key, want) in [
            ("menu.object.convert_to_curves", ["menu.object", "menu.object.convert"]),
            ("menu.object.add_guidelines", ["menu.object", "menu.object.convert"]),
            ("menu.object.clear_effect", ["menu.object", "menu.object.effect_group"]),
            (
                "menu.object.transparency_remove",
                ["menu.object", "menu.object.transparency_group"],
            ),
            ("menu.object.outline_pen", ["menu.object", "menu.object.fill_outline"]),
            ("menu.object.overprint_fill", ["menu.object", "menu.object.overprint"]),
            ("menu.text.bullets", ["menu.text", "menu.text.lists"]),
            ("menu.text.straighten_text", ["menu.text", "menu.text.baseline"]),
            ("menu.text.custom_hyphens", ["menu.text", "menu.text.hyphenation"]),
            ("menu.file.export", ["menu.file", "menu.file.export_group"]),
            ("menu.file.publish_to_pdf", ["menu.file", "menu.file.export_group"]),
            ("menu.view.wireframe", ["menu.view", "menu.view.quality"]),
        ] {
            assert_eq!(path(key), want, "{key}");
        }
        // The shortcuts go with the commands.
        let keys = |key: &str| {
            entries
                .iter()
                .find(|e| e.key == key)
                .map(|e| e.shortcut.clone())
                .unwrap_or_default()
        };
        assert_eq!(keys("menu.object.convert_to_curves"), "Ctrl+Q");
        assert_eq!(keys("menu.file.export"), "Ctrl+E");
        // Mask Outside Page stays on the View menu itself.
        assert_eq!(path("menu.view.mask_outside_page"), ["menu.view"]);
        // The commands left on each menu itself (its submenus aside).
        for (menu, most) in [("menu.effects", 20), ("menu.object", 12), ("menu.file", 20)] {
            let n = entries.iter().filter(|e| e.path == [menu]).count();
            assert!(n <= most, "{menu}: {n} commands on the menu itself");
        }
    }

    /// The Effects menu: Flatten Effects, the bitmap groups, then the
    /// effect panels, checked while open; Object > Create holds Arrowhead
    /// and Pattern Fill, which asks for the pattern's type.
    #[test]
    fn effects_menu_checks_the_open_effect_panels() {
        let ctx = crate::theme::ui_context();
        let mut app = mixed_app();
        let mut entries = Vec::new();
        run_frame(&ctx, |ui| entries = commands(&mut app, ui.ctx()));
        let find = |key: &str| entries.iter().find(|e| e.key == key).cloned();
        assert_eq!(
            find("menu.effects.flatten").expect("flatten").path,
            ["menu.effects"]
        );
        assert!(find("menu.effects.picker").is_none_or(|e| e.path == ["menu.window"]));
        assert_eq!(
            find("menu.effects.contour").expect("contour").shortcut,
            "Ctrl+F9"
        );
        let create: Vec<String> = entries
            .iter()
            .filter(|e| e.path == ["menu.object", "menu.object.create"])
            .map(|e| e.key.clone())
            .collect();
        assert_eq!(
            create,
            [
                "menu.object.create_arrowhead",
                "menu.object.create_pattern",
                "menu.object.add_common_shape",
                "menu.object.shape_generator",
                "menu.object.math_shapes"
            ]
        );
        assert!(find("menu.table.create_new_table").is_some());
        // Table's commands sit in a submenu of Text.
        assert_eq!(
            find("menu.table.create_new_table").expect("table").path,
            ["menu.text", "menu.table"]
        );
        // The panels: checked while their tab is in the shown column.
        app.show_dockers = false;
        assert!(!effect_docker_open(&app, DockerTab::Blend));
        let mut ran = false;
        run_frame(&ctx, |ui| {
            ran = run_command(&mut app, ui.ctx(), "menu.effects.blend")
        });
        assert!(ran && app.show_dockers && app.docker_tab == DockerTab::Blend);
        assert!(effect_docker_open(&app, DockerTab::Blend));
        // Pattern Fill opens its dialog.
        let id = app.doc().pages[0]
            .layers
            .iter()
            .flat_map(|l| &l.shapes)
            .map(|s| s.id)
            .next()
            .expect("a shape");
        app.select(vec![id]);
        run_frame(&ctx, |ui| {
            ran = run_command(&mut app, ui.ctx(), "menu.object.create_pattern")
        });
        assert!(ran && matches!(app.dialog, Dialog::CreatePattern { vector: true }));
    }

    /// File > Close All closes every drawing, asking about unsaved ones.
    #[test]
    fn file_close_all_closes_every_drawing() {
        let ctx = crate::theme::ui_context();
        let mut app = App::headless();
        app.new_document();
        app.new_document();
        assert_eq!(app.docs.len(), 3);
        let mut ran = false;
        run_frame(&ctx, |ui| {
            ran = run_command(&mut app, ui.ctx(), "menu.file.close_all")
        });
        assert!(ran && !app.has_document());
    }

    /// Window > New Window opens a second window of the active drawing.
    #[test]
    fn window_new_window_opens_a_second_window() {
        let ctx = crate::theme::ui_context();
        let mut app = App::headless();
        app.show_welcome = false;
        let mut ran = false;
        run_frame(&ctx, |ui| {
            ran = run_command(&mut app, ui.ctx(), "menu.window.new_window")
        });
        assert!(ran);
        assert_eq!(app.docs.len(), 2);
        assert_eq!(app.active_doc, 1);
        assert!(app.document_tab_title(0).ends_with(":1"));
        assert!(app.document_tab_title(1).ends_with(":2"));
    }

    /// Mirror Horizontally and Mirror Vertically are commands of Object >
    /// Transformations, so a shortcut of the user's runs them (#2622).
    #[test]
    fn the_mirror_buttons_take_a_shortcut() {
        use egui::{Key, Modifiers};
        let ctx = crate::theme::ui_context();
        let mut app = mixed_app();
        app.show_welcome = false;
        let first = app.doc().pages[0].layers[0].shapes[0].id;
        let coeffs = |app: &App| {
            app.doc().pages[0].layers[0]
                .shapes
                .iter()
                .find(|s| s.id == first)
                .map(|s| s.transform.as_coeffs())
                .unwrap_or_default()
        };
        app.select(vec![first]);
        let c0 = coeffs(&app);
        app.settings
            .shortcuts
            .push(("menu.object.mirror_h".into(), "Alt+Shift+H".into()));
        app.settings
            .shortcuts
            .push(("menu.object.mirror_v".into(), "Alt+Shift+V".into()));
        root_frame(
            &ctx,
            &mut app,
            vec![key(Key::H, Modifiers::ALT | Modifiers::SHIFT)],
        );
        root_frame(&ctx, &mut app, vec![]);
        let c1 = coeffs(&app);
        assert!((c1[0] + c0[0]).abs() < 1e-9, "{c0:?} {c1:?} {}", app.status);
        assert!((c1[3] - c0[3]).abs() < 1e-9, "{c0:?} {c1:?}");
        root_frame(
            &ctx,
            &mut app,
            vec![key(Key::V, Modifiers::ALT | Modifiers::SHIFT)],
        );
        root_frame(&ctx, &mut app, vec![]);
        let c2 = coeffs(&app);
        assert!((c2[3] + c0[3]).abs() < 1e-9, "{c0:?} {c2:?} {}", app.status);
        // The menu rows are there and show their keys.
        assert_eq!(
            invoke::shown_shortcut("menu.object.mirror_h", ""),
            "Alt+Shift+H"
        );
        let mut ran = false;
        app.select(vec![first]);
        run_frame(&ctx, |ui| {
            ran = run_command(&mut app, ui.ctx(), "menu.object.mirror_h")
        });
        assert!(ran);
        assert!((coeffs(&app)[0] - c0[0]).abs() < 1e-9);
    }

    /// The property bar's buttons take shortcuts too (#5040): a key of
    /// the user's for Delete Node runs the Shape tool's button as a click
    /// would, the button is listed with its name, and a key for a button
    /// the bar does not show says the command cannot run now.
    #[test]
    fn property_bar_buttons_take_a_shortcut() {
        use egui::{Key, Modifiers};
        let ctx = crate::theme::ui_context();
        let mut app = App::headless();
        app.show_welcome = false;
        let id = app
            .new_shape(ShapeKind::Path {
                path: tracedraw_core::geometry::BezPath::from_vec(vec![
                    tracedraw_core::geometry::PathEl::MoveTo((0.0, 0.0).into()),
                    tracedraw_core::geometry::PathEl::LineTo((50.0, 0.0).into()),
                    tracedraw_core::geometry::PathEl::LineTo((50.0, 50.0).into()),
                    tracedraw_core::geometry::PathEl::LineTo((0.0, 50.0).into()),
                ]),
                closed: false,
            })
            .expect("path");
        app.select(vec![id]);
        app.tool = crate::tools::Tool::Shape;
        let nodes = |app: &App| match &app.doc().shape_on_page(id).expect("path").kind {
            ShapeKind::Path { path, .. } => path.elements().len(),
            _ => 0,
        };
        let before = nodes(&app);
        root_frame(&ctx, &mut app, vec![]);
        let delete = crate::ui::propbar::pic_command(crate::ui::propbar::Pic::DeleteNode);
        assert!(
            crate::ui::propbar::seen_bar_commands()
                .iter()
                .any(|(k, name)| *k == delete && !name.is_empty()),
            "the bar's buttons are known by their names"
        );
        app.settings.shortcuts.push((delete.clone(), "Alt+Shift+D".into()));
        app.node_selection = vec![(id, 1)];
        root_frame(&ctx, &mut app, vec![key(Key::D, Modifiers::ALT | Modifiers::SHIFT)]);
        root_frame(&ctx, &mut app, vec![]);
        assert_eq!(nodes(&app), before - 1, "{}", app.status);
        // A button of another tool's bar: nothing runs, and the status
        // says so.
        let fit = crate::ui::propbar::pic_command(crate::ui::propbar::Pic::FitPage);
        app.settings.shortcuts.push((fit, "Alt+Shift+F".into()));
        app.status.clear();
        root_frame(&ctx, &mut app, vec![key(Key::F, Modifiers::ALT | Modifiers::SHIFT)]);
        for _ in 0..3 {
            root_frame(&ctx, &mut app, vec![]);
        }
        assert!(!app.status.is_empty());
        assert_eq!(nodes(&app), before - 1);
        assert!(!crate::ui::propbar::bar_command_name("bar.FitPage").is_empty());
        assert_eq!(crate::ui::propbar::bar_command_name("bar.SomeNewThing"), "Some New Thing");
    }

    /// A plugin's commands are commands like the menus' own: listed for
    /// Options > Customization under their names, and run by a shortcut
    /// of the user's (#3519).
    #[test]
    fn plugin_commands_take_shortcuts() {
        use egui::{Key, Modifiers};
        let ctx = crate::theme::ui_context();
        let mut app = mixed_app();
        app.show_welcome = false;
        assert!(
            app.install_plugin(crate::plugins::TEMPLATE),
            "{}",
            app.status
        );
        let mut entries = Vec::new();
        run_frame(&ctx, |ui| entries = commands(&mut app, ui.ctx()));
        let id = crate::plugins::command_key("My Plugin", "Box with a lid");
        let e = entries
            .iter()
            .find(|e| e.key == id)
            .expect("the plugin's command is listed");
        assert_eq!(e.path.first().map(String::as_str), Some("menu.tools"));
        assert_eq!(
            crate::macros::command_name(&id),
            Some(("Box with a lid".to_string(), "My Plugin".to_string()))
        );
        let count = |app: &App| {
            app.doc().pages[0]
                .layers
                .iter()
                .map(|l| l.shapes.len())
                .sum::<usize>()
        };
        let before = count(&app);
        app.settings
            .shortcuts
            .push((id.clone(), "Ctrl+Alt+D".into()));
        root_frame(
            &ctx,
            &mut app,
            vec![key(Key::D, Modifiers::COMMAND | Modifiers::ALT)],
        );
        root_frame(&ctx, &mut app, vec![]);
        assert_eq!(count(&app), before + 2, "{}", app.status);
        assert_eq!(invoke::shown_shortcut(&id, ""), "Ctrl+Alt+D");
    }

    #[test]
    fn mac_menus_and_toolbar_tips_show_the_keys_to_press() {
        crate::shortcuts::set_mac_keys_for_test(true);
        assert_eq!(invoke::shown_shortcut("menu.file.save", "Ctrl+S"), "Cmd+S");
        assert_eq!(
            crate::shortcuts::shown_in("Salvar (Ctrl+S)".into()),
            "Salvar (Cmd+S)"
        );
        assert!(crate::ui::toolbar::tip("toolbar.save")
            .lines()
            .next()
            .is_some_and(|title| title.ends_with("(Cmd+S)")));
        assert!(crate::ui::toolbar::tip("toolbar.redo")
            .lines()
            .next()
            .is_some_and(|title| title.ends_with("(Shift+Cmd+Z)")));

        invoke::set_bindings(&[("menu.file.save".into(), "Alt+F4".into())]);
        assert_eq!(
            invoke::shown_shortcut("menu.file.save", "Ctrl+S"),
            "Option+F4"
        );
        invoke::set_bindings(&[("menu.file.save".into(), String::new())]);
        assert_eq!(invoke::shown_shortcut("menu.file.save", "Ctrl+S"), "");
        invoke::set_bindings(&[]);
        crate::shortcuts::set_mac_keys_for_test(false);
    }

    /// A shortcut of the user's runs its menu command, takes over a
    /// built-in shortcut and shows in the menu row.
    #[test]
    fn shortcuts_of_the_users_run_menu_commands() {
        use egui::{Key, Modifiers};
        crate::shortcuts::set_mac_keys_for_test(false);
        let ctx = crate::theme::ui_context();
        let mut app = mixed_app();
        app.show_welcome = false;
        let count = |app: &App| {
            app.doc().pages[0]
                .layers
                .iter()
                .map(|l| l.shapes.len())
                .sum::<usize>()
        };
        app.settings
            .shortcuts
            .push(("menu.edit.select_all_objects".into(), "Alt+Shift+K".into()));
        app.selection.clear();
        root_frame(
            &ctx,
            &mut app,
            vec![key(Key::K, Modifiers::ALT | Modifiers::SHIFT)],
        );
        root_frame(&ctx, &mut app, vec![]);
        assert!(!app.selection.is_empty(), "{}", app.status);
        assert_eq!(
            invoke::shown_shortcut("menu.edit.select_all_objects", "Ctrl+A"),
            "Alt+Shift+K"
        );
        assert_eq!(invoke::shown_shortcut("menu.edit.cut", "Ctrl+X"), "Ctrl+X");
        // Ctrl+D (built in for Duplicate) given to Select All: no copy.
        app.settings.shortcuts[0].1 = "Ctrl+D".into();
        app.selection.clear();
        let before = count(&app);
        root_frame(&ctx, &mut app, vec![key(Key::D, Modifiers::COMMAND)]);
        assert_eq!(count(&app), before);
        assert!(!app.selection.is_empty());
        // The built-in Ctrl+A still selects everything.
        app.selection.clear();
        root_frame(&ctx, &mut app, vec![key(Key::A, Modifiers::COMMAND)]);
        assert!(!app.selection.is_empty());
        // A command not available now says so.
        app.settings
            .shortcuts
            .push(("menu.edit.duplicate".into(), "Alt+Shift+J".into()));
        app.selection.clear();
        root_frame(
            &ctx,
            &mut app,
            vec![key(Key::J, Modifiers::ALT | Modifiers::SHIFT)],
        );
        assert_eq!(count(&app), before);
        assert!(
            app.status.contains(&tr("menu.edit.duplicate")),
            "{}",
            app.status
        );
    }

    /// #1409: in the browser version the menus show the key that runs a
    /// command whose own key the browser keeps, and that key runs it; the
    /// desktop shows and runs the command's own key only.
    #[test]
    fn browser_kept_shortcuts_have_alternatives_in_the_menus() {
        use egui::{Key, Modifiers};
        crate::shortcuts::set_mac_keys_for_test(false);
        let ctx = crate::theme::ui_context();
        let mut app = mixed_app();
        app.show_welcome = false;
        let first = app.doc().pages[0]
            .layers
            .iter()
            .find_map(|l| l.shapes.first().map(|s| s.id))
            .expect("a shape");
        let shapes = move |app: &App| {
            app.doc().pages[0]
                .layers
                .iter()
                .find(|l| l.shapes.iter().any(|s| s.id == first))
                .map(|l| l.shapes.iter().map(|s| s.id).collect::<Vec<_>>())
                .unwrap_or_default()
        };
        let alt_shift = Modifiers::ALT | Modifiers::SHIFT;
        let back = |app: &mut App| app.selection = vec![first];

        // Desktop: Ctrl+PgUp shown and run; Alt+PgUp does nothing.
        crate::shortcuts::set_web_keys_for_test(false);
        root_frame(&ctx, &mut app, vec![]);
        assert_eq!(
            invoke::shown_shortcut("menu.object.forward_one", "Ctrl+PgUp"),
            "Ctrl+PgUp"
        );
        back(&mut app);
        let before = shapes(&app);
        root_frame(&ctx, &mut app, vec![key(Key::PageUp, Modifiers::ALT)]);
        assert_eq!(shapes(&app), before);

        // Browser: the rows show the alternatives (context menus too, as
        // they draw their rows the same way), and they run the commands.
        crate::shortcuts::set_web_keys_for_test(true);
        for (id, own, web) in [
            ("menu.object.forward_one", "Ctrl+PgUp", "Alt+PgUp"),
            ("menu.object.back_one", "Ctrl+PgDn", "Alt+PgDn"),
            ("menu.file.new", "Ctrl+N", "Alt+Shift+N"),
            ("menu.window.refresh_window", "Ctrl+W", "Ctrl+F5"),
            ("menu.window.close_window", "Ctrl+F4", "Alt+Shift+W"),
            ("menu.text.text_docker", "Ctrl+T", "Alt+Shift+X"),
            ("menu.text.edit_text", "Ctrl+Shift+T", "Alt+Shift+T"),
            ("menu.object.convert_to_curves", "Ctrl+Q", "Alt+Shift+C"),
            ("menu.file.exit", "Alt+F4", "Alt+F4"),
            ("menu.file.save", "Ctrl+S", "Ctrl+S"),
        ] {
            assert_eq!(invoke::shown_shortcut(id, own), web, "{id}");
        }
        let mut entries = Vec::new();
        run_frame(&ctx, |ui| entries = commands(&mut app, ui.ctx()));
        assert!(entries
            .iter()
            .any(|e| e.key == "menu.object.forward_one" && e.shortcut == "Ctrl+PgUp"));
        // Alt+PgUp brings the bottom object one step forward.
        back(&mut app);
        root_frame(&ctx, &mut app, vec![key(Key::PageUp, Modifiers::ALT)]);
        root_frame(&ctx, &mut app, vec![]);
        assert_ne!(shapes(&app), before);
        assert_eq!(shapes(&app)[1], first);
        // Alt+PgDn takes it back.
        root_frame(&ctx, &mut app, vec![key(Key::PageDown, Modifiers::ALT)]);
        root_frame(&ctx, &mut app, vec![]);
        assert_eq!(shapes(&app), before);
        // Alt+Shift+1 (the physical 1, `!` on the keyboard) stores the
        // selection as group 1, which 1 selects again.
        back(&mut app);
        root_frame(
            &ctx,
            &mut app,
            vec![egui::Event::Key {
                key: Key::Exclamationmark,
                physical_key: Some(Key::Num1),
                pressed: true,
                repeat: false,
                modifiers: alt_shift,
            }],
        );
        app.selection.clear();
        root_frame(&ctx, &mut app, vec![key(Key::Num1, Modifiers::NONE)]);
        assert_eq!(app.selection, vec![first]);
        // Alt+Shift+N asks for a new drawing.
        let docs = app.docs.len();
        root_frame(&ctx, &mut app, vec![key(Key::N, alt_shift)]);
        for _ in 0..3 {
            root_frame(&ctx, &mut app, vec![]);
        }
        assert!(
            app.docs.len() > docs || !matches!(app.dialog, Dialog::None),
            "{}",
            app.status
        );
        crate::shortcuts::set_web_keys_for_test(false);
    }

    /// #1409: each browser alternative is a key no menu command, tool or
    /// panel uses, and no key the editor checks by itself.
    #[test]
    fn browser_alternatives_are_free() {
        let ctx = crate::theme::ui_context();
        let mut app = mixed_app();
        app.show_welcome = false;
        let mut entries = Vec::new();
        run_frame(&ctx, |ui| entries = commands(&mut app, ui.ctx()));
        let mut used: Vec<String> = entries.into_iter().map(|e| e.shortcut).collect();
        used.extend(
            crate::tools::Tool::ALL
                .iter()
                .filter_map(|t| t.shortcut())
                .map(str::to_string),
        );
        used.extend(DockerTab::ALL.iter().map(|t| t.shortcut().to_string()));
        // The keys the canvas checks itself: `pressed(Key::X, mods)`.
        let src = include_str!("../interaction.rs");
        for part in src.split("pressed(Key::").skip(1) {
            let Some((k, rest)) = part.split_once(',') else {
                continue;
            };
            let Some((m, _)) = rest.split_once(')') else {
                continue;
            };
            let mut text = String::new();
            if m.contains("cmd") || m.contains("COMMAND") {
                text.push_str("Ctrl+");
            }
            if m.contains("ALT") {
                text.push_str("Alt+");
            }
            if m.contains("SHIFT") {
                text.push_str("Shift+");
            }
            let k = k.trim();
            let k = k.strip_prefix("Num").unwrap_or(k);
            text.push_str(k);
            used.push(text);
        }
        assert!(used
            .iter()
            .any(|u| crate::shortcuts::same(u, "Alt+Shift+R")));
        for (taken, alt) in crate::shortcuts::BROWSER_KEYS {
            let Some(alt) = alt else { continue };
            assert!(
                !used.iter().any(|u| crate::shortcuts::same(u, alt)),
                "{alt} (for {taken}) is used"
            );
        }
    }

    /// A frame of the menu bar alone in a window `height` tall.
    fn bar_frame(ctx: &Context, app: &mut App, height: f32, events: Vec<egui::Event>) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1400.0, height),
            )),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| menu_bar(app, ui));
        out.textures_delta.clear();
    }

    /// The rects of the pop-ups on screen.
    fn popup_rects(ctx: &Context) -> Vec<egui::Rect> {
        ctx.memory(|m| {
            m.areas()
                .visible_layer_ids()
                .into_iter()
                .filter(|l| l.order == egui::Order::Foreground)
                .filter_map(|l| m.area_rect(l.id))
                .collect()
        })
    }

    /// The Object menu opened with Alt and its access key in a window
    /// `height` tall: the rects of the pop-ups shown.
    fn open_object_menu(height: f32) -> Vec<egui::Rect> {
        let ctx = crate::theme::ui_context();
        let mut app = mixed_app();
        let mut taken = Vec::new();
        let mut letter = ' ';
        for key in ["menu.file", "menu.edit", "menu.view", "menu.object"] {
            let c = access::choose(&tr(key), &taken).map(|a| a.1).unwrap_or(' ');
            taken.push(c);
            letter = c;
        }
        let k = access::key_of(letter).expect("object menu access key");
        bar_frame(&ctx, &mut app, height, Vec::new());
        bar_frame(&ctx, &mut app, height, vec![key(k, egui::Modifiers::ALT)]);
        for _ in 0..4 {
            bar_frame(&ctx, &mut app, height, Vec::new());
        }
        popup_rects(&ctx)
    }

    /// A long menu in a short window stays inside the window, under its
    /// title, and scrolls instead of running past the bottom edge (#1008).
    #[test]
    fn a_long_menu_fits_a_short_window() {
        let tall = open_object_menu(1200.0);
        assert_eq!(tall.len(), 1, "{tall:?}");
        let full = tall[0];
        let height = 360.0;
        assert!(full.height() > height, "the Object menu is {full:?}");
        let short = open_object_menu(height);
        assert_eq!(short.len(), 1, "{short:?}");
        let menu = short[0];
        assert!(
            menu.bottom() <= height + 0.5,
            "{menu:?} runs past the window"
        );
        assert!(
            (menu.top() - full.top()).abs() < 0.5,
            "{menu:?} left its title"
        );
        assert!(menu.height() > 3.0 * ROW_HEIGHT, "{menu:?}");
    }

    /// One frame of a menu pop-up with `rows` rows at the top left of a
    /// window `height` tall: the pop-up's rect and the last row's rect.
    fn long_menu_frame(
        ctx: &Context,
        height: f32,
        rows: usize,
        events: Vec<egui::Event>,
    ) -> (egui::Rect, egui::Rect) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, height),
            )),
            events,
            ..Default::default()
        };
        let mut last = egui::Rect::NOTHING;
        let mut area = egui::Rect::NOTHING;
        let mut out = ctx.run_ui(input, |ui| {
            let r = egui::Area::new(egui::Id::new("long menu"))
                .fixed_pos(egui::pos2(10.0, 10.0))
                .order(egui::Order::Foreground)
                .show(ui.ctx(), |ui| {
                    ui.set_style(ui.ctx().global_style());
                    menu_popup_style(ui.style_mut());
                    egui::Frame::menu(ui.style()).show(ui, |ui| {
                        body(ui, |ui| {
                            for i in 0..rows {
                                item_label(ui, &format!("Row {i}"), "", true);
                            }
                            last = ui.label("last").rect;
                        })
                    })
                });
            area = r.response.rect;
        });
        out.textures_delta.clear();
        (area, last)
    }

    /// A menu that fits the window shows all its rows, however tall it
    /// is, without a scroll bar's limit.
    #[test]
    fn a_menu_that_fits_shows_every_row() {
        let ctx = crate::theme::ui_context();
        let mut shown = (egui::Rect::NOTHING, egui::Rect::NOTHING);
        for _ in 0..4 {
            shown = long_menu_frame(&ctx, 1000.0, 30, Vec::new());
        }
        let (area, last) = shown;
        assert!(area.height() > 30.0 * ROW_HEIGHT, "{area:?}");
        assert!(last.bottom() <= area.bottom(), "{last:?} in {area:?}");
    }

    /// The wheel scrolls a menu body taller than the window, so its last
    /// rows come into view.
    #[test]
    fn the_wheel_scrolls_a_long_menu_body() {
        let ctx = crate::theme::ui_context();
        let height = 300.0;
        let frame = |events: Vec<egui::Event>| long_menu_frame(&ctx, height, 40, events);
        for _ in 0..3 {
            frame(Vec::new());
        }
        let (area, before) = frame(vec![egui::Event::PointerMoved(egui::pos2(60.0, 100.0))]);
        assert!(area.bottom() <= height + 0.5, "{area:?}");
        assert!(
            before.top() > height,
            "the last row starts in view: {before:?}"
        );
        let wheel = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -2000.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![wheel]);
        let mut after = before;
        for _ in 0..30 {
            after = frame(Vec::new()).1;
        }
        assert!(
            after.bottom() <= height,
            "the last row stays hidden: {after:?}"
        );
    }

    /// Every enabled row of every menu is clicked once against a mixed
    /// document; the application survives each command.
    #[test]
    fn every_menu_item_runs_without_panicking() {
        let ctx = crate::theme::ui_context();
        let mut hits = 0usize;
        for (name, body) in menus() {
            let mut app = mixed_app();
            let mut target = 0usize;
            loop {
                replay::start(target);
                run_frame(&ctx, |ui| body(&mut app, ui));
                let (hit, rows) = replay::finish();
                if let Some(key) = &hit {
                    hits += 1;
                    // Draw the whole window once so a dialog or docker the
                    // command opened is laid out too.
                    run_frame(&ctx, |ui| crate::ui::root(&mut app, ui));
                    assert!(!app.doc().pages.is_empty(), "{name}: {key} left no page");
                    app.dialog = crate::ui::dialogs::Dialog::None;
                    app.finish_text();
                    if app.doc().pages[0]
                        .layers
                        .iter()
                        .all(|l| l.shapes.is_empty())
                        || app.show_welcome
                    {
                        app = mixed_app();
                    }
                    app.show_welcome = false;
                    app.select_all();
                }
                target += 1;
                if target >= rows {
                    break;
                }
            }
        }
        assert!(hits > 150, "only {hits} menu items were exercised");
    }
}

/// Menu bar titles: size and spacing (about 25 px between titles, the
/// first one 11 px from the edge).
const BAR_FONT: f32 = 13.0;

/// Where the menu bar's titles were drawn, and how many menus are under
/// its More title (`(Vec<Rect>, usize)` in the context's data).
pub(crate) const MENU_BAR_LAYOUT: &str = "menu_bar_layout";

/// The menu under More whose submenu opens once More is shown (Alt and
/// its letter).
const MORE_PENDING: &str = "menu_bar_more_pending";

/// The access keys of the menus under More, in their order (for tests).
pub(crate) const MENU_MORE_KEYS: &str = "menu_bar_more_keys";

/// Room kept at the end of a menu bar too short for every title, for the
/// "More" title (»).
pub(crate) const MORE_W: f32 = 28.0;

/// A menu title's width on the bar before it was drawn once.
pub(crate) fn title_width(ui: &Ui, label: &str) -> f32 {
    let text = ui.fonts_mut(|f| {
        f.layout_no_wrap(
            label.to_string(),
            egui::FontId::proportional(BAR_FONT),
            Tokens::text(),
        )
        .size()
        .x
    });
    text + 2.0 * ui.spacing().button_padding.x
}

pub(crate) fn menu_bar_style(style: &mut egui::Style) {
    egui::containers::menu::menu_style(style);
    style.override_font_id = Some(egui::FontId::proportional(BAR_FONT));
    // An open or hovered title: light blue with a blue frame, square.
    for w in [
        &mut style.visuals.widgets.hovered,
        &mut style.visuals.widgets.active,
        &mut style.visuals.widgets.open,
    ] {
        w.weak_bg_fill = crate::theme::Tokens::menu_hover();
        w.bg_fill = crate::theme::Tokens::menu_hover();
        w.bg_stroke = egui::Stroke::new(1.0, crate::theme::Tokens::menu_hover_line());
        w.corner_radius = egui::CornerRadius::ZERO;
        w.expansion = 0.0;
        w.fg_stroke.color = crate::theme::on_highlight();
    }
    style.visuals.widgets.inactive.fg_stroke.color = crate::theme::Tokens::text();
    style.spacing.button_padding = egui::vec2(10.0, 3.0);
    style.spacing.item_spacing.x = 3.0;
}

pub fn menu_bar(app: &mut App, ui: &mut Ui) {
    // The Simple interface leaves the specialist rows out (#4569).
    let _simple = crate::ui::simple::menu_scope(app);
    set_highlight_new(app.highlight_whats_new);
    set_highlight_own(app.settings.mark_own_features);
    open_requested_properties(app);
    PICK_ROWS.with(|c| c.set(crate::ui::bar_items::customization_open(app)));
    // Alt and a letter the user gave a command keeps running that command
    // instead of opening a menu; while Options waits for a shortcut's keys
    // no menu opens either.
    let capturing = app.shortcut_editor.capture.is_some();
    // Alt+E edits the selected object's symmetry (Object > Symmetry,
    // run before the menu bar is drawn, so also while it is edited);
    // with no symmetry selected it opens the Edit menu (#2881).
    let symmetry_e = app.selected_symmetry().is_some();
    let user_alt_keys: Vec<egui::Key> = app
        .settings
        .shortcuts
        .iter()
        .filter_map(|(_, v)| crate::shortcuts::parse(v))
        .filter(|(m, _)| m.alt && !(m.ctrl || m.command || m.shift))
        .map(|(_, k)| k)
        .collect();
    // A dialog keeps Alt and its letters: Alt+O in Text > Edit Text
    // opened the Object menu behind it (#3370).
    let dialog_open = !matches!(app.dialog, crate::ui::dialogs::Dialog::None);
    // The Guidelines panel keeps Alt+A (Add) and Alt+M (Modify) while it
    // is shown (#4418).
    let guides_keys = crate::ui::layout_options::guides_panel_shown(ui.ctx());
    let blocked = move |c: char| {
        capturing
            || dialog_open
            || (guides_keys && (c == 'a' || c == 'm'))
            || (symmetry_e && c == 'e')
            || access::key_of(c).is_some_and(|k| user_alt_keys.contains(&k))
    };
    egui::MenuBar::new()
        .style(menu_bar_style)
        .config(egui::containers::menu::MenuConfig::new().style(menu_popup_style))
        .ui(ui, |ui| {
            // The title the keyboard is on (Alt pressed alone, #1839).
            let bar_focus = crate::ui::keynav::bar_focus(ui.ctx());
            // A menu opened from the keyboard lights its title as a click
            // does.
            let open_title = crate::ui::keynav::open_title(ui.ctx());
            // Each title's access key, for Alt and the letter.
            let mut keys: Vec<char> = Vec::new();
            let mut menu = |ui: &mut Ui, key: &str, f: &mut dyn FnMut(&mut Ui)| -> egui::Response {
                let label = tr(key);
                let access = access::choose(&label, &keys);
                let lit = bar_focus == Some(keys.len()) || open_title == Some(keys.len());
                keys.push(access.map(|a| a.1).unwrap_or(' '));
                let title_bottom_id = ui.id().with(key).with("title_bottom");
                let title_bottom = ui.ctx().data(|d| d.get_temp::<f32>(title_bottom_id));
                // Lit like a title under the pointer.
                let inactive = ui.style().visuals.widgets.inactive;
                if lit {
                    ui.style_mut().visuals.widgets.inactive = ui.style().visuals.widgets.hovered;
                }
                let r = ui
                    .menu_button(
                        access::title(
                            &label,
                            access.map(|a| a.0),
                            BAR_FONT,
                            crate::theme::Tokens::text(),
                        ),
                        |ui| {
                            ui.set_min_width(MENU_WIDTH);
                            let limit = below_body_limit(ui, title_bottom);
                            body_within(ui, limit, |ui| f(ui))
                        },
                    )
                    .response;
                ui.style_mut().visuals.widgets.inactive = inactive;
                ui.ctx()
                    .data_mut(|d| d.insert_temp(title_bottom_id, r.rect.bottom()));
                if marked_new(key) {
                    // A dot over the title's top right corner.
                    ui.painter().circle_filled(
                        egui::pos2(r.rect.right() - 3.0, r.rect.top() + 4.0),
                        3.0,
                        Tokens::ACCENT,
                    );
                }
                r
            };
            // The menus in their order; with no drawing open only File,
            // Tools, Window and Help remain.
            let has_document = app.has_document();
            let mut titles = Vec::new();
            // The titles that do not fit the bar (a phone, a tablet in
            // the Touch workspace, a narrow window) go under the "More"
            // title at its end (#1301, #1691).
            let menus: Vec<(&str, fn(&mut App, &mut Ui))> = all_menus()
                .into_iter()
                .filter(|(key, _)| has_document || MENUS_WITHOUT_DRAWING.contains(key))
                .collect();
            let gap = ui.spacing().item_spacing.x;
            let width_id = |ui: &Ui, key: &str| ui.id().with(key).with("title_width");
            let widths: Vec<f32> = menus
                .iter()
                .map(|(key, _)| {
                    let id = width_id(ui, key);
                    ui.ctx()
                        .data(|d| d.get_temp::<f32>(id))
                        .unwrap_or_else(|| title_width(ui, &tr(key)))
                })
                .collect();
            let all = widths.iter().map(|w| w + gap).sum::<f32>();
            let room = if all > ui.available_width() {
                ui.available_width() - MORE_W
            } else {
                f32::INFINITY
            };
            let mut used = 0.0;
            let mut more: Vec<(&str, fn(&mut App, &mut Ui))> = Vec::new();
            for ((key, body), width) in menus.into_iter().zip(widths) {
                if !more.is_empty() || used + width > room {
                    more.push((key, body));
                    continue;
                }
                let r = menu(ui, key, &mut |ui| body(app, ui));
                let id = width_id(ui, key);
                ui.ctx().data_mut(|d| d.insert_temp(id, r.rect.width()));
                used += r.rect.width() + gap;
                titles.push(r);
            }
            // The menus under More keep the access keys they have on a
            // wide bar: Alt and the letter open More and that menu in it.
            let bar_keys = keys.clone();
            let mut more_keys: Vec<char> = Vec::new();
            for (key, _) in &more {
                let mut taken = bar_keys.clone();
                taken.extend(&more_keys);
                more_keys.push(access::choose(&tr(key), &taken).map_or(' ', |a| a.1));
            }
            let mut more_title = None;
            if !more.is_empty() {
                let pending_id = egui::Id::new(MORE_PENDING);
                let r = ui
                    .menu_button(egui::RichText::new("\u{bb}").size(BAR_FONT), |ui| {
                        ui.set_min_width(MENU_WIDTH);
                        body(ui, |ui| {
                            access::reserve(&bar_keys);
                            let pending = ui.ctx().data(|d| d.get_temp::<usize>(pending_id));
                            for (i, (key, f)) in more.iter().enumerate() {
                                let row = sub_row(ui, key, |ui| f(app, ui));
                                if let Some(row) = row.filter(|_| pending == Some(i)) {
                                    open_row_submenu(ui, row.id);
                                    ui.ctx().data_mut(|d| d.remove::<usize>(pending_id));
                                }
                            }
                        })
                    })
                    .response;
                keys.push(' ');
                more_title = Some(r.clone());
                titles.push(r);
            }
            // The Find Functions field at the bar's right end, when the
            // titles leave room for it (#4574).
            crate::ui::command_search::bar_field(app, ui);
            // Where the titles went and how many are under More, for the
            // layout checks.
            let shown: Vec<egui::Rect> = titles.iter().map(|r| r.rect).collect();
            ui.ctx().data_mut(|d| {
                d.insert_temp(egui::Id::new(MENU_BAR_LAYOUT), (shown, more.len()));
                d.insert_temp(egui::Id::new(MENU_MORE_KEYS), more_keys.clone());
            });
            switch_on_hover(ui.ctx(), &titles);
            open_with_alt(ui.ctx(), &titles, &keys, &blocked);
            if let Some(more_title) = &more_title {
                open_more_with_alt(ui.ctx(), &titles, more_title, &more_keys, &blocked);
            }
            // The titles for the keys of the next frame: Left and Right
            // go from menu to menu (#1839).
            crate::ui::keynav::note_titles(
                ui.ctx(),
                crate::ui::keynav::Titles {
                    popups: titles
                        .iter()
                        .map(egui::Popup::default_response_id)
                        .collect(),
                    keys: keys.clone(),
                },
            );
        });
}

/// Alt+letter used by commands (symmetry, Alt+Q, Alt+Z): they keep it
/// over opening a menu. Alt+E opens the Edit menu, as on every Windows
/// program (Alt+E, N clones); it edits a symmetry only while an object
/// with one is selected (#2881).
const ALT_TAKEN: [char; 4] = ['s', 'x', 'q', 'z'];

/// Alt and a title's access key open that menu (closing another one),
/// unless `blocked` keeps that letter for something else.
fn open_with_alt(
    ctx: &egui::Context,
    titles: &[egui::Response],
    keys: &[char],
    blocked: &dyn Fn(char) -> bool,
) {
    let popup_id = egui::Popup::default_response_id;
    let hit = keys
        .iter()
        .zip(titles)
        .find(|(c, _)| alt_pressed(ctx, **c, blocked));
    if let Some((_, r)) = hit {
        for t in titles {
            egui::Popup::close_id(ctx, popup_id(t));
        }
        egui::Popup::open_id(ctx, popup_id(r));
        // Its first row lit, for the arrows and Enter (#1839).
        crate::ui::keynav::opened_by_keys(ctx, popup_id(r));
    }
}

/// Alt and the access key of a menu under More (») open More with that
/// menu's submenu open, its first row lit, as the title would on a
/// wide bar.
fn open_more_with_alt(
    ctx: &egui::Context,
    titles: &[egui::Response],
    more_title: &egui::Response,
    more_keys: &[char],
    blocked: &dyn Fn(char) -> bool,
) {
    let Some(at) = more_keys.iter().position(|c| alt_pressed(ctx, *c, blocked)) else {
        return;
    };
    let popup_id = egui::Popup::default_response_id;
    for t in titles {
        egui::Popup::close_id(ctx, popup_id(t));
    }
    egui::Popup::open_id(ctx, popup_id(more_title));
    ctx.data_mut(|d| d.insert_temp(egui::Id::new(MORE_PENDING), at));
    ctx.request_repaint();
}

/// Alt and the access key `c` were pressed (without Ctrl or Shift) and
/// nothing else keeps that letter.
fn alt_pressed(ctx: &egui::Context, c: char, blocked: &dyn Fn(char) -> bool) -> bool {
    !ALT_TAKEN.contains(&c)
        && !blocked(c)
        && access::key_of(c).is_some_and(|key| {
            ctx.input(|i| {
                i.events.iter().any(|e| {
                    matches!(e, egui::Event::Key { key: k, pressed: true, modifiers, .. }
                        if *k == key && modifiers.alt && !modifiers.ctrl && !modifiers.shift)
                })
            })
        })
}

/// Open the submenu of the row `row` of the menu being drawn (next
/// frame), its first row lit.
fn open_row_submenu(ui: &Ui, row: egui::Id) {
    let menu = egui::containers::menu::find_menu_root(ui).id;
    crate::ui::keynav::open_submenu_by_keys(ui.ctx(), menu, row);
}

/// With one menu open, pointing at another title of the bar opens that
/// menu instead, as desktop menu bars do.
fn switch_on_hover(ctx: &egui::Context, titles: &[egui::Response]) {
    let popup_id = egui::Popup::default_response_id;
    let Some(open) = titles
        .iter()
        .position(|r| egui::Popup::is_id_open(ctx, popup_id(r)))
    else {
        return;
    };
    if let Some(hovered) = titles.iter().position(|r| r.hovered()) {
        if hovered != open {
            egui::Popup::close_id(ctx, popup_id(&titles[open]));
            egui::Popup::open_id(ctx, popup_id(&titles[hovered]));
        }
    }
}

fn file_menu(app: &mut App, ui: &mut Ui) {
    // Commands that work on a drawing are off on the Welcome Screen alone.
    let doc = app.has_document();
    if item(ui, "menu.file.new", "Ctrl+N", true) {
        app.request_new_document();
    }
    if item(ui, "menu.file.new_from_template", "", true) {
        app.open_template_dialog();
    }
    if item(ui, "menu.file.open", "Ctrl+O", true) {
        app.open_dialog();
    }
    // A picture of its own, in the image editor.
    sub(ui, "menu.file.image_editor", |ui| {
        if item(ui, "menu.file.new_bitmap", "", true) {
            crate::ui::pixel_lotc::open_new_bitmap(app);
        }
        if item(ui, "menu.file.open_image_editor", "", true) {
            app.open_image_in_editor_dialog();
        }
    });
    let recent = app.settings.recent_files.clone();
    sub(ui, "menu.file.open_recent", |ui| {
        if recent.is_empty() {
            ui.add_enabled(
                false,
                egui::Button::new(tr("menu.file.no_recent")).frame(false),
            );
        }
        for p in recent.iter().take(10) {
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            if menu_row(ui, &name, "", true, Mark::None)
                .0
                .rich_tip(p.display().to_string())
                .clicked()
            {
                ui.close();
                app.open_path(p.clone());
            }
        }
        if !recent.is_empty() {
            sep(ui);
            if item(ui, "menu.file.clear_recent", "", true) {
                app.settings.recent_files.clear();
                crate::thumbnails::clear();
                app.recent_thumbs.clear();
                app.settings.save();
            }
        }
    });
    sub(ui, "menu.file.github", |ui| {
        if item(ui, "menu.file.github_open", "", true) {
            app.github.status.clear();
            app.dialog = Dialog::GithubOpen(app.github_form(false));
        }
        if item(ui, "menu.file.github_save", "", doc) {
            app.github.status.clear();
            app.dialog = Dialog::GithubSave(app.github_form(true));
        }
        if item(ui, "menu.file.github_history", "", app.remote.is_some()) {
            app.github.status.clear();
            app.github.history = None;
            app.dialog = Dialog::GithubHistory;
        }
    });
    sep(ui);
    if item(ui, "menu.file.close", "", doc) {
        app.close_document();
    }
    if item(ui, "menu.file.close_all", "", doc) {
        app.close_all_documents();
    }
    sep(ui);
    if item(ui, "menu.file.save", "Ctrl+S", doc) {
        app.save_showing_progress(false);
    }
    if item(ui, "menu.file.save_as", "Ctrl+Shift+S", doc) {
        app.save_showing_progress(true);
    }
    if item(ui, "menu.file.save_as_template", "", doc) {
        app.save_as_template();
    }
    if item(
        ui,
        "menu.file.revert",
        "",
        app.revert_path().is_some() && app.engine.is_dirty(),
    ) {
        // It drops every change since the save, which Undo cannot
        // bring back: asked first (#5442).
        app.dialog = crate::ui::dialogs::Dialog::ConfirmRevert;
    }
    sep(ui);
    todo_sub(ui, "menu.file.acquire_image");
    if item(ui, "menu.file.import", "Ctrl+I", doc) {
        app.import();
    }
    // Many files at once in a grid on the page, with their names (#4977).
    if item(ui, "menu.file.import_contact_sheet", "", doc) {
        app.open_contact_sheet_dialog();
    }
    // The pages of other drawings added, and each page saved as a
    // drawing of its own (#3358).
    if item(ui, "menu.file.combine_files", "", doc) {
        app.combine_files();
    }
    if item(ui, "menu.file.save_pages_as_files", "", doc) {
        app.save_pages_as_files();
    }
    // Every way out to another format, in one submenu (#4565).
    sub(ui, "menu.file.export_group", |ui| {
        if item(ui, "menu.file.export", "Ctrl+E", doc) {
            // Shift held shows the options even when they are set not to show.
            if !invoke::active() && ui.input(|i| i.modifiers.shift) {
                app.export_with_options();
            } else {
                app.export();
            }
        }
        if item(ui, "menu.file.export_with_options", "Ctrl+Shift+E", doc) {
            app.export_with_options();
        }
        sub(ui, "menu.file.export_for", |ui| {
            if item(ui, "menu.file.export_for_web", "", doc) {
                let st = crate::ui::dialogs::ExportState::web_for(app.units, app.document_dpi());
                app.dialog = Dialog::Export(st);
            }
            if item(ui, "menu.file.export_for_office", "", doc) {
                app.dialog = Dialog::Export(crate::ui::dialogs::ExportState::office());
            }
        });
        sub(ui, "menu.file.send_to", |ui| {
            use crate::export::SendTarget;
            for (key, t) in [
                ("menu.file.send_to_desktop", SendTarget::Desktop),
                ("menu.file.send_to_documents", SendTarget::Documents),
                ("menu.file.send_to_mail", SendTarget::Mail),
            ] {
                // Greyed with the reason where the platform has no such place
                // (Android has no desktop folder, #1398).
                let why = t.why_not().map(tr);
                if item_tip(ui, key, "", doc && why.is_none(), why.as_deref()) {
                    app.send_to(t);
                }
            }
        });
        if item(ui, "menu.file.publish_to_pdf", "", doc) {
            app.publish_pdf();
        }
    });
    // Folders are a desktop thing (#852); greyed with the reason in the
    // browser (#1416).
    let why = crate::package::why_not_package(crate::files::WEB).map(tr);
    if item_tip(
        ui,
        "menu.file.package",
        "",
        doc && why.is_none(),
        why.as_deref(),
    ) {
        app.package_dialog();
    }
    sep(ui);
    sub(ui, "menu.file.print_merge", |ui| {
        if item(ui, "menu.file.print_merge_create", "", doc) {
            app.dialog = Dialog::PrintMerge(Default::default());
        }
        let loaded = app.merge_state.is_some();
        if item(ui, "menu.file.print_merge_edit", "", loaded) {
            if let Some(st) = app.merge_state.clone() {
                app.dialog = Dialog::PrintMerge(st);
            }
        }
        if item(ui, "menu.file.print_merge_perform", "", loaded) {
            if let Some(st) = app.merge_state.clone() {
                crate::print_merge::perform(app, &st);
            }
        }
    });
    sep(ui);
    if item(ui, "menu.file.print", "Ctrl+P", doc) {
        app.print();
    }
    if item(ui, "menu.file.print_preview", "", doc) {
        app.print_preview(None);
    }
    if item(ui, "menu.file.preflight", "", doc) {
        app.dialog = Dialog::Preflight(Default::default());
    }
    sep(ui);
    if item(ui, "menu.file.document_properties", "", doc) {
        app.dialog = Dialog::DocumentProperties(Box::default());
    }
    sep(ui);
    if item(ui, "menu.file.exit", "Alt+F4", true) {
        app.request_exit();
    }
}

/// The key of Edit Contents and of Finish Editing of a clip frame: into
/// the frame and out again (`App::toggle_clip_frame_edit`).
pub const CLIP_EDIT_KEY: &str = "Ctrl+Shift+F3";

fn edit_menu(app: &mut App, ui: &mut Ui) {
    // N stays Clone's key, as it always was (#5090): no row above takes it.
    access::reserve(&['n']);
    let has = !app.selection.is_empty();
    // A selection command (#2002) or the drawing's last step.
    let undo_label = app.undo_label();
    let redo_label = app.redo_label();
    let can_redo = redo_label.is_some();
    let undo = undo_label
        .as_ref()
        .map(|l| format!("{} {l}", tr("menu.edit.undo")))
        .unwrap_or_else(|| tr("menu.edit.undo"));
    let redo = redo_label
        .map(|l| format!("{} {l}", tr("menu.edit.redo")))
        .unwrap_or_else(|| tr("menu.edit.redo"));
    if item_text(
        ui,
        &undo,
        "Ctrl+Z",
        undo_label.is_some(),
        Some(crate::ui::icons::Action::Undo),
        "menu.edit.undo",
    ) {
        app.undo();
    }
    if item_text(
        ui,
        &redo,
        "Ctrl+Shift+Z",
        can_redo,
        Some(crate::ui::icons::Action::Redo),
        "menu.edit.redo",
    ) {
        app.redo();
    }
    // Named after what it repeats, as Undo is (#4570).
    let repeat = app
        .repeat_label()
        .map(|l| format!("{} {l}", tr("menu.edit.repeat")))
        .unwrap_or_else(|| tr("menu.edit.repeat"));
    if item_text(
        ui,
        &repeat,
        "Ctrl+R",
        app.last_repeatable().is_some(),
        menu_icon("menu.edit.repeat"),
        "menu.edit.repeat",
    ) {
        app.repeat_last();
    }
    sub(ui, "menu.edit.repeat_on_similar", |ui| {
        let can = app.last_repeatable().is_some();
        for how in crate::select_similar::Similar::ALL {
            if item(ui, how.repeat_key(), "", can) {
                app.repeat_on_similar(how);
            }
        }
    });
    sep(ui);
    // Guidelines selected (no objects) are cut and copied too.
    let guides_picked = !app.selected_guides.is_empty();
    // While a text is being edited they act on its selected characters
    // (#1377).
    let can_copy = if app.editing_text() {
        app.text_selection_active()
    } else {
        has || guides_picked
    };
    if item(ui, "menu.edit.cut", "Ctrl+X", can_copy) {
        app.cut();
    }
    if item(ui, "menu.edit.copy", "Ctrl+C", can_copy) {
        app.copy_with_system();
    }
    if item(ui, "menu.edit.copy_properties_from", "Ctrl+Shift+A", has) {
        app.open_copy_properties();
    }
    // Copy Fill From (#4492): as the Interactive Fill bar's button, and a
    // menu command can take a shortcut of the user's.
    if item(ui, "menu.edit.copy_fill_from", "", has) {
        app.start_copy_fill();
    }
    if item(ui, "menu.edit.copy_visible_area", "", app.drawing_shown()) {
        app.copy_visible_area();
    }
    // The objects without their effects (#6628); no shortcut of its own.
    if item_described(ui, "menu.edit.copy_without_effects", "", has && !app.editing_text()) {
        app.copy_without_effects();
    }
    sep(ui);
    if item(ui, "menu.edit.paste", "Ctrl+V", true) {
        app.paste_any();
    }
    // Offered like Paste: what another program copied pastes too, and
    // the system clipboard is not read every frame to tell.
    if item(ui, "menu.edit.paste_in_view", "Ctrl+Shift+V", true) {
        app.paste_in_view();
    }
    // Centred where the pointer last was over the drawing, so a shortcut
    // can be given to it in Options > Shortcuts (#4717).
    if item(ui, "menu.edit.paste_at_pointer", "", true) {
        app.paste_at_last_pointer();
    }
    // Pasted just in front of the topmost selected object (#3673).
    if item(ui, "menu.edit.paste_above_selection", "", true) {
        app.paste_above_selection();
    }
    if item(ui, "menu.edit.paste_special", "", true) {
        app.dialog = Dialog::PasteSpecial(Default::default());
    }
    sep(ui);
    if app.editing_text() {
        // The selected characters, as the Delete key does.
        if item(
            ui,
            "menu.edit.delete",
            "Delete",
            app.text_selection_active(),
        ) {
            app.text_delete_forward();
        }
    } else if item(
        ui,
        "menu.edit.delete",
        "Delete",
        has || app.nodes_chosen() || guides_picked,
    ) {
        // With the Shape tool and nodes chosen: the nodes, not the
        // object they belong to (#1982); guidelines picked and no
        // objects: the guidelines, as the Delete key does (#6827).
        app.delete_command();
    }
    if item(ui, "menu.edit.delete_unselected", "Ctrl+Delete", has && !app.editing_text()) {
        app.delete_unselected();
    }
    sep(ui);
    // Guidelines selected (no objects) duplicate too.
    if item(ui, "menu.edit.duplicate", "Ctrl+D", has || guides_picked) {
        app.duplicate_again();
    }
    access::next_row_key('n');
    if item(ui, "menu.edit.clone", "", app.can_clone()) {
        app.clone_selection();
    }
    sep(ui);
    sub(ui, "menu.edit.select_all", |ui| {
        if item(ui, "menu.edit.select_all_objects", "Ctrl+A", true) {
            app.select_all();
        }
        if item(ui, "menu.edit.select_all_text", "", true) {
            app.select_all_text(false);
        }
        if item(ui, "menu.edit.select_all_guidelines", "", true) {
            app.select_all_guides();
        }
        if item(ui, "menu.edit.select_all_nodes", "", has) {
            app.select_all_nodes();
        }
    });
    // Selection commands, each one undo step (#2002).
    if item(
        ui,
        "menu.edit.invert_selection",
        "Ctrl+Shift+I",
        app.has_document(),
    ) {
        app.invert_selection();
    }
    sub(ui, "menu.edit.select_similar", |ui| {
        for how in crate::select_similar::Similar::ALL {
            if item(ui, how.key(), "", has) {
                app.select_similar(how);
            }
        }
        crate::select_similar::tolerance_row(ui, &mut app.settings.similar_tolerance);
    });
    if item(ui, "docker.select_same", "", app.has_document()) {
        app.open_docker(DockerTab::SelectSame);
    }
    sep(ui);
    if item(ui, "menu.edit.find_and_replace", "Ctrl+F", true) {
        app.show_dockers = true;
        app.docker_tab = DockerTab::FindReplace;
    }
    if item(ui, "menu.edit.step_and_repeat", "Ctrl+Shift+D", has) {
        app.show_dockers = true;
        app.docker_tab = DockerTab::StepAndRepeat;
    }
}

fn view_menu(app: &mut App, ui: &mut Ui) {
    // How the drawing is shown, in one submenu (#4565).
    sub(ui, "menu.view.quality", |ui| {
        for (key, mode) in [
            ("menu.view.wireframe", crate::app::ViewMode::Wireframe),
            ("menu.view.normal", crate::app::ViewMode::Normal),
            ("menu.view.enhanced", crate::app::ViewMode::Enhanced),
            ("menu.view.pixels", crate::app::ViewMode::Pixels),
        ] {
            if radio(ui, key, "", app.view_mode == mode) {
                app.view_mode = mode;
                app.wireframe = mode == crate::app::ViewMode::Wireframe;
            }
        }
        // Wireframe and Smooth back and forth with one key of one's own
        // (#4077).
        if item(ui, "menu.view.toggle_wireframe", "", true) {
            app.toggle_wireframe_view();
        }
    });
    // Right after the view modes, where the report asks for it (#615).
    if check(ui, "menu.view.mask_outside_page", "", app.mask_outside_page) {
        app.mask_outside_page = !app.mask_outside_page;
    }
    sep(ui);
    if item(ui, "menu.view.fullscreen_preview", "F9", true) {
        super::preview::begin(app, ui.ctx(), false);
    }
    if item(
        ui,
        "menu.view.preview_selected_only",
        "",
        !app.selection.is_empty(),
    ) {
        super::preview::begin(app, ui.ctx(), true);
    }
    if check(ui, "menu.view.page_sorter", "", app.page_sorter) {
        app.set_page_sorter(!app.page_sorter);
    }
    if check(ui, "menu.view.multipage", "", app.multipage) {
        app.set_multipage(!app.multipage);
    }
    // Which pages the Multipage View shows (#1440).
    if item(ui, "menu.view.multipage_pages", "", app.has_document()) {
        app.dialog = app.multipage_pages_dialog();
    }
    if check(
        ui,
        "menu.view.draw_in_perspective",
        "",
        app.perspective.is_some(),
    ) {
        app.toggle_perspective_drawing();
    }
    sep(ui);
    if item(ui, "menu.view.zoom_in", "Ctrl++", true) {
        app.zoom_step(true);
    }
    if item(ui, "menu.view.zoom_out", "Ctrl+-", true) {
        app.zoom_step(false);
    }
    if item(ui, "menu.view.zoom_to_fit", "F4", true) {
        app.zoom_to_fit();
    }
    // Real size: the zoom box's 100%, as a command a key can be given
    // in Options > Customization > Commands (#3103).
    if item(ui, "menu.view.zoom_1to1", "", true) {
        app.set_zoom_percent(100.0);
    }
    // The Zoom bar's buttons as commands, listed for Options >
    // Customization > Commands so each can take a key (#4727); the menu
    // itself does not show them.
    if invoke::active() {
        if item(ui, "menu.view.zoom_to_selected", "", true) {
            app.zoom_to_selection();
        }
        if item(ui, "menu.view.zoom_to_page", "", true) {
            app.zoom_to_page();
        }
        if item(ui, "menu.view.zoom_to_page_width", "", true) {
            app.zoom_to_page_width();
        }
        if item(ui, "menu.view.zoom_to_page_height", "", true) {
            app.zoom_to_page_height();
        }
    }
    // The key held shows the Navigator while it is down (`view_navigator`);
    // the menu row opens it until a click.
    if item(
        ui,
        crate::ui::NAVIGATOR_KEY,
        crate::ui::NAVIGATOR_DEFAULT_KEYS,
        app.has_document(),
    ) {
        app.navigator_pinned = !app.navigator_pinned;
    }
    sep(ui);
    if check(ui, "menu.view.proof_colors", "", app.proof_colors) {
        app.proof_colors = !app.proof_colors;
    }
    if check(
        ui,
        "menu.view.simulate_overprints",
        "",
        app.simulate_overprints,
    ) {
        app.simulate_overprints = !app.simulate_overprints;
        app.raster.borrow_mut().invalidate();
    }
    // One ink at a time in the drawing window, in its colour.
    sub(ui, "menu.view.separations", |ui| {
        if radio(
            ui,
            "menu.view.separations_composite",
            "",
            app.view_plate.is_none(),
        ) {
            app.set_view_plate(None);
        }
        for (i, name) in app.separation_names().into_iter().enumerate() {
            let id = format!("menu.view.separations.{i}");
            if check_label(ui, &name, &id, app.view_plate == Some(i)) {
                app.set_view_plate(Some(i));
            }
        }
    });
    if check(
        ui,
        "menu.view.rasterize_complex_effects",
        "",
        app.rasterize_complex_effects,
    ) {
        app.rasterize_complex_effects = !app.rasterize_complex_effects;
        app.raster.borrow_mut().invalidate();
    }
    sep(ui);
    sub(ui, "menu.view.page", |ui| {
        if check(ui, "menu.view.page_border", "", app.show_page_border) {
            app.show_page_border = !app.show_page_border;
        }
        // Over the drawing instead of under it (#4527).
        if check(ui, "menu.view.page_border_above", "", app.settings.page_border_above) {
            app.settings.page_border_above = !app.settings.page_border_above;
        }
        if check(ui, "menu.view.page_shadow", "", app.show_page_shadow) {
            app.show_page_shadow = !app.show_page_shadow;
        }
        if check(ui, "menu.view.bleed", "", app.show_bleed) {
            app.show_bleed = !app.show_bleed;
        }
        if check(ui, "menu.view.bleed_above", "", app.settings.bleed_above) {
            app.settings.bleed_above = !app.settings.bleed_above;
        }
        if check(ui, "menu.view.printable_area", "", app.show_printable_area) {
            app.show_printable_area = !app.show_printable_area;
        }
    });
    sub(ui, "menu.view.grid", |ui| {
        if check(ui, "menu.view.document_grid", "Ctrl+'", app.show_grid) {
            app.show_grid = !app.show_grid;
        }
        if check(ui, "menu.view.pixel_grid", "", app.show_pixel_grid) {
            app.show_pixel_grid = !app.show_pixel_grid;
        }
        if check(ui, "menu.view.baseline_grid", "", app.show_baseline_grid) {
            app.show_baseline_grid = !app.show_baseline_grid;
        }
    });
    if check(ui, "menu.view.rulers", "Alt+Shift+R", app.show_rulers) {
        app.show_rulers = !app.show_rulers;
    }
    if check(ui, "menu.view.scrollbars", "", app.settings.show_scrollbars) {
        app.settings.show_scrollbars = !app.settings.show_scrollbars;
        app.settings.save();
    }
    if check(ui, "menu.view.guidelines", "Ctrl+;", app.show_guides) {
        app.show_guides = !app.show_guides;
    }
    if check(
        ui,
        "menu.view.alignment_guides",
        "Alt+Shift+A",
        app.snap.alignment_guides,
    ) {
        app.snap.alignment_guides = !app.snap.alignment_guides;
    }
    if check(
        ui,
        "menu.view.dynamic_guides",
        "Alt+Shift+D",
        app.snap.dynamic_guides,
    ) {
        app.snap.dynamic_guides = !app.snap.dynamic_guides;
    }
    sep(ui);
    sub(ui, "menu.view.snap_to", |ui| {
        if check(ui, "menu.view.snap_pixels", "", app.snap.pixels) {
            app.snap.pixels = !app.snap.pixels;
        }
        if check(ui, "menu.view.snap_document_grid", "Ctrl+Y", app.snap.grid) {
            app.snap.grid = !app.snap.grid;
        }
        if check(
            ui,
            "menu.view.snap_baseline_grid",
            "",
            app.snap.baseline_grid,
        ) {
            app.snap.baseline_grid = !app.snap.baseline_grid;
        }
        if check(ui, "menu.view.snap_guidelines", "", app.snap.guides) {
            app.snap.guides = !app.snap.guides;
        }
        if check(ui, "menu.view.snap_objects", "Alt+Z", app.snap.objects) {
            app.snap.objects = !app.snap.objects;
        }
        if check(ui, "menu.view.snap_page", "", app.snap.page) {
            app.snap.page = !app.snap.page;
        }
    });
    if check(ui, "menu.view.snap_off", "Alt+Q", app.snap.off) {
        app.snap.off = !app.snap.off;
    }
}

pub(crate) fn layout_menu(app: &mut App, ui: &mut Ui) {
    if item(ui, "menu.layout.insert_page", "", true) {
        app.dialog = Dialog::InsertPage {
            count: 1,
            after: true,
        };
    }
    if item(ui, "menu.layout.duplicate_page", "", true) {
        app.dialog = Dialog::duplicate_page();
    }
    if item(ui, "menu.layout.rename_page", "", true) {
        let name = app
            .doc()
            .page(app.page)
            .map(|p| p.name.clone())
            .unwrap_or_default();
        app.dialog = Dialog::RenamePage { name };
    }
    if item(ui, "menu.layout.delete_page", "", app.doc().pages.len() > 1) {
        app.ask_delete_page();
    }
    // Every page's objects side by side on the first page (#2098).
    if item(
        ui,
        "menu.layout.gather_pages",
        "",
        app.doc().pages.len() > 1,
    ) {
        app.dialog = Dialog::GatherPages {
            gap: app.units.from_mm(5.0),
            resize: true,
            delete: false,
        };
    }
    if item(ui, "menu.layout.go_to_page", "", true) {
        app.dialog = Dialog::GoToPage {
            page: app.page_index() + 1,
        };
    }
    // Master pages, at the top of the Pages panel (#4733).
    if item(ui, "menu.layout.master_pages", "", true) {
        app.open_docker(DockerTab::Pages);
    }
    // Pages chosen together, then turned, flipped, sized or deleted
    // from the Pages panel (#4739).
    if check(ui, "menu.layout.select_pages", "", app.page_batch.picking) {
        let on = !app.page_batch.picking;
        app.set_page_picking(on);
        app.open_docker(DockerTab::Pages);
    }
    if item(ui, "menu.layout.select_all_pages", "", true) {
        app.choose_all_pages();
        app.open_docker(DockerTab::Pages);
    }
    // The Objects panel's Edit Across Layers, here too so it can take a
    // shortcut of the user's (#4873).
    if check(ui, "menu.layout.edit_across_layers", "", app.settings.edit_across_layers) {
        let on = !app.settings.edit_across_layers;
        crate::ui::objects_docker::set_edit_across_layers(app, on);
    }
    sep(ui);
    sub(ui, "menu.layout.insert_page_number", |ui| {
        for (key, where_) in [
            (
                "menu.layout.page_number_active",
                crate::ops2::PageNumberWhere::Active,
            ),
            (
                "menu.layout.page_number_all",
                crate::ops2::PageNumberWhere::All,
            ),
            (
                "menu.layout.page_number_odd",
                crate::ops2::PageNumberWhere::Odd,
            ),
            (
                "menu.layout.page_number_even",
                crate::ops2::PageNumberWhere::Even,
            ),
        ] {
            if item(ui, key, "", true) {
                app.insert_page_number(where_);
            }
        }
    });
    if item(ui, "menu.layout.page_number_settings", "", true) {
        app.dialog = Dialog::PageNumberSettings;
    }
    sep(ui);
    if item(ui, "menu.layout.switch_orientation", "", true) {
        let s = app.page_size();
        let page = app.page;
        let size = tracedraw_core::geometry::Size::new(s.height, s.width);
        app.resize_pages_about_centre(&[page], size, "Switch Page Orientation");
        app.fit_pending = true;
    }
    sep(ui);
    if item(ui, "menu.layout.document_options", "", true) {
        app.dialog = Dialog::Options;
        app.options_page = crate::ui::dialogs::OptionsPage::DocumentGeneral;
    }
    // A field for the nudge distance, focused at once, so a shortcut of
    // the user's, a number and Enter set it (#4659).
    if item(ui, "menu.layout.nudge_distance", "", true) {
        app.open_nudge_distance();
    }
    if item(ui, "menu.layout.page_size", "", true) {
        app.dialog = crate::ui::dialogs::page_size_dialog(app);
    }
    if item(ui, "menu.layout.page_layout", "", true) {
        app.dialog = Dialog::Options;
        app.options_page = crate::ui::dialogs::OptionsPage::Layout;
    }
    // The space between the pages of the Multipage View.
    sub(ui, "menu.layout.page_spacing", |ui| {
        let now = app.page_spacing();
        for (mm, key) in crate::multipage::SPACING_PRESETS {
            if radio(ui, key, "", (now - mm).abs() < 1e-9) {
                app.set_page_spacing(mm);
            }
        }
        sep(ui);
        if item(ui, "menu.layout.page_spacing_custom", "", true) {
            app.dialog = Dialog::PageSpacing {
                value: app.units.from_mm(now),
            };
        }
    });
    // Facing pages: the pages in spreads, the first page on the right
    // or on the left (#1972, #1660).
    {
        use tracedraw_core::spreads::PageSide;
        let (on, start) = {
            let m = &app.doc().metadata;
            (m.facing_pages, m.facing_start)
        };
        if check(ui, "menu.layout.facing_pages", "", on) {
            app.set_facing_pages(!on, start);
        }
        sub(ui, "menu.layout.facing_start", |ui| {
            for (side, key) in [
                (PageSide::Right, "menu.layout.facing_start_right"),
                (PageSide::Left, "menu.layout.facing_start_left"),
            ] {
                if radio(ui, key, "", on && start == side) {
                    app.set_facing_pages(true, side);
                }
            }
        });
    }
    if item(
        ui,
        "menu.layout.fit_page_selection",
        "",
        !app.selection.is_empty(),
    ) {
        app.fit_page_to_selection();
    }
    if item(
        ui,
        "menu.layout.fit_page_drawing",
        "",
        app.drawing_bounds().is_some(),
    ) {
        app.fit_page_to_drawing();
    }
    if item(ui, "menu.layout.page_background", "", true) {
        app.dialog = Dialog::Options;
        app.options_page = crate::ui::dialogs::OptionsPage::Background;
    }
}

/// The Shape tool's node commands, with their keys (#2001): Object >
/// Nodes, so that they are in Options > Customization > Commands and can
/// take keys of the user's. They work on the chosen nodes with the Shape
/// tool; the keys are also read by the canvas
/// (`App::node_command_key`).
pub(crate) const NODE_COMMANDS: [(&str, &str); 8] = [
    ("menu.object.node_add", "+"),
    ("menu.object.node_join", "Shift+J"),
    ("menu.object.node_break", "Shift+B"),
    ("menu.object.node_to_line", "Shift+L"),
    ("menu.object.node_to_curve", "Shift+U"),
    ("menu.object.node_cusp", "Shift+C"),
    ("menu.object.node_smooth", "Shift+M"),
    ("menu.object.node_symmetrical", "Shift+Y"),
];

/// Object > Nodes: the node commands of the Shape tool's property bar.
fn node_items(app: &mut App, ui: &mut Ui) {
    let has = app.tool == crate::tools::Tool::Shape && !app.node_selection.is_empty();
    for (key, keys) in NODE_COMMANDS {
        let enabled = if key == "menu.object.node_join" {
            has && app.node_selection.len() == 2
        } else {
            has
        };
        if matches!(
            key,
            "menu.object.node_join" | "menu.object.node_to_line" | "menu.object.node_cusp"
        ) {
            sep(ui);
        }
        if item(ui, key, keys, enabled) {
            app.run_node_command(key);
        }
    }
    // With any tool, on the whole of each selected curve.
    sep(ui);
    let every = app.can_add_node_every_segment();
    if item(ui, "menu.object.node_add_every", "", every) {
        app.add_node_every_segment();
    }
}

fn object_menu(app: &mut App, ui: &mut Ui) {
    let has = !app.selection.is_empty();
    let many = app.selection.len() > 1;
    // AI Generate: the docker in each mode, and Remove Background.
    sub(ui, "menu.object.ai_generate", |ui| {
        let doc = app.has_document();
        for (key, mode) in [
            ("menu.object.ai_create_image", crate::ai_image::Mode::Create),
            ("menu.object.ai_remix_image", crate::ai_image::Mode::Remix),
            (
                "menu.object.ai_create_vector",
                crate::ai_image::Mode::Vector,
            ),
            ("menu.object.ai_draw_words", crate::ai_image::Mode::Draw),
        ] {
            if item(ui, key, "", doc) {
                app.ai_image.mode = mode;
                app.ai_image.info = false;
                app.open_ai_generate();
            }
        }
        let cutout =
            app.ai_image_ready() && app.ai_source_bitmap().is_some() && !app.ai_image.busy();
        let tip = app.ai_image_tip();
        if item_tip(
            ui,
            "menu.bitmaps.remove_background",
            "",
            cutout,
            tip.as_deref(),
        ) {
            app.ai_remove_background();
        }
    });
    sub(ui, "menu.object.create", |ui| {
        if item(
            ui,
            "menu.object.create_arrowhead",
            "",
            app.selection.len() == 1,
        ) {
            app.create_arrowhead_from_selection();
        }
        // Pattern Fill asks whether the pattern is vector or bitmap.
        if item(
            ui,
            "menu.object.create_pattern",
            "",
            !app.selection.is_empty(),
        ) {
            app.dialog = Dialog::CreatePattern { vector: true };
        }
        // The selection's outline as a shape of the Common Shapes tool's
        // own set (#481, #782).
        if item(
            ui,
            "menu.object.add_common_shape",
            "",
            !app.selection.is_empty(),
        ) {
            app.add_selection_as_common_shape();
        }
        // Patterns, line art, iso blocks and cone templates from
        // settings (#3412, #3413).
        if check(
            ui,
            "menu.object.shape_generator",
            "",
            effect_docker_open(app, DockerTab::ShapeGenerator),
        ) {
            app.open_docker(DockerTab::ShapeGenerator);
        }
        // A Cartesian plane with the curves of formulas, or figures
        // from their measures.
        if check(
            ui,
            "menu.object.math_shapes",
            "",
            effect_docker_open(app, DockerTab::MathShapes),
        ) {
            app.open_docker(DockerTab::MathShapes);
        }
    });
    sub(ui, "menu.object.insert", |ui| {
        if item(ui, "menu.object.insert_barcode", "", true) {
            app.dialog = Dialog::Barcode(Default::default());
        }
        // A formula; with one selected, the same item edits it (#2183).
        if item(ui, "menu.object.insert_formula", "", true) {
            app.open_formula_dialog();
        }
        if item(ui, "menu.object.insert_flare", "", true) {
            app.open_flare_dialog();
        }
        // A year or a month of days as tables (#4662).
        if item(ui, "menu.object.insert_calendar", "", true) {
            app.open_calendar_dialog();
        }
        // Burst or speed lines as one curve (#4850).
        if item(ui, "menu.object.insert_impact", "", true) {
            app.open_impact_dialog();
        }
        // Numbered or random codes on optional shapes (#4445).
        if item(ui, "menu.object.insert_serials", "", true) {
            app.open_serials_dialog();
        }
        // A chart from a table typed or pasted; with one selected, the
        // same item edits it.
        if item(ui, "menu.object.insert_chart", "", true) {
            app.open_chart_dialog();
        }
        if item(ui, "menu.object.insert_qr", "", true) {
            app.insert_qr_code();
            // Its settings are edited in Properties.
            app.show_dockers = true;
            app.docker_tab = DockerTab::Properties;
        }
        // Rectangles and circles from a CSV or Excel list of sizes (#4270).
        if item(ui, "menu.object.insert_table_shapes", "", true) {
            app.dialog = Dialog::TableShapes(Box::new(crate::table_shapes::TableShapes {
                gap_mm: 5.0,
                ..Default::default()
            }));
        }
        if item(ui, "menu.object.insert_page_number", "", true) {
            app.insert_page_number(crate::ops2::PageNumberWhere::Active);
        }
        // Programs added once, each opened with one click; what they
        // make comes in through the clipboard or a file (#1025).
        sub(ui, "menu.object.insert_object", |ui| {
            if crate::insert_object::OFFERED {
                let apps = app.settings.object_apps.clone();
                for (i, a) in apps.iter().enumerate() {
                    if item_label(ui, &a.name, "", true) {
                        app.open_object_app(i);
                    }
                }
                if !apps.is_empty() {
                    sep(ui);
                }
            }
            if item(ui, "menu.object.insert_object_file", "", true) {
                app.import();
            }
            if crate::insert_object::OFFERED {
                if item(ui, "menu.object.insert_object_embed", "", true) {
                    app.embed_file();
                }
                let embedded = app.selected_embedded();
                if item(ui, "menu.object.embedded_open", "", embedded.is_some()) {
                    if let Some(id) = embedded {
                        app.open_embedded(id);
                    }
                }
                if item(ui, "menu.object.embedded_save_as", "", embedded.is_some()) {
                    if let Some(id) = embedded {
                        app.save_embedded_as(id);
                    }
                }
            }
            if crate::insert_object::OFFERED {
                sep(ui);
                if item(ui, "menu.object.insert_object_add", "", true) {
                    app.add_object_app();
                }
                let on = app.settings.object_apps_insert_saved;
                if check(ui, "menu.object.insert_object_saved", "", on) {
                    app.settings.object_apps_insert_saved = !on;
                    app.settings.save();
                }
                let apps = app.settings.object_apps.clone();
                sub_if(
                    ui,
                    "menu.object.insert_object_remove",
                    !apps.is_empty(),
                    |ui| {
                        for (i, a) in apps.iter().enumerate() {
                            if item_label(ui, &a.name, "", true) {
                                app.remove_object_app(i);
                            }
                        }
                    },
                );
            }
        });
        let has = !app.selection.is_empty();
        if item(ui, "menu.object.add_dimensions", "", has) {
            app.add_dimensions(false);
        }
        if item(ui, "menu.object.add_dimensions_each", "", has) {
            app.add_dimensions(true);
        }
    });
    sep(ui);
    sub(ui, "menu.object.clip_frame", |ui| {
        let is_clip = app
            .selected_shapes()
            .iter()
            .any(|s| matches!(s.kind, ShapeKind::ClipFrame { .. }));
        if item(ui, "menu.object.clip_frame_place_inside", "", has) {
            app.pending_clip_frame = true;
            app.status = tr("status.click_frame");
        }
        if item(ui, "menu.object.clip_frame_extract", "", is_clip) {
            app.extract_clip_contents();
        }
        // Only the selected objects of the contents (#5617).
        if item(
            ui,
            "menu.object.clip_frame_extract_selected",
            "",
            app.can_extract_selected_from_clip(),
        ) {
            app.extract_selected_from_clip();
        }
        // The contents of another clip frame copied into the selected
        // objects (D#4221).
        if item(ui, "menu.object.clip_frame_copy_from", "", has) {
            app.start_copy_clip_contents();
        }
        // Pictures in a grid of clip frames cut to a shape (#4903).
        if item(ui, "menu.object.photo_collage", "", app.can_collage()) {
            app.open_collage_dialog();
        }
        // The right-click menu's Frame Type > No Frame, here so it can
        // take a shortcut (#4132): empty clip frames become their objects.
        if item(
            ui,
            "menu.object.clip_frame_none",
            "",
            !app.empty_clip_frames().is_empty(),
        ) {
            app.frames_to_objects();
        }
        // And Frame Type > Empty Clip Frame, so the menu turns the
        // selected objects into frames too (#4859).
        if item(
            ui,
            "context.frame_empty_clip_frame",
            "",
            !app.framable().is_empty(),
        ) {
            app.objects_to_clip_frames();
        }
        // Walked for the list of commands (Options > Customization >
        // Commands) both rows count, so each can take a shortcut (#1148).
        let editing = app.clip_frame_edit.is_some();
        // A symbol being edited finishes from the Symbol menu.
        let clip_editing = app.editing_clip_contents();
        if (clip_editing || invoke::active())
            && item(
                ui,
                "menu.object.clip_frame_finish",
                CLIP_EDIT_KEY,
                clip_editing,
            )
        {
            app.finish_clip_frame_edit();
        }
        // A clip frame among the contents being edited is edited inside
        // the one round it (#4110).
        let edited = app.clip_frame_edit.as_ref().map(|(f, _)| *f);
        let inner = (clip_editing || app.symbol_edit.is_some())
            && app.selected_shapes().iter().any(|s| {
                matches!(s.kind, ShapeKind::ClipFrame { .. }) && Some(s.id) != edited
            });
        if (!editing || inner || invoke::active())
            && item(
                ui,
                "menu.object.clip_frame_edit",
                CLIP_EDIT_KEY,
                is_clip && (!editing || inner),
            )
        {
            app.edit_clip_frame();
        }
        let locked = app
            .selected_shapes()
            .iter()
            .filter(|s| matches!(s.kind, ShapeKind::ClipFrame { .. }))
            .all(|s| app.clip_frame_locked(s.id));
        if check(ui, "menu.object.clip_frame_lock", "", is_clip && locked) && is_clip {
            app.toggle_clip_frame_lock();
        }
        // The clip bar's Fit Contents choices, here so they can take
        // shortcuts (#1299); each selected frame fits its own contents.
        sep(ui);
        for (key, mode) in CLIP_FIT_ROWS {
            if item(ui, key, "", is_clip && !editing) {
                let clips: Vec<_> = app.selected_shapes().iter().map(|s| s.id).collect();
                app.fit_clips_contents(&clips, mode);
            }
        }
        sep(ui);
        let masks: Vec<_> = app
            .selected_shapes()
            .iter()
            .filter(|s| matches!(s.kind, ShapeKind::ClipFrame { .. }))
            .map(|s| s.opacity_mask)
            .collect();
        let masked = !masks.is_empty() && masks.iter().all(|m| m.is_some());
        if check(ui, "menu.object.clip_frame_opacity_mask", "", masked) && is_clip {
            app.set_opacity_masks(!masked, false);
        }
        let inverted = masked && masks.iter().all(|m| m.is_some_and(|m| m.invert));
        if check(ui, "menu.object.clip_frame_invert_mask", "", inverted) && masked {
            app.set_opacity_masks(true, !inverted);
        }
    });
    sub(ui, "menu.object.symmetry", |ui| {
        let has_sym = app.selected_symmetry().is_some();
        let editing = app.symmetry_edit.is_some();
        if item(
            ui,
            "menu.object.symmetry_create",
            "Alt+S",
            !has_sym && !editing,
        ) {
            app.create_symmetry();
        }
        if item(
            ui,
            "menu.object.symmetry_edit",
            "Alt+E",
            has_sym && !editing,
        ) {
            app.edit_symmetry();
        }
        if item(ui, "menu.object.symmetry_finish", "Alt+Shift+E", editing) {
            app.finish_symmetry_edit();
        }
        if item(ui, "menu.object.symmetry_remove", "Alt+Shift+S", has_sym) {
            app.remove_symmetry();
        }
        if item(ui, "menu.object.symmetry_break", "Alt+X", has_sym) {
            app.break_symmetry_link();
        }
    });
    sub(ui, "menu.object.symbol", |ui| {
        let has_symbols = !app.doc().symbols.is_empty();
        let has_instance = app
            .selected_shapes()
            .iter()
            .any(|s| matches!(s.kind, ShapeKind::SymbolInstance { .. }));
        if item(ui, "menu.object.symbol_new", "", has) {
            app.create_symbol_and_name();
        }
        // The selected object and its copies all over the drawing become
        // instances of one symbol: edit one, they all change.
        if item(
            ui,
            "menu.object.symbol_from_copies",
            "",
            app.can_symbol_from_copies(),
        ) {
            app.symbol_from_copies();
        }
        if item(ui, "menu.object.symbol_insert", "", has_symbols) {
            let last = app.doc().symbols.len().saturating_sub(1);
            app.insert_symbol_instance(last);
        }
        // Edit Symbol and Finish Editing Symbol take turns (#1980); both
        // rows count for the list of commands.
        let editing_symbol = app.symbol_edit_index().is_some();
        let one_instance = app.selected_symbol_instance();
        if (!editing_symbol || invoke::active())
            && item(
                ui,
                "menu.object.symbol_edit",
                "",
                one_instance.is_some() && app.clip_frame_edit.is_none(),
            )
        {
            if let Some(id) = one_instance {
                app.edit_symbol_instance(id);
            }
        }
        if (editing_symbol || invoke::active())
            && item(ui, "menu.object.symbol_finish", "", editing_symbol)
        {
            app.finish_clip_frame_edit();
        }
        if item(ui, "menu.object.symbol_revert", "", has_instance) {
            app.revert_symbol_instances();
        }
        // Corners that keep their size when an instance is stretched.
        if item(
            ui,
            "menu.object.symbol_stretch_zones",
            "",
            app.can_edit_stretch_zones(),
        ) {
            app.open_stretch_zones_dialog();
        }
        if item(ui, "menu.object.symbol_manager", "Ctrl+F3", true) {
            app.show_dockers = true;
            app.docker_tab = DockerTab::Symbols;
        }
    });
    todo_sub(ui, "menu.object.rollover");
    sep(ui);
    sub(ui, "menu.object.transformations", |ui| {
        use crate::app::TransformTab;
        for (key, shortcut, tab) in [
            ("menu.object.tf_position", "Alt+F7", TransformTab::Position),
            ("menu.object.tf_rotate", "Alt+F8", TransformTab::Rotate),
            ("menu.object.tf_scale", "Alt+F9", TransformTab::Scale),
            ("menu.object.tf_size", "Alt+F10", TransformTab::Size),
            ("menu.object.tf_skew", "", TransformTab::Skew),
        ] {
            if item(ui, key, shortcut, true) {
                crate::ui::transform_docker::open(app, tab, false);
            }
        }
        // The property bar's two mirror buttons as commands, so a
        // shortcut can be given to them (#2622).
        sep(ui);
        if item(ui, "menu.object.mirror_h", "", has) {
            app.mirror(true);
        }
        if item(ui, "menu.object.mirror_v", "", has) {
            app.mirror(false);
        }
        // A base line on the selection turned to a target line's angle
        // (#2870).
        if item(ui, "menu.object.rotate_by_lines", "", has) {
            app.start_rotate_by_lines();
        }
        // Each object by the same (or random) amounts about its own centre.
        if item(ui, "menu.object.transform_each", "", has) {
            app.open_transform_each();
        }
        // The width and height typed in a small box; a shortcut can be
        // given to it in Customization (#3799).
        if item(ui, "menu.object.object_size", "", has) {
            if let Some(d) = crate::ui::dialogs::object_size_dialog(app) {
                app.dialog = d;
            }
        }
        // Scale the selection, or everything on the page, to fill the
        // page (#6181).
        if item(ui, "menu.object.fit_to_page", "", has) {
            app.fit_to_page(false);
        }
        if item(ui, "menu.object.fit_all_to_page", "", true) {
            app.fit_to_page(true);
        }
    });
    if item(ui, "menu.object.clear_transformations", "", has) {
        app.clear_transformations();
    }
    sep(ui);
    // Copying, cloning and clearing effects, in one submenu (#4565).
    sub(ui, "menu.object.effect_group", |ui| {
        sub(ui, "menu.object.copy_effect", |ui| {
            use crate::copy_effect::CopyKind;
            for kind in [CopyKind::Shadow, CopyKind::Transparency] {
                if item(ui, kind.key(), "", has) {
                    app.pending_copy_effect = Some(kind);
                    app.status = tr("status.click_source_object");
                }
            }
            if item(ui, "menu.object.copy_envelope_from", "", has) {
                app.start_copy_envelope();
            }
            // The top object's outline as the others' envelope.
            if item(
                ui,
                "menu.object.envelope_from_top",
                "",
                app.selection.len() >= 2,
            ) {
                app.envelope_from_top_object();
            }
            for kind in CopyKind::LIVE {
                if item(ui, kind.key(), "", has) {
                    app.pending_copy_effect = Some(kind);
                    app.status = tr("status.click_source_object");
                }
            }
        });
        sub(ui, "menu.object.clone_effect", |ui| {
            if item(ui, "menu.object.clone_shadow_from", "", has) {
                app.pending_clone_effect = Some(crate::app::EffectKind::Shadow);
                app.status = tr("status.click_source_object");
            }
            if item(ui, "menu.object.clone_transparency_from", "", has) {
                app.pending_clone_effect = Some(crate::app::EffectKind::Transparency);
                app.status = tr("status.click_source_object");
            }
        });
        if item(ui, "menu.object.clear_effect", "", has) {
            app.clear_effects();
        }
    });
    // The transparency commands, in one submenu (#4565).
    sub(ui, "menu.object.transparency_group", |ui| {
        // Commands a shortcut can be given to (#3622).
        if item(ui, "menu.object.transparency_apply", "", has) {
            app.apply_uniform_transparency();
        }
        if item(
            ui,
            "menu.object.transparency_remove",
            "",
            app.can_clear_transparency(),
        ) {
            app.clear_transparency();
        }
        if item(
            ui,
            "menu.object.flatten_transparency",
            "",
            app.can_clear_transparency(),
        ) {
            app.flatten_transparency();
        }
    });
    sep(ui);
    sub(ui, "menu.object.align_distribute", |ui| {
        use crate::ops::{Align, Distribute};
        for (key, shortcut, a) in [
            ("menu.object.align_left", "L", Align::Left),
            ("menu.object.align_right", "R", Align::Right),
            ("menu.object.align_top", "T", Align::Top),
            ("menu.object.align_bottom", "B", Align::Bottom),
            ("menu.object.align_centers_h", "E", Align::CenterH),
            ("menu.object.align_centers_v", "C", Align::CenterV),
            ("menu.object.center_to_page", "P", Align::CenterPage),
        ] {
            if item(ui, key, shortcut, has) {
                app.align(a);
            }
        }
        // Centre on the page across or down only, so each can take a
        // shortcut (#3752).
        for (key, horizontal) in [
            ("menu.object.center_to_page_h", true),
            ("menu.object.center_to_page_v", false),
        ] {
            if item(ui, key, "", has) {
                app.center_to_page_axis(horizontal);
            }
        }
        sep(ui);
        // The eight Distribute rows wait in a submenu of their own, so
        // the align rows people use most are not lost among them (#4571).
        sub(ui, "menu.object.distribute", |ui| {
            let three = app.selection.len() >= 3;
            for (key, shortcut, d) in [
                ("menu.object.distribute_left", "Shift+L", Distribute::Left),
                (
                    "menu.object.distribute_centers_h",
                    "Shift+E",
                    Distribute::CentersH,
                ),
                (
                    "menu.object.distribute_spacing_h",
                    "Shift+P",
                    Distribute::SpacingH,
                ),
                ("menu.object.distribute_right", "Shift+R", Distribute::Right),
                ("menu.object.distribute_top", "Shift+T", Distribute::Top),
                (
                    "menu.object.distribute_centers_v",
                    "Shift+C",
                    Distribute::CentersV,
                ),
                (
                    "menu.object.distribute_spacing_v",
                    "Shift+A",
                    Distribute::SpacingV,
                ),
                (
                    "menu.object.distribute_bottom",
                    "Shift+B",
                    Distribute::Bottom,
                ),
            ] {
                if item(ui, key, shortcut, three) {
                    app.distribute(d);
                }
            }
        });
        if item(ui, "menu.object.arrange_in_grid", "", app.selection.len() >= 2) {
            let n = app.selection.len();
            app.dialog = Dialog::ArrangeGrid {
                columns: (n as f64).sqrt().ceil().max(1.0) as usize,
                gap_x: app.units.from_mm(2.0),
                gap_y: app.units.from_mm(2.0),
                by_position: false,
                compact: false,
                align_x: 1,
                align_y: 1,
            };
        }
        // The smaller of two objects copied all over the inside of the
        // larger, the copies counted (#3834).
        if item(ui, "menu.object.fill_with_copies", "", app.selection.len() == 2) {
            app.dialog = Dialog::FillWithCopies {
                gap_x: app.units.from_mm(2.0),
                gap_y: app.units.from_mm(2.0),
                stagger: false,
                margin: 0.0,
            };
        }
        sep(ui);
        if item(ui, "menu.object.align_distribute_docker", "", true) {
            app.show_dockers = true;
            app.docker_tab = DockerTab::AlignDistribute;
        }
    });
    if item(ui, "menu.object.fit_objects_to_path", "", true) {
        app.open_docker(crate::app::DockerTab::FitToPath);
    }
    sub(ui, "menu.object.order", |ui| {
        if item(ui, "menu.object.to_front_of_page", "Ctrl+Home", has) {
            app.order_page(true);
        }
        if item(ui, "menu.object.to_back_of_page", "Ctrl+End", has) {
            app.order_page(false);
        }
        if item(ui, "menu.object.to_front_of_layer", "Shift+PgUp", has) {
            app.order(0);
        }
        if item(ui, "menu.object.to_back_of_layer", "Shift+PgDn", has) {
            app.order(3);
        }
        if item(ui, "menu.object.forward_one", "Ctrl+PgUp", has) {
            app.order(1);
        }
        if item(ui, "menu.object.back_one", "Ctrl+PgDn", has) {
            app.order(2);
        }
        if item(ui, "menu.object.in_front_of", "", has) {
            app.pending_order = Some(true);
            app.status = tr("status.click_reference_object");
        }
        if item(ui, "menu.object.behind", "", has) {
            app.pending_order = Some(false);
            app.status = tr("status.click_reference_object");
        }
        if item(ui, "menu.object.reverse_order", "", many) {
            app.reverse_order();
        }
        // Crossing objects passing over and under in turn.
        if item(ui, "menu.object.weave", "", many && app.can_weave()) {
            app.weave();
        }
    });
    sub(ui, "menu.object.group", |ui| {
        if item(ui, "menu.object.group_group", "Ctrl+G", app.can_group()) {
            app.group_selection();
        }
        if item(ui, "menu.object.group_ungroup", "Ctrl+U", has) {
            app.ungroup_selection();
        }
        if item(ui, "menu.object.group_ungroup_all", "", has) {
            app.ungroup_all();
        }
        // Objects into a group, or out of one, without ungrouping (#5718).
        if item(ui, "menu.object.add_to_group", "", app.can_add_to_group()) {
            app.add_to_group();
        }
        if item(ui, "menu.object.extract_from_group", "", app.can_extract_from_group()) {
            app.extract_from_group();
        }
        // How the selected groups put their members together.
        let looks: Vec<_> = app
            .selected_shapes()
            .iter()
            .filter(|s| matches!(s.kind, ShapeKind::Group { .. }))
            .map(|s| s.group_look.unwrap_or_default())
            .collect();
        let any_group = !looks.is_empty();
        let as_one = any_group && looks.iter().all(|l| l.as_one);
        if check(ui, "menu.object.group_as_one", "", as_one) && any_group {
            app.set_group_looks(Some(!as_one), None);
        }
        let knockout = any_group && looks.iter().all(|l| l.knockout);
        if check(ui, "menu.object.group_knockout", "", knockout) && any_group {
            app.set_group_looks(None, Some(!knockout));
        }
    });
    sep(ui);
    sub(ui, "menu.object.hide", |ui| {
        if item(ui, "menu.object.hide_object", "", has) {
            app.set_visible(false);
        }
        if item(ui, "menu.object.show_all", "", true) {
            app.show_all();
        }
    });
    sub(ui, "menu.object.lock", |ui| {
        if item(ui, "menu.object.lock_object", "", has) {
            app.set_locked(true);
        }
        if item(ui, "menu.object.unlock_object", "", has) {
            app.set_locked(false);
        }
        if item(ui, "menu.object.unlock_all", "", true) {
            app.unlock_all();
        }
    });
    sep(ui);
    sub(ui, "menu.object.shaping", |ui| {
        use crate::ops::Shaping;
        for (key, op, need_two) in [
            ("menu.object.weld", Shaping::Weld, true),
            ("menu.object.trim", Shaping::Trim, true),
            ("menu.object.intersect", Shaping::Intersect, true),
            ("menu.object.simplify", Shaping::Simplify, false),
            (
                "menu.object.front_minus_back",
                Shaping::FrontMinusBack,
                true,
            ),
            (
                "menu.object.back_minus_front",
                Shaping::BackMinusFront,
                true,
            ),
            ("menu.object.boundary", Shaping::Boundary, false),
        ] {
            let on = if need_two { app.shaping_ready(op) } else { has };
            if item(ui, key, "", on) {
                app.shaping(op);
            }
        }
        // A white ink object under the selection, for dark garments
        // and film (#5584).
        if item(ui, "menu.object.white_underbase", "", has) && app.white_underbase(crate::underbase::CHOKE_MM) {
            app.status = crate::i18n::tr("menu.object.white_underbase_done");
        }
        sep(ui);
        // Pieces of overlapping objects, and the live combine.
        for op in crate::pieces::Pieces::ALL {
            if item(ui, op.key(), "", app.pieces_ready(op)) {
                app.pieces(op);
            }
        }
        // Combine Live in each mode (#4266): the objects stay, editable,
        // and the group draws as the one curve the mode makes.
        let can_live = app.combine_live_ready();
        sub(ui, "menu.object.combine_live", |ui| {
            use tracedraw_core::shaping::CombineMode as M;
            for (key, mode) in [
                ("menu.object.weld", M::Weld),
                ("menu.object.back_minus_front", M::BackMinusFront),
                ("menu.object.front_minus_back", M::FrontMinusBack),
                ("menu.object.intersect", M::Intersect),
                ("menu.object.exclude", M::Exclude),
            ] {
                if item(ui, key, "", can_live) {
                    app.combine_live_as(mode);
                }
            }
        });
        sep(ui);
        if item(ui, "menu.object.cut_below", "", app.cut_below_ready()) {
            app.cut_objects_below();
        }
        if item(ui, "menu.object.cut_grid", "", app.grid_cut_ready()) {
            app.grid_cut.open = true;
        }
        if item(ui, "menu.object.cut_sectors", "", app.sector_cut_ready()) {
            app.sector_cut.open = true;
        }
        if item(ui, "menu.object.remove_strays", "", true) {
            app.remove_strays();
        }
        sep(ui);
        if item(ui, "menu.object.shaping_docker", "", true) {
            app.show_dockers = true;
            app.docker_tab = DockerTab::Shaping;
        }
    });
    if item(ui, "menu.object.combine", "Ctrl+L", many) {
        app.combine();
    }
    // Break Apart, or the drop shadow's or effect group's version of it.
    let label = app.break_apart_label();
    if item(ui, label, "Ctrl+K", has) {
        app.break_apart();
    }
    // The holes stay in the parts around them (#3700).
    if label == "menu.object.break_apart"
        && item(ui, "menu.object.break_apart_keep_holes", "", has)
    {
        app.break_apart_keep_holes();
    }
    if item(ui, "menu.object.add_perspective", "", has) {
        app.add_perspective();
    }
    sep(ui);
    // What the selection can be turned into, in one submenu (#4565).
    sub(ui, "menu.object.convert", |ui| {
        if item(
            ui,
            "menu.object.convert_to_curves",
            "Ctrl+Q",
            app.can_convert_to_curves(),
        ) {
            app.convert_to_curves();
        }
        // A curve that runs round an ellipse becomes one again (#4214).
        if item(
            ui,
            "menu.object.convert_to_ellipse",
            "",
            app.can_convert_to_ellipse(),
        ) {
            app.convert_to_ellipse();
        }
        if item(ui, "menu.object.convert_to_bitmap", "", has) {
            app.dialog = Dialog::ConvertToBitmap(Default::default());
        }
        if item(
            ui,
            "menu.object.convert_outline_to_object",
            "Ctrl+Shift+Q",
            has,
        ) {
            app.convert_outline_to_object();
        }
        // The selected objects become guidelines along their sides (#3954).
        if item(
            ui,
            "menu.object.convert_to_guidelines",
            "",
            app.can_convert_to_guides(),
        ) {
            app.convert_to_guides();
        }
        // The same guidelines, the objects kept (#4459).
        if item(
            ui,
            "menu.object.add_guidelines",
            "",
            app.can_convert_to_guides(),
        ) {
            app.add_guides_from_selection();
        }
    });
    // The fill and outline commands, in one submenu (#4565).
    sub(ui, "menu.object.fill_outline", |ui| {
        // A new outline at a typed distance outside or inside the selected
        // objects (#2622).
        if item(ui, "menu.object.outline_offset", "", has) {
            app.dialog = Dialog::OutlineOffset {
                distance: app.units.from_mm(app.outline_offset_mm),
                outside: true,
                join: app.outline_offset_join,
                steps: app.outline_offset_steps.max(1),
            };
        }
        // The outline one step wider or narrower, for a key of one's own
        // (#2905).
        if item(ui, "menu.object.outline_thicker", "", has) {
            app.step_outline_width(true);
        }
        if item(ui, "menu.object.outline_thinner", "", has) {
            app.step_outline_width(false);
        }
        // The fill and outline windows, so a key of one's own opens them on
        // the selection's colour (#4089).
        if item(ui, "menu.object.edit_fill", "", true) {
            app.open_edit_fill();
        }
        if item(ui, "menu.object.outline_pen", "", true) {
            app.open_outline_pen();
        }
    });
    if item(ui, "menu.object.join_curves", "", true) {
        app.show_dockers = true;
        app.docker_tab = crate::app::DockerTab::JoinCurves;
    }
    sub(ui, "menu.object.nodes", |ui| node_items(app, ui));
    sep(ui);
    // The overprint switches, in one submenu (#4565).
    sub(ui, "menu.object.overprint", |ui| {
        let has_fill = app
            .selected_shapes()
            .iter()
            .any(|s| !matches!(s.fill, tracedraw_core::Fill::None));
        if check(
            ui,
            "menu.object.overprint_fill",
            "",
            app.selected_shapes().iter().any(|s| s.overprint_fill),
        ) {
            app.toggle_overprint(true);
        }
        if check(
            ui,
            "menu.object.overprint_outline",
            "",
            app.selected_shapes().iter().any(|s| s.overprint_outline),
        ) {
            app.toggle_overprint(false);
        }
        let _ = has_fill;
        let has_bitmap = app
            .selected_shapes()
            .iter()
            .any(|s| matches!(s.kind, ShapeKind::Bitmap { .. }));
        if check(
            ui,
            "menu.object.overprint_bitmap",
            "",
            has_bitmap && app.selected_shapes().iter().any(|s| s.overprint_fill),
        ) && has_bitmap
        {
            app.toggle_overprint(true);
        }
    });
    let hinted = has && app.selection.iter().all(|id| app.object_hinted(*id));
    if check(ui, "menu.object.object_hinting", "", hinted) && has {
        app.toggle_object_hinting();
    }
    sep(ui);
    if check(
        ui,
        "menu.object.properties",
        "Alt+Enter",
        effect_docker_open(app, DockerTab::Properties),
    ) {
        app.open_docker(DockerTab::Properties);
    }
    if check(
        ui,
        "menu.object.objects",
        "",
        effect_docker_open(app, DockerTab::Objects),
    ) {
        app.open_docker(DockerTab::Objects);
    }
}

fn effects_menu(app: &mut App, ui: &mut Ui) {
    let has = !app.selection.is_empty();
    let has_bitmap = app
        .selected_shapes()
        .iter()
        .any(|s| matches!(s.kind, ShapeKind::Bitmap { .. }));
    if item(ui, "menu.effects.flatten", "", has) {
        app.flatten_effects();
    }
    // The selected picture's effects on every picture of the drawing
    // (#1551).
    if item(
        ui,
        "menu.effects.all_pages",
        "",
        app.doc().pages.len() > 1 && app.can_apply_effects_to_all_pages(),
    ) {
        app.apply_effects_to_all_pages();
    }
    // Shapes joined live into one outline with rounded necks.
    let can_merge = app.selection.len() >= 2
        || app
            .selected_shapes()
            .first()
            .is_some_and(|s| app.selection.len() == 1 && matches!(s.kind, ShapeKind::Group { .. }));
    if item(ui, "menu.effects.merge_shapes", "", can_merge) {
        app.merge_shapes();
    }
    // A pattern laid along a path and bent with it, live (#4586).
    if item(
        ui,
        "menu.effects.path_pattern",
        "",
        app.selected_path_pattern().is_some() || app.path_pattern_roles().is_some(),
    ) {
        if app.selected_path_pattern().is_some() {
            app.open_docker(crate::app::DockerTab::PathPattern);
        } else {
            app.apply_path_pattern();
        }
    }
    // Pins stuck in the selection and dragged bend it, pictures too
    // (#4804).
    if item(ui, "menu.effects.bend_pins", "", has) {
        app.open_pins_dialog();
    }
    sep(ui);
    // Bitmap effect groups, one submenu for all of them so the menu
    // stays short (#4565).
    sub(ui, "menu.effects.bitmap_effects", |ui| {
        for (key, group) in crate::fx::groups() {
            sub(ui, key, |ui| {
                for fx in group.iter() {
                    let shortcut = match fx.id {
                        "brightness_contrast_intensity" => "Ctrl+B",
                        "color_balance" => "Ctrl+Shift+B",
                        "hue_saturation_lightness" => "Ctrl+Shift+U",
                        _ => "",
                    };
                    // Effects with settings open a dialog, marked "...".
                    let dots = if fx.params.is_empty() && fx.id != "tone_curve" {
                        ""
                    } else {
                        "..."
                    };
                    let label = format!("{}{dots}", tr(&format!("fx.{}", fx.id)));
                    // The row's picture is the effect itself, on a small
                    // landscape (made once, when the menu first shows it).
                    let picture = if invoke::active() {
                        None
                    } else {
                        crate::ui::fx_icons::texture(ui.ctx(), fx.id)
                    };
                    // Bitmaps and vector objects alike (a vector object is
                    // drawn as the picture its effects make of it).
                    if item_picture(ui, &label, shortcut, has_bitmap || has, picture) {
                        crate::ui::effect_dialog::choose_effect(app, fx.id);
                    }
                }
            });
        }
    });
    sep(ui);
    // The effect panels: each opens its docker, checked while its tab is
    // in the docker column.
    for (key, shortcut, tab) in [
        ("menu.effects.layer_effects", "", DockerTab::Effects),
        ("menu.effects.brush_strokes", "", DockerTab::BrushStrokes),
        ("menu.effects.bevel", "", DockerTab::Bevel),
        ("menu.effects.blend", "", DockerTab::Blend),
        ("menu.effects.contour", "Ctrl+F9", DockerTab::Contour),
        ("menu.effects.envelope", "Ctrl+F7", DockerTab::Envelope),
        ("menu.effects.extrude", "", DockerTab::Extrude),
        ("menu.effects.lens", "Alt+F3", DockerTab::Lens),
        ("menu.effects.picture_mosaic", "", DockerTab::PictureMosaic),
        ("menu.effects.vector_mosaic", "", DockerTab::VectorMosaic),
        ("menu.effects.symbol_scatter", "", DockerTab::SymbolScatter),
        ("menu.effects.frame_generator", "", DockerTab::FrameGenerator),
        ("menu.effects.mockup", "", DockerTab::Mockup),
        ("menu.effects.shape3d", "", DockerTab::Shape3d),
    ] {
        if check(ui, key, shortcut, effect_docker_open(app, tab)) {
            app.open_docker(tab);
        }
    }
}

/// A docker's tab is in an open docker column (in front or behind
/// another tab), or floating: what the menus check it for (#3663).
pub(crate) fn effect_docker_open(app: &App, tab: DockerTab) -> bool {
    match app.docker_place(tab) {
        Some(crate::app::DockerPlace::Right) => app.show_dockers,
        Some(crate::app::DockerPlace::Left) => app.show_left_dockers,
        Some(p @ (crate::app::DockerPlace::RightInner | crate::app::DockerPlace::LeftInner)) => {
            app.docker_column(p).2
        }
        Some(crate::app::DockerPlace::Floating) => true,
        // Brought to the front and joining the default column.
        None => app.show_dockers && app.docker_tab == tab,
    }
}

fn bitmaps_menu(app: &mut App, ui: &mut Ui) {
    let has = !app.selection.is_empty();
    let has_bitmap = app
        .selected_shapes()
        .iter()
        .any(|s| matches!(s.kind, ShapeKind::Bitmap { .. }));
    if item(ui, "menu.bitmaps.convert_to_bitmap", "", has) {
        app.dialog = Dialog::ConvertToBitmap(Default::default());
    }
    if item(ui, "menu.bitmaps.straighten_image", "", has_bitmap) {
        app.dialog = Dialog::StraightenImage(Default::default());
    }
    if item(
        ui,
        "menu.bitmaps.edit_bitmap",
        "",
        app.selected_bitmap().is_some(),
    ) {
        app.edit_bitmap_externally();
    }
    // The same in a program picked now, which Edit Bitmap then keeps
    // using (#4273). A browser and Android have no programs to pick.
    if !crate::files::WEB
        && !cfg!(target_os = "android")
        && item(
            ui,
            "menu.bitmaps.edit_bitmap_with",
            "",
            app.selected_bitmap().is_some(),
        )
    {
        app.edit_bitmap_with();
    }
    // The picture's pixels edited in place, in the drawing window.
    if item(
        ui,
        "menu.bitmaps.edit_inside",
        "",
        app.selected_bitmap().is_some() && app.pixel_edit.is_none(),
    ) {
        if let Some(id) = app.selected_bitmap() {
            app.edit_bitmap_inside(id);
        }
    }
    // A crop in perspective (#5439): the picture opens in place with the
    // Crop tool, its corners free to go anywhere.
    if item(
        ui,
        "menu.bitmaps.perspective_crop",
        "",
        app.selected_bitmap().is_some() && app.pixel_edit.is_none(),
    ) {
        if let Some(id) = app.selected_bitmap() {
            app.perspective_crop(id);
        }
    }
    // Another picture in its place (#2598).
    if item(
        ui,
        "menu.bitmaps.replace_bitmap",
        "",
        app.selected_bitmap().is_some(),
    ) {
        app.replace_image();
    }
    // Each picture's name beside it (#2180).
    if item(ui, "menu.bitmaps.captions", "", app.can_caption_pictures()) {
        app.dialog = Dialog::PictureCaptions(app.settings.picture_captions.clone());
    }
    if item(ui, "menu.bitmaps.crop_bitmap", "", has_bitmap) {
        app.set_tool(crate::tools::Tool::Crop);
    }
    // A line drawn over something of known size sets the photo's scale
    // (#4215).
    if item(ui, "menu.bitmaps.scale_known", "", app.can_scale_known()) {
        app.open_scale_known();
    }
    let framed = !app.framed_pictures().is_empty();
    if item(ui, "menu.bitmaps.crop_to_frame", "", framed) {
        app.crop_pictures_to_frames();
    }
    if item(ui, "menu.bitmaps.resample", "", has_bitmap) {
        app.open_resample();
    }
    // Enlarged on this computer, without AI (#5562, an option).
    if app.settings.upscale_simple {
        let free = has_bitmap && app.magnific_job.is_none() && app.ai_source_bitmap().is_some();
        sub(ui, "menu.bitmaps.upscale_simple", |ui| {
            for f in crate::upscale_simple::FACTORS {
                let label = crate::i18n::trf("menu.bitmaps.upscale_times", &[("n", &f.to_string())]);
                if ui.add_enabled(free, egui::Button::new(label)).clicked() {
                    app.upscale_simple(f);
                    ui.close();
                }
            }
        });
    }
    // On this computer, no AI service needed.
    if item(ui, "menu.bitmaps.remove_background_local", "", has_bitmap) {
        crate::ui::bitmap_dialogs::open_remove_background(app);
    }
    // AI: greyed until the AI service makes pictures (Tools > Options >
    // AI > Service); the tip says why.
    let cutout = app.ai_image_ready() && app.ai_source_bitmap().is_some() && !app.ai_image.busy();
    let tip = app.ai_image_tip();
    if item_tip(
        ui,
        "menu.bitmaps.remove_background",
        "",
        cutout,
        tip.as_deref(),
    ) {
        app.ai_remove_background();
    }
    // The bitmap to curves by the vectorization service (#2713).
    let vtip = app.ai_vectorize_tip();
    if item_tip(
        ui,
        "menu.bitmaps.ai_vectorize",
        "",
        app.ai_vectorize_enabled(),
        vtip.as_deref(),
    ) {
        app.ai_vectorize();
    }
    // Shown only while AI features are on (`ai_photo.rs`).
    crate::ai_photo::menu_items(app, ui, |ui, key, on, tip| item_tip(ui, key, "", on, tip));
    let styled = app.ai_image_ready() && !app.selection.is_empty() && !app.ai_image.busy();
    sub(ui, "menu.bitmaps.ai_art_styles", |ui| {
        for (i, (key, _)) in crate::ai_image::ART_STYLES.iter().enumerate() {
            if item_tip(ui, key, "", styled, tip.as_deref()) {
                app.ai_art_style(i);
            }
        }
    });
    // Black and white, duotone and paletted open their dialogs; the
    // others convert at once.
    sub(ui, "menu.bitmaps.mode", |ui| {
        // Grayscale, RGB and CMYK are the bitmaps' colour mode: the mode
        // of every selected bitmap is ticked (#1254); a grayscale PNG is
        // a grayscale bitmap (#2330), as the status bar names it.
        let modes: Vec<crate::bitmap_fx::ColorMode> = app
            .selected_rc()
            .iter()
            .filter_map(|s| match &s.kind {
                ShapeKind::Bitmap { png, .. } => {
                    Some(crate::bitmap_fx::mode_of(s.cmyk_bitmap, png))
                }
                _ => None,
            })
            .collect();
        let all = |m| has_bitmap && modes.iter().all(|x| *x == m);
        let all_gray = all(crate::bitmap_fx::ColorMode::Grayscale);
        let all_rgb = all(crate::bitmap_fx::ColorMode::Rgb);
        let all_cmyk = all(crate::bitmap_fx::ColorMode::Cmyk);
        let all_paletted = all(crate::bitmap_fx::ColorMode::Paletted);
        let all_lab = all(crate::bitmap_fx::ColorMode::Lab);
        // A 1-bit bitmap is ticked Black and White (#2922).
        let all_bw = all(crate::bitmap_fx::ColorMode::BlackWhite);
        if mark_item_if(
            ui,
            "menu.bitmaps.mode_bw",
            "",
            Mark::Check(all_bw),
            has_bitmap,
        ) {
            app.dialog = Dialog::BitmapBw(Default::default());
        }
        if mark_item_if(
            ui,
            "menu.bitmaps.mode_grayscale",
            "",
            Mark::Check(all_gray),
            has_bitmap,
        ) {
            app.set_bitmap_mode(crate::bitmap_fx::ColorMode::Grayscale);
        }
        if item(ui, "menu.bitmaps.mode_duotone", "", has_bitmap) {
            app.dialog = Dialog::BitmapDuotone(Default::default());
        }
        if mark_item_if(
            ui,
            "menu.bitmaps.mode_paletted",
            "",
            Mark::Check(all_paletted),
            has_bitmap,
        ) {
            app.dialog = Dialog::BitmapPaletted(Default::default());
        }
        if mark_item_if(
            ui,
            "menu.bitmaps.mode_rgb",
            "",
            Mark::Check(all_rgb),
            has_bitmap,
        ) {
            app.set_bitmap_mode(crate::bitmap_fx::ColorMode::Rgb);
        }
        if mark_item_if(
            ui,
            "menu.bitmaps.mode_lab",
            "",
            Mark::Check(all_lab),
            has_bitmap,
        ) {
            app.set_bitmap_mode(crate::bitmap_fx::ColorMode::Lab);
        }
        if mark_item_if(
            ui,
            "menu.bitmaps.mode_cmyk",
            "",
            Mark::Check(all_cmyk),
            has_bitmap,
        ) {
            app.set_bitmap_mode(crate::bitmap_fx::ColorMode::Cmyk);
        }
    });
    sub(ui, "menu.bitmaps.inflate", |ui| {
        // The same switch as Document Setup > General: effects that
        // spread past the edges grow the bitmap first.
        let auto = app.doc().metadata.auto_inflate_bitmaps();
        if check(ui, "menu.bitmaps.inflate_auto", "", auto) {
            app.set_auto_inflate_bitmaps(!auto);
        }
        if item(ui, "menu.bitmaps.inflate_manual", "", has_bitmap) {
            app.dialog = Dialog::InflateBitmap(crate::ui::dialogs::InflateState::for_app(app));
        }
    });
    sep(ui);
    let linked = app.selected_bitmap_is_linked();
    if item(ui, "menu.bitmaps.break_link", "", linked) {
        app.break_bitmap_link();
    }
    if item(ui, "menu.bitmaps.update_from_link", "", linked) {
        app.update_bitmap_from_link();
    }
    sep(ui);
    // Image > Trace: the automatic trace, the last trace again or its
    // settings, and the Centerline and Outline presets.
    sub_if(ui, "menu.bitmaps.trace", has_bitmap, |ui| {
        if item_described(ui, "menu.bitmaps.quick_trace", "", has_bitmap) {
            app.quick_trace();
        }
        // The black shape of what a picture with transparency shows
        // (#4720).
        if item_described(ui, "menu.bitmaps.quick_silhouette_trace", "", has_bitmap) {
            app.quick_silhouette_trace();
        }
        let last = app.last_trace.is_some();
        if item(ui, "menu.bitmaps.repeat_last_trace", "", has_bitmap && last) {
            app.repeat_last_trace();
        }
        if item(
            ui,
            "menu.bitmaps.last_trace_settings",
            "",
            has_bitmap && last,
        ) {
            app.open_last_trace_settings();
        }
        sep(ui);
        sub_if(ui, "menu.bitmaps.centerline_trace", has_bitmap, |ui| {
            for (key, preset) in CENTERLINE_TRACES {
                if item_described(ui, key, "", has_bitmap) {
                    app.open_trace(preset);
                }
            }
        });
        sub_if(ui, "menu.bitmaps.outline_trace", has_bitmap, |ui| {
            for (key, preset) in OUTLINE_TRACES {
                if item_described(ui, key, "", has_bitmap) {
                    app.open_trace(preset);
                }
            }
        });
    });
    sep(ui);
    todo_sub(ui, "menu.bitmaps.plugins");
    sep(ui);
    if item(ui, "menu.bitmaps.bitmap_mask", "", true) {
        app.show_dockers = true;
        app.docker_tab = DockerTab::BitmapMask;
    }
}

/// The name Text > Convert shows (#4570): what the selected text turns
/// into.
pub(crate) fn convert_text_label(is_paragraph: bool) -> &'static str {
    if is_paragraph {
        "menu.text.convert_to_artistic"
    } else {
        "menu.text.convert_to_paragraph"
    }
}

fn text_menu(app: &mut App, ui: &mut Ui) {
    let is_text = app
        .selected_shapes()
        .iter()
        .any(|s| matches!(s.kind, ShapeKind::Text { .. }));
    let is_para = app
        .selected_shapes()
        .iter()
        .any(|s| matches!(s.kind, ShapeKind::Text { frame: Some(_), .. }));
    if item(ui, "menu.text.tabs", "", true) {
        app.dialog = Dialog::TextTabs;
    }
    if item(ui, "menu.text.columns", "", true) {
        app.dialog = Dialog::TextColumns;
    }
    // Bullets and list levels, in one submenu (#4565).
    sub(ui, "menu.text.lists", |ui| {
        if item(ui, "menu.text.bullets", "", true) {
            app.dialog = Dialog::TextBullets;
        }
        // Bullets on or off without the dialog (#3593).
        // Named after what it does to the paragraphs picked (#4570).
        let bullets = match app.bullets_shown() {
            Some(true) => tr("menu.text.bullets_remove"),
            Some(false) => tr("menu.text.bullets_add"),
            None => tr("menu.text.toggle_bullets"),
        };
        if item_text(
            ui,
            &bullets,
            "Ctrl+Shift+L",
            is_para,
            menu_icon("menu.text.toggle_bullets"),
            "menu.text.toggle_bullets",
        ) {
            app.toggle_bullets();
        }
        // List levels (#3685).
        if item(ui, "menu.text.list_level_down", "", is_para) {
            app.change_list_level(true);
        }
        if item(ui, "menu.text.list_level_up", "", is_para) {
            app.change_list_level(false);
        }
    });
    if item(ui, "menu.text.drop_cap", "", true) {
        app.dialog = Dialog::TextDropCap;
    }
    if item(ui, "menu.text.text_statistics", "", true) {
        app.dialog = Dialog::TextStatistics;
    }
    if item(ui, "menu.text.font_sampler", "", true) {
        app.show_dockers = true;
        app.docker_tab = DockerTab::FontSampler;
    }
    // A colour behind the characters, and off again (#5619).
    let lit = app.can_highlight();
    if item(ui, "menu.text.highlight", "", lit) {
        app.highlight_text();
    }
    if item(ui, "menu.text.remove_highlight", "", lit) {
        app.remove_highlight();
    }
    sep(ui);
    // Vertical text, offered with a CJK interface language or for text
    // in those scripts (#257).
    // (Listed in Options > Customization > Commands all the same, so it
    // can take a shortcut, #1148.)
    let offered = app.vertical_text_offered();
    if offered || invoke::active() {
        let on = app.vertical_text_on();
        if mark_item_if(ui, "menu.text.vertical_text", "", Mark::Check(on), offered) {
            app.set_vertical_text(!on);
        }
        // The columns of vertical text left to right (#1986).
        let ltr = app.vertical_columns() == Some(tracedraw_core::VerticalColumns::LeftToRight);
        if mark_item_if(
            ui,
            "menu.text.vertical_columns_ltr",
            "",
            Mark::Check(ltr),
            offered && on,
        ) {
            app.set_vertical_columns(if ltr {
                tracedraw_core::VerticalColumns::RightToLeft
            } else {
                tracedraw_core::VerticalColumns::LeftToRight
            });
        }
    }
    if item(ui, "menu.text.edit_text", "Ctrl+Shift+T", is_text) {
        app.open_edit_text_dialog();
    }
    // The font size in a box beside the text (#4285).
    if item(ui, "menu.text.font_size_box", "Ctrl+Alt+Z", app.has_text_target()) {
        crate::ui::font_size_popup::open(app, ui.ctx());
    }
    if item(ui, "menu.text.insert_placeholder_text", "", is_para) {
        app.insert_placeholder_text();
    }
    sub(ui, "menu.text.insert_formatting_code", |ui| {
        for (key, code) in [
            ("menu.text.code_em_space", "\u{2003}"),
            ("menu.text.code_en_space", "\u{2002}"),
            ("menu.text.code_nonbreaking_space", "\u{00A0}"),
            ("menu.text.code_em_dash", "\u{2014}"),
            ("menu.text.code_en_dash", "\u{2013}"),
            ("menu.text.code_optional_hyphen", "\u{00AD}"),
            // Keeps two letters of a Persian word apart (#5249).
            ("menu.text.code_zwnj", "\u{200C}"),
            ("menu.text.code_column_break", "\u{000C}"),
            ("menu.text.code_line_break", "\u{2028}"),
        ] {
            if item(ui, key, "", app.text_edit.is_some()) {
                app.insert_text(code);
            }
        }
    });
    sep(ui);
    // Says what the text turns into (#4570): paragraph text becomes
    // artistic text, artistic text becomes paragraph text.
    if item_text(
        ui,
        &tr(convert_text_label(is_para)),
        "",
        is_text,
        menu_icon("menu.text.convert"),
        "menu.text.convert",
    ) {
        app.toggle_text_kind();
    }
    let joinable = !app.joinable_text_lines().is_empty();
    if item(ui, "menu.text.join_lines", "", joinable) {
        app.join_text_lines();
    }
    // Lettering drawn as curves read back as text in its font (#4712).
    if item(ui, "menu.text.curves_to_text", "", app.curves_to_text_ready()) {
        app.curves_to_text();
    }
    if check(ui, "menu.text.show_non_printing", "", app.show_non_printing) {
        app.show_non_printing = !app.show_non_printing;
    }
    sep(ui);
    sub(ui, "menu.text.paragraph_text_frame", |ui| {
        if item(ui, "menu.text.frame_fit_text", "", is_para) {
            app.fit_text_to_frame();
        }
        if item(ui, "menu.text.frame_link", "", app.selection.len() == 2) {
            app.link_text_frames();
        }
        let linked = app.selection.iter().any(|id| app.is_linked_frame(*id));
        if item(ui, "menu.text.frame_unlink", "", linked) {
            app.unlink_text_frames();
        }
        // Text and a closed shape picked: the text goes inside the
        // shape's outline (discussion #3238).
        if item(ui, "menu.text.frame_inside_shape", "", app.selection.len() == 2) {
            app.put_text_inside_shape();
        }
    });
    // Linked text content (#1568): texts that hold the same characters,
    // each in its own look; not the frame flow above.
    if item(
        ui,
        "menu.text.link_content",
        "",
        app.can_link_text_content(),
    ) {
        app.link_text_content();
    }
    if item(
        ui,
        "menu.text.unlink_content",
        "",
        app.selection_has_content_link(),
    ) {
        app.unlink_text_content();
    }
    // Tables: a submenu of Text (its keys keep the `menu.table` prefix).
    sub(ui, "menu.table", |ui| table_menu(app, ui));
    sep(ui);
    // With a text and a path selected they go together; otherwise the
    // next click picks the path.
    if item(ui, "menu.text.fit_text_to_path", "", app.has_document()) {
        app.begin_fit_text_to_path();
    }
    // Putting characters back on their line, in one submenu (#4565).
    sub(ui, "menu.text.baseline", |ui| {
        // Shifted and rotated characters go back (the selected characters
        // while editing, the chosen character nodes with the Shape tool, else
        // all); Straighten Text also takes text off its path.
        if item(ui, "menu.text.straighten_text", "", is_text) {
            app.straighten_chars();
        }
        if item(ui, "menu.text.align_to_baseline", "Alt+F12", is_text) {
            app.align_chars_to_baseline();
        }
        let on_grid = app
            .text_shapes()
            .iter()
            .any(|s| matches!(&s.kind, ShapeKind::Text { para, .. } if para.baseline_grid_mm > 0.0));
        if mark_item_if(
            ui,
            "menu.text.align_to_baseline_grid",
            "",
            Mark::Check(on_grid),
            is_para,
        ) {
            app.toggle_baseline_grid();
        }
        // Texts lined up by their first baselines or the tops of their
        // first lines, whatever letters they hold; the last selected one
        // stays put (#5192).
        let two = app.selection.len() >= 2;
        for (key, top) in [
            ("menu.text.align_text_baselines", false),
            ("menu.text.align_text_tops", true),
        ] {
            if item(ui, key, "", two) {
                app.align_text_lines(top);
            }
        }
    });
    sep(ui);
    // Hyphenation, in one submenu (#4565).
    sub(ui, "menu.text.hyphenation", |ui| {
        if check(ui, "menu.text.use_hyphenation", "", app.uses_hyphenation()) {
            app.toggle_use_hyphenation();
        }
        if item(ui, "menu.text.custom_hyphens", "", true) {
            app.dialog = Dialog::CustomHyphens(Default::default());
        }
    });
    sub(ui, "menu.text.writing_tools", |ui| {
        if item(ui, "menu.text.spell_check", "", true) {
            app.dialog =
                Dialog::WritingTools(crate::ui::writing_tools::WritingToolsState::on_tab(0));
        }
        if item(ui, "menu.text.grammar", "", true) {
            app.dialog =
                Dialog::WritingTools(crate::ui::writing_tools::WritingToolsState::on_tab(1));
        }
        if item(ui, "menu.text.thesaurus", "", true) {
            app.dialog =
                Dialog::WritingTools(crate::ui::writing_tools::WritingToolsState::on_tab(2));
        }
        if item(ui, "menu.text.autocorrect", "", true) {
            app.dialog = Dialog::Options;
            app.options_page = crate::ui::dialogs::OptionsPage::Text;
            app.options_text_tab = crate::ui::options::AUTOCORRECT_TAB;
        }
    });
    sep(ui);
    if item(ui, "menu.text.change_case", "Shift+F3", is_text) {
        app.dialog = Dialog::ChangeCase(crate::ops2::CaseMode::Sentence);
    }
    // The size as the height of the capitals (#4094).
    if item(ui, "menu.text.text_height", "", is_text) {
        app.open_text_height();
    }
    // The selected texts numbered in a run, as they lie (D#4344).
    if item(ui, "menu.text.number_texts", "", !app.selection.is_empty()) {
        app.open_number_texts();
    }
    // The lines of the text in order, each command with a key of its own
    // (#4078).
    sub(ui, "menu.text.sort_lines", |ui| {
        use crate::quick_commands::SortLines as S;
        for (key, how) in [
            ("menu.text.sort_a_z", S::AToZ),
            ("menu.text.sort_z_a", S::ZToA),
            ("menu.text.sort_numbers_up", S::NumbersUp),
            ("menu.text.sort_numbers_down", S::NumbersDown),
        ] {
            if item(ui, key, "", is_text) {
                app.sort_text_lines(how);
            }
        }
    });
    if item(ui, "menu.text.make_web_compatible", "", is_text) {
        app.make_text_web_compatible();
    }
    sub(ui, "menu.text.chinese", |ui| {
        if item(ui, "menu.text.chinese_traditional", "", is_text) {
            app.convert_chinese(crate::chinese::Script::Traditional);
        }
        if item(ui, "menu.text.chinese_simplified", "", is_text) {
            app.convert_chinese(crate::chinese::Script::Simplified);
        }
        if item(ui, "menu.text.chinese_pinyin", "", is_text) {
            app.add_pinyin();
        }
    });
    // Headings and a table of contents listing them (#1660).
    sub(ui, "menu.text.toc", |ui| {
        if item(ui, "menu.text.toc_insert", "", true) {
            app.insert_toc();
        }
        sep(ui);
        let level = app.selected_toc_level();
        for (n, key) in [
            (1, "menu.text.toc_heading_1"),
            (2, "menu.text.toc_heading_2"),
            (3, "menu.text.toc_heading_3"),
        ] {
            if check(ui, key, "", level == Some(Some(n))) {
                app.set_toc_level(Some(n));
            }
        }
        if item(ui, "menu.text.toc_not_heading", "", is_text) {
            app.set_toc_level(None);
        }
    });
    sep(ui);
    if item(ui, "menu.text.encode", "", is_text) {
        app.dialog = Dialog::Encode(Default::default());
    }
    sep(ui);
    if item(ui, "menu.text.text_docker", "Ctrl+T", true) {
        app.show_dockers = true;
        app.docker_tab = DockerTab::Text;
    }
    if item(ui, "menu.text.glyphs", "Ctrl+F11", true) {
        app.show_dockers = true;
        app.docker_tab = DockerTab::Glyphs;
    }
}

fn table_menu(app: &mut App, ui: &mut Ui) {
    let in_table = app.selected_table().is_some();
    if item(ui, "menu.table.create_new_table", "", true) {
        app.dialog = Dialog::CreateTable {
            rows: app.table_rows,
            cols: app.table_cols,
            width: app.table_size.0,
            height: app.table_size.1,
        };
    }
    if item(
        ui,
        "menu.table.convert_text_to_table",
        "",
        app.selected_shapes()
            .iter()
            .any(|s| matches!(s.kind, ShapeKind::Text { .. })),
    ) {
        if let Some(text) = app.selected_text_for_table() {
            app.dialog = Dialog::TextToTable(crate::table::TextToTable::detect(&text));
        }
    }
    if item(ui, "menu.table.convert_table_to_text", "", in_table) {
        app.convert_table_to_text();
    }
    // The table's cells in the spreadsheet program; saving there updates
    // the table (#4145).
    if !crate::files::WEB
        && item_text(
            ui,
            &app.edit_in_spreadsheet_label(),
            "",
            in_table,
            None,
            "menu.table.edit_in_spreadsheet",
        )
    {
        app.edit_table_externally();
    }
    sep(ui);
    sub(ui, "menu.table.insert", |ui| {
        for (key, op) in [
            (
                "menu.table.insert_row_above",
                crate::table::TableOp::RowAbove,
            ),
            (
                "menu.table.insert_row_below",
                crate::table::TableOp::RowBelow,
            ),
            (
                "menu.table.insert_column_left",
                crate::table::TableOp::ColLeft,
            ),
            (
                "menu.table.insert_column_right",
                crate::table::TableOp::ColRight,
            ),
        ] {
            if item(ui, key, "", in_table) {
                app.table_op(op);
            }
        }
        sep(ui);
        if item(ui, "menu.table.insert_rows", "", in_table) {
            app.open_table_count(crate::ui::table_bar::TableCountKind::InsertRows);
        }
        if item(ui, "menu.table.insert_columns", "", in_table) {
            app.open_table_count(crate::ui::table_bar::TableCountKind::InsertCols);
        }
    });
    sub(ui, "menu.table.select", |ui| {
        for (key, op) in [
            ("menu.table.select_cell", crate::table::TableOp::SelectCell),
            ("menu.table.select_row", crate::table::TableOp::SelectRow),
            ("menu.table.select_column", crate::table::TableOp::SelectCol),
            (
                "menu.table.select_table",
                crate::table::TableOp::SelectTable,
            ),
        ] {
            if item(ui, key, "", in_table) {
                app.table_op(op);
            }
        }
    });
    sub(ui, "menu.table.delete", |ui| {
        for (key, op) in [
            ("menu.table.delete_row", crate::table::TableOp::DeleteRow),
            ("menu.table.delete_column", crate::table::TableOp::DeleteCol),
            (
                "menu.table.delete_table",
                crate::table::TableOp::DeleteTable,
            ),
        ] {
            if item(ui, key, "", in_table) {
                app.table_op(op);
            }
        }
    });
    sub(ui, "menu.table.distribute", |ui| {
        for (key, op) in [
            (
                "menu.table.distribute_rows",
                crate::table::TableOp::DistributeRows,
            ),
            (
                "menu.table.distribute_columns",
                crate::table::TableOp::DistributeCols,
            ),
        ] {
            if item(ui, key, "", in_table) {
                app.table_op(op);
            }
        }
    });
    sep(ui);
    if item(ui, "menu.table.merge_cells", "Ctrl+M", in_table) {
        app.table_op(crate::table::TableOp::Merge);
    }
    if item(ui, "menu.table.unmerge_cells", "", in_table) {
        app.table_op(crate::table::TableOp::Unmerge);
    }
    if item(ui, "menu.table.split_into_rows", "", in_table) {
        app.open_table_count(crate::ui::table_bar::TableCountKind::SplitRows);
    }
    if item(ui, "menu.table.split_into_columns", "", in_table) {
        app.open_table_count(crate::ui::table_bar::TableCountKind::SplitCols);
    }
    // A table in parts that move on their own, and a long table carried
    // on over the next pages (#4691).
    sep(ui);
    let split = in_table && app.table_split_row().is_some();
    if item(ui, "menu.table.split_table", "", split) {
        app.table_split_here();
    }
    if item(ui, "menu.table.attach_parts", "", in_table && app.table_is_part()) {
        app.table_attach_parts();
    }
    // Pictures and drawings in cells (#4919).
    if item(ui, "menu.table.put_into_cell", "", app.can_put_into_cell()) {
        app.table_put_into_cell();
    }
    let graphics = app.table_has_graphics();
    sub(ui, "menu.table.graphic_fit", |ui| {
        for (key, fit) in [
            ("menu.table.graphic_fit_fit", tracedraw_core::table::CellFit::Fit),
            ("menu.table.graphic_fit_stretch", tracedraw_core::table::CellFit::Stretch),
            ("menu.table.graphic_fit_original", tracedraw_core::table::CellFit::Original),
        ] {
            if item(ui, key, "", graphics) {
                app.table_set_graphic_fit(fit);
            }
        }
    });
    if item(ui, "menu.table.take_graphics_out", "", graphics) {
        app.table_take_graphics_out();
    }
    if item(ui, "menu.table.flow_pages", "", in_table) {
        app.table_flow_to_pages();
    }
    let many = app.many_tables().is_some();
    sub(ui, "menu.table.templates", |ui| {
        for t in crate::table_templates::TEMPLATES {
            if item(ui, t.key, "", in_table || many) {
                app.table_apply_template(t);
            }
        }
    });
}

/// Tools > Macros: the Macro Manager, Run Macro, the editor, loading a
/// project, and every loaded macro by project (so each can get a
/// shortcut in Options > Customization).
fn macros_items(app: &mut App, ui: &mut Ui) {
    app.macros.ensure_loaded();
    let running = app.macros.run.is_some();
    if item(ui, "menu.tools.macro_manager", "", true) {
        app.show_macro_manager();
    }
    if item(ui, "menu.tools.macros_run", "Alt+Shift+F8", true) {
        app.open_run_macro();
    }
    if item(ui, "menu.tools.macro_editor", "Alt+F11", true) {
        app.open_macro_editor();
    }
    if item(ui, "menu.tools.macros_load", "", true) {
        app.load_macro_project();
    }
    if item(ui, "menu.tools.macros_stop", "", running) {
        app.stop_macro();
    }
    let all: Vec<(String, Vec<(String, String)>)> = app
        .macros
        .projects
        .iter()
        .map(|p| (p.name().to_string(), p.macros()))
        .collect();
    if !all.is_empty() {
        sep(ui);
    }
    let mut run = None;
    for (i, (project, macros)) in all.iter().enumerate() {
        let key = crate::macros::project_menu_key(project);
        sub(ui, &key, |ui| {
            for (m, n) in macros {
                let id = crate::macros::command_key(project, m, n);
                if item_text(ui, &format!("{m}.{n}"), "", !running, None, &id) {
                    run = Some((i, m.clone(), n.clone()));
                }
            }
        });
    }
    if let Some((i, m, n)) = run {
        app.request_macro(i, &m, &n);
    }
}

fn tools_menu(app: &mut App, ui: &mut Ui) {
    sub(ui, "menu.tools.options", |ui| options_items(app, ui));
    if item(ui, "menu.tools.save_settings_as_default", "", true) {
        app.save_defaults();
    }
    sep(ui);
    if item(ui, "menu.tools.color_management", "", true) {
        app.dialog = Dialog::ColorManagement(Default::default());
    }
    if item(ui, "menu.tools.convert_colors", "", true) {
        app.convert_colors_dialog();
    }
    if item(ui, "menu.tools.recolor", "", !app.selection.is_empty()) {
        app.recolor_dialog();
    }
    if item(ui, "menu.tools.replace_color", "", app.has_document()) {
        app.replace_color_dialog();
    }
    sep(ui);
    sub(ui, "menu.tools.scripts", |ui| {
        if item(ui, "menu.tools.scripts_docker", "", true) {
            app.show_dockers = true;
            app.docker_tab = DockerTab::Scripts;
        }
        if item(ui, "menu.tools.scripts_run", "", true) {
            app.run_script_file();
        }
        if check(ui, "menu.tools.scripts_record", "", app.recording.is_some()) {
            app.toggle_recording();
        }
    });
    sub(ui, "menu.tools.macros", |ui| macros_items(app, ui));
    // Commands added by plugins, and their manager (#1802).
    sub(ui, "menu.tools.plugins", |ui| {
        crate::plugins::menu_items(app, ui)
    });
    if item(ui, "menu.tools.ai_generate", "", true) {
        app.open_ai_generate();
    }
    if item(ui, "menu.tools.workflow", "", true) {
        app.open_workflow();
    }
    if item(ui, "menu.tools.sizes_areas", "", true) {
        app.dialog = Dialog::SizesAreas(Default::default());
    }
    if item(ui, "menu.tools.font_manager", "", true) {
        app.dialog = Dialog::FontManager(Default::default());
    }
    if crate::ui::tracecut::shown(app) && item(ui, "menu.tools.tracecut", "", true) {
        app.open_tracecut();
    }
    // The image editor on the selected picture (as a double click on it).
    let picture = app.selected_bitmap();
    if item(ui, "menu.tools.image_editor", "", picture.is_some()) {
        if let Some(id) = picture {
            app.edit_bitmap_inside(id);
        }
    }
    if item(ui, "menu.tools.border_and_grommet", "", true) {
        app.dialog = Dialog::BorderGrommet(Default::default());
    }
    sep(ui);
    let doc = app.has_document() && !app.show_welcome;
    if item(ui, "menu.tools.time_tracker", "", doc) {
        app.dialog = Dialog::TimeTracker(Default::default());
    }
    // Only for a shortcut of the user's and Find Functions (#6565): the
    // menu shown keeps its rows as they were.
    if invoke::active() && item(ui, "menu.tools.one_shot_eyedropper", "", doc) {
        app.one_shot_eyedropper();
    }
}
/// Every bar with a check at each one shown (Window > Toolbars and the
/// bars' menu): the menu bar (always there), the standard toolbar, the
/// property bar, the toolbox, the colour palette, the AI prompt bar, the
/// status bar, the Text, Zoom and Transform toolbars and the time
/// tracker's bar.
pub(crate) const TOOLBAR_KEYS: &[&str] = &[
    "menu.window.toolbar_menu_bar",
    "menu.window.toolbar_standard",
    "menu.window.toolbar_property_bar",
    "menu.window.toolbar_toolbox",
    "bars.palette",
    "bars.ai_prompt",
    "menu.window.toolbar_status_bar",
    "menu.window.toolbar_text",
    "menu.window.toolbar_zoom",
    "menu.window.toolbar_transform",
    "menu.window.toolbar_time_tracker",
];

pub(crate) fn toolbars_list(app: &mut App, ui: &mut Ui) {
    for key in crate::ui::context_menu_filter::ordered_keys(TOOLBAR_KEYS)
        .iter()
        .copied()
    {
        toolbar_item(app, ui, key);
    }
}

/// One toolbar toggle, shared by the main menu and the reordered context menu.
pub(crate) fn toolbar_item(app: &mut App, ui: &mut Ui, key: &str) {
    if key == "menu.window.toolbar_menu_bar" {
        check(ui, key, "", true);
        return;
    }
    let visible = match key {
        "menu.window.toolbar_standard" => &mut app.show_standard_toolbar,
        "menu.window.toolbar_property_bar" => &mut app.show_property_bar,
        "menu.window.toolbar_toolbox" => &mut app.show_toolbox,
        "bars.palette" => &mut app.settings.palette.show_palette,
        "bars.ai_prompt" => &mut app.settings.ai.show_bar,
        "menu.window.toolbar_status_bar" => &mut app.show_status_bar,
        "menu.window.toolbar_text" => &mut app.show_text_toolbar,
        "menu.window.toolbar_zoom" => &mut app.show_zoom_toolbar,
        "menu.window.toolbar_transform" => &mut app.show_transform_toolbar,
        "menu.window.toolbar_time_tracker" => &mut app.settings.time_tracker.show_bar,
        _ => return,
    };
    if check(ui, key, "", *visible) {
        *visible = !*visible;
    }
    // The toolbars the user made, by their names (#3264), once per menu:
    // after the first bar listed in it, not after each of them (they
    // came ten times, #4847).
    let mark = egui::Id::new("custom_bars_listed").with(ui.layer_id());
    let pass = ui.ctx().cumulative_pass_nr();
    if ui.data(|d| d.get_temp::<u64>(mark)) == Some(pass) {
        return;
    }
    ui.data_mut(|d| d.insert_temp(mark, pass));
    let slots: Vec<u8> = app.settings.bars.custom.iter().map(|c| c.slot).collect();
    for slot in slots {
        let bar = crate::ui::bars::Bar::Custom(slot);
        let on = bar.visible(app);
        let id = format!("menu.window.toolbar_{}", bar.id());
        if check_label(ui, &bar.name(app), &id, on) {
            bar.set_visible(app, !on);
        }
    }
}

/// Window > Panels: each panel with the picture its tab shows (as the
/// panel bar's "..." list has them, #3221), its name and shortcut,
/// ticked while it shows; choosing one opens it.
fn panels_menu(app: &mut App, ui: &mut Ui) {
    let row = |ui: &mut Ui, app: &mut App, tab: DockerTab| {
        let pic = crate::ui::dockers::tab_icon(tab);
        let pic = pic
            .as_ref()
            .map(|f| f as &dyn Fn(&egui::Painter, egui::Rect));
        // Checked while open, its tab in front or behind another in an
        // open column, or floating (#3663).
        if check_pic(
            ui,
            tab.key(),
            tab.shortcut(),
            effect_docker_open(app, tab),
            pic,
        ) {
            app.open_docker(tab);
        }
    };
    for (i, group) in DockerTab::MENU_GROUPS.iter().enumerate() {
        if i > 0 {
            sep(ui);
        }
        for tab in group.iter() {
            row(ui, app, *tab);
        }
        // The effect panels follow the text group, as a submenu.
        if i == 5 {
            sep(ui);
            sub(ui, "menu.window.dockers_effects", |ui| {
                for tab in DockerTab::EFFECTS_MENU {
                    row(ui, app, tab);
                }
            });
        }
    }
}

fn window_menu(app: &mut App, ui: &mut Ui) {
    let doc = app.has_document() && !app.show_welcome;
    if item(ui, "menu.window.new_window", "", doc) {
        app.new_window();
    }
    if item(ui, "menu.window.refresh_window", "Ctrl+W", true) {
        app.raster.borrow_mut().invalidate();
    }
    if item(ui, "menu.window.close_window", "Ctrl+F4", true) {
        app.close_document();
    }
    if item(ui, "menu.window.close_all", "", true) {
        app.close_all_documents();
    }
    sep(ui);
    {
        use crate::ui::windows::{set_layout, WindowLayout};
        let has = app.has_document();
        let arranged = app.window_layout != WindowLayout::Tabs;
        for (key, layout) in [
            ("menu.window.cascade", WindowLayout::Cascade),
            (
                "menu.window.tile_horizontally",
                WindowLayout::TileHorizontal,
            ),
            ("menu.window.tile_vertically", WindowLayout::TileVertical),
        ] {
            if item(ui, key, "", has) {
                app.show_welcome = false;
                set_layout(app, layout);
            }
        }
        for key in ["menu.window.combine_windows", "menu.window.dock_window"] {
            if item(ui, key, "", arranged) {
                set_layout(app, WindowLayout::Tabs);
            }
        }
        // #2904: a drawing in a window of its own, for another monitor.
        let detached = has && crate::ui::detached::is_detached(app, app.active_doc);
        let can = has && !detached && crate::ui::detached::can_detach(ui.ctx());
        if item(ui, "menu.window.detach_window", "", can) {
            app.show_welcome = false;
            let ctx = ui.ctx().clone();
            crate::ui::detached::detach_active(app, &ctx);
        }
        if item(ui, "menu.window.attach_window", "", detached) {
            let i = app.active_doc;
            crate::ui::detached::attach(app, i);
        }
    }
    sep(ui);
    sub(ui, "menu.window.workspace", |ui| {
        for (key, ws) in [
            (
                "menu.window.workspace_default",
                crate::app::Workspace::Default,
            ),
            ("menu.window.workspace_lite", crate::app::Workspace::Lite),
            (
                "menu.window.workspace_essential",
                crate::app::Workspace::Essential,
            ),
            (
                "menu.window.workspace_classic",
                crate::app::Workspace::Classic,
            ),
            (
                "menu.window.workspace_illustration",
                crate::app::Workspace::Illustration,
            ),
            (
                "menu.window.workspace_page_layout",
                crate::app::Workspace::PageLayout,
            ),
            ("menu.window.workspace_touch", crate::app::Workspace::Touch),
        ] {
            if check(ui, key, "", app.workspace == ws && !app.custom_workspace_on) {
                app.pick_workspace(ws);
            }
        }
        // The user's own layout, kept apart from the built-in ones.
        if check(ui, "menu.window.workspace_custom", "", app.custom_workspace_on) {
            app.pick_custom_workspace();
        }
        if item(ui, "menu.window.workspace_save_custom", "", true) {
            app.save_custom_workspace();
        }
        sep(ui);
        // The everyday commands and tools only, or all of them (#4569).
        let simple = app.settings.simple_interface;
        if check(ui, "menu.window.simple_interface", "", simple) {
            app.settings.simple_interface = !simple;
            app.save_settings();
        }
        sep(ui);
        // Every part, whatever the options chose.
        if item(ui, "menu.window.workspace_export", "", true) {
            app.export_workspace_dialog(crate::workspace_file::WorkspaceParts::ALL);
        }
        if item(ui, "menu.window.workspace_import", "", true) {
            app.import_workspace_dialog(crate::workspace_file::WorkspaceParts::ALL, true);
        }
    });
    sep(ui);
    sub(ui, "menu.window.dockers", |ui| panels_menu(app, ui));
    // The Objects panel folded to the selection's layers, or to its
    // layers alone, with keys of one's own (#5800).
    if item(ui, "menu.window.collapse_layer", "", !app.selection.is_empty()) {
        app.collapse_selection_layers();
    }
    if check(ui, "menu.window.layers_only", "", app.settings.objects_layers_only) {
        app.settings.objects_layers_only = !app.settings.objects_layers_only;
    }
    if check(ui, "menu.effects.picker", "", app.effect_picker.open) {
        app.effect_picker.open = !app.effect_picker.open;
    }
    sub(ui, "menu.window.toolbars", |ui| {
        toolbars_list(app, ui);
        sep(ui);
        let locked = app.settings.bars.locked;
        if check(ui, "bars.lock", "", locked) {
            app.settings.bars.locked = !locked;
        }
        let wrap = !app.settings.bars.property_scroll;
        if check(ui, "bars.property_wrap", "", wrap) {
            app.settings.bars.property_scroll = wrap;
        }
        let icons = app.settings.bars.property_icons;
        if check(ui, "bars.property_icons", "", icons) {
            app.settings.bars.property_icons = !icons;
        }
        // The Find Functions field at the end of the menu bar (#4574).
        let field = app.settings.search_field;
        if check(ui, "command_search.show_field", "", field) {
            app.settings.search_field = !field;
        }
        if item(ui, "bars.reset", "", true) {
            crate::ui::bars::reset(app);
        }
    });
    sub(ui, "menu.window.color_palettes", |ui| {
        let entries: Vec<(usize, String, String, bool)> = app
            .palettes
            .iter()
            .enumerate()
            .map(|(i, p)| {
                (
                    i,
                    p.name_key().to_string(),
                    app.palette_name(i),
                    app.palette_on_screen(i),
                )
            })
            .collect();
        if check(
            ui,
            "palette.show_document",
            "",
            app.settings.palette.show_document,
        ) {
            app.settings.palette.show_document = !app.settings.palette.show_document;
            app.settings.save();
        }
        for (i, key, name, on) in entries {
            if check_label(ui, &name, &key, on) {
                app.toggle_palette(i);
            }
        }
        let doc_open = app.extra_palettes.iter().any(|r| r.document);
        // The entry above shows the document palette in the default
        // palette's row under the same name; this one is its bar of its
        // own, so an unrenamed palette is not listed twice alike.
        let mut doc_name = app.document_palette_name();
        if doc_name == tr("palette.show_document") {
            doc_name = tr("palette.document_bar");
        }
        if check_label(ui, &doc_name, "palette.document_bar", doc_open) {
            match app.extra_palettes.iter().position(|r| r.document) {
                Some(k) => crate::ui::palette_bars::close_bar(app, k),
                None => app.open_palette_bar(crate::settings::DOCUMENT_PALETTE),
            }
        }
        sep(ui);
        if item(ui, "palette.new", "", true) {
            crate::ui::palette_bars::start_new_palette(app);
        }
        if item(ui, "menu.window.palette_open", "", true) {
            app.open_palette_file();
        }
        if item(ui, "menu.window.palette_import_library", "", true) {
            app.import_palette_library();
        }
        if item(ui, "menu.window.palette_editor", "", true) {
            app.dialog = Dialog::PaletteEditor(Default::default());
        }
        if item(ui, "menu.window.palette_manager", "", true) {
            app.show_dockers = true;
            app.docker_tab = DockerTab::Palettes;
        }
        if item(ui, "menu.window.palette_from_document", "", true) {
            app.palette_from_document();
        }
        if item(
            ui,
            "menu.window.palette_from_selection",
            "",
            !app.selection.is_empty(),
        ) {
            app.palette_from_selection();
        }
        // The document palette's eyedropper as a command, so it can take a
        // shortcut (#3621); Esc or a right-click cancels it.
        if check(
            ui,
            "menu.window.palette_sample",
            "",
            app.pending_palette_sample,
        ) && app.drawing_shown()
        {
            app.pending_palette_sample = !app.pending_palette_sample;
            if app.pending_palette_sample {
                app.status = tr("status.palette_sample");
            }
        }
    });
    sep(ui);
    // Help > Welcome Screen brings the Welcome Screen back; it is not
    // listed here a second time (#4571).
    // One entry per open drawing; a dot marks the one in front.
    for i in 0..app.docs.len() {
        let title = app.document_tab_title(i);
        let on = !app.show_welcome && i == app.active_doc;
        if menu_row(ui, &title, "", true, Mark::Radio(on)).0.clicked() {
            ui.close();
            app.switch_document(i);
        }
    }
}

fn help_menu(app: &mut App, ui: &mut Ui) {
    if item(ui, "menu.help.help_topics", "", true) {
        app.open_help(crate::help::HOME);
    }
    // The page of the active docker, else of the active tool (F1).
    if item(ui, "menu.help.product_help", "F1", true) {
        let topic = crate::help::context_topic(app);
        app.open_help(topic);
    }
    // Find a menu command by its name and run it (see
    // `ui::command_search`).
    if item(
        ui,
        crate::ui::command_search::MENU_KEY,
        "Ctrl+Shift+P",
        true,
    ) {
        app.command_search.open();
    }
    sep(ui);
    if item(ui, "menu.help.welcome_screen", "", true) {
        app.show_welcome = true;
    }
    if item(ui, "menu.help.video_tutorials", "", true) {
        app.show_welcome = true;
        app.welcome_tab = crate::app::WelcomeTab::Learn;
    }
    let hints_open = app.docker_shown(DockerTab::Hints);
    if check(ui, "menu.help.hints", "", hints_open) {
        if hints_open {
            app.close_docker(DockerTab::Hints);
        } else {
            app.open_docker(DockerTab::Hints);
        }
    }
    if item(ui, "menu.help.quick_start_guide", "", true) {
        app.show_welcome = true;
        app.welcome_tab = crate::app::WelcomeTab::Learn;
    }
    if item(ui, "menu.help.user_guide", "", true) {
        app.show_welcome = true;
        app.welcome_tab = crate::app::WelcomeTab::Learn;
    }
    sep(ui);
    if item(ui, "menu.help.whats_new", "", true) {
        open_whats_new(app);
    }
    if check(
        ui,
        "menu.help.highlight_whats_new",
        "",
        app.highlight_whats_new,
    ) {
        app.highlight_whats_new = !app.highlight_whats_new;
        // Kept for the next starts and across updates (#4325).
        app.settings.mark_new_features = app.highlight_whats_new;
        app.settings.save();
    }
    // The commands TraceDraw has of its own, underlined (#4680).
    if check(
        ui,
        "menu.help.mark_own_features",
        "",
        app.settings.mark_own_features,
    ) {
        app.settings.mark_own_features = !app.settings.mark_own_features;
        app.settings.save();
    }
    sep(ui);
    if item(ui, "menu.help.updates", "", true) {
        app.check_for_updates(Some(ui.ctx().clone()));
    }
    if item(ui, "menu.help.benchmark", "", true) {
        app.dialog = Dialog::Benchmark;
    }
    if item(ui, "menu.help.message_settings", "", true) {
        app.dialog = Dialog::Options;
        app.options_page = crate::ui::dialogs::OptionsPage::General;
    }
    if item(ui, "menu.help.community", "", true) {
        app.open_url("https://github.com/tracedraw/tracedraw/discussions");
    }
    if item(ui, "menu.help.support", "", true) {
        app.open_url("https://github.com/tracedraw/tracedraw/issues");
    }
    sep(ui);
    if item(ui, "menu.help.about", "", true) {
        app.dialog = Dialog::About;
    }
}

/// Tools > Options and the standard bar's Options button: the option
/// pages to open.
pub(crate) fn options_items(app: &mut App, ui: &mut Ui) {
    if item(ui, "menu.tools.options_app", "Ctrl+J", true) {
        app.dialog = Dialog::Options;
        app.options_page = crate::ui::dialogs::OptionsPage::General;
    }
    if item(ui, "menu.tools.options_customization", "", true) {
        app.dialog = Dialog::Options;
        app.options_page = crate::ui::dialogs::OptionsPage::Appearance;
    }
    if item(ui, "menu.tools.options_tools", "", true) {
        app.dialog = Dialog::Options;
        app.options_page = crate::ui::dialogs::OptionsPage::Pick;
    }
    if item(ui, "menu.tools.options_global", "", true) {
        app.dialog = Dialog::Options;
        app.options_page = crate::ui::dialogs::OptionsPage::GlobalGeneral;
    }
    if item(ui, "menu.tools.options_workspaces", "", true) {
        app.dialog = Dialog::Options;
        app.options_page = crate::ui::dialogs::OptionsPage::Workspace;
    }
    if item(ui, "menu.tools.options_ai", "", true) {
        app.dialog = Dialog::Options;
        app.options_page = crate::ui::dialogs::OptionsPage::AiGeneral;
    }
    // The dialog's last tab, the open drawing's own options: listed here
    // as well as on the Layout menu, so every tab of the dialog has its
    // entry (#2006).
    if item(ui, "menu.layout.document_options", "", app.has_document()) {
        app.dialog = Dialog::Options;
        app.options_page = crate::ui::dialogs::OptionsPage::DocumentGeneral;
    }
}

#[cfg(test)]
mod options_items_tests {
    use super::*;

    /// Run `key` from the Options list alone (Tools > Options and the
    /// standard bar's Options button): whether its item was there,
    /// enabled, and fired.
    fn run_in_options(app: &mut App, key: &str) -> bool {
        let ctx = crate::theme::ui_context();
        let _guard = invoke::Guard;
        invoke::start_trigger(key);
        let mut out = ctx.run_ui(Default::default(), |ui| options_items(app, ui));
        out.textures_delta.clear();
        invoke::finish().1
    }

    /// Tools > Options and the Options button list Document Setup, the
    /// dialog's last tab, which only the Layout menu had (#2006).
    #[test]
    fn the_options_list_has_document_setup() {
        let mut app = App::headless();
        assert!(app.has_document());
        assert!(run_in_options(&mut app, "menu.layout.document_options"));
        assert!(matches!(app.dialog, Dialog::Options));
        assert_eq!(
            app.options_page,
            crate::ui::dialogs::OptionsPage::DocumentGeneral
        );
        // With no drawing open there is no document to set up: greyed.
        app.dialog = Dialog::None;
        while app.has_document() {
            app.docs.remove(0);
        }
        assert!(!run_in_options(&mut app, "menu.layout.document_options"));
        assert!(matches!(app.dialog, Dialog::None));
    }
}

#[cfg(test)]
mod context_menu_filter_tests {
    use super::*;
    use crate::ui::context_menu_filter::{Preferences, Scope};

    #[test]
    fn replay_keeps_the_selected_dynamic_label_with_its_shared_operation_key() {
        let context = crate::theme::ui_context();
        let mut first = false;
        let mut second = false;
        replay::start(1);
        let mut output = context.run_ui(Default::default(), |ui| {
            first = item_label_keyed(ui, "palette.add_from_bitmap", "Eight colors", "", true);
            second = item_label_keyed(ui, "palette.add_from_bitmap", "Sixteen colors", "", true);
        });
        output.textures_delta.clear();
        let (key, label, count) = replay::finish_labelled();
        assert!(!first);
        assert!(second);
        assert_eq!(key.as_deref(), Some("palette.add_from_bitmap"));
        assert_eq!(label.as_deref(), Some("Sixteen colors"));
        assert_eq!(count, 2);
    }

    #[test]
    fn hidden_items_remain_collectable_and_executable_commands() {
        const KEY: &str = "menu.edit.copy";
        let context = crate::theme::ui_context();
        let mut preferences = Preferences::default();
        preferences.set_visible("canvas_object", KEY, false);
        let mut output = context.run_ui(Default::default(), |ui| {
            let _scope = Scope::new(&preferences, "canvas_object");
            let _invocation = invoke::Guard;
            invoke::start_collect();
            assert!(!item(ui, KEY, "Ctrl+C", true));
            let collected = invoke::finish().0;
            assert_eq!(collected.len(), 1);
            assert_eq!(collected.first().map(|entry| entry.key.as_str()), Some(KEY),);
            invoke::start_trigger(KEY);
            assert!(item(ui, KEY, "Ctrl+C", true));
            assert!(invoke::finish().1);
            assert!(!item(ui, KEY, "Ctrl+C", true));
        });
        output.textures_delta.clear();
    }

    #[test]
    fn every_check_radio_and_disabled_submenu_respects_visibility() {
        let context = crate::theme::ui_context();
        let mut preferences = Preferences::default();
        for key in [
            "ordinary",
            "ready",
            "check",
            "check_label",
            "check_pic",
            "radio",
            "check_disabled",
            "radio_disabled",
            "unfinished",
            "disabled_sub",
            "hidden_sub",
        ] {
            preferences.set_visible("canvas", key, false);
        }
        let mut output = context.run_ui(Default::default(), |ui| {
            ROWS.with(|rows| rows.borrow_mut().clear());
            let _scope = Scope::new(&preferences, "canvas");
            assert!(!item(ui, "ordinary", "", true));
            assert!(!item_label_keyed(ui, "ready", "A layer", "", true));
            assert!(!check(ui, "check", "", true));
            assert!(!check_label(ui, "A palette", "check_label", false));
            assert!(!check_pic(ui, "check_pic", "", false, None));
            assert!(!radio(ui, "radio", "", false));
            assert!(!check_if(ui, "check_disabled", false, false));
            assert!(!radio_if(ui, "radio_disabled", "", false, false));
            todo_sub(ui, "unfinished");
            sub_if(ui, "disabled_sub", false, |_| ());
            sub(ui, "hidden_sub", |_| ());
            ROWS.with(|rows| assert!(rows.borrow().is_empty()));
            let _ = item(ui, "visible", "", true);
            ROWS.with(|rows| {
                let rows = rows.borrow();
                assert_eq!(rows.len(), 1);
                assert_eq!(rows.first().map(|row| row.0.as_str()), Some("visible"));
            });
        });
        output.textures_delta.clear();
    }

    #[test]
    fn dynamic_targets_with_one_visibility_key_keep_distinct_widget_ids() {
        let context = crate::theme::ui_context();
        let mut output = context.run_ui(Default::default(), |ui| {
            ROW_IDS.with(|rows| rows.borrow_mut().clear());
            let _scope = Scope::new(&Preferences::default(), "objects_object");
            let _ = item_label_keyed(ui, "docker.move_to_layer", "First layer", "", true);
            let _ = item_label_keyed(ui, "docker.move_to_layer", "Second layer", "", true);
            ROW_IDS.with(|rows| {
                let rows = rows.borrow();
                assert_eq!(rows.len(), 2);
                let mut ids = rows.iter().map(|row| row.1);
                assert_ne!(ids.next(), ids.next());
            });
        });
        output.textures_delta.clear();
    }

    #[test]
    fn hiding_a_submenu_keeps_its_command_walk_single_and_executable() {
        let context = crate::theme::ui_context();
        let mut preferences = Preferences::default();
        preferences.set_visible("canvas", "hidden.submenu", false);
        preferences.set_visible("canvas", "child.command", false);
        let mut output = context.run_ui(Default::default(), |ui| {
            let _scope = Scope::new(&preferences, "canvas");
            let _invocation = invoke::Guard;
            invoke::start_trigger("child.command");
            let mut visits = 0;
            sub(ui, "hidden.submenu", |ui| {
                visits += 1;
                assert!(item(ui, "child.command", "", true));
            });
            assert_eq!(visits, 1);
            assert!(invoke::finish().1);
        });
        output.textures_delta.clear();
    }
}

#[cfg(test)]
mod empty_context_submenu_tests {
    use super::*;
    use crate::ui::context_menu_filter::{Preferences, Scope};

    fn draw(
        context: &egui::Context,
        preferences: &Preferences,
        scene: &str,
        key: &str,
        dynamic: bool,
    ) -> bool {
        let mut drawn = false;
        let mut output = context.run_ui(Default::default(), |ui| {
            let _scope = Scope::new(preferences, scene);
            drawn = sub_row_dynamic(ui, key, dynamic, |_| ()).is_some();
        });
        output.textures_delta.clear();
        drawn
    }

    #[test]
    fn all_hidden_static_children_remove_the_parent_without_running_its_body() {
        let context = crate::theme::ui_context();
        let cases: &[(&str, &[&str])] = &[
            ("context.internet_links", &["docker.hyperlink"]),
            ("docker.color_styles", &["docker.new_from_selection"]),
            (
                "context.frame_type",
                &[
                    "context.frame_none",
                    "context.frame_empty_clip_frame",
                    "context.frame_text",
                ],
            ),
            (
                "menu.object.order",
                &[
                    "menu.object.to_front_of_page",
                    "menu.object.to_back_of_page",
                    "menu.object.forward_one",
                    "menu.object.back_one",
                    "menu.object.in_front_of",
                    "menu.object.behind",
                    "menu.object.reverse_order",
                ],
            ),
            (
                "context.wrap_paragraph_text",
                &[
                    "context.wrap_text_on",
                    "context.wrap_contour_left",
                    "context.wrap_contour_right",
                    "context.wrap_contour_straddle",
                    "context.wrap_square_left",
                    "context.wrap_square_right",
                    "context.wrap_square_straddle",
                    "context.wrap_square_above_below",
                    "context.wrap_offset",
                ],
            ),
        ];
        for scene in ["canvas_object", "objects_object"] {
            for &(parent, children) in cases {
                let mut preferences = Preferences::default();
                for child in children {
                    preferences.set_visible(scene, child, false);
                }
                let mut output = context.run_ui(Default::default(), |ui| {
                    let _scope = Scope::new(&preferences, scene);
                    assert!(sub_row(ui, parent, |_| panic!("hidden body ran")).is_none());
                });
                output.textures_delta.clear();
                preferences.set_visible(scene, children[0], true);
                assert!(draw(&context, &preferences, scene, parent, false));
            }
        }
    }

    #[test]
    fn dynamic_object_styles_keep_a_branch_and_hiding_its_parent_hides_the_group() {
        let context = crate::theme::ui_context();
        let mut preferences = Preferences::default();
        for key in [
            "docker.new_style_from_selection",
            "docker.break_style_link",
            "docker.open_object_styles",
        ] {
            preferences.set_visible("canvas_object", key, false);
        }
        assert!(!draw(
            &context,
            &preferences,
            "canvas_object",
            "docker.object_styles",
            false
        ));
        assert!(draw(
            &context,
            &preferences,
            "canvas_object",
            "docker.object_styles",
            true
        ));
        preferences.set_visible("canvas_object", "docker.object_styles", false);
        assert!(!draw(
            &context,
            &preferences,
            "canvas_object",
            "docker.object_styles",
            true
        ));
    }

    #[test]
    fn nested_toolbar_and_palette_branches_follow_visible_leaf_operations() {
        let context = crate::theme::ui_context();
        let mut preferences = Preferences::default();
        for key in [
            "bars.size_default",
            "bars.size_extra_small",
            "bars.size_small",
            "bars.size_medium",
            "bars.size_large",
            "bars.size_extra_large",
            "bars.toolbox_reset",
            "bars.image_only",
            "bars.caption_only",
            "bars.caption_right",
            "menu.window.workspace_export",
            "menu.window.workspace_import",
            "bars.customize_options",
            "bars.item_properties",
            "bars.tool_options",
        ] {
            preferences.set_visible("toolbar", key, false);
        }
        assert!(!draw(
            &context,
            &preferences,
            "toolbar",
            "bars.customize",
            false
        ));
        preferences.set_visible("toolbar", "bars.size_small", true);
        assert!(draw(
            &context,
            &preferences,
            "toolbar",
            "bars.customize",
            false
        ));
        for scene in ["palette", "palette_swatch", "palette_document"] {
            for key in [
                "palette.size_xs",
                "palette.size_s",
                "palette.size_m",
                "palette.size_l",
                "palette.size_xl",
                "palette.rows_1",
                "palette.rows_2",
                "palette.rows_3",
                "palette.rows_4",
                "palette.rows_5",
                "palette.rows_6",
                "palette.rows_7",
                "palette.rows_8",
                "palette.rows_fit",
                "bars.top",
                "bars.bottom",
                "bars.left",
                "bars.right",
                "palette.float",
                "palette.open_as_bar",
                "palette.reset",
                "palette.rename",
            ] {
                preferences.set_visible(scene, key, false);
            }
            for parent in [
                "palette.size",
                "palette.rows",
                "palette.position",
                "palette.open_bar",
                "palette.palette",
            ] {
                assert!(!draw(&context, &preferences, scene, parent, false));
            }
            assert!(draw(
                &context,
                &preferences,
                scene,
                "palette.position",
                true
            ));
        }
    }

    #[test]
    fn hidden_branch_is_walked_once_in_command_mode_and_unscoped_rows_are_preserved() {
        let context = crate::theme::ui_context();
        let mut preferences = Preferences::default();
        preferences.set_visible("canvas_object", "docker.hyperlink", false);
        let mut visits = 0;
        let mut output = context.run_ui(Default::default(), |ui| {
            {
                let _scope = Scope::new(&preferences, "canvas_object");
                assert!(sub_row(ui, "context.internet_links", |_| {
                    visits += 1;
                })
                .is_none());
                assert_eq!(visits, 0);
                let _guard = invoke::Guard;
                invoke::start_trigger("docker.hyperlink");
                sub(ui, "context.internet_links", |ui| {
                    visits += 1;
                    assert!(item(ui, "docker.hyperlink", "", true));
                });
                assert_eq!(visits, 1);
                assert!(invoke::finish().1);
            }
            assert!(sub_row(ui, "context.internet_links", |_| ()).is_some());
        });
        output.textures_delta.clear();
    }
}

#[cfg(test)]
mod context_menu_order_tests {
    use super::*;
    use crate::ui::context_menu_filter::{ordered_menu, Preferences, Scope};

    #[test]
    fn context_menu_order_does_not_change_command_collection_or_repeat_actions() {
        let context = crate::theme::ui_context();
        let mut preferences = Preferences::default();
        preferences.set_order("canvas_object", "", &["menu.edit.delete", "menu.edit.copy"]);
        preferences.set_visible("canvas_object", "menu.edit.copy", false);
        let mut output = context.run_ui(Default::default(), |ui| {
            let _scope = Scope::new(&preferences, "canvas_object");
            let _invocation = invoke::Guard;
            invoke::start_collect();
            ordered_menu! { ui;
                "menu.edit.copy" => { assert!(!item(ui, "menu.edit.copy", "", true)); },
                "menu.edit.delete" => { assert!(!item(ui, "menu.edit.delete", "", true)); },
            }
            let entries = invoke::finish().0;
            assert_eq!(
                entries
                    .iter()
                    .map(|entry| entry.key.as_str())
                    .collect::<Vec<_>>(),
                ["menu.edit.copy", "menu.edit.delete"]
            );
            invoke::start_trigger("menu.edit.copy");
            let mut executed = 0;
            ordered_menu! { ui;
                "menu.edit.copy" => { if item(ui, "menu.edit.copy", "", true) { executed += 1; } },
                "menu.edit.delete" => { if item(ui, "menu.edit.delete", "", true) { executed += 1; } },
            }
            assert_eq!(executed, 1);
            assert!(invoke::finish().1);
        });
        output.textures_delta.clear();
    }

    #[test]
    fn context_menu_order_submenus_apply_their_own_saved_sibling_sequence() {
        let context = crate::theme::ui_context();
        let mut preferences = Preferences::default();
        preferences.set_order(
            "canvas_object",
            "menu.object.order",
            &["menu.object.back_one", "menu.object.forward_one"],
        );
        let mut output = context.run_ui(Default::default(), |ui| {
            let _scope = Scope::new(&preferences, "canvas_object");
            replay::start(usize::MAX);
            let mut visits = Vec::new();
            sub(ui, "menu.object.order", |_ui| {
                ordered_menu! { _ui;
                    "menu.object.forward_one" => { visits.push("forward"); },
                    "menu.object.back_one" => { visits.push("back"); },
                }
            });
            let _ = replay::finish();
            assert_eq!(visits, ["back", "forward"]);
        });
        output.textures_delta.clear();
    }
}
