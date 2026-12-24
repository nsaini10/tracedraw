//! User settings persisted between sessions: language, recent files,
//! workspace flags, tool defaults. Stored as JSON in the platform config
//! directory (`%APPDATA%\TraceDraw`, `~/Library/Application Support/TraceDraw`,
//! `$XDG_CONFIG_HOME/tracedraw`).

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

/// How large the buttons of the bars are (the bars' menu > Customize),
/// five sizes from Extra Small to Extra Large. Ctrl+wheel over a bar
/// steps through the same sizes. Saved as `extra_small`, `small`,
/// `medium`, `large` and `extra_large`; settings saved with three sizes
/// keep their meaning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ButtonSize {
    #[serde(alias = "ExtraSmall")]
    ExtraSmall,
    #[default]
    #[serde(alias = "Small")]
    Small,
    #[serde(alias = "Medium")]
    Medium,
    #[serde(alias = "Large")]
    Large,
    #[serde(alias = "ExtraLarge")]
    ExtraLarge,
}

/// The pixel sizes (points, at interface size 100 %) of one button size:
/// the toolbox's icon box (the side of its 24 unit design grid, see
/// `ui::icon_paint::Pen`), the toolbox's and the standard bars' buttons,
/// the standard bars' icon box, and the property bar's buttons and
/// icons. All are whole, even pixel sizes so an icon sits centred on
/// whole pixels in its button.
///
/// The toolbox's icon boxes are 16, 20, 24, 32 and 40, the padding
/// around them growing more slowly than the icon. The standard and
/// property bars' icons are drawn smaller at Large and Extra Large,
/// about 5/6 of the toolbox's box (standard bars 28 and 34, property bar
/// 24 and 28), so their heavier line icons keep 7 and 9 px of margin in
/// the button instead of nearly filling it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ButtonMetrics {
    pub icon: f32,
    pub button: f32,
    pub bar_icon: f32,
    pub prop_icon: f32,
    pub prop_button: f32,
}

impl ButtonSize {
    pub const ALL: [ButtonSize; 5] = [
        ButtonSize::ExtraSmall,
        ButtonSize::Small,
        ButtonSize::Medium,
        ButtonSize::Large,
        ButtonSize::ExtraLarge,
    ];

    /// The sizes of the buttons and icons at this size.
    pub fn metrics(self) -> ButtonMetrics {
        let (icon, button, bar_icon, prop_icon, prop_button) = match self {
            ButtonSize::ExtraSmall => (16.0, 22.0, 16.0, 14.0, 20.0),
            ButtonSize::Small => (20.0, 26.0, 20.0, 18.0, 24.0),
            ButtonSize::Medium => (24.0, 32.0, 24.0, 22.0, 28.0),
            ButtonSize::Large => (32.0, 42.0, 28.0, 24.0, 38.0),
            ButtonSize::ExtraLarge => (40.0, 52.0, 34.0, 28.0, 46.0),
        };
        ButtonMetrics {
            icon,
            button,
            bar_icon,
            prop_icon,
            prop_button,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            ButtonSize::ExtraSmall => "bars.size_extra_small",
            ButtonSize::Small => "bars.size_small",
            ButtonSize::Medium => "bars.size_medium",
            ButtonSize::Large => "bars.size_large",
            ButtonSize::ExtraLarge => "bars.size_extra_large",
        }
    }

    /// The size `steps` sizes up (down for a negative count) from this
    /// one, held at Extra Small and Extra Large: Ctrl+wheel over a bar
    /// steps its buttons' size by the notches turned.
    pub fn stepped(self, steps: i32) -> ButtonSize {
        let at = ButtonSize::ALL.iter().position(|s| *s == self).unwrap_or(0) as i64;
        let last = (ButtonSize::ALL.len() - 1) as i64;
        let to = (at + i64::from(steps)).clamp(0, last);
        ButtonSize::ALL[to as usize]
    }
}

/// What the toolbox's buttons show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Captions {
    #[default]
    ImageOnly,
    CaptionOnly,
    CaptionRight,
}

impl Captions {
    pub const ALL: [Captions; 3] = [
        Captions::ImageOnly,
        Captions::CaptionOnly,
        Captions::CaptionRight,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Captions::ImageOnly => "bars.image_only",
            Captions::CaptionOnly => "bars.caption_only",
            Captions::CaptionRight => "bars.caption_right",
        }
    }

    /// The icon shows.
    pub fn image(self) -> bool {
        self != Captions::CaptionOnly
    }

    /// The tool's name shows.
    pub fn caption(self) -> bool {
        self != Captions::ImageOnly
    }
}

/// A page size the user saved under a name, in millimetres (portrait or
/// landscape as saved).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageSizePreset {
    pub name: String,
    pub width_mm: f64,
    pub height_mm: f64,
}

/// Right-click menu visibility and sibling order, keyed by stable identifiers.
/// Empty preferences preserve all existing rows, including later commands.
/// Order paths name each enclosing submenu, so repeated actions are independent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(from = "ContextMenuPreferencesData")]
pub struct ContextMenuPreferences {
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    hidden: BTreeMap<String, BTreeSet<String>>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    order: BTreeMap<String, BTreeMap<String, Vec<String>>>,
}

/// Read the original visibility-only map as well as the extended preferences.
#[derive(Deserialize)]
#[serde(untagged)]
enum ContextMenuPreferencesData {
    Legacy(BTreeMap<String, BTreeSet<String>>),
    Structured {
        #[serde(default)]
        hidden: BTreeMap<String, BTreeSet<String>>,
        #[serde(default)]
        order: BTreeMap<String, BTreeMap<String, Vec<String>>>,
    },
}

impl From<ContextMenuPreferencesData> for ContextMenuPreferences {
    fn from(data: ContextMenuPreferencesData) -> Self {
        let (mut hidden, mut order) = match data {
            ContextMenuPreferencesData::Legacy(hidden) => (hidden, BTreeMap::new()),
            ContextMenuPreferencesData::Structured { hidden, order } => (hidden, order),
        };
        hidden.retain(|_, items| !items.is_empty());
        order.retain(|_, branches| {
            branches.retain(|_, items| {
                let mut seen = BTreeSet::new();
                items.retain(|key| !key.is_empty() && seen.insert(key.clone()));
                !items.is_empty()
            });
            !branches.is_empty()
        });
        Self { hidden, order }
    }
}

impl ContextMenuPreferences {
    /// Whether a row is shown in this menu. Other menus are independent.
    pub fn is_visible(&self, menu: &str, item: &str) -> bool {
        self.hidden
            .get(menu)
            .is_none_or(|items| !items.contains(item))
    }

    /// Whether this menu has any saved changes, including newer operations.
    pub fn has_overrides(&self, menu: &str) -> bool {
        self.hidden.get(menu).is_some_and(|items| !items.is_empty()) || self.has_order(menu)
    }

    /// Whether any sibling group in this menu has a custom order.
    pub fn has_order(&self, menu: &str) -> bool {
        self.order
            .get(menu)
            .is_some_and(|branches| !branches.is_empty())
    }

    /// The root has an empty path; nested paths join stable parent keys with `/`.
    pub fn order(&self, menu: &str, parent_path: &str) -> &[String] {
        self.order
            .get(menu)
            .and_then(|branches| branches.get(parent_path))
            .map_or(&[], Vec::as_slice)
    }

    /// Save sibling keys once. An empty order restores this branch's defaults.
    pub fn set_order(&mut self, menu: &str, parent_path: &str, items: &[&str]) {
        let mut seen = BTreeSet::new();
        let mut items: Vec<String> = items
            .iter()
            .filter(|key| !key.is_empty() && seen.insert(**key))
            .map(|key| (*key).to_owned())
            .collect();
        if items.is_empty() {
            if let Some(branches) = self.order.get_mut(menu) {
                branches.remove(parent_path);
                if branches.is_empty() {
                    self.order.remove(menu);
                }
            }
        } else {
            // Editing in an older version must not discard keys it cannot
            // display. Resetting the branch explicitly still clears them.
            let retained: Vec<_> = self
                .order(menu, parent_path)
                .iter()
                .filter(|key| !items.contains(key))
                .cloned()
                .collect();
            items.extend(retained);
            self.order
                .entry(menu.to_owned())
                .or_default()
                .insert(parent_path.to_owned(), items);
        }
    }

    /// Unknown saved keys stay in storage but never create rows. New operations
    /// follow the saved siblings in their own default order.
    pub fn ordered_items<'a>(
        &self,
        menu: &str,
        parent_path: &str,
        defaults: &[&'a str],
    ) -> Vec<&'a str> {
        let saved = self.order(menu, parent_path);
        let mut items = defaults.to_vec();
        if !saved.is_empty() {
            items.sort_by_key(|key| {
                saved
                    .iter()
                    .position(|item| item == key)
                    .unwrap_or(usize::MAX)
            });
        }
        items
    }

    /// Change only this row's visibility, keeping default preferences compact.
    pub fn set_visible(&mut self, menu: &str, item: &str, visible: bool) {
        if visible {
            if let Some(items) = self.hidden.get_mut(menu) {
                items.remove(item);
                if items.is_empty() {
                    self.hidden.remove(menu);
                }
            }
        } else {
            self.hidden
                .entry(menu.to_owned())
                .or_default()
                .insert(item.to_owned());
        }
    }

    /// Restore this menu without affecting any other menu's choices.
    pub fn reset_menu(&mut self, menu: &str) {
        self.hidden.remove(menu);
        self.order.remove(menu);
    }

    /// Restore every menu's default visibility and sibling order.
    pub fn reset_all(&mut self) {
        self.hidden.clear();
        self.order.clear();
    }

    pub fn is_default(&self) -> bool {
        self.hidden.is_empty() && self.order.is_empty()
    }

    /// A menu drawing scope owns its filters without borrowing the app.
    pub(crate) fn hidden_items(&self, menu: &str) -> BTreeSet<String> {
        self.hidden.get(menu).cloned().unwrap_or_default()
    }

    /// A drawing scope owns its orders without retaining an app borrow.
    pub(crate) fn menu_orders(&self, menu: &str) -> BTreeMap<String, Vec<String>> {
        self.order.get(menu).cloned().unwrap_or_default()
    }
}

/// The most seconds Options > General can keep the splash screen up
/// (#4340).
pub const SPLASH_MAX_SECONDS: f32 = 10.0;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Macros keep going past what TraceDraw cannot do (the step is
    /// skipped and listed when the macro ends) instead of stopping with an
    /// error (#4315).
    pub macros_keep_going: bool,
    /// Edit > Select Similar > Close Look: how far apart colours, outline
    /// widths and opacity may be, 0 to 100 %.
    pub similar_tolerance: u32,
    pub language: String,
    /// Options > Global > General > My interface terms (#5517): words of
    /// the interface this user wants shown with other words, each pair
    /// the text as shown and the text to show instead. Kept on this
    /// computer only; empty at first, every text as the language has it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interface_terms: Vec<(String, String)>,
    /// The Palette Generator's gallery of saved palettes (#4564).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub saved_palettes: Vec<crate::palette_gen::SavedPalette>,
    pub recent_files: Vec<PathBuf>,
    /// Options > General: how many documents the recent list keeps, 1 to
    /// `RECENT_DOCUMENTS_MAX` (#4608); the Welcome Screen shows them all,
    /// File > Open Recent the first 10.
    #[serde(default = "default_recent_documents")]
    pub recent_documents: usize,
    /// Options > General: the Welcome Screen shows the recent documents
    /// as large thumbnails in a grid instead of the list. Off by default.
    #[serde(default)]
    pub recent_as_tiles: bool,
    pub workspace: String,
    /// Window > Workspace > Simple Interface: the menus and the toolbox
    /// leave out the specialist commands and tools (#4569, ui/simple.rs).
    #[serde(default)]
    pub simple_interface: bool,
    /// Window > Workspace > Custom: the user's own layout of bars and
    /// panels, kept apart from the built-in workspaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_workspace: Option<crate::workspace_file::WorkspaceFile>,
    /// The custom workspace is the one in use.
    #[serde(default)]
    pub custom_workspace_on: bool,
    /// Find Functions: the rows chosen last, newest first (#4574).
    #[serde(default)]
    pub search_recent: Vec<String>,
    /// Find Functions: the rows starred, listed first (#4574).
    #[serde(default)]
    pub search_favorites: Vec<String>,
    /// The Find Functions field at the end of the menu bar (#4574).
    #[serde(default = "default_true")]
    pub search_field: bool,
    /// Find Functions: the box's width and list height, as the user left
    /// them with its corner; none keeps the usual size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_box_size: Option<[f32; 2]>,
    pub show_welcome_on_start: bool,
    /// Help > Mark New Features, kept across starts and updates (#4325).
    pub mark_new_features: bool,
    /// Help > Mark TraceDraw-Only Features (#4680).
    #[serde(default)]
    pub mark_own_features: bool,
    /// The version of the last start: the first start of a newer one
    /// opens What's New when Mark New Features is on (#4325).
    pub last_run_version: String,
    /// The Welcome Screen tab was closed: it shows as its house alone
    /// until the Welcome Screen is shown again (#677).
    pub welcome_tab_closed: bool,
    /// The Special thanks card was shown on the Welcome Screen once; it
    /// does not come back (`ui::thanks`).
    pub thanks_card_seen: bool,
    /// The Crop tool cuts an upright picture's pixels instead of putting
    /// it in a clip frame (#1913).
    pub crop_picture_pixels: bool,
    /// Options > Tools > Table: what Tab does in a cell.
    #[serde(default)]
    pub table: crate::table_tool::TablePrefs,
    pub units: String,
    pub nudge_mm: f64,
    /// Shift+Arrow distance (super nudge), mm.
    #[serde(default = "default_super_nudge")]
    pub super_nudge_mm: f64,
    /// Ctrl+Arrow distance (micro nudge), mm.
    #[serde(default = "default_micro_nudge")]
    pub micro_nudge_mm: f64,
    /// How much wider and longer the font list was dragged, points (#4791).
    pub font_list_grow: [f32; 2],
    /// The font list shows the selected text in each font instead of the
    /// family names (#4791).
    pub font_list_show_text: bool,
    /// The Objects panel lists a layer collapsed the first time it shows
    /// it (#4640).
    pub objects_layers_start_collapsed: bool,
    /// Objects panel: only the layers listed, their objects hidden, as
    /// if every layer were collapsed (#5800). Off at first.
    #[serde(default)]
    pub objects_layers_only: bool,
    /// Page Overview: how the pages are laid out (#5721). A grid at
    /// first, as before.
    #[serde(default)]
    pub page_overview_layout: PageOverviewLayout,
    /// Page Overview: the space between the pages, interface points
    /// (#5721).
    #[serde(default = "default_page_overview_gap")]
    pub page_overview_gap: f32,
    /// Nudge distances kept in the list beside the Nudge field, mm (#4797).
    pub nudge_presets_mm: Vec<f64>,
    pub duplicate_offset_mm: [f64; 2],
    pub default_dpi: f64,
    pub snap: SnapPrefs,
    pub shortcuts: Vec<(String, String)>,
    /// The Node editing shortcut table (#3243): menu command keys and
    /// tool ids with keys that hold only while the Shape tool is chosen,
    /// looked at before [`Settings::shortcuts`]; a key not in it does
    /// what it does elsewhere.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub node_shortcuts: Vec<(String, String)>,
    /// The Text editing shortcut table (#5343): keys that hold only while
    /// the Text tool is chosen, looked at before [`Settings::shortcuts`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub text_shortcuts: Vec<(String, String)>,
    /// The Effects shortcut table (#5343): keys that hold only while an
    /// effect tool (shadows, contour, blend, distort, envelope, extrude,
    /// transparency) is chosen, looked at before [`Settings::shortcuts`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effect_shortcuts: Vec<(String, String)>,
    /// Pictures the user chose for menu commands (#2100): the command's
    /// key and the picture's source, another command's key or a tool
    /// ("tool:" and its id). Shown in the menus and on toolbar buttons.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub command_icons: Vec<(String, String)>,
    /// The program Edit Bitmap opens pictures in (a path; empty for the
    /// system's program for PNG files, #593).
    #[serde(default)]
    pub bitmap_editor: String,
    /// Options > File Locations > Shelf folder (#1987): the folder the
    /// Shelf keeps its file in, to put it on another disk or share it;
    /// empty (at first) for the preferences folder.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub shelf_folder: String,
    /// The program Edit in Spreadsheet opens a table's workbook in (a
    /// path; empty for the system's program for `.xlsx` files, #4144).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub spreadsheet_editor: String,
    pub last_dir: Option<PathBuf>,
    /// The folder of pictures the bitmap pattern picker lists as tiles
    /// (#3323).
    pub pattern_folder: Option<PathBuf>,
    /// The pattern folder's pictures show their file names in Edit Fill,
    /// else only larger thumbnails (#3323).
    #[serde(default = "default_true")]
    pub pattern_folder_names: bool,
    /// The folder exported to last: File > Export's dialog opens there
    /// (#1817).
    pub last_export_dir: Option<PathBuf>,
    /// Quick Export destinations used on this computer, newest first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub quick_export_folders: Vec<PathBuf>,
    /// Folders bookmarked in the Save Drawing dialog (#1391).
    pub folder_bookmarks: Vec<PathBuf>,
    pub color: ColorPrefs,
    /// Show the Outline flyout in the toolbox (hidden by default).
    pub show_outline_flyout: bool,
    /// Tool shown by each toolbox group (tool ids, one per group): the one
    /// last used from its flyout.
    #[serde(default)]
    pub toolbox: Vec<String>,
    /// Default action of the mouse wheel: zoom (the default) or scroll.
    #[serde(default = "default_true")]
    pub wheel_zooms: bool,
    /// What Print Preview's View button shows, as it was last left: the
    /// rulers, the strip of sheets and the options panel (#3603).
    #[serde(default = "default_true")]
    pub print_preview_rulers: bool,
    #[serde(default = "default_true")]
    pub print_preview_strip: bool,
    #[serde(default = "default_true")]
    pub print_preview_options: bool,
    /// The view a drawing opens in (#1134).
    #[serde(default)]
    pub open_view: OpenView,
    /// The zoom, in percent, of the Zoom level choice of `open_view`
    /// (#1266).
    #[serde(default = "default_open_zoom_percent")]
    pub open_zoom_percent: f32,
    /// Arrowheads created with Object > Create > Arrowhead.
    #[serde(default)]
    pub custom_arrowheads: Vec<tracedraw_core::Arrowhead>,
    /// Dash patterns made with Edit Line Style (on, off, ... lengths in
    /// outline widths).
    #[serde(default)]
    pub custom_dashes: Vec<Vec<f64>>,
    /// Page sizes saved in Document Setup > Page Size, listed in every
    /// page size list after the favourites.
    #[serde(default)]
    pub page_sizes: Vec<PageSizePreset>,
    /// The unit outline widths are shown and typed in (a unit id, "pt"
    /// by default); widths are kept in millimetres.
    #[serde(default = "default_outline_units")]
    pub outline_units: String,
    /// Options > Text > Display > Text units: the unit font sizes are shown
    /// and typed in (a unit id, "pt" by default); sizes are kept in
    /// points (#529).
    #[serde(default = "default_outline_units")]
    pub text_units: String,
    /// Options > Text > Display > Size by capital height (#4419): the
    /// font size is shown and typed as the height its capital letters
    /// stand (an H) rather than the em; sizes are still kept in points.
    #[serde(default)]
    pub text_size_by_caps: bool,
    /// Grid, ruler and guideline settings new drawings start with
    /// (Document Setup > Save as Default).
    #[serde(default)]
    pub document_defaults: DocumentDefaults,
    /// Object styles kept for every drawing (#4416): the Object Styles
    /// panel adds a drawing's style here, offers these to any drawing,
    /// and each new drawing starts with them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub object_style_library: Vec<tracedraw_core::ObjectStyle>,
    /// Options > Text > Autocorrect.
    #[serde(default)]
    pub autocorrect: crate::autocorrect::AutocorrectPrefs,
    /// Options > Text > Spelling.
    #[serde(default)]
    pub spelling: SpellingPrefs,
    /// Thesaurus file picked by the user (Text > Proofing > Thesaurus).
    #[serde(default)]
    pub thesaurus_file: Option<PathBuf>,
    /// Options > General: show the Create a New Document dialog for File >
    /// New (off: new drawings use the last settings at once).
    #[serde(default = "default_true")]
    pub show_new_document_dialog: bool,
    /// View > Scrollbars: the drawing window's scrollbars shown (off:
    /// the drawing takes their room; the page tabs and the Navigator
    /// button stay, #1344).
    #[serde(default = "default_true")]
    pub show_scrollbars: bool,
    /// The Create a New Document dialog's last used settings.
    #[serde(default)]
    pub new_document: crate::new_document::NewDocSettings,
    /// Colour of the area around the page (Customization > Appearance).
    #[serde(default = "default_desktop")]
    pub desktop_rgb: [u8; 3],
    /// The desktop colour was picked: white too is then white, not the
    /// theme's colour that white stood for (#530).
    #[serde(default)]
    pub desktop_custom: bool,
    /// What the status bar's first field shows.
    #[serde(default)]
    pub status_info: crate::ui::status::StatusInfo,
    /// Toolbox flyouts hidden with the toolbox's "+" button (the id of
    /// each flyout's first tool).
    #[serde(default)]
    pub toolbox_hidden: Vec<String>,
    /// Tools left out of their flyout with the toolbox's "+" menu (tool
    /// ids); a flyout always keeps at least one tool.
    #[serde(default)]
    pub toolbox_hidden_tools: Vec<String>,
    /// The bars' menu > Customize > Default Button Size: how large the
    /// buttons of every bar are (Small at first, as in the reference
    /// program; a size already saved stays).
    #[serde(default)]
    pub button_size: ButtonSize,
    /// The property bar's Autofit Page: the margin (mm) left around the
    /// drawing when the page is fitted to it.
    #[serde(default)]
    pub fit_page_margin: f64,
    /// Autofit Page's popup shows the page it would make while open
    /// (#659).
    #[serde(default = "default_true")]
    pub fit_page_preview: bool,
    /// The toolbox's own button size, when it does not follow the default.
    #[serde(default)]
    pub toolbox_button_size: Option<ButtonSize>,
    /// What the toolbox's buttons show: the icon, the tool's name, or both.
    #[serde(default)]
    pub toolbox_captions: Captions,
    /// Customization > Appearance > Interface size, relative to the
    /// scaling the system gives the monitor (1.0 = 100 %, the size of
    /// other programs, a zoom of `ui::BASE_ZOOM`); 0 is 100 % too.
    /// Preferences written before sizes were relative kept absolute sizes
    /// as `ui_scale`, which is ignored.
    #[serde(default)]
    pub ui_size: f32,
    /// Customization > Appearance > Sharp interface: the interface size
    /// rounded to whole screen pixels per point (D#5140), off at first.
    #[serde(default)]
    pub sharp_ui: bool,
    /// Customization > Appearance > Effect rows alike: every effect an
    /// object has, in the Properties and Effects panels, drawn as the
    /// same kind of row (an eye, the name, then its buttons at the right
    /// edge clear of the scroll bar), the stackable effects' list too
    /// (#5223); off at first, which keeps the rows as they were.
    #[serde(default)]
    pub effect_rows_alike: bool,
    /// Customization > Appearance > Blue handles on symbols: the Pick
    /// tool's handles are blue when every selected object is a symbol
    /// instance (#5163); off at first, the handles stay black.
    #[serde(default)]
    pub symbol_handles_blue: bool,
    /// Customization > Appearance > Arrowheads drawn: the Outline panel
    /// and the Arrowhead editor draw the heads in their lists, as the
    /// top toolbar does, the name as the tip (#3879); off at first.
    #[serde(default)]
    pub arrowheads_drawn: bool,
    /// Customization > Appearance > Taller number boxes: 2 px of air
    /// above and below the value, taller arrows drawn a size up (#3880);
    /// off at first.
    #[serde(default)]
    pub tall_number_boxes: bool,
    /// Customization > Appearance > Other node pictures: Join Nodes shows
    /// two ends pulled into one node, Break Curve one node cut in two
    /// (#4854); off at first.
    #[serde(default)]
    pub alt_node_icons: bool,
    /// Customization > Appearance > Symbols in four lines (#3497): each
    /// symbol of the Symbols panel on four lines, its picture at the left
    /// spanning them, the name and the count of uses beside it, then
    /// Insert and Edit, Duplicate and Replace two to a line. Off at first.
    #[serde(default)]
    pub symbols_four_lines: bool,
    /// Customization > Appearance > Print Preview in tabs (#4531): the
    /// options panel of Print Preview shows Print (pages, scale and the
    /// layout presets), Prepress, and Layout and imposition one at a time,
    /// picked by tabs. Off at first: every section one under the other.
    #[serde(default)]
    pub print_preview_tabs: bool,
    /// Customization > Appearance > Every effect in one list (#4983): the
    /// Effects panel starts with one searchable list of every kind of
    /// effect (the tools' live effects, the stackable looks and the bitmap
    /// effects), each added to the selection with a click. Off at first.
    #[serde(default)]
    pub effects_one_list: bool,
    /// Customization > Appearance > Everyday text controls first (#5135):
    /// with a text selected, the Properties panel shows the font, size,
    /// paint and paragraph settings first and keeps the advanced character
    /// settings (offsets, styles, OpenType, axes) in a fold under them.
    /// Off at first.
    #[serde(default)]
    pub properties_text_everyday: bool,
    /// Customization > Appearance > Compact object properties (#4477):
    /// the outline section of the Properties panel shows the line ends
    /// and arrowheads only for open lines, the line styles on one line,
    /// and the print and advanced settings in a fold at its end. Off at
    /// first.
    #[serde(default)]
    pub properties_compact: bool,
    /// Customization > Appearance > Names above the property bar's fields
    /// (#4750): a field the property bar names with words has its name in
    /// small letters above it instead of beside it. Off at first.
    #[serde(default)]
    pub propbar_names_above: bool,
    /// Customization > Appearance > Number boxes as value bars (#4750): a
    /// number box with limits shows how far along them its value is as a
    /// bar, with an arrow at each side, a drag along it changing the value
    /// and a double click typing one. Off at first.
    #[serde(default)]
    pub value_bars: bool,
    /// Customization > Appearance > Sliders beside number boxes (#5712):
    /// a number box with limits gets a slider track after it, marked at
    /// its ends, its quarters and zero. Off at first.
    #[serde(default)]
    pub graduated_sliders: bool,
    /// Customization > Appearance > Help strip at the bottom of the
    /// drawing (#5713): what the active tool or the control pointed at
    /// does, on a see-through line over the drawing's foot. Off at first.
    #[serde(default)]
    pub help_strip: bool,
    /// Options > Edit > Bitmap effect settings in a window of their own
    /// (#5714): an effect's settings float apart from the Effects docker,
    /// leave the docker in front as it was, and stay open after Apply
    /// until closed. Off at first.
    #[serde(default)]
    pub fx_window: bool,
    /// Customization > Appearance > Leaner drawing tools' bar (#5358):
    /// the Freehand, Bezier, Pen and other curve tools' property bar
    /// leaves out the page's controls (size, units, nudge) when nothing
    /// is selected and the nudge distances with a selection. Off at
    /// first.
    #[serde(default)]
    pub drawing_bar_compact: bool,
    /// Options > Appearance > "Gradient node bar: transparency only in
    /// its colour picker" (D#5383): off at first. On, the bar shown at a
    /// gradient's chosen node on the drawing leaves out its own
    /// transparency slider, the picker under its colour button holding
    /// the node's transparency already (the Transparency tool's bar keeps
    /// its slider, having no colour button).
    #[serde(default)]
    pub node_bar_one_transparency: bool,
    /// Options > General: show the splash screen while TraceDraw starts.
    #[serde(default = "default_true")]
    pub show_splash: bool,
    /// Options > General: the least time, in seconds, the splash screen
    /// stays up so its name and version can be read (#4340); 0, the
    /// default, lets it go as soon as the program is ready.
    #[serde(default)]
    pub splash_seconds: f32,
    /// Options > General: draw the window with the graphics card (off:
    /// its software adapter), from the next start (#445).
    #[serde(default = "default_true")]
    pub hardware_acceleration: bool,
    /// The graphics card chosen by name; empty, the fastest one.
    #[serde(default)]
    pub gpu_adapter: String,
    /// Options > General: blur large drop shadows shown on screen on the
    /// graphics card (gpu_fx.rs); exports and printing stay on the CPU.
    #[serde(default)]
    pub gpu_effects: bool,
    /// The renderer that opened the window when the first choice could
    /// not ("software" or "gl"); cleared when the choice changes.
    #[serde(default)]
    pub working_renderer: String,
    /// The OpenGL renderer once read back drawn on this computer: later
    /// starts skip the check of its frames, so a slow first frame (a heavy
    /// drawing still loading) is never taken for a blind driver (#4236).
    #[serde(default)]
    pub gl_drawn: bool,
    /// Options > General, Linux: on a Wayland desktop that leaves the
    /// title bar to the application, open the window through XWayland so
    /// that the desktop draws its own and file drops arrive, from the
    /// next start (#2070, #2486, `title_bar.rs`). On by default; off keeps
    /// the native Wayland window.
    #[serde(default = "default_true")]
    pub system_title_bar: bool,
    /// Options > General: File > Save As (and Save of a drawing without a
    /// file) opens the system's save dialog instead of TraceDraw's Save
    /// Drawing dialog, the type chosen there by its filter and the
    /// versions the Options set (#2965). Off by default everywhere: the
    /// system's dialog has no version choice, and the macOS one shows no
    /// type either, so a `.cdr` could not be chosen (#3811).
    #[serde(default = "default_system_save_dialog")]
    pub system_save_dialog: bool,
    /// Options > General: after the system's save dialog, a short window
    /// with the version and the options of the type chosen there, the
    /// folder list left out (#5237, #4490). Off at first.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub system_save_options: bool,
    /// Options > General: only one TraceDraw runs at a time (#5188). A
    /// later start, with files or without, goes to the running window,
    /// which comes to the front, and ends; `--new-instance` still opens a
    /// window of its own. Off by default: a start without files opens a
    /// window of its own, as before. Read at start-up, before the rest of
    /// the settings (see [`one_window_only`]).
    #[serde(default)]
    pub single_instance: bool,
    /// Customization > Appearance: dialogs open in the middle of the
    /// window and stay there; off (the default), they move by their title
    /// bar and open where they were left.
    #[serde(default)]
    pub center_dialogs: bool,
    /// Customization > Appearance: shadows under menus and dialogs (off
    /// draws less, for slower graphics).
    #[serde(default = "default_true")]
    pub ui_shadows: bool,
    /// The thank-you for the stars on GitHub was shown once at a start
    /// (0.60.1); it now plays only from Help > About, and this is kept so
    /// settings files keep reading the same.
    #[serde(default)]
    pub stars_milestone_shown: bool,
    /// Customization > Appearance: open menus let the window show
    /// through, at `menu_opacity` (off by default).
    #[serde(default)]
    pub translucent_menus: bool,
    /// How solid translucent menus are, 0.5 to 1.
    #[serde(default = "default_menu_opacity")]
    pub menu_opacity: f32,
    /// Appearance: tool icons in a colour per group instead of the
    /// theme's icon colour.
    #[serde(default)]
    pub colored_icons: bool,
    /// General: a drag left or right on a number box itself slides its
    /// value, a click still types into it (#4984). Off by default.
    #[serde(default)]
    pub drag_number_boxes: bool,
    /// The Object Size box shows the size on the selection as it is typed
    /// (#3799); off: the selection keeps its size until OK.
    #[serde(default)]
    pub object_size_live: bool,
    /// Appearance: the panel tabs at the window's sides show their
    /// pictures alone, the name in the tab's tip. Off (the default) they
    /// show the picture and the name, the column sliding when the tabs
    /// do not fit (#2902).
    #[serde(default)]
    pub docker_tabs_icons_only: bool,
    /// Grid settings saved under a name in the Grid panel (#4395), for
    /// any document.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grid_presets: Vec<GridPreset>,
    /// Customization > Appearance > Theme: "light", "medium_light",
    /// "medium_dark" or "dark".
    #[serde(default)]
    pub theme: String,
    /// Where the toolbox, palette, toolbars and status bar sit.
    #[serde(default)]
    pub bars: crate::ui::bars::BarLayout,
    /// The buttons of the Standard and Zoom toolbars, by bar, when
    /// changed (see ui/bar_items.rs).
    #[serde(default)]
    pub bar_items: std::collections::BTreeMap<String, Vec<String>>,
    /// Customization > Context Menus: hidden rows for each right-click location.
    #[serde(default, skip_serializing_if = "ContextMenuPreferences::is_default")]
    pub context_menus: ContextMenuPreferences,
    /// Customization > Context Menus: the macros (their command keys,
    /// `menu.macro.Project|Module|Macro`) added at the end of the
    /// drawing's right-click menu (#5024, #4820). None at first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context_macros: Vec<String>,
    /// The main window as it was left: maximized, else its inner size in
    /// points ([0, 0] until the first exit).
    #[serde(default = "default_true")]
    pub window_maximized: bool,
    #[serde(default)]
    pub window_size: [f32; 2],
    /// Options > General: what opens at start-up.
    #[serde(default)]
    pub startup: Startup,
    /// Options > General: undo levels.
    #[serde(default = "default_undo_levels")]
    pub undo_levels: usize,
    /// Options > General: Undo and Redo select the objects the step
    /// changed (#4658). Off by default: the selection stays as it is.
    #[serde(default)]
    pub undo_selects_changed: bool,
    /// Options > Display.
    #[serde(default = "default_true")]
    pub show_tooltips: bool,
    /// Options > Display: resting the pointer on a button with a list
    /// (a toolbox flyout, a drop-down list, a menu button) opens it,
    /// with no click. Off by default.
    #[serde(default)]
    pub hover_opens_lists: bool,
    /// Options > Display: the arrowhead under the pointer in the
    /// Properties list of arrowheads shows on the selected lines while
    /// the list is open (#5097). Off by default.
    #[serde(default)]
    pub arrowhead_list_preview: bool,
    /// The Font Manager's folders, installed files, Favorites and
    /// collections.
    #[serde(default)]
    pub font_manager: crate::ui::font_manager::FontManagerPrefs,
    /// TraceCut: shown or not (Options > General) and the tool picked
    /// last.
    #[serde(default)]
    pub tracecut: crate::tracecut::TraceCutPrefs,
    #[serde(default)]
    pub hide_bbox_curve_tools: bool,
    /// Options > Display: the Pick tool selects and drags the nodes of a
    /// selected curve (node tracking).
    #[serde(default)]
    pub node_tracking: bool,
    /// Options > Display: while the selection is moved, scaled, turned or
    /// slanted, the objects themselves are drawn where they would go, not
    /// only their outline (#3569). Off by default.
    #[serde(default)]
    pub live_transform_preview: bool,
    /// Options > Display: with Show objects while transforming on, the
    /// drag outline is drawn over the objects too (#3704: hide it).
    #[serde(default = "default_true")]
    pub transform_outline_over_objects: bool,
    /// Options > Display: a selected clip frame shows the dashed outlines
    /// of what it holds, past its edge too (#3804). Off at first: only
    /// what the frame shows is seen (#5656).
    #[serde(default)]
    pub clip_contents_outline: bool,
    /// Options > Display: Wireframe draws each layer's objects in the
    /// colour given to the layer in Layer Properties (#5799). Off at
    /// first: all black.
    #[serde(default)]
    pub wire_layer_colors: bool,
    /// Options > Display: Wireframe shows only the objects a blend,
    /// contour or extrusion is made from, without its steps or body
    /// (#6180). Off at first: everything as outlines.
    #[serde(default)]
    pub simple_wireframe: bool,
    /// Guidelines panel: the types side by side and every guideline
    /// listed under a heading for its type (#5838). Off at first: a list
    /// of types, and the guidelines of the type chosen.
    #[serde(default)]
    pub guides_grouped: bool,
    /// Every drawing saved or opened shows its progress window at once,
    /// read and written on a worker thread whatever its size (#5781).
    /// Off at first: only large files, after a moment.
    #[serde(default)]
    pub progress_every_file: bool,
    /// Options > Customization > Commands: Ctrl+W closes the drawing and
    /// Ctrl+Q exits (#5853); Refresh Window moves to Ctrl+F5 and Convert
    /// to Curves to Alt+Shift+C. Off at first: the keys stay as they were.
    /// Turning it on or off adds or takes away those keys among the user's
    /// own (`crate::shortcuts::set_close_quit_keys`).
    #[serde(default)]
    pub close_quit_keys: bool,
    /// Transformations > Size: Scale by a measure (#5880), a length of
    /// the selection given and the length it is to become, the selection
    /// scaled in proportion. Off at first: the page as it was.
    #[serde(default)]
    pub size_by_measure: bool,
    /// Options > Edit (Advanced): Duplicate Page names the copy of a page
    /// named by a number with the next number (#6542). Off at first:
    /// copies keep the usual copy name.
    #[serde(default)]
    pub page_copy_next_number: bool,
    /// Options > Clip Frames: Extract Contents gives back the plain shape
    /// the frame was made from instead of an empty frame (#6564). Off at
    /// first: the frame stays, empty, as before.
    #[serde(default)]
    pub extract_frees_frame: bool,
    /// Options > Display: pictures drawn larger than their pixels are
    /// smoothed on screen (#4989). Off shows each pixel as a hard-edged
    /// square, for tracing low-resolution artwork; exports keep smoothing.
    #[serde(default = "default_true")]
    pub smooth_bitmaps: bool,
    /// Options > Display: exports and other final renders resample a
    /// picture drawn smaller than its pixels with a Lanczos filter and
    /// smooth an enlarged one bicubically (#5924). Off at first.
    #[serde(default)]
    pub fine_resampling: bool,
    /// Options > Display: raster exports drawn this many times larger
    /// each way and reduced back, so shapes that meet edge to edge leave
    /// no seam (#5925): 1 (off, the default), 2 or 4.
    #[serde(default = "default_one_u8")]
    pub export_supersample: u8,
    /// Edit Symbol on a placed instance (a double-click on it) edits its
    /// objects where it stands, the rest of the drawing shown and every
    /// other instance following each change, with a box around the one
    /// being edited (#5088). Off opens them on a clean sheet.
    #[serde(default)]
    pub symbols_in_place: bool,
    /// Options > Display: a selected clip frame shows its own shape as a
    /// solid line over what it holds, so the frame's edge can be seen
    /// over a picture inside it (#3804). Off by default.
    #[serde(default)]
    pub clip_frame_outline: bool,
    /// Options > Display: a drag near the window's edge scrolls the view
    /// (#2051). Off keeps the view still (#4479).
    #[serde(default = "default_true")]
    pub auto_pan: bool,
    /// Options > Display: Shift, Ctrl, Alt and Delete on the drawing,
    /// where there is a touch screen (#1996).
    #[serde(default = "default_true")]
    pub touch_keys: bool,
    /// Options > Display: the touch bars beside the selection, where
    /// there is a touch screen (#1691).
    #[serde(default = "default_true")]
    pub touch_selection_bar: bool,
    /// Options > Display: the same bars with a mouse too, where no finger
    /// touched the screen (#3456). Off at first.
    #[serde(default)]
    pub selection_bar_mouse: bool,
    /// Options > Nodes and Handles: the handles of one turned object stand on its
    /// own turned box, so a side handle changes its width or height along
    /// its own axes without slanting it (#4535). Off at first.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub handles_turn_with_object: bool,
    /// Options > Text: a style with text parts given while a text is
    /// being edited goes to the selected characters (its character part)
    /// and to the paragraphs at the caret (its paragraph part) instead of
    /// the whole object (#5050). Off at first.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub styles_on_text_ranges: bool,
    /// Options > Display: where the touch bars' column stands (#5042):
    /// beside the selection at first, or along the drawing's left edge,
    /// top or bottom.
    #[serde(default, skip_serializing_if = "crate::touch_bars::BarPlace::is_beside")]
    pub touch_bar_place: crate::touch_bars::BarPlace,
    #[serde(default = "default_true")]
    pub preview_page_border: bool,
    /// View > Page: the page border drawn over the drawing instead of
    /// under it (#4527). Off at first.
    #[serde(default)]
    pub page_border_above: bool,
    /// View > Page: the bleed line drawn over the drawing (#4527). Off at
    /// first.
    #[serde(default)]
    pub bleed_above: bool,
    /// Options > Display > Full-screen preview: the colour round the page
    /// in the full-screen preview (F9), white at first (#3930).
    #[serde(default = "default_preview_background")]
    pub preview_background: [u8; 3],
    /// Options > Display > Full-screen preview: F9 shows the whole page
    /// filling the screen instead of the drawing at the zoom it has in
    /// the window (#4239). Off at first.
    #[serde(default)]
    pub preview_fit_page: bool,
    /// Options > Display > Full-screen preview: dragging with the middle
    /// button moves the drawing in the full-screen preview (F9), as it
    /// does in the window (#6273). Off at first: any click closes it.
    #[serde(default)]
    pub preview_middle_pan: bool,
    /// Document Setup > Layout > Margins: the four page margins linked,
    /// so changing one sets all four to it (#4030).
    #[serde(default)]
    pub page_margins_linked: bool,
    /// The preview's colour was picked: white too is then white, not the
    /// colour round the page in the drawing window, which the unpicked
    /// white stands for (a dark theme's grey, #4027).
    #[serde(default)]
    pub preview_background_custom: bool,
    /// Options > Document > Page size: how the page's shadow and border
    /// look on screen (#3078).
    #[serde(default, skip_serializing_if = "PageLook::is_default")]
    pub page_look: PageLook,
    /// Options > Edit: Ctrl constrains rotation and line angles to
    /// multiples of this angle (degrees).
    #[serde(default = "default_constrain_angle")]
    pub constrain_angle: f64,
    /// The symmetry bar's Show symmetry lines (on at first).
    #[serde(default = "default_true")]
    pub symmetry_show_lines: bool,
    /// The symmetry bar's Show full preview: copies drawn in full while a
    /// symmetry is edited (off at first: outlines in red).
    #[serde(default)]
    pub symmetry_full_preview: bool,
    /// The Corners docker's Preview: the result drawn on the page as a
    /// dashed outline while the docker is open (on at first, #1759).
    #[serde(default = "default_true")]
    pub corners_preview: bool,
    /// Options > Edit: decimal places of distances in the property bar
    /// and the status bar.
    #[serde(default = "default_precision")]
    pub precision: u32,
    /// Options > Nodes and Handles.
    #[serde(default)]
    pub nodes: NodePrefs,
    /// Options > Clip Frames.
    #[serde(default)]
    pub clip_frame: ClipFramePrefs,
    /// Options > Save.
    #[serde(default)]
    pub backup: BackupPrefs,
    /// Options > Text: Ctrl+Numpad 8 and 2 change the font size by this
    /// many points.
    #[serde(default = "default_text_increment")]
    pub text_increment_pt: f64,
    /// Options > Text > Paragraph Text: the distance between the default
    /// tab stops of a paragraph with no stops of its own, mm (#1852).
    #[serde(default = "default_tab_spacing")]
    pub default_tab_mm: f64,
    /// Options > Tools > Pick: unfilled objects are picked inside too (on
    /// by default: a click inside a closed unfilled object selects it;
    /// off, it is picked only on its outline).
    #[serde(default = "default_true")]
    pub treat_all_filled: bool,
    /// Options > Tools > Pick: text is picked only on its letters, not
    /// anywhere in its box, so objects seen through the letters' holes
    /// and gaps can be clicked (#4956). Off by default.
    #[serde(default)]
    pub text_on_letters: bool,
    /// Options > Text > Paragraph Text: a Text tool click inside a closed
    /// shape (away from its outline) starts a paragraph text inside the
    /// shape, its lines kept inside the outline, as Put Text Inside Shape
    /// makes it (D#3238). Off by default: the click starts a text there.
    #[serde(default)]
    pub text_click_inside_shape: bool,
    /// Options > Text > Paragraph Text: a paragraph text frame grows and
    /// shrinks in height with its text while it is typed, its top edge
    /// and width staying (#5339). Off by default: the frame keeps its
    /// size and the text past it is hidden.
    #[serde(default)]
    pub text_frames_grow: bool,
    /// Options > Text > Paragraph Text: a double click on the bottom
    /// handle of a selected paragraph text makes its frame as tall as its
    /// text, its top edge kept (#5477). Off by default.
    #[serde(default)]
    pub text_fit_frame_double_click: bool,
    /// Options > Text: a text edited with the Text tool inside an
    /// envelope, a perspective or a distortion (on itself or on a group
    /// holding it) shows straight while it is edited, so the letters
    /// typed can be read; the warp comes back when editing ends (#3010).
    /// Off at first: the text stays warped as it is edited.
    #[serde(default)]
    pub text_edit_unwarped: bool,
    /// Options > TraceDraw > Edit: how visible the objects outside the
    /// one in focus stay, in percent.
    #[serde(default = "default_focus_visibility")]
    pub focus_visibility: u8,
    /// Options > TraceDraw > Edit: a double click on a group brings it
    /// into focus (on by default; Bring into Focus in the context menu
    /// does it either way).
    #[serde(default = "default_true")]
    pub focus_double_click: bool,
    /// The double click above was turned on again in preferences saved
    /// while it was off by default. Kept apart from `upgrades`.
    #[serde(default)]
    pub focus_double_click_back: bool,
    /// The name comments are signed with (empty: the drawing's author).
    #[serde(default)]
    pub comment_author: String,
    /// Appearance: the interface grows with the desktop's text size
    /// (Windows' "Make text bigger").
    #[serde(default = "default_true")]
    pub follow_text_size: bool,
    /// Appearance: the high contrast theme while the desktop has one on.
    #[serde(default = "default_true")]
    pub follow_high_contrast: bool,
    /// Options > Tools > Pick: a marquee also takes the objects it only
    /// touches (off by default; Alt does it either way round).
    #[serde(default)]
    pub marquee_touching: bool,
    /// Options > Tools > Pick: a marquee dragged leftwards takes the
    /// objects it touches, one dragged rightwards only those wholly
    /// inside (#4505). Off by default; Alt turns it round.
    #[serde(default)]
    pub marquee_by_direction: bool,
    /// Options > Tools > Shaping: Intersect, Trim and the others on a
    /// picture make a new picture of the result's shape, the pixels
    /// outside it cut away or see-through, instead of a clip frame
    /// holding the picture (#4493). Off by default.
    #[serde(default)]
    pub shaping_frees_pictures: bool,
    /// Window > Panels > Fill Gallery: the fills kept for later (#4508).
    #[serde(default)]
    pub fill_gallery: Vec<crate::ui::fill_gallery::GalleryFill>,
    /// Options > Tools > Pick, Ctrl and Shift keys: off (Traditional,
    /// the default) Ctrl constrains and Shift works from the centre; on
    /// (Windows standard) Shift constrains and Ctrl held when a move is
    /// let go leaves the original, a copy taking the new place (#1436).
    #[serde(default)]
    pub pick_windows_keys: bool,
    /// Options > Tools > Eraser: the curves the Eraser leaves lose the
    /// nodes they do not need (#1436).
    #[serde(default)]
    pub eraser_reduce_nodes: bool,
    /// Options > Tools > Ellipse: new pies and arcs run clockwise from
    /// the starting to the ending angle (#1436). The tool's stored arc is
    /// always counterclockwise; with this on its angles are the other
    /// way round.
    #[serde(default)]
    pub ellipse_clockwise: bool,
    /// Options > Tools > Spiral and the property bar: how fast a
    /// logarithmic spiral widens, 1 (almost even) to 100 (#1436).
    #[serde(default = "default_spiral_expansion")]
    pub spiral_expansion: u32,
    /// Options > Tools > Angular Dimension: the decimals, degree sign,
    /// prefix and suffix new angular dimensions take (#1436).
    pub angular_dimension: crate::dimensions::AngularDefaults,
    /// How far Object > Insert > Add Dimensions puts its dimension lines
    /// from the measured box, mm (#3530).
    pub add_dimensions_gap: f64,
    /// Deleting an object deletes the dimensions that measure it too
    /// (the dimension bar's more options, #4211). Off: they stay.
    pub delete_dimensions_with_object: bool,
    /// Options > Tools > Connector: an object's own nodes are anchors
    /// too, besides its side midpoints and custom anchors (#1436).
    pub connector_geometric_anchors: bool,
    /// Options > Tools > Connector: how far new right-angle connectors
    /// run straight out of an object before they turn, mm (#1436).
    pub connector_gap: f64,
    /// The one-time changes already made to preferences saved by older
    /// versions (see `Settings::upgrade`); 0 in files that predate them.
    #[serde(default)]
    pub upgrades: u32,
    /// Options > Tools > Pick: the Pick tool's pointer is a cross hair.
    #[serde(default)]
    pub crosshair_cursor: bool,
    /// Options > Tools > Pick: the lines of the cross hair pointer (the
    /// Pick tool's with the option above, and the drawing tools') run to
    /// the edges of the drawing window. Off by default (#2996).
    #[serde(default)]
    pub crosshair_to_edges: bool,
    /// Options > Tools > Pick, with the option above: the cross hair
    /// pointer is drawn in the window with its lines, so the two move
    /// as one and never part when the mouse moves fast. Off by default:
    /// the system moves the pointer and the lines follow (#2996).
    #[serde(default)]
    pub crosshair_with_lines: bool,
    /// Options > Tools > Curves: new outlines get the mitre limit below
    /// instead of the usual one, so sharp pen corners stay pointed
    /// without changing the limit on every outline. Off by default (#3907).
    #[serde(default)]
    pub custom_miter_limit: bool,
    /// The mitre limit (degrees) new outlines get when the option above
    /// is on.
    #[serde(default = "default_new_miter_limit")]
    pub new_miter_limit: f64,
    /// Options > Edit: Trim with objects picked one by one cuts the
    /// object picked first with the others, so the one picked last cuts.
    /// Off by default: the object picked last is the one cut (#3898).
    #[serde(default)]
    pub trim_last_cuts: bool,
    /// Tools > Options: Advanced mode shows every setting; off, the
    /// Options show only the everyday ones. Hiding a setting never
    /// changes it. A new installation starts with it off; preferences
    /// from a version without the box get it on, once (upgrade 15).
    #[serde(default)]
    pub options_advanced: bool,
    /// Options > Edit > Area Fill: live fills as objects of their own
    /// (#5064): with Live on the Area Fill bar, each area becomes an
    /// object listed in the Objects panel, its lines left ungrouped, and
    /// it takes the new shape of the area when they change. Off (the
    /// default): live fills belong to the group of their lines.
    #[serde(default)]
    pub live_fills_as_objects: bool,
    /// Options > Edit: Break Apart of a rectangle's or ellipse's contour
    /// gives rectangles and ellipses, which turn into curves only with
    /// Convert to Curves (#6331). Off at first: the steps are curves.
    #[serde(default)]
    pub contour_keep_shapes: bool,
    /// Options > Text: the dashed edge of a paragraph frame put inside a
    /// shape follows the shape's outline instead of its box (#6381).
    /// Off at first: the box.
    #[serde(default)]
    pub frame_follows_shape: bool,
    /// Options > Edit: Text > Fit Text to Path groups the text with its
    /// path, so they move, turn and scale together (#4826); Ctrl+click
    /// still reaches the text, whose path bar works in the group. Off by
    /// default: the two stay separate objects.
    #[serde(default)]
    pub group_text_on_path: bool,
    /// Options > Edit: while characters of a text are selected, a small
    /// button under them lists the OpenType features and stylistic sets
    /// of the font, applied with a click (#5127). Off by default.
    #[serde(default)]
    pub opentype_near_selection: bool,
    /// Options > Text: each row of that OpenType list shows the selected
    /// characters drawn with its feature or stylistic set (#5525, #5553).
    /// Off at first: names only.
    #[serde(default)]
    pub opentype_previews: bool,
    /// Options > Edit: while waiting for the click on the object to copy
    /// properties, effects, fill or the frame contents from, the pointer is
    /// the target arrow, as when picking a frame (#5174). Off by default.
    #[serde(default)]
    pub copy_target_pointer: bool,
    /// Options > Edit: a shorter property bar (#4868): no outline unit
    /// list, the arrowheads only for lines, and no Draw Inside and Draw
    /// Behind buttons. Off by default.
    #[serde(default)]
    pub lean_property_bar: bool,
    /// Options > Edit: with text selected by the Pick tool the property
    /// bar shows the text fields first and the object fields after them,
    /// so the font, size and style controls keep their place when the
    /// text goes into editing (#5536). Off by default: the object fields
    /// come first, as before.
    #[serde(default)]
    pub text_fields_first: bool,
    /// Options > Edit: the Pattern Along Path panel also shows the brush
    /// settings (#5233): ends kept when stretched, scattered copies and
    /// sides fitted from corner to corner. Off by default.
    #[serde(default)]
    pub pattern_brush: bool,
    /// Options > Edit: Convert to Curves on an object with a Grid or
    /// Transform effect makes every copy a curve of its own (the effects
    /// flattened first, in the same undo step), not the object alone
    /// (#5373). Off by default.
    #[serde(default)]
    pub curves_with_copies: bool,
    /// Options > Display: the Crop tool's pointer keeps its crosshair over
    /// a handle of the crop area. Off by default: the handles show the
    /// resize arrows of the way they drag, as the Pick tool's do (#5833;
    /// the arrows were an option before, #4918).
    #[serde(default)]
    pub crop_handle_crosshair: bool,
    /// Options > Display: the Shape Builder's pointer shows a minus in
    /// place of its plus while a drag would take the parts away (Alt, or
    /// the Delete mode). Off by default (#4934).
    #[serde(default)]
    pub builder_minus_cursor: bool,
    /// Options > Display: the Transparency tool does both ways at once: a
    /// click on an object without transparency makes it evenly
    /// transparent by the bar's amount, a drag lays a gradient, whichever
    /// way the toolbox shows. Off by default (#4809).
    #[serde(default)]
    pub one_transparency_tool: bool,
    /// Options > Display: with the Transparency tool, a selection with
    /// no transparency or an even one shows a slider under it on the
    /// page that sets its amount (#6412). Off by default.
    #[serde(default)]
    pub transparency_slider: bool,
    /// Options > Display: the width and height of a rectangle, ellipse or
    /// other shape being drawn show beside it, in the drawing units, as
    /// it is dragged. Off by default (#4701).
    #[serde(default)]
    pub live_draw_size: bool,
    /// Options > Display > Ruler calibration: pixels per inch of the
    /// screen at the system's scaling, so that zoom 100% shows real sizes
    /// (96 by default; see `screen_points_per_inch`).
    #[serde(default = "default_screen_ppi")]
    pub screen_ppi: f32,
    /// Options > Tools > Zoom/Pan: a right click with the Zoom tool zooms
    /// out (off: it opens the context menu).
    #[serde(default = "default_true")]
    pub zoom_right_click_out: bool,
    /// Options > Tools > Zoom/Pan: zoom 100% is the real size at the
    /// calibrated screen resolution (on, the default); off, it is 96 per
    /// inch whatever the calibration.
    #[serde(default = "default_true")]
    pub zoom_relative_1to1: bool,
    /// Options > Tools > Zoom/Pan: a wheel zoom brings the point under
    /// the pointer to the middle of the view and moves the pointer there
    /// (off by default: the point stays under the pointer).
    #[serde(default)]
    pub wheel_zoom_centers: bool,
    /// Options > Tools > Zoom/Pan > Ctrl+wheel zooms: while the wheel
    /// zooms, Ctrl+wheel zooms too instead of scrolling sideways (off by
    /// default, #3473; #3087).
    #[serde(default)]
    pub ctrl_wheel_zooms: bool,
    /// Options > Zoom/Pan: while the wheel zooms, smooth scrolling (a
    /// touchpad, or a mouse that scrolls in fine steps) pans and only the
    /// wheel's notches zoom (#5474). Off at first: both zoom.
    #[serde(default)]
    pub smooth_scroll_pans: bool,
    /// Options > Tools > Pick: a key set for the Pick tool, pressed on the
    /// Pick tool, keeps it instead of going back to the tool before; only
    /// Space goes back (#5478). Off at first.
    #[serde(default)]
    pub tool_key_keeps_tool: bool,
    /// Options > Snapping: a node held to an angle (Ctrl) while a line is
    /// drawn slides along that line onto the nearest grid line, so lines
    /// at 0, 45, 90 degrees end on the grid (#5401). Off at first.
    #[serde(default)]
    pub grid_along_constrained: bool,
    /// Options > Edit: with objects selected, Edit > Copy Visible Area
    /// copies a picture of the selection only, at the window's zoom
    /// (#5411). Off at first: the whole window.
    #[serde(default)]
    pub copy_area_selection: bool,
    /// Options > Edit: the Knife cuts a closed object's outline open where
    /// the cut crosses it, each piece an open curve with no line along
    /// the cut (for outlines and cutting work, #5246). Off at first: each
    /// piece is closed along the cut and keeps its fill.
    #[serde(default)]
    pub knife_open_cut: bool,
    /// Options > Edit: resizing an object resizes the measures of its
    /// effects with it, as Scale with Object does for an outline (#6501).
    /// Off at first: effects keep their measures.
    #[serde(default)]
    pub effects_scale_with_object: bool,
    /// Options > Edit: Copy on a layer in the Objects docker keeps the
    /// whole layer (name, settings and every object, hidden and locked
    /// ones too) and Paste brings it in as a new layer, in this drawing or
    /// another one (#5389). Off at first: Copy and Paste work on objects.
    #[serde(default)]
    pub copy_whole_layers: bool,
    /// Options > Document > Background: exports leave the pages'
    /// background out, as Print does with Print page background off
    /// (#6582). Off at first: the background is exported.
    #[serde(default)]
    pub background_not_exported: bool,
    /// Options > Edit: the Envelope presets list offers more shapes (arc,
    /// lower arc, shells, wave, fish, rise, inflate; #5535). Off at first.
    #[serde(default)]
    pub more_envelope_presets: bool,
    /// Options > Edit: the arrowhead lists offer more drawn heads (slim,
    /// wide, barbed, half, double, chevron, tail, bar, slash, hexagon,
    /// star, round back; #5444). Off at first.
    #[serde(default)]
    pub more_arrowheads: bool,
    /// Options > Edit: the Align and Distribute docker shows Butt Shapes,
    /// four arrows that set the other selected objects against a side of
    /// the last-selected one (#5512). Off at first.
    #[serde(default)]
    pub butt_shapes: bool,
    /// Options > Edit: Mirror Horizontally and Mirror Vertically flip the
    /// selection across the property bar's object origin, not its centre
    /// (#6580). Off at first: they flip across the centre.
    #[serde(default)]
    pub mirror_from_origin: bool,
    /// Options > Text > Fonts: fonts installed or removed while the
    /// program is open show in the font lists when the window gets the
    /// focus back (#5550). Off at first.
    #[serde(default)]
    pub watch_fonts: bool,
    /// Options > Edit: with several tables selected (a calendar's months),
    /// the table bar and Table Styles change them all at once (#5558).
    /// Off at first.
    #[serde(default)]
    pub table_style_many: bool,
    /// Options > Edit: the row and column arrows just outside a table's
    /// left and top edges work on any table, selected or not, with the
    /// Table tool and the Pick tool; a click selects the row or column
    /// (#6359). Off at first: only the selected table, Table tool.
    #[serde(default)]
    pub table_arrows_any: bool,
    /// Options > Edit: after a click in the Objects panel, Up and Down
    /// select the row above or below and Ctrl+Up and Ctrl+Down move the
    /// object up or down the stack, until the drawing is clicked (#6239).
    /// Off at first: the arrows always nudge the selection.
    #[serde(default)]
    pub objects_arrow_keys: bool,
    /// Options > Tools: sizes and lengths typed while a rectangle,
    /// ellipse or line is drawn, Enter making it that size (#6290). Off
    /// at first: the keys do what they always did.
    #[serde(default)]
    pub type_measures: bool,
    /// Options > Edit: Combine keeps texts as text also when they are
    /// sized apart or carry the same effects (#5574). Off at first.
    #[serde(default)]
    pub combine_text_loose: bool,
    /// Options > Edit: an equation copied in an equation editor (MathML
    /// or the backslash syntax) pastes as a formula object (#5573). Off
    /// at first.
    #[serde(default)]
    pub paste_equations: bool,
    /// Options > Edit: Bitmaps > Upscale Image enlarges the selected
    /// bitmap two to four times on this computer, without AI (#5562).
    /// Off at first.
    #[serde(default)]
    pub upscale_simple: bool,
    /// Options > Curves: the width shape new lines take (#5521); None
    /// (the default) keeps the even outline.
    #[serde(default)]
    pub line_profile: crate::line_profile::LineProfile,
    /// Options > AI Service > Magnific: the user's own key (empty, the
    /// default: the Upscale with Magnific row does not show) and the
    /// scale (#5516).
    #[serde(default)]
    pub magnific: crate::magnific::MagnificPrefs,
    /// The full width of that shape, mm.
    #[serde(default = "default_line_profile_scale")]
    pub line_profile_scale_mm: f64,
    /// Options > Document > Layout: Shift+click and Ctrl+click on the page
    /// tabs pick several pages, which then move together when one of
    /// their tabs is dragged and go together with Delete Page in the tab
    /// menu (#5507). Off at first: a click on a tab only goes to its page.
    #[serde(default)]
    pub page_tabs_multi_select: bool,
    /// Options > Save: the Export window gets "All objects, also off
    /// the page", which exports every shown object of the page in a
    /// picture sized to fit them (#5524). Off at first.
    #[serde(default)]
    pub export_all_objects_choice: bool,
    /// Options > Display: the Color Management window gets an Apply
    /// button that shows its choices on the drawing while it stays open;
    /// Cancel puts everything back, OK keeps it (#5453). Off at first.
    #[serde(default)]
    pub color_mgmt_apply_button: bool,
    /// Options > Tools > Zoom/Pan > Smooth zoom: a wheel notch zooms in
    /// a short glide, shorter for faster wheel turns; off (the default),
    /// each notch zooms at once (#1648, #895).
    #[serde(default)]
    pub smooth_zoom: bool,
    /// Options > Tools > Zoom/Pan: a wheel turned fast zooms more for
    /// each notch, up to [`crate::view_motion::MAX_WHEEL_BOOST`] times
    /// the step, so a quick spin goes from the whole page to a detail at
    /// once (#1648). Off at first: every notch zooms the same step.
    #[serde(default)]
    pub zoom_wheel_speed: bool,
    /// Options > Tools > Zoom/Pan > Eased zoom glide: with Smooth zoom,
    /// the glide starts gently, eases out and keeps its speed from notch
    /// to notch, a little longer (off by default, #5178).
    #[serde(default)]
    pub eased_zoom: bool,
    /// Options > Customization > Commands > Space can be a shortcut: plain
    /// Space (and Shift+Space) can be given to a command; given to one,
    /// it runs that command instead of switching to the Pick tool (off by
    /// default, D#5056). It still finishes a curve being drawn and drops
    /// a copy during a move.
    #[serde(default)]
    pub space_shortcut: bool,
    /// Options > Zoom, Pan: going to another page shows the same part of
    /// it, at the same zoom, as the page left (the top right corner of
    /// page 1 gives the top right corner of page 2); off (the default),
    /// each page comes back where it was left, else centred.
    #[serde(default)]
    pub same_view_on_every_page: bool,
    /// Options > Tools > Zoom/Pan > Light zoom: for slow computers. A
    /// wheel notch zooms at once (no glide) and the drawing is drawn
    /// anew once, after the zoom stops, instead of at every step; the
    /// scaled picture shows meanwhile. Turned on by Help > Benchmark
    /// when the score is low (`benchmark.rs`).
    #[serde(default)]
    pub light_zoom: bool,
    /// Options > Tools > Zoom/Pan > Reuse pixels when panning (#5458):
    /// off at first. On, a pan that rests at the same zoom keeps the
    /// pixels of the picture shown that are still in view, moved by whole
    /// device pixels, and draws only the edge it uncovers, instead of the
    /// whole window again.
    #[serde(default)]
    pub pan_reuse: bool,
    /// Options > Tools > Zoom/Pan > Draw ahead when panning (#5459): off
    /// at first. With Reuse pixels when panning on, once a pan's visible
    /// edge is shown, a thin strip on the side the view moves towards is
    /// drawn on a thread for the next step of the pan.
    #[serde(default)]
    pub pan_prefetch: bool,
    /// Options > Text > Free Font Gallery in the Font Manager (#5454):
    /// off at first.
    #[serde(default)]
    pub font_gallery: bool,
    /// Image > Trace Bitmap shows a Noise slider (#5448): off at first.
    #[serde(default)]
    pub trace_noise: bool,
    /// Options > Tools > Zoom/Pan > Sharpen pictures shown smaller
    /// (#4923): off at first. On, a picture drawn much smaller than its
    /// pixels is lightly sharpened on screen, so small print and fine
    /// lines in it stay legible; exports are not changed.
    #[serde(default)]
    pub sharpen_reduced: bool,
    /// Options > Tools > Zoom/Pan > Draw tiny text as lines (#4949): off
    /// at first. On, while the view moves plain text under 3 pixels tall
    /// is drawn as a faint line per line of text; its letters are drawn
    /// once the view rests. Exports are not changed.
    #[serde(default)]
    pub tiny_text_strips: bool,
    /// Options > Tools > Zoom/Pan > Draw long curves simplified while
    /// moving (#4925): off at first. On, while the view moves a curve of
    /// many segments is drawn as slightly coarser straight pieces, its
    /// nodes kept; it is drawn whole once the view rests. Exports are not
    /// changed.
    #[serde(default)]
    pub quick_curves: bool,
    /// The last Help > Benchmark results, one with hardware acceleration
    /// on and one with it off, to compare them.
    #[serde(default)]
    pub benchmarks: Vec<crate::benchmark::Measured>,
    /// Help > Benchmark asked for a start with or without the graphics
    /// card: open the benchmark at the next start and run this test.
    #[serde(default)]
    pub benchmark_resume: Option<crate::benchmark::Level>,
    /// Options > Tools > Zoom/Pan: how much one wheel notch zooms, in
    /// percent (15 by default); see [`Settings::wheel_zoom_factor`].
    #[serde(default = "default_wheel_zoom_step")]
    pub wheel_zoom_step: f32,
    /// Options > Tools > Zoom/Pan: Zoom In and Zoom Out (Ctrl++ and
    /// Ctrl+-) change the zoom by [`Settings::key_zoom_step`] percent
    /// each time instead of going to the next level of the list (#5886).
    /// Off at first.
    #[serde(default)]
    pub key_zoom_fixed: bool,
    /// The step of [`Settings::key_zoom_fixed`], percent (25 at first).
    #[serde(default = "default_key_zoom_step")]
    pub key_zoom_step: f32,
    /// Options > Tools > Zoom/Pan: a right click with the Pan tool zooms
    /// out (off, the default: it opens the context menu).
    #[serde(default)]
    pub pan_right_click_out: bool,
    /// Options > Tools > Zoom/Pan > Pan inertia: a pan let go while
    /// moving slides on and eases out (off by default, #831).
    #[serde(default)]
    pub pan_inertia: bool,
    /// Options > Customization > Color Palette.
    #[serde(default)]
    pub palette: PalettePrefs,
    /// The palette bars open besides the default one, in order, each
    /// with its own place, rows and swatch size. Preferences written
    /// before they existed have none: one palette at the bottom.
    #[serde(default)]
    pub palette_bars: Vec<PaletteBarPrefs>,
    /// The palette the default palette bar shows ([`palette_id`]); empty
    /// for the default palette.
    #[serde(default)]
    pub main_palette: String,
    /// Names the user gave palettes, by [`palette_id`] (the document
    /// palette by [`DOCUMENT_PALETTE`]); a palette missing here keeps
    /// its own name. Built-in palettes' files are never changed.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub palette_names: std::collections::BTreeMap<String, String>,
    /// The palettes the user made in TraceDraw (New Palette, Duplicate),
    /// which have no file: their names and colours, in the list's order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub user_palettes: Vec<UserPalette>,
    /// Tool settings new objects take.
    #[serde(default)]
    pub tools: ToolPrefs,
    /// What the drawing window shows.
    #[serde(default)]
    pub view: ViewPrefs,
    /// Dockers' own choices.
    #[serde(default)]
    pub panels: PanelPrefs,
    /// The Time Tracker's toolbar and idle time.
    #[serde(default)]
    pub time_tracker: TimeTrackerPrefs,
    /// File > Preflight: the checks to run and their thresholds.
    #[serde(default)]
    pub preflight: crate::preflight::PreflightPrefs,
    /// File > Export as PDF: the choices used last (never the passwords).
    #[serde(default)]
    pub publish_pdf: crate::ui::publish_pdf::PublishPrefs,
    /// What a fill or outline chosen with nothing selected changes.
    #[serde(default)]
    pub defaults: crate::defaults::DefaultsPrefs,
    /// The bars shown when TraceDraw was left; none in preferences written
    /// before they were kept (the workspace's own bars then show).
    #[serde(default)]
    pub shown_bars: Option<ShownBars>,
    /// The dockers in the tab column, in order, and the one in front, as
    /// they were left; none in preferences written before they were kept
    /// (the default dockers then show).
    #[serde(default)]
    pub dockers: Option<DockerSetup>,
    /// The image editing mode's panels as they were left (Bitmaps > Edit
    /// Inside); none until it is first used (its default panels show).
    #[serde(default)]
    pub pixel_dockers: Option<DockerSetup>,
    /// The image editing mode's Hints panel was put with the panels left
    /// from before it came (once; closed after, it stays closed).
    #[serde(default)]
    pub pixel_hints_added: bool,
    /// The image editing mode's Navigator, Color, Info, Channels and
    /// History panels were put with the panels left from before they
    /// came (once).
    #[serde(default)]
    pub pixel_panels_added: bool,
    /// The image editing mode's rulers, grids, guides and colours as
    /// they were left.
    #[serde(default)]
    pub pixel_view: crate::pixel_panels::ViewPrefs,
    /// The image editing mode's layers stay after Finish while the
    /// drawing is open: Edit Inside on the picture again opens them
    /// (#4112). Turned off, they go and their memory is freed.
    #[serde(default = "default_true")]
    pub pixel_keep_layers: bool,
    /// The image editing mode's layers are saved with the picture in the
    /// drawing's file too (#4112), off by default: the file grows.
    #[serde(default)]
    pub pixel_save_layers: bool,
    /// The brushes saved in the image editing mode (name and settings).
    #[serde(default)]
    pub pixel_brushes: Vec<crate::pixel_brush::BrushPreset>,
    /// The image editing mode's recorded actions (File > Actions).
    #[serde(default)]
    pub pixel_actions: Vec<crate::pixel_actions::PixelAction>,
    /// The last settings of File > Export Image in the image editing mode.
    #[serde(default)]
    pub pixel_export: crate::pixel_files::ExportOpts,
    /// The font lists' fonts used last, newest first.
    #[serde(default)]
    pub recent_fonts: Vec<String>,
    /// The font lists' filter choices show beside the list: left open,
    /// they show again the next time a font list opens (#867).
    #[serde(default)]
    pub font_filter_open: bool,
    /// The font lists show a family's English name, light, beside a
    /// name in another language (#1249); the EN button beside Filter
    /// turns it off.
    #[serde(default = "default_true")]
    pub font_english_names: bool,
    /// Options > Text > Fonts: the fonts used last shown at the top of
    /// the font lists, and how many (1 to 20).
    #[serde(default = "default_true")]
    pub show_recent_fonts: bool,
    #[serde(default = "default_recent_font_count")]
    pub recent_font_count: usize,
    /// The Properties docker's sections closed ("outline", "fill" ...).
    #[serde(default)]
    pub properties_closed: Vec<String>,
    /// The Properties docker in its classic layout: one section at a
    /// time, picked by the tabs at the top, the outline in short rows.
    #[serde(default)]
    pub properties_classic: bool,
    /// Properties > Effects lists the stackable effects of the Effects
    /// docker too (#4982). Off by default.
    #[serde(default)]
    pub props_layer_effects: bool,
    /// The section the classic layout shows ("outline", "fill" ...).
    #[serde(default)]
    pub properties_tab: String,
    /// The Properties docker marks a section whose values come from the
    /// object's linked object style (#1439).
    #[serde(default = "default_true")]
    pub style_indicators: bool,
    /// Transparencies saved with Save as New in the Properties docker's
    /// transparency picker (#1439), newest last.
    #[serde(default)]
    pub saved_transparencies: Vec<tracedraw_core::Fill>,
    /// The Text docker's sections closed ("character", "paragraph",
    /// "frame").
    #[serde(default)]
    pub text_sections_closed: Vec<String>,
    /// The Text docker's first section shown (0 Character, 1 Paragraph,
    /// 2 Frame): the buttons at its top show from that section on.
    #[serde(default)]
    pub text_docker_from: u8,
    /// The Text docker shows the boxes at the right of its rows, which
    /// pick what "Apply to default text" takes.
    #[serde(default)]
    pub text_docker_checks: bool,
    /// The rows ticked for "Apply to default text" ("font", "size" ...).
    #[serde(default)]
    pub text_docker_ticked: Vec<String>,
    /// The Glyphs docker's recent glyphs, newest first: (font, glyph).
    #[serde(default)]
    pub recent_glyphs: Vec<(String, String)>,
    /// Custom optional hyphens: (language, word, hyphenated word).
    #[serde(default)]
    pub custom_hyphens: Vec<(String, String, String)>,
    /// Text typed (finished) or pasted and imported with a defined word
    /// turns hyphenation on, so the custom hyphens break its lines (off
    /// by default: hyphenation is turned on by hand).
    #[serde(default)]
    pub hyphens_when_typing: bool,
    #[serde(default)]
    pub hyphens_when_pasting: bool,
    /// The Objects docker's thumbnail size, interface points (16 to 96).
    #[serde(default = "default_object_thumb")]
    pub object_thumb_size: f32,
    /// New master layers showing on all, odd or even pages are drawn in
    /// front of the page's own layers (#1132, #1477).
    #[serde(default)]
    pub master_in_front: [bool; 3],
    /// Objects moved or pasted wholly beside the page go onto the
    /// desktop layer, shown from every page, and objects of the desktop
    /// moved onto the page go back to the page's layer (#3100).
    #[serde(default)]
    pub desktop_takes_objects_beside_page: bool,
    /// The Objects docker lists every page, not only the current one
    /// (#1477).
    #[serde(default = "default_true")]
    pub objects_all_pages: bool,
    /// Objects panel > Edit Across Layers: a click, a marquee and Select
    /// All reach the objects of every layer; off, those of the active
    /// layer alone (#3276).
    #[serde(default = "default_true")]
    pub edit_across_layers: bool,
    /// Page size changes apply to every page (the page bar's All pages
    /// and the Page Size dialog's Apply to all pages). Off by default so
    /// a new size changes only the current page, and kept between
    /// sessions (#2696).
    #[serde(default)]
    pub page_size_all: bool,
    /// The font lists' sample size, in points.
    #[serde(default = "default_font_sample")]
    pub font_sample_px: f32,
    /// Options > Workspaces: the parts a workspace file exports and
    /// imports.
    #[serde(default)]
    pub workspace_parts: crate::workspace_file::WorkspaceParts,
    /// Options > Global > Printing.
    #[serde(default)]
    pub printing: crate::prefs::PrintPrefs,
    /// Options > Global > File Formats.
    #[serde(default)]
    pub formats: crate::prefs::FormatPrefs,
    /// AI Drawing: the service, address, model and (when asked) the key.
    #[serde(default)]
    pub ai: crate::ai::AiPrefs,
    /// Tools > Options > AI: AI features on (they still need a service
    /// set up with the user's key). Off by default.
    #[serde(default = "ai_enabled_default")]
    pub ai_enabled: bool,
    /// Tools > Options > AI > Vectorization: the vectorization service
    /// of Vectorize with AI (#2713).
    #[serde(default)]
    pub ai_vectorize: crate::ai_vectorize::VectorizePrefs,
    /// The separate image service older versions saved. Read once and
    /// folded into `ai` (see `migrate_ai`); it stays in the file only
    /// when it holds a remembered key the one service could not take, so
    /// that key is never lost.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_image: Option<crate::ai_image::ImagePrefs>,
    /// Options > Global > General: AI agents on this computer may edit the
    /// open drawing (MCP, `tracedraw --mcp-window`).
    #[serde(default)]
    pub mcp_window: bool,
    /// Options > Global > General: look for a newer release once a day at
    /// start (desktop). Nothing is checked before the user answered the
    /// question at first start (`update_check_asked`).
    #[serde(default = "default_true")]
    pub check_updates: bool,
    /// The user answered the first-start question about checking for
    /// updates (Always check / Never check). Until then no check runs on
    /// its own, so the first start makes no network connection unasked.
    #[serde(default)]
    pub update_check_asked: bool,
    /// Options > Global > General, Android copies installed from the
    /// release page's APK (#6577, off unless ticked): once a day ask GitHub
    /// whether a newer release is out and show the update card, whose
    /// button opens the release page. Google Play's copies never ask.
    #[serde(default)]
    pub apk_update_notice: bool,
    /// When that check last ran, seconds since 1970.
    #[serde(default)]
    pub last_update_check: u64,
    /// A release the user chose to skip: not offered again at start.
    #[serde(default)]
    pub skipped_update: String,
    /// The newest release the last check found that this version is
    /// older than: while it is not installed or skipped, every start asks
    /// again, so the update card shows at each start until it is done.
    #[serde(default)]
    pub pending_update: String,
    /// Scripts panel > Install as Filter: file formats that scripts read
    /// or write (see `behavior/script-filters.md`).
    #[serde(default)]
    pub script_filters: Vec<crate::scripting::ScriptFilter>,
    /// The plugins of Tools > Plugins, on or off (#1802, see
    /// `behavior/plugins.md`).
    #[serde(default)]
    pub plugins: Vec<crate::scripting::Plugin>,
    /// Minimize, Maximize and Close at the right end of the menu bar,
    /// for windows without the desktop's title bar (#2574).
    #[serde(default)]
    pub window_buttons: bool,
    /// File > GitHub's last repository, branch, path (and the token, when
    /// the user asked to remember it).
    #[serde(default)]
    pub github: crate::github::GithubPrefs,
    /// Options > Global > Bitmap Tracing.
    #[serde(default)]
    pub tracing: crate::prefs::TracePrefs,
    /// Options > Global > Warnings.
    #[serde(default)]
    pub warnings: crate::prefs::WarningPrefs,
    /// Options > Tools > Curves.
    #[serde(default)]
    pub curves: crate::prefs::CurvePrefs,
    /// Text > Show Text Frames: paragraph text frames show as dashed
    /// lines (else only the selected ones).
    #[serde(default = "default_true")]
    pub show_text_frames: bool,
    /// The eyedroppers go back to sampling after each object they are
    /// applied to ("Sample again after applying" on their bars, #2380).
    #[serde(default)]
    pub eyedropper_sample_after_apply: bool,
    /// Options > Edit: in Apply mode a plain click of the Color
    /// Eyedropper on an outline colours the outline, and its pointer
    /// shows it (#5464). Off at first: a plain click fills, Shift+click
    /// colours the outline.
    #[serde(default)]
    pub eyedropper_outline_click: bool,
    /// Options > Edit: the Color Eyedropper reads an object's own
    /// colour through the see-through objects and pictures lying over
    /// it, instead of the mix the drawing shows there (#5661). Off at
    /// first.
    #[serde(default)]
    pub eyedropper_through_transparency: bool,
    /// Options > Edit: with objects selected, a plain click of the Color
    /// Eyedropper gives them the fill and outline of the object clicked;
    /// Shift+click gives them the colour clicked on, as their fill or
    /// outline, whichever is chosen (X with the keys below), and Alt the
    /// other one (#5666). Off at first: the eyedropper as it was.
    #[serde(default)]
    pub eyedropper_to_selection: bool,
    /// Options > Edit: X chooses the fill or the outline for the
    /// eyedropper's Shift+click, Shift+X swaps the fill and outline
    /// colours of the selection and D gives it the default fill and
    /// outline (#5666), in place of the Eraser and Graph Paper keys. Off at
    /// first: the keys as they were.
    #[serde(default)]
    pub fill_outline_keys: bool,
    /// Options > Edit: a new object takes the fill and outline of the
    /// object selected last instead of the default ones (#5665). Off at
    /// first.
    #[serde(default)]
    pub new_objects_take_last_style: bool,
    /// Options > Edit: Enter, with nothing for it to finish, opens the
    /// Options page of the tool in use (#5667). Off at first.
    #[serde(default)]
    pub enter_opens_tool_options: bool,
    /// Options > Edit: the Text tool's key, with one text selected, goes
    /// into that text with the caret after its last character (#5581).
    /// Off at first.
    #[serde(default)]
    pub text_key_edits_selected_text: bool,
    /// Options > Edit: while a text is edited, its selected characters
    /// are dragged to another place in it (#5609). Off at first.
    #[serde(default)]
    pub drag_selected_text: bool,
    /// Options > Edit: while a text is edited, Alt with an arrow key
    /// scrolls the view as on the page instead of moving the typing
    /// cursor (#5954). Off at first.
    #[serde(default)]
    pub alt_arrows_scroll_typing: bool,
    /// Options > Edit: Shift held while turning a guideline by its
    /// rotation handle turns it to the pointer's own angle instead of
    /// whole degrees (#5847). Off at first.
    #[serde(default)]
    pub guide_rotate_shift_free: bool,
    /// Options > Edit: the layer menu of the Objects panel offers Delete
    /// Empty Layers (#5825). Off at first.
    #[serde(default)]
    pub layer_menu_delete_empty: bool,
    /// Options > Edit: Convert to Bitmap gives the size in MB from one
    /// megabyte up (#5989). Off at first: always in KB.
    #[serde(default)]
    pub bitmap_size_in_mb: bool,
    /// Options > Edit: the colour viewer (square, hue strip, wheel) shows
    /// RGB colours through the RGB colour profile, as the swatches do
    /// (#6064). Off at first: plain screen colours.
    #[serde(default)]
    pub rgb_viewer_through_profile: bool,
    /// Options > Edit: the Macro Manager opens with the projects collapsed
    /// that were left collapsed (#6471). Off at first: all open.
    #[serde(default)]
    pub macros_remember_collapsed: bool,
    /// The collapsed projects, by the file of their copy, kept while
    /// `macros_remember_collapsed` is on.
    #[serde(default)]
    pub macros_collapsed: std::collections::BTreeSet<String>,
    /// Options > Edit: Ctrl+A with objects selected first takes every
    /// object of the page of the same kinds; a second Ctrl+A takes all
    /// (#5441). Off at first.
    #[serde(default)]
    pub select_all_same_kind_first: bool,
    /// Align and Distribute: Space by rows and columns previews while
    /// the gaps change, with Apply, OK and Cancel (#5437). Off at first.
    #[serde(default)]
    pub rows_columns_live: bool,
    /// Options > Display: the status bar shows the area the selected
    /// objects cover and the area of their boxes (#5508). Off at first.
    #[serde(default)]
    pub status_area: bool,
    /// The colour Text > Highlight puts behind characters, the one used
    /// last (#5619).
    #[serde(default = "crate::quick_cmds::default_highlight")]
    pub highlight_color: tracedraw_core::Color,
    /// The Color Eyedropper hands over to the Pick tool once a colour it
    /// sampled went onto the selected objects ("Pick tool after applying
    /// to the selection" on its bar, #3995).
    #[serde(default)]
    pub eyedropper_pick_after_apply: bool,
    /// Text fitted to a path: a drag off the path moves the text away
    /// from it in steps of `path_tick_mm` (tick snapping).
    #[serde(default)]
    pub path_tick_snap: bool,
    /// Options > Text: text dragged round a closed path snaps when its
    /// middle reaches the path's top, bottom, left or right (#5529). Off
    /// at first: it moves freely.
    #[serde(default)]
    pub path_text_centre_snap: bool,
    /// Options > Text: Edit Text on a linked paragraph frame shows the
    /// whole text of its chain of frames, edited as one (#5497). Off at
    /// first: the frame's own part.
    #[serde(default)]
    pub edit_text_whole_chain: bool,
    /// The step of tick snapping, mm.
    #[serde(default = "default_path_tick")]
    pub path_tick_mm: f64,
    /// Options > Display, Screen margins (Android, #1917): the interface
    /// keeps clear of the camera cutout and the screen's rounded corners.
    #[serde(default)]
    pub screen_margins: crate::ui::screen_margins::ScreenMargins,
    /// The looks saved in the Effects docker's Presets (#2160).
    #[serde(default)]
    pub style_presets: Vec<crate::style_presets::StylePreset>,
    /// Reusable vector motifs and placement settings for Fit Objects to Path.
    #[serde(default, deserialize_with = "crate::sprayer_presets::deserialize_library")]
    pub sprayer_presets: Vec<crate::sprayer_presets::SprayerPreset>,
    /// The outlines saved in the Outline Pen dialog's Presets (#4090).
    #[serde(default)]
    pub outline_presets: Vec<crate::outline_presets::OutlinePreset>,
    /// The settings saved in a bitmap effect's dialog, by effect (#1129).
    #[serde(default)]
    pub fx_presets: Vec<crate::ui::effect_dialog::FxPreset>,
    /// Options > Edit > Effect dialogs open with the last settings
    /// (#6104): a bitmap effect's dialog opens with the settings it was
    /// last given with OK, kept below by effect. Off at first: each
    /// dialog opens with the effect's defaults.
    #[serde(default)]
    pub fx_remember_last: bool,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub fx_last: std::collections::BTreeMap<String, std::collections::BTreeMap<String, f64>>,
    /// The bitmap effect dialogs show their settings alone, the effect
    /// seen on the drawing instead of in Before and After panes (#2799).
    #[serde(default)]
    pub fx_settings_only: bool,
    /// Gaussian Blur's window shows the Before and After panes like the
    /// other effects: its Values only box unticked (#4484). Off, it opens
    /// small with its value alone (#4091).
    #[serde(default)]
    pub fx_blur_previews: bool,
    /// Image > Resample's last settings, its next opening starts from
    /// (#4184); none: the first defaults.
    #[serde(default)]
    pub resample_last: Option<ResampleLast>,
    /// A bitmap effect's settings open in the Effects docker beside the
    /// drawing, the effect seen on the drawing, instead of in a dialog
    /// (#4253). Off: the dialog, as before.
    #[serde(default)]
    pub fx_in_panel: bool,
    /// The Shaping docker's Weld, Intersect and the two Minus operations
    /// make a live combine that keeps the objects (#4266).
    #[serde(default)]
    pub shaping_live: bool,
    /// The programs of Object > Insert > Insert Object, each opened with
    /// one click (#1025).
    pub object_apps: Vec<crate::insert_object::ObjectApp>,
    /// Insert Object > Insert What It Saves: a program opened from the
    /// list gets a blank picture to work on, and the picture comes into
    /// the drawing when the program saves it (#3391). Off by default.
    #[serde(default)]
    pub object_apps_insert_saved: bool,
    /// Bitmaps > Picture Captions, as last used (#2180).
    #[serde(default)]
    pub picture_captions: crate::captions::Captions,
}

fn default_line_profile_scale() -> f64 {
    2.0
}

fn default_path_tick() -> f64 {
    1.0
}

/// The dockers as they were left: the default column's dockers, in
/// order, and the one in front (by their name keys, "docker.hints" ...);
/// the other column's, its front and whether it was open; the second
/// column on each side (between the column at the window's edge and the
/// drawing), its front and whether it was open; and the floating ones
/// with their windows.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct DockerSetup {
    pub open: Vec<String>,
    pub front: String,
    pub left: Vec<String>,
    pub left_front: String,
    pub left_shown: bool,
    /// The second column on the default column's side.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub inner: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub inner_front: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub inner_shown: bool,
    /// The second column on the other side.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub left_inner: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub left_inner_front: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub left_inner_shown: bool,
    /// The dockers shown under the front one of a column (#2312).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub stacks: Vec<StackSetup>,
    /// The dockers locked in front of their column (#3953).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub locked: Vec<String>,
    pub floating: Vec<FloatingSetup>,
}

/// A grid saved under a name in the Grid panel (#4395).
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct GridPreset {
    pub name: String,
    pub grid: tracedraw_core::document::GridSettings,
}

/// A docker stacked under the front one of a column: the column ("right",
/// "left", "inner", "left_inner"), the docker's name key and the upper
/// docker's share of the height.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct StackSetup {
    pub column: String,
    pub tab: String,
    pub split: f32,
    /// The name keys of the lower group's tabs in order, `tab` among
    /// them (#4372); empty when the lower part holds `tab` alone.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub group: Vec<String>,
}

/// A floating docker as it was left: its name key, the window's top left
/// corner and its size (screen points); whether it was in a window of its
/// own (#2884) and where that window was on the desktop.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct FloatingSetup {
    pub tab: String,
    pub pos: [f32; 2],
    pub size: [f32; 2],
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub own_window: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub desktop: Option<[f32; 2]>,
}

/// Which bars are shown (Window > Toolbars, the bars' menu). The palette
/// is kept with the palette options (`PalettePrefs::show_palette`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShownBars {
    pub standard_toolbar: bool,
    pub property_bar: bool,
    pub toolbox: bool,
    pub status_bar: bool,
    pub dockers: bool,
    pub rulers: bool,
    pub text_toolbar: bool,
    pub zoom_toolbar: bool,
    pub transform_toolbar: bool,
}

impl Default for ShownBars {
    /// The bars of the Default workspace.
    fn default() -> Self {
        ShownBars {
            standard_toolbar: true,
            property_bar: true,
            toolbox: true,
            status_bar: true,
            dockers: true,
            rulers: true,
            text_toolbar: false,
            zoom_toolbar: false,
            transform_toolbar: false,
        }
    }
}

fn default_desktop() -> [u8; 3] {
    [255, 255, 255]
}

/// How many one-time upgrades `Settings::upgrade` knows.
const UPGRADES: u32 = 16;

fn default_outline_units() -> String {
    "pt".into()
}

fn default_spiral_expansion() -> u32 {
    100
}

/// TraceDraw's Save Drawing dialog is the default everywhere: it has the
/// type (TraceDraw or `.cdr`) and the version of either, which the
/// system's dialog does not offer (the macOS one shows no type list
/// either), so on a Mac the `.cdr` versions could not be chosen (#3811).
/// The system's dialog stays in Options > Global > File Formats.
fn default_system_save_dialog() -> bool {
    false
}

/// Translucent menus start at 85 % opacity.
fn default_menu_opacity() -> f32 {
    0.85
}

fn default_preview_background() -> [u8; 3] {
    [255, 255, 255]
}

fn default_true() -> bool {
    true
}

fn default_screen_ppi() -> f32 {
    96.0
}

/// The zoom of one wheel notch, percent: 15 % (a factor of 1.15).
pub const DEFAULT_WHEEL_ZOOM_STEP: f32 = 15.0;

fn default_one_u8() -> u8 {
    1
}

fn default_wheel_zoom_step() -> f32 {
    DEFAULT_WHEEL_ZOOM_STEP
}

/// The step of Zoom In and Zoom Out when they go by a fixed percent: 25.
pub const DEFAULT_KEY_ZOOM_STEP: f32 = 25.0;

fn default_key_zoom_step() -> f32 {
    DEFAULT_KEY_ZOOM_STEP
}

impl Settings {
    /// The shortcut table of tool `tool` looked at before the main one
    /// (#3243 #5343): Node editing with the Shape tool, Text editing with
    /// the Text tool, Effects with an effect tool.
    pub fn tool_shortcuts(&self, tool: crate::tools::Tool) -> Option<&Vec<(String, String)>> {
        match crate::ui::options::shortcut_table_of(tool) {
            1 => Some(&self.node_shortcuts),
            2 => Some(&self.text_shortcuts),
            3 => Some(&self.effect_shortcuts),
            _ => None,
        }
    }

    /// The tool shortcut table `table` (1 Node editing, 2 Text editing,
    /// 3 Effects; anything else the main one).
    pub fn shortcut_table_mut(&mut self, table: u8) -> &mut Vec<(String, String)> {
        match table {
            1 => &mut self.node_shortcuts,
            2 => &mut self.text_shortcuts,
            3 => &mut self.effect_shortcuts,
            _ => &mut self.shortcuts,
        }
    }

    /// The factor one wheel notch zooms by: 1 plus the wheel zoom step,
    /// kept between 1 and 100 percent (the default for a value that is
    /// not a number).
    pub fn wheel_zoom_factor(&self) -> f32 {
        let step = if self.wheel_zoom_step.is_finite() {
            self.wheel_zoom_step.clamp(1.0, 100.0)
        } else {
            DEFAULT_WHEEL_ZOOM_STEP
        };
        1.0 + step / 100.0
    }

    /// The factor Zoom In multiplies the zoom by (and Zoom Out divides
    /// it by) when they go by a fixed step (#5886): 1 plus the step, kept
    /// between 1 and 100 percent (the default for a value that is not a
    /// number). `None` with the option off: the list of levels.
    pub fn key_zoom_factor(&self) -> Option<f32> {
        if !self.key_zoom_fixed {
            return None;
        }
        let step = if self.key_zoom_step.is_finite() {
            self.key_zoom_step.clamp(1.0, 100.0)
        } else {
            DEFAULT_KEY_ZOOM_STEP
        };
        Some(1.0 + step / 100.0)
    }
}

/// The calibrated screen resolution, kept within 48 to 400 per inch. It
/// counts pixels at the system's scaling (the unit other programs size
/// themselves in), as the interface at 100 % would if its measures were
/// those of other programs.
pub fn screen_ppi(s: &Settings) -> f32 {
    if s.screen_ppi.is_finite() {
        s.screen_ppi.clamp(48.0, 400.0)
    } else {
        96.0
    }
}

/// Interface points per inch of the screen: the calibrated resolution
/// over the interface's zoom, so that drawings at zoom 100 % keep their
/// real size whatever the interface size.
pub fn screen_points_per_inch(s: &Settings) -> f32 {
    screen_ppi(s) / crate::ui::ui_zoom(effective_ui_size(s))
}

/// Interface points per inch at zoom 100 %: the calibrated resolution, or
/// 96 per inch when Options > Tools > Zoom/Pan > Zoom relative to 1:1 is
/// off.
pub fn zoom_points_per_inch(s: &Settings) -> f32 {
    if s.zoom_relative_1to1 {
        screen_points_per_inch(s)
    } else {
        96.0 / crate::ui::ui_zoom(effective_ui_size(s))
    }
}

/// How much larger the Touch workspace draws the interface (bars,
/// buttons, panels and text), for fingers.
pub const TOUCH_SCALE: f32 = 1.4;

/// The interface size in use: the chosen one, larger in the Touch
/// workspace (at most 400 %).
pub fn effective_ui_size(s: &Settings) -> f32 {
    effective_ui_size_with(s, crate::system_prefs::get())
}

/// The theme in use: the high contrast one while the desktop has high
/// contrast on (unless turned off), else the one picked; with none picked
/// yet, the dark one while the desktop asks for dark windows (#2748).
pub fn effective_theme(s: &Settings) -> String {
    effective_theme_with(s, crate::system_prefs::get())
}

pub fn effective_theme_with(s: &Settings, sys: crate::system_prefs::SystemPrefs) -> String {
    if s.follow_high_contrast && sys.high_contrast.is_some() {
        crate::theme::Theme::HighContrast.id().to_string()
    } else {
        chosen_theme_with(s, sys)
    }
}

/// The theme picked in Options, or the desktop's light or dark one while
/// none was picked (#2748).
pub fn chosen_theme_with(s: &Settings, sys: crate::system_prefs::SystemPrefs) -> String {
    if s.theme.is_empty() && sys.dark {
        crate::theme::Theme::Dark.id().to_string()
    } else {
        s.theme.clone()
    }
}

pub fn effective_ui_size_with(s: &Settings, sys: crate::system_prefs::SystemPrefs) -> f32 {
    let text = if s.follow_text_size {
        sys.text_scale.clamp(1.0, 2.25)
    } else {
        1.0
    };
    let base = (crate::ui::interface_size(s.ui_size) * text).min(4.0);
    // Not on a phone: 1.4 times a 360 dp screen leaves too little room
    // for any bar (#1301, #1691).
    if s.workspace == "touch" && !crate::ui::phone::phone() {
        (base * TOUCH_SCALE).min(4.0)
    } else {
        base
    }
}

fn default_undo_levels() -> usize {
    150
}

fn default_constrain_angle() -> f64 {
    15.0
}

fn default_precision() -> u32 {
    3
}

fn default_text_increment() -> f64 {
    1.0
}

fn default_tab_spacing() -> f64 {
    tracedraw_core::DEFAULT_TAB_STEP
}

/// The view a drawing opens in (Options > Display, #1134).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OpenView {
    /// The whole page in the window.
    #[default]
    FitPage,
    /// The objects on the page, or the page when it is empty.
    FitObjects,
    /// The page's width across the window.
    PageWidth,
    /// The page's height down the window.
    PageHeight,
    /// Real size, the page in the middle.
    Actual,
    /// The zoom set in `Settings::open_zoom_percent`, the page in the
    /// middle (#1266).
    Percent,
    /// The page, place and zoom it was saved with (TraceDraw files), else
    /// the whole page.
    AsSaved,
}

impl OpenView {
    pub const ALL: [OpenView; 7] = [
        OpenView::FitPage,
        OpenView::FitObjects,
        OpenView::PageWidth,
        OpenView::PageHeight,
        OpenView::Actual,
        OpenView::Percent,
        OpenView::AsSaved,
    ];

    pub fn key(self) -> &'static str {
        match self {
            OpenView::FitPage => "options.open_view_page",
            OpenView::FitObjects => "options.open_view_objects",
            OpenView::PageWidth => "options.open_view_width",
            OpenView::PageHeight => "options.open_view_height",
            OpenView::Actual => "options.open_view_actual",
            OpenView::Percent => "options.open_view_percent",
            OpenView::AsSaved => "options.open_view_saved",
        }
    }
}

/// What opens when the application starts (Options > General).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Startup {
    #[default]
    WelcomeScreen,
    NewDocument,
    LastDocument,
    /// Nothing opens, not even the Welcome Screen: an empty window
    /// (#5514).
    Nothing,
}

impl Startup {
    pub const ALL: [Startup; 4] = [
        Startup::WelcomeScreen,
        Startup::NewDocument,
        Startup::LastDocument,
        Startup::Nothing,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Startup::WelcomeScreen => "options.startup_welcome",
            Startup::NewDocument => "options.startup_new",
            Startup::LastDocument => "options.startup_last",
            Startup::Nothing => "options.startup_nothing",
        }
    }
}

/// How nodes are drawn: size, shape per node type, colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum NodeSize {
    #[default]
    Small,
    Medium,
    Large,
}

impl NodeSize {
    pub const ALL: [NodeSize; 3] = [NodeSize::Small, NodeSize::Medium, NodeSize::Large];

    /// Side of a node square, screen pixels.
    pub fn px(self) -> f32 {
        match self {
            NodeSize::Small => 7.0,
            NodeSize::Medium => 9.0,
            NodeSize::Large => 11.0,
        }
    }

    /// Length of a control handle's arrow head, screen pixels: as long
    /// as a node is wide, so a larger node size gives larger heads too
    /// (#1643), and as wide.
    pub fn handle_head(self) -> f32 {
        self.px()
    }

    pub fn key(self) -> &'static str {
        match self {
            NodeSize::Small => "options.node_small",
            NodeSize::Medium => "options.node_medium",
            NodeSize::Large => "options.node_large",
        }
    }
}

/// How large the Pick tool's selection handles are drawn (#1285).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum HandleSize {
    Small,
    Medium,
    #[default]
    Large,
}

impl HandleSize {
    pub const ALL: [HandleSize; 3] = [HandleSize::Small, HandleSize::Medium, HandleSize::Large];

    /// Side of a handle square, interface points.
    pub fn px(self) -> f32 {
        match self {
            HandleSize::Small => 6.0,
            HandleSize::Medium => 8.0,
            HandleSize::Large => 10.0,
        }
    }

    /// How large the Shape tool's control handle heads are drawn, as a
    /// share of their size for the node size: the largest (the default)
    /// keeps them as they were, the smaller sizes draw them smaller. The
    /// setting changed only the Pick tool's handles, so on the Nodes and
    /// Handles page it seemed to do nothing (#3003).
    pub fn head_scale(self) -> f32 {
        match self {
            HandleSize::Small => 0.6,
            HandleSize::Medium => 0.8,
            HandleSize::Large => 1.0,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            HandleSize::Small => "options.node_small",
            HandleSize::Medium => "options.node_medium",
            HandleSize::Large => "options.node_large",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeShape {
    Square,
    Circle,
    Diamond,
}

impl NodeShape {
    pub const ALL: [NodeShape; 3] = [NodeShape::Square, NodeShape::Circle, NodeShape::Diamond];
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NodePrefs {
    pub size: NodeSize,
    /// The Pick tool's selection handles (#1285).
    pub handles: HandleSize,
    pub cusp: NodeShape,
    pub smooth: NodeShape,
    pub symmetrical: NodeShape,
    /// Selected nodes and handles.
    pub main_rgb: [u8; 3],
    /// The first node of a curve.
    pub secondary_rgb: [u8; 3],
    /// Unselected nodes are filled white (Ctrl+Shift+G).
    pub unselected_filled: bool,
    /// The first node of every subpath and the last node of every open
    /// one are triangles turned along the curve, showing its direction
    /// (#3038). Off by default; on, the parts of a broken curve show which
    /// way a cutting plotter follows them (#2578).
    pub show_direction: bool,
    /// With the Pick tool, one selected object marks every node (a
    /// picture its four corners, a clip frame its own outline) and a
    /// selection of several marks each object once at its first node,
    /// pictures and clip frames too (#3258). Off by default: only where
    /// each outline starts is marked, as before (#1145).
    pub mark_every_node: bool,
    /// How near, in screen pixels, a press must land on a node or a
    /// control handle to take it (Shape tool, and the curve tools'
    /// nodes).
    pub pick_distance: f32,
    /// How far, in screen pixels, a click may land from an object's
    /// outline and still pick it (Pick tool and the other tools that
    /// pick objects by clicking them); 0 for none beyond the outline
    /// itself (#1679).
    pub object_pick_distance: f32,
    /// The Shape tool shows a corner widget inside the corners of a curve
    /// (or of the chosen nodes), dragged to round them (#635). Off by
    /// default, so nothing gets in the way of node editing (#884); Options
    /// > Nodes and Handles turns it on. Rectangles keep
    /// their own corner rounding either way.
    pub corner_widgets: bool,
    /// Dragging a corner widget rounds its own corner, Ctrl+click
    /// chooses corners to round together, Shift+drag rounds every
    /// corner. Off: a drag rounds every corner, or the chosen nodes'
    /// corners, as before.
    pub corner_one_at_a_time: bool,
    /// Rounded corners follow node edits (#3265): moving nodes, or
    /// bending a segment, beside a rounded corner rounds it again with
    /// its radius where its sides now run, so it stays a rounded corner
    /// with its widget. Off (the default): the arc stays as it was drawn.
    pub corners_follow_edits: bool,
    /// Nodes are outlined in a colour for their type, cusp, smooth or
    /// symmetrical, besides their shape (#3000). Off by default.
    pub color_by_type: bool,
    pub cusp_rgb: [u8; 3],
    pub smooth_rgb: [u8; 3],
    pub symmetrical_rgb: [u8; 3],
}

impl Default for NodePrefs {
    fn default() -> Self {
        NodePrefs {
            size: NodeSize::Small,
            handles: HandleSize::Large,
            cusp: NodeShape::Square,
            smooth: NodeShape::Circle,
            symmetrical: NodeShape::Diamond,
            main_rgb: [0x00, 0x8C, 0xFF],
            secondary_rgb: [0xFF, 0x00, 0x00],
            unselected_filled: true,
            show_direction: false,
            mark_every_node: false,
            pick_distance: 6.0,
            object_pick_distance: 3.0,
            corner_widgets: false,
            corner_one_at_a_time: true,
            corners_follow_edits: false,
            color_by_type: false,
            cusp_rgb: [0xE0, 0x60, 0x00],
            smooth_rgb: [0x10, 0x9A, 0x30],
            symmetrical_rgb: [0x9B, 0x30, 0xD0],
        }
    }
}

impl NodePrefs {
    /// The pick distance in screen pixels, kept sensible and never less
    /// than the node marker reaches, out to the corners of its square,
    /// and a pixel more: larger nodes take a press on all of their marker
    /// (#1935).
    pub fn pick_px(&self) -> f64 {
        let set = if self.pick_distance.is_finite() {
            self.pick_distance.clamp(2.0, 20.0)
        } else {
            6.0
        };
        let corner = f64::from(self.size.px()) / 2.0 * std::f64::consts::SQRT_2;
        f64::from(set).max(corner + 1.0)
    }

    /// How near a press must land on a control handle's end to take it:
    /// the pick distance, and never less than the far corners of its
    /// arrow head lie from its tip (the head is as long as a node is
    /// wide and half as wide on each side, so they lie at the root of
    /// 5/4 of its length) and a pixel more, so the whole head takes a
    /// press and the reach grows with the node size (#1643, #1935).
    pub fn handle_pick_px(&self) -> f64 {
        let head = f64::from(self.control_head());
        self.pick_px().max(head * 1.25f64.sqrt() + 1.0)
    }

    /// Length of a control handle's arrow head, screen pixels: the node
    /// size's, scaled by the handle size (#1643, #3003).
    pub fn control_head(&self) -> f32 {
        self.size.handle_head() * self.handles.head_scale()
    }

    /// The object click distance in screen pixels, kept sensible
    /// (#1679).
    pub fn object_pick_px(&self) -> f64 {
        if self.object_pick_distance.is_finite() {
            f64::from(self.object_pick_distance.clamp(0.0, 20.0))
        } else {
            3.0
        }
    }
}

/// When new clip frame content is centred in its frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AutoCenter {
    /// When the content lies completely outside the frame.
    #[default]
    WhenOutside,
    Always,
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClipFramePrefs {
    pub auto_center: AutoCenter,
    /// An empty frame shows crossing lines on screen.
    pub empty_lines: bool,
    /// Objects dropped in the Objects docker onto an object inside a
    /// group go inside it, the object becoming a clip frame, as onto one
    /// on a layer (#5391).
    /// Off at first: the drop is refused there.
    pub grouped_frames: bool,
}

impl Default for ClipFramePrefs {
    fn default() -> Self {
        ClipFramePrefs {
            auto_center: AutoCenter::WhenOutside,
            empty_lines: true,
            grouped_frames: false,
        }
    }
}

/// The colour palettes docked under the drawing window (Options >
/// Customization > Color Palette).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PalettePrefs {
    /// Colours applied to objects join the document palette.
    pub auto_update_document: bool,
    /// A right click on a swatch sets the outline colour (off: it opens
    /// the palette menu).
    pub right_click_outline: bool,
    /// With the Area Fill tool chosen, a click on a swatch gives the tool
    /// its fill colour and a right click its outline colour (#5881),
    /// instead of colouring the selection. Off at first.
    pub area_fill_colors: bool,
    /// A click on a swatch with Alt held sets the outline colour, as a
    /// right click does (#5906). Off at first.
    pub alt_click_outline: bool,
    /// The "No Color" well at the start of the palette.
    pub show_no_color: bool,
    /// The document palette row under the default palette.
    pub show_document: bool,
    /// The default palette itself (Window > Toolbars, the bars' menu).
    pub show_palette: bool,
    /// Rows of swatches the default palette shows (columns docked on a
    /// side), 1 to [`MAX_ROWS`] (#610); [`ROWS_FIT`] for as many as
    /// show every colour (at most [`MAX_ROWS`]).
    pub rows: u8,
    /// The side of a swatch (whole points), [`SWATCH_MIN`] to
    /// [`SWATCH_MAX`]: Ctrl+wheel over a palette changes it by
    /// [`SWATCH_STEP`] a notch. Preferences written before it existed
    /// keep the 20 px swatches.
    pub swatch_size: u8,
    /// The side of a swatch of the document palette row, as
    /// [`Self::swatch_size`] and set the same ways over that row, so
    /// Ctrl+wheel over one palette leaves the other's size alone
    /// (#2900). 0 (preferences written before it existed): the default
    /// palette's, until either is sized.
    pub document_swatch_size: u8,
    /// The room asked for the floating palette's swatches (points, the
    /// title left out): its rows or columns flow from it (see
    /// `ui::palette::floating_flow`).
    pub float_size: [f32; 2],
    /// The colours' names beside their swatches in the palette opened
    /// out by a strip's double arrow, a scrolling list (#3512). Off by
    /// default: the swatches in a grid.
    pub show_names: bool,
}

/// The most rows (or columns) a docked palette bar shows.
pub const MAX_ROWS: u8 = 8;
/// [`PalettePrefs::rows`] for "Fit": the rows every colour needs.
pub const ROWS_FIT: u8 = 0;
/// The swatch sizes the palette menu and the Palette Manager offer, with
/// their names (points, all even so Ctrl+wheel reaches each from the
/// first size): Medium is the first size.
pub const SWATCH_STEPS: [(u8, &str); 5] = [
    (10, "palette.size_xs"),
    (14, "palette.size_s"),
    (20, "palette.size_m"),
    (28, "palette.size_l"),
    (40, "palette.size_xl"),
];
/// The room a floating palette asks for at first.
pub const FLOAT_SIZE: [f32; 2] = [460.0, 25.0];

/// The smallest and the largest swatch, and the step a wheel notch
/// changes the side by (points).
pub const SWATCH_MIN: u8 = 8;
pub const SWATCH_MAX: u8 = 48;
pub const SWATCH_STEP: i32 = 2;
/// The side the swatches have at first.
pub const SWATCH_DEFAULT: u8 = 20;

impl PalettePrefs {
    /// [`Self::swatch_size`] brought into its range, as points.
    pub fn swatch_size(&self) -> f32 {
        f32::from(self.swatch_size.clamp(SWATCH_MIN, SWATCH_MAX))
    }

    /// The document palette row's swatch side setting: its own, or the
    /// default palette's while it has none.
    pub fn document_swatch(&self) -> u8 {
        match self.document_swatch_size {
            0 => self.swatch_size,
            s => s,
        }
    }
}

/// The swatch side `steps` notches of Ctrl+wheel on from `size`: up
/// larger, down smaller, [`SWATCH_STEP`] a notch, held between
/// [`SWATCH_MIN`] and [`SWATCH_MAX`].
/// A rows setting as rows: None for [`ROWS_FIT`], else 1 to
/// [`MAX_ROWS`].
pub fn rows_of(rows: u8) -> Option<usize> {
    (rows != ROWS_FIT).then(|| rows.min(MAX_ROWS) as usize)
}

/// The named size of [`SWATCH_STEPS`] a swatch side is, if any.
pub fn swatch_step_of(size: u8) -> Option<usize> {
    SWATCH_STEPS.iter().position(|(s, _)| *s == size)
}

/// The palette's place in the Palette Manager's list stated so it holds
/// across sessions: its file, else its built-in key, else its name.
pub fn palette_id(p: &crate::palette::Palette) -> String {
    match (&p.path, p.key) {
        (Some(path), _) => path.display().to_string(),
        (None, key) if !key.is_empty() => key.to_string(),
        _ => p.name.clone(),
    }
}

/// A palette made in TraceDraw (no file behind it), kept in the
/// preferences: its name (its [`palette_id`]) and its colours.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct UserPalette {
    pub name: String,
    pub colors: Vec<(String, tracedraw_core::Color)>,
}

/// [`PaletteBarPrefs::palette`] of a bar showing the document palette.
pub const DOCUMENT_PALETTE: &str = "document";

/// Where a docked palette bar lies among the other bars of its side of
/// the window, from the edge inwards (live test of 0.41: a palette bar
/// docked only at the window's edges). Along the left or the right: at
/// the very edge, after the default palette's column there, after the
/// toolbox, after the docker columns, or beside the drawing. Along the
/// top or the bottom: under the toolbars (over the status bar), after
/// the default palette's row there, after the toolbox, after the
/// document palette row, or beside the drawing. Bars of one place lie
/// side by side in their order (`palette_bars::docked`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BarSlot {
    Outer,
    AfterPalette,
    AfterToolbox,
    Inner,
    Drawing,
}

impl BarSlot {
    /// Where a bar docked at `dock` lies when no place was chosen (as
    /// before places could be): outside the toolbox at the left and the
    /// right, beside the drawing along the top and the bottom.
    pub fn default_for(dock: crate::ui::bars::Dock) -> BarSlot {
        if dock.horizontal() {
            BarSlot::Drawing
        } else {
            BarSlot::AfterPalette
        }
    }
}

/// A palette bar besides the default one: which palette it shows, where
/// it is, and its own rows and swatch size.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PaletteBarPrefs {
    /// [`palette_id`] of its palette, or [`DOCUMENT_PALETTE`].
    pub palette: String,
    pub dock: crate::ui::bars::Dock,
    /// Its window's top-left corner while floating (screen points).
    pub pos: [f32; 2],
    /// As [`PalettePrefs::float_size`].
    pub float_size: [f32; 2],
    /// As [`PalettePrefs::rows`].
    pub rows: u8,
    /// As [`PalettePrefs::swatch_size`].
    pub swatch_size: u8,
    /// Docked at the top among the toolbars: the row of toolbars it lies
    /// over (an index into `BarLayout::rows_at(Dock::Top)`; past the last
    /// one, under every toolbar). None: beside the drawing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub toolbar_row: Option<u32>,
    /// Docked at a side: its place among that side's bars (None: the
    /// side's usual place, [`BarSlot::default_for`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<BarSlot>,
}

impl Default for PaletteBarPrefs {
    fn default() -> Self {
        PaletteBarPrefs {
            palette: String::new(),
            dock: crate::ui::bars::Dock::Bottom,
            pos: [320.0, 420.0],
            float_size: FLOAT_SIZE,
            rows: 1,
            swatch_size: SWATCH_DEFAULT,
            toolbar_row: None,
            slot: None,
        }
    }
}

impl PaletteBarPrefs {
    /// Out-of-range values of a hand-edited file brought back.
    pub fn sanitize(&mut self) {
        let d = PaletteBarPrefs::default();
        if !self.pos.iter().all(|v| v.is_finite() && v.abs() <= 1.0e5) {
            self.pos = d.pos;
        }
        if !self
            .float_size
            .iter()
            .all(|v| v.is_finite() && *v > 0.0 && *v <= 1.0e5)
        {
            self.float_size = d.float_size;
        }
        self.rows = self.rows.min(MAX_ROWS);
        self.swatch_size = self.swatch_size.clamp(SWATCH_MIN, SWATCH_MAX);
        // Among the toolbars only at the top; past every row is under
        // them all.
        if self.dock != crate::ui::bars::Dock::Top {
            self.toolbar_row = None;
        }
        self.toolbar_row = self.toolbar_row.map(|r| r.min(MAX_TOOLBAR_ROW));
        // A place among the bars of a side only while docked at one.
        if self.dock == crate::ui::bars::Dock::Floating {
            self.slot = None;
        }
    }

    /// Its place among the bars of its side.
    pub fn slot_or_default(&self) -> BarSlot {
        self.slot.unwrap_or_else(|| BarSlot::default_for(self.dock))
    }

    /// Whether the bar lies among the toolbars along the top.
    pub fn among_toolbars(&self) -> bool {
        self.dock == crate::ui::bars::Dock::Top && self.toolbar_row.is_some()
    }
}

/// The furthest row index a palette bar among the toolbars keeps: more
/// than the toolbars can make, so it means under every one of them.
pub const MAX_TOOLBAR_ROW: u32 = 64;

pub fn swatch_resized(size: u8, steps: i32) -> u8 {
    let to = i32::from(size.clamp(SWATCH_MIN, SWATCH_MAX))
        .saturating_add(steps.saturating_mul(SWATCH_STEP));
    to.clamp(i32::from(SWATCH_MIN), i32::from(SWATCH_MAX)) as u8
}

impl Default for PalettePrefs {
    fn default() -> Self {
        PalettePrefs {
            auto_update_document: true,
            right_click_outline: true,
            area_fill_colors: false,
            alt_click_outline: false,
            show_no_color: true,
            show_document: true,
            show_palette: true,
            rows: 1,
            swatch_size: SWATCH_DEFAULT,
            document_swatch_size: 0,
            float_size: FLOAT_SIZE,
            show_names: false,
        }
    }
}

/// The Time Tracker (Window > Toolbars > Time Tracker, Tools > Time
/// Tracker).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TimeTrackerPrefs {
    /// The Time Tracker toolbar is shown.
    pub show_bar: bool,
    /// The clock stops counting this many minutes after the last input.
    pub idle_minutes: u32,
    /// The toolbar in its mini form: the stopwatch, the task's time, the
    /// record button and its light only, to sit beside other bars (#3261).
    pub mini: bool,
    /// The clock starts on its own for every drawing opened or begun
    /// (D#4282); pausing it holds for that drawing.
    pub auto_start: bool,
}

impl Default for TimeTrackerPrefs {
    fn default() -> Self {
        TimeTrackerPrefs {
            show_bar: false,
            idle_minutes: 5,
            mini: false,
            auto_start: false,
        }
    }
}

impl TimeTrackerPrefs {
    /// The idle limit in seconds (1 to 120 minutes).
    pub fn idle_seconds(&self) -> f64 {
        f64::from(self.idle_minutes.clamp(1, 120)) * 60.0
    }
}

/// Backups (Options > Save).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BackupPrefs {
    /// Copy the file being replaced to `backup_of_<name>` before saving.
    pub before_save: bool,
    /// Where those copies go; none: next to the original.
    pub before_save_dir: Option<PathBuf>,
    /// Save open drawings with unsaved changes every `minutes`.
    pub auto: bool,
    pub minutes: u32,
    /// Where auto-backups go; none: the temporary folder.
    pub auto_dir: Option<PathBuf>,
}

impl Default for BackupPrefs {
    fn default() -> Self {
        BackupPrefs {
            before_save: true,
            before_save_dir: None,
            auto: true,
            minutes: 20,
            auto_dir: None,
        }
    }
}

fn default_object_thumb() -> f32 {
    crate::object_thumbs::DEFAULT_SIZE
}

fn default_font_sample() -> f32 {
    crate::ui::font_list::DEFAULT_SAMPLE
}

fn default_super_nudge() -> f64 {
    0.2 * 25.4
}

fn default_micro_nudge() -> f64 {
    0.01 * 25.4
}

/// Document settings saved as the default for new drawings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct DocumentDefaults {
    pub grid: tracedraw_core::document::GridSettings,
    pub rulers: tracedraw_core::document::RulerSettings,
    pub guides: tracedraw_core::document::GuideSettings,
    /// The fill and outline new objects get.
    #[serde(default)]
    pub objects: tracedraw_core::ObjectDefaults,
    /// The space between pages in the Multipage View, mm (`None`: the
    /// default 30 mm).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_spacing: Option<f64>,
    /// The guidelines of the master page, which every page shows (#3522).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub master_guidelines: Vec<tracedraw_core::document::Guide>,
    /// The guidelines of the page saved from, which a new drawing's
    /// first page gets (#3522).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub page_guidelines: Vec<tracedraw_core::document::Guide>,
}

impl DocumentDefaults {
    /// The defaults of `doc`, with the guidelines of its first page.
    pub fn of(doc: &tracedraw_core::Document) -> Self {
        Self::of_page(doc, doc.pages.first().map(|p| p.id))
    }

    /// The defaults of `doc`, with the guidelines of `page`.
    pub fn of_page(doc: &tracedraw_core::Document, page: Option<tracedraw_core::PageId>) -> Self {
        DocumentDefaults {
            grid: doc.metadata.grid,
            rulers: doc.metadata.rulers.clone(),
            guides: doc.metadata.guides,
            objects: doc.defaults.clone(),
            page_spacing: doc.metadata.page_spacing,
            master_guidelines: doc.master_guides.clone(),
            page_guidelines: page
                .and_then(|p| doc.page(p).ok())
                .map(|p| p.guides.clone())
                .unwrap_or_default(),
        }
    }

    pub fn apply(&self, doc: &mut tracedraw_core::Document) {
        doc.metadata.grid = self.grid;
        doc.metadata.rulers = self.rulers.clone();
        doc.metadata.guides = self.guides;
        doc.metadata.page_spacing = self.page_spacing;
        // The guidelines saved as the default (#3522).
        if doc.master_guides.is_empty() {
            doc.master_guides = self.master_guidelines.clone();
        }
        if let Some(first) = doc.pages.first_mut() {
            if first.guides.is_empty() {
                first.guides = self.page_guidelines.clone();
            }
        }
        doc.defaults = defaults_for(&self.objects, doc.metadata.primary_color_mode);
    }
}

/// The stored object defaults as a drawing in `mode` takes them: a fill
/// or outline that is still the untouched default black is the mode's
/// black (new objects are black in the drawing's own colour mode),
/// whatever else the stored defaults hold (a paragraph style, an outline
/// width of one's own); a colour the user picked, a black included,
/// stays exactly as saved. Settings saved before the mark existed: a
/// black outline of graphics or black text fill, where the built-in
/// defaults put one, counts as untouched
/// ([`tracedraw_core::DefaultProperties::follows`]).
fn defaults_for(
    stored: &tracedraw_core::ObjectDefaults,
    mode: tracedraw_core::document::PrimaryColorMode,
) -> tracedraw_core::ObjectDefaults {
    stored.in_mode(mode)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SnapPrefs {
    pub grid: bool,
    pub guides: bool,
    pub objects: bool,
    pub page: bool,
    pub threshold_px: f64,
    /// The snapping modes in use (Options > Snapping).
    pub modes: crate::snap_points::SnapModes,
    /// Draw the mark of the point snapped to.
    pub show_marks: bool,
    /// Name the point snapped to next to its mark.
    pub screen_tips: bool,
    /// Snap to whole pixels, to the baseline grid; alignment and dynamic
    /// guides; all snapping off (Alt+Q).
    pub pixels: bool,
    pub baseline_grid: bool,
    pub alignment_guides: bool,
    pub dynamic_guides: bool,
    pub off: bool,
    /// Options > Alignment Guides and Options > Dynamic Guides.
    pub align: crate::live_guides::AlignOptions,
    pub dynamic: crate::live_guides::DynamicOptions,
    /// Options > Snapping: the copies a symmetry draws are snapped to as
    /// objects too, their nodes, midpoints, edges and centres, so an
    /// object can meet its own mirror image or another's (#5901). Off at
    /// first: only the objects themselves.
    pub symmetry_copies: bool,
    /// Options > Snapping: guidelines pull the pointer from farther away
    /// than objects do, `guides_threshold_px` instead of `threshold_px`
    /// (the larger of the two), so they feel like magnets. On at first.
    pub guides_farther: bool,
    pub guides_threshold_px: f64,
}

impl Default for SnapPrefs {
    fn default() -> Self {
        let s = crate::snap::SnapSettings::default();
        SnapPrefs {
            grid: s.grid,
            guides: s.guides,
            objects: s.objects,
            page: s.page,
            threshold_px: 10.0,
            modes: crate::snap_points::SnapModes::default(),
            show_marks: true,
            screen_tips: true,
            pixels: s.pixels,
            baseline_grid: s.baseline_grid,
            alignment_guides: s.alignment_guides,
            dynamic_guides: s.dynamic_guides,
            off: s.off,
            align: Default::default(),
            dynamic: Default::default(),
            symmetry_copies: false,
            guides_farther: true,
            guides_threshold_px: 16.0,
        }
    }
}

/// The tool settings new objects take (Options > Tools and the property
/// bars), kept between sessions. The defaults are those of a first start.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolPrefs {
    /// The Common Shapes tool's shape, by the key of its name, and the
    /// shape of My shapes picked instead: the choice went back to the
    /// arrow at every start, as did the next ones.
    pub common_shape: String,
    pub my_shape: Option<u64>,
    /// The Attributes eyedropper's groups and the colour eyedropper's
    /// sample box (1, 2 or 5 pixels).
    pub eyedropper_groups: crate::eyedropper::AttrGroups,
    pub eyedropper_sample: u32,
    /// The Free Transform tool's mode.
    pub free_transform_mode: crate::app::FreeTransformMode,
    /// The Shape tool's freehand marquee, and its Shift adding to the
    /// nodes chosen.
    pub node_lasso: bool,
    pub node_lasso_keeps: bool,
    /// The Blend tool's rotation and object and colour acceleration
    /// (-1 to 1) for new blends; its steps were kept already.
    pub blend_rotation: f64,
    pub blend_accel_objects: f64,
    pub blend_accel_colors: f64,
    pub polygon_points: u32,
    pub star_sharpness: f64,
    pub star_complex: bool,
    /// The Shape Builder's Keep Originals, Use Guidelines, Use Grid, Use
    /// Page and Remove Leftovers, as they were left (#4684).
    pub builder_keep: bool,
    pub builder_guides: bool,
    pub builder_grid: bool,
    pub builder_page: bool,
    pub builder_leftovers: bool,
    /// The Shape Builder's Segments only (#4746).
    #[serde(default)]
    pub builder_segments: bool,
    pub complex_points: u32,
    pub complex_sharpness: u32,
    pub rect_corners: tracedraw_core::Corners,
    pub corners_together: bool,
    pub ellipse_arc: Option<tracedraw_core::EllipseArc>,
    pub spiral_revolutions: u32,
    pub spiral_logarithmic: bool,
    pub table_rows: u32,
    pub table_cols: u32,
    pub graph_rows: u32,
    pub graph_cols: u32,
    /// Graph Paper as a radial grid, its rings and spokes.
    pub graph_radial: bool,
    pub graph_rings: u32,
    pub graph_spokes: u32,
    pub blend_steps: u32,
    /// The Contour tool's and panel's values.
    pub contour: crate::contour_tool::ContourSettings,
    pub eraser_width: f64,
    pub eraser_square: bool,
    /// On pictures (#3043): the share of the nib erased fully, and how
    /// much it erases at most.
    pub eraser_hardness: f64,
    pub eraser_strength: f64,
    pub text_font: String,
    pub text_size_pt: f64,
    pub text_hyphenation: bool,
    /// The envelope editing mode and the mapping and Keep Lines new
    /// envelopes take (ids of `tracedraw_core::envelope`).
    pub envelope_mode: String,
    pub envelope_mapping: String,
    pub envelope_keep_lines: bool,
    /// The grid new mesh fills take.
    pub mesh_rows: u32,
    pub mesh_cols: u32,
    /// Smart Fill's fill and outline of the objects it makes (0 the
    /// default, 1 these, 2 none).
    pub smart_fill_mode: u8,
    pub smart_fill_color: tracedraw_core::Color,
    pub smart_outline_mode: u8,
    pub smart_outline_width: f64,
    pub smart_outline_color: tracedraw_core::Color,
    /// Smart Fill stops at the outlines' edges, their width (#3321).
    pub smart_outline_edges: bool,
    /// Smart Fill paints live fills of a group.
    pub smart_fill_live: bool,
    /// The shaping brushes: nib radius (mm), Roughen's spike size (mm) and
    /// the rest of their bars.
    pub brush_radius: f64,
    pub roughen_amount: f64,
    pub brush: crate::ui::brush_bars::BrushSettings,
    /// The style new dimensions take.
    pub dimension_style: crate::dimensions::DimensionStyle,
    /// The style new 3-point callouts take.
    pub callout_style: crate::callouts::CalloutStyle,
    /// The Distort tool's values.
    pub distort: crate::distort_tool::DistortSettings,
    /// The Extrude tool's and panel's values.
    pub extrude: crate::extrude_tool::ExtrudeSettings,
    /// Rounded connectors' corner radius, mm.
    pub connector_radius: f64,
    /// Shape Recognition's levels and Sketch's settings.
    pub recognize: crate::recognize::RecognizeSettings,
    pub sketch: crate::recognize::SketchSettings,
    /// The Knife's mode, gap and pieces.
    pub knife: crate::knife::KnifeSettings,
    /// Segment Delete's drag is a freehand stroke, not a box (#1150).
    pub segment_freehand: bool,
    /// Segment Delete closes a closed outline it opens again, with a
    /// straight line between the new ends (#5301). Off by default.
    pub segment_close: bool,
    /// The Brush Strokes tool's mode and settings: they went back to
    /// the first start's at every start, as did the next three.
    pub media: MediaPrefs,
    /// The Speech Balloon tool's style, tail width and bend.
    pub balloon: BalloonPrefs,
    /// The Action Lines tool's settings.
    pub action_lines: crate::action_lines::ActionLines,
    /// The Shape Generator panel's settings (#3412).
    pub shape_gen: crate::shape_gen::ShapeGenSettings,
    /// The Painterly Brush tool's brush and size.
    pub painterly: crate::painterly_tool::PainterlySettings,
}

/// The Brush Strokes tool's bar, kept between sessions.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MediaPrefs {
    pub mode: crate::media::MediaMode,
    pub preset: usize,
    /// mm.
    pub width: f64,
    /// Calligraphic nib angle, degrees.
    pub angle: f64,
    /// Sprayer spacing, mm.
    pub spacing: f64,
    /// Expression: how much the width follows the pressure, 0 to 1.
    pub pressure: f64,
    /// Freehand smoothing of the stroke, 0 to 100.
    pub smoothing: f64,
}

impl Default for MediaPrefs {
    fn default() -> Self {
        MediaPrefs {
            mode: crate::media::MediaMode::Calligraphic,
            preset: 0,
            width: 3.0,
            angle: 45.0,
            spacing: 8.0,
            pressure: 0.5,
            smoothing: 25.0,
        }
    }
}

/// The Speech Balloon tool's bar, kept between sessions.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BalloonPrefs {
    pub style: crate::balloons::BalloonStyle,
    /// Tail width, percent of the body's smaller side.
    pub width: f64,
    /// Tail bend, -100 to 100.
    pub bend: f64,
}

impl Default for BalloonPrefs {
    fn default() -> Self {
        BalloonPrefs {
            style: Default::default(),
            width: 30.0,
            bend: 0.0,
        }
    }
}

impl Default for ToolPrefs {
    fn default() -> Self {
        ToolPrefs {
            common_shape: crate::tools2::CommonShape::RightArrow.key().into(),
            my_shape: None,
            eyedropper_groups: Default::default(),
            eyedropper_sample: 1,
            free_transform_mode: crate::app::FreeTransformMode::Rotation,
            node_lasso: false,
            node_lasso_keeps: false,
            blend_rotation: 0.0,
            blend_accel_objects: 0.0,
            blend_accel_colors: 0.0,
            polygon_points: 5,
            star_sharpness: 0.5,
            star_complex: false,
            builder_keep: false,
            builder_guides: false,
            builder_grid: false,
            builder_page: false,
            builder_leftovers: false,
            builder_segments: false,
            complex_points: 9,
            complex_sharpness: 2,
            rect_corners: tracedraw_core::Corners::tool_default(),
            corners_together: true,
            ellipse_arc: None,
            spiral_revolutions: 4,
            spiral_logarithmic: false,
            table_rows: 3,
            table_cols: 4,
            graph_rows: 4,
            graph_cols: 3,
            graph_radial: false,
            graph_rings: 5,
            graph_spokes: 8,
            blend_steps: 20,
            contour: Default::default(),
            eraser_width: 6.35,
            eraser_square: false,
            eraser_hardness: 0.5,
            eraser_strength: 1.0,
            text_font: "Arial".into(),
            text_size_pt: 24.0,
            text_hyphenation: false,
            envelope_mode: tracedraw_core::envelope::Mode::default().id().into(),
            envelope_mapping: tracedraw_core::envelope::Mapping::default().id().into(),
            envelope_keep_lines: false,
            mesh_rows: 2,
            mesh_cols: 2,
            smart_fill_mode: 0,
            smart_fill_color: tracedraw_core::Color::cmyk_pct(0.0, 0.0, 100.0, 0.0),
            smart_outline_mode: 0,
            smart_outline_width: 0.2,
            smart_outline_color: tracedraw_core::Color::BLACK,
            smart_outline_edges: false,
            smart_fill_live: false,
            brush_radius: 10.0,
            roughen_amount: 2.0,
            brush: Default::default(),
            dimension_style: Default::default(),
            callout_style: Default::default(),
            distort: Default::default(),
            extrude: Default::default(),
            connector_radius: 3.0,
            recognize: Default::default(),
            sketch: Default::default(),
            knife: Default::default(),
            segment_freehand: false,
            segment_close: false,
            media: Default::default(),
            balloon: Default::default(),
            action_lines: Default::default(),
            shape_gen: Default::default(),
            painterly: Default::default(),
        }
    }
}

/// What the drawing window shows (the View menu, Options > Display, the
/// document grid page), kept between sessions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewPrefs {
    pub grid: bool,
    pub guides: bool,
    pub page_border: bool,
    /// The page's shadow, apart from its border (#1906).
    pub page_shadow: bool,
    pub bleed: bool,
    pub printable_area: bool,
    /// View > Mask Outside Page (#615).
    pub mask_outside_page: bool,
    pub pixel_grid: bool,
    pub baseline_grid: bool,
    pub non_printing: bool,
    pub proof_colors: bool,
    pub simulate_overprints: bool,
    pub rasterize_complex_effects: bool,
    /// Wireframe, normal, enhanced or pixels (`ViewMode::id`).
    pub mode: String,
    /// The grid page shows lines per unit instead of their spacing.
    pub grid_frequency: bool,
    /// View > Multipage View: kept on, the drawings opened next show
    /// every page too, instead of only the first (#3724).
    pub multipage: bool,
}

impl Default for ViewPrefs {
    fn default() -> Self {
        ViewPrefs {
            grid: false,
            guides: true,
            page_border: true,
            page_shadow: true,
            bleed: false,
            printable_area: false,
            mask_outside_page: false,
            pixel_grid: true,
            baseline_grid: false,
            non_printing: false,
            proof_colors: false,
            simulate_overprints: false,
            rasterize_complex_effects: true,
            mode: "enhanced".into(),
            grid_frequency: false,
            multipage: false,
        }
    }
}

/// Dockers' own choices kept between sessions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelPrefs {
    /// The Color docker's slider model (`Color::convert_to` names) and
    /// its viewer, sliders and palette views.
    pub color_model: String,
    pub color_views: [bool; 3],
    /// The Color docker's Lock and Apply while choosing, kept between
    /// starts (#5182). Apply while choosing is off at first: a colour
    /// picked in the docker goes to the selection with Fill or Outline.
    pub color_lock: bool,
    pub color_live: bool,
    /// The Color docker's wheel viewer and harmonies row, and the rule of
    /// the harmonies (#5664); off at first.
    pub color_wheel: bool,
    pub color_harmonies: bool,
    pub color_harmony: crate::palette_gen::Rule,
    /// Align and Distribute: the target (`AlignTo::id`), Use Outline and
    /// where Distribute spreads (`DistributeTo::id`).
    pub align_to: String,
    pub align_use_outline: bool,
    pub distribute_to: String,
    /// Distribute with a set spacing: the distance, mm (#2005).
    pub distribute_gap: f64,
    /// Space by rows and columns: the gaps between columns and rows, mm
    /// (#5180).
    pub rows_columns_gap: [f64; 2],
    /// The Shaping docker's operation (`Shaping::id`) and what Weld,
    /// Trim and Intersect leave: [source objects, target] each.
    pub shaping_op: String,
    pub shaping_leave: [[bool; 2]; 3],
}

impl Default for PanelPrefs {
    fn default() -> Self {
        PanelPrefs {
            color_model: "CMYK".into(),
            color_views: [true, true, false],
            color_lock: false,
            color_live: false,
            color_wheel: false,
            color_harmonies: false,
            color_harmony: crate::palette_gen::Rule::Complementary,
            align_to: "active".into(),
            align_use_outline: false,
            distribute_to: "selection".into(),
            distribute_gap: 1.0,
            rows_columns_gap: [5.0, 5.0],
            shaping_op: "weld".into(),
            shaping_leave: [[false, false], [true, false], [true, true]],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ColorPrefs {
    pub rgb_profile: String,
    pub cmyk_profile: String,
    pub intent: String,
    pub black_point_compensation: bool,
    pub proof_profile: String,
    /// Paths of ICC files loaded by the user (empty = built-in model).
    #[serde(default)]
    pub rgb_profile_path: String,
    #[serde(default)]
    pub cmyk_profile_path: String,
    /// The default grayscale profile (name, and file when loaded).
    pub gray_profile: String,
    pub gray_profile_path: String,
    /// The colour preset the defaults came from (Default tab).
    pub preset: String,
    /// Presets the user saved.
    pub presets: Vec<ColorPreset>,
    /// New drawings' primary colour mode: "CMYK" or "RGB".
    pub primary_color_mode: String,
    /// The colour engine: the ICC engine, or the built-in formulas.
    pub builtin_engine: bool,
    /// Converting CMYK to CMYK keeps colours made of black ink only.
    pub preserve_pure_black: bool,
    /// Converting neutral greys to CMYK uses black ink only.
    pub map_gray_to_black: bool,
    /// Open policy per colour space: 0 use the drawing's embedded profile,
    /// 1 assign the default profile (values kept), 2 convert to the
    /// default profile.
    pub open_rgb: u8,
    pub open_cmyk: u8,
    pub open_gray: u8,
    pub warn_open_mismatch: bool,
    pub warn_open_missing: bool,
    /// Import and paste policy per colour space: 0 convert to the
    /// drawing's profile, 1 assign the drawing's profile (values kept).
    pub import_rgb: u8,
    pub import_cmyk: u8,
    pub import_gray: u8,
    pub warn_import_mismatch: bool,
    pub warn_import_missing: bool,
    /// How spot colours are defined: 0 Lab values, 1 CMYK values, 2 RGB
    /// values (their process stand-in on screen and in conversions).
    pub spot_definition: u8,
    /// Grey colours show (and print through the screen colours) with the
    /// midtone dot gain of the drawing's grayscale profile ("Dot Gain
    /// 20%" darkens a 50 % grey to 70 %), as the press will print them
    /// (#4561). Off by default: greys show at their own value.
    #[serde(default)]
    pub apply_gray_profile: bool,
}

/// A saved set of colour defaults.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ColorPreset {
    pub name: String,
    pub rgb_profile: String,
    pub rgb_profile_path: String,
    pub cmyk_profile: String,
    pub cmyk_profile_path: String,
    pub gray_profile: String,
    pub gray_profile_path: String,
    pub primary_color_mode: String,
    pub intent: String,
}

impl Default for ColorPrefs {
    fn default() -> Self {
        ColorPrefs {
            rgb_profile: "sRGB IEC61966-2.1".into(),
            cmyk_profile: "Generic CMYK (open)".into(),
            intent: "Relative colorimetric".into(),
            black_point_compensation: true,
            proof_profile: "Generic CMYK (open)".into(),
            rgb_profile_path: String::new(),
            cmyk_profile_path: String::new(),
            gray_profile: "Gray Gamma 2.2".into(),
            gray_profile_path: String::new(),
            preset: String::new(),
            presets: Vec::new(),
            primary_color_mode: "CMYK".into(),
            builtin_engine: false,
            preserve_pure_black: false,
            map_gray_to_black: true,
            open_rgb: 0,
            open_cmyk: 0,
            open_gray: 0,
            warn_open_mismatch: false,
            warn_open_missing: false,
            import_rgb: 0,
            import_cmyk: 1,
            import_gray: 0,
            warn_import_mismatch: false,
            warn_import_missing: false,
            spot_definition: 0,
            apply_gray_profile: false,
        }
    }
}

/// Options > Text > Spelling: what the spell checker skips, whether its
/// replacements go to the Autocorrect table, and which dictionaries it
/// uses.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SpellingPrefs {
    /// Skip words with digits ("B2B").
    pub ignore_digits: bool,
    /// Skip words in capitals ("NASA").
    pub ignore_capitals: bool,
    /// A word the spell checker replaces is added to the Autocorrect
    /// replacements, so typing it wrong again corrects it.
    pub add_to_autocorrect: bool,
    /// Words the dictionaries do not know get a red wavy underline while
    /// their text is typed, with suggestions on the right click (#4539).
    /// Off by default.
    pub underline_misspelled: bool,
    /// With the underline on, every text on the page shows it, with any
    /// tool, not only the text being typed (#5822). On screen only. Off
    /// by default.
    #[serde(default)]
    pub underline_every_text: bool,
    /// A folder of Hunspell dictionaries besides TraceDraw's own.
    pub dictionary_folder: Option<PathBuf>,
    /// The dictionaries switched off, by name (`pt_BR`).
    pub disabled_dictionaries: Vec<String>,
    /// The dictionaries downloaded (Options > Text > Spelling), by their
    /// code in the collection (`pt`, `en-GB`): a browser fetches them
    /// again at each visit, as it has no folder to keep them in (#1405).
    pub downloaded_dictionaries: Vec<String>,
    /// Options > Text > Paragraph Text: the hyphenation pattern file used
    /// (`hyph_pt_BR`, found where the dictionaries are), empty for the
    /// built-in patterns.
    pub hyphenation_patterns: String,
}

impl SpellingPrefs {
    /// The dictionaries these options name, for the spell checker.
    pub fn config(&self) -> crate::spell::SpellConfig {
        crate::spell::SpellConfig {
            folder: self.dictionary_folder.clone(),
            disabled: self.disabled_dictionaries.clone(),
        }
    }
}

/// The fonts used last that the font lists show, by default.
pub fn default_recent_font_count() -> usize {
    5
}

/// The documents the recent list keeps, by default (#4608).
pub fn default_recent_documents() -> usize {
    10
}

/// The most documents the recent list can be set to keep (#4608).
pub const RECENT_DOCUMENTS_MAX: usize = 999;

/// How the page's shadow and border look on the drawing window (#3078):
/// only on screen, never printed or exported. A colour left unset follows
/// the theme.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PageLook {
    /// The shadow's colour with its opacity (RGBA); the theme's when unset.
    pub shadow_color: Option<[u8; 4]>,
    /// How far the shadow lies right and down, screen pixels.
    pub shadow_offset: [f32; 2],
    /// How soft the shadow's edge is, screen pixels (0 = a hard edge).
    pub shadow_softness: f32,
    /// The border's colour with its opacity (RGBA); the theme's when unset.
    pub border_color: Option<[u8; 4]>,
    /// The border's width, screen pixels.
    pub border_width: f32,
}

impl Default for PageLook {
    fn default() -> Self {
        PageLook {
            shadow_color: None,
            shadow_offset: [6.0, 4.0],
            shadow_softness: 0.0,
            border_color: None,
            border_width: 1.0,
        }
    }
}

impl PageLook {
    /// The soft look (#5260): a light grey shadow close to the page with
    /// a wide, soft edge, the border as the theme draws it.
    pub fn soft() -> Self {
        PageLook {
            shadow_color: Some([0, 0, 0, 46]),
            shadow_offset: [3.0, 3.0],
            shadow_softness: 14.0,
            ..PageLook::default()
        }
    }

    pub const MAX_OFFSET: f32 = 40.0;
    pub const MAX_SOFTNESS: f32 = 40.0;
    pub const MAX_BORDER: f32 = 8.0;

    pub fn is_default(&self) -> bool {
        *self == PageLook::default()
    }

    /// Every value usable: finite and within its range.
    pub fn sanitized(mut self) -> PageLook {
        let fix = |v: f32, lo: f32, hi: f32, or: f32| {
            if v.is_finite() {
                v.clamp(lo, hi)
            } else {
                or
            }
        };
        let d = PageLook::default();
        for (v, o) in self.shadow_offset.iter_mut().zip(d.shadow_offset) {
            *v = fix(*v, -Self::MAX_OFFSET, Self::MAX_OFFSET, o);
        }
        self.shadow_softness = fix(self.shadow_softness, 0.0, Self::MAX_SOFTNESS, 0.0);
        self.border_width = fix(self.border_width, 0.5, Self::MAX_BORDER, 1.0);
        self
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            macros_keep_going: true,
            similar_tolerance: 10,
            language: String::new(),
            interface_terms: Vec::new(),
            saved_palettes: Vec::new(),
            recent_files: Vec::new(),
            recent_documents: default_recent_documents(),
            recent_as_tiles: false,
            workspace: "default".into(),
            custom_workspace: None,
            custom_workspace_on: false,
            simple_interface: false,
            search_recent: Vec::new(),
            search_favorites: Vec::new(),
            search_field: true,
            search_box_size: None,
            show_welcome_on_start: true,
            mark_new_features: false,
            mark_own_features: false,
            last_run_version: String::new(),
            welcome_tab_closed: false,
            thanks_card_seen: false,
            crop_picture_pixels: true,
            table: Default::default(),
            units: "mm".into(),
            nudge_mm: 2.54,
            super_nudge_mm: default_super_nudge(),
            nudge_presets_mm: Vec::new(),
            objects_layers_start_collapsed: false,
            objects_layers_only: false,
            page_overview_layout: PageOverviewLayout::Grid,
            page_overview_gap: default_page_overview_gap(),
            font_list_grow: [0.0, 0.0],
            font_list_show_text: false,
            micro_nudge_mm: default_micro_nudge(),
            // In place: the next Duplicate repeats what is done to the
            // copy (#1494).
            duplicate_offset_mm: [0.0, 0.0],
            default_dpi: 300.0,
            snap: SnapPrefs::default(),
            shortcuts: Vec::new(),
            node_shortcuts: Vec::new(),
            text_shortcuts: Vec::new(),
            effect_shortcuts: Vec::new(),
            command_icons: Vec::new(),
            bitmap_editor: String::new(),
            shelf_folder: String::new(),
            spreadsheet_editor: String::new(),
            last_dir: None,
            pattern_folder: None,
            pattern_folder_names: true,
            last_export_dir: None,
            quick_export_folders: Vec::new(),
            folder_bookmarks: Vec::new(),
            color: ColorPrefs::default(),
            show_outline_flyout: false,
            wheel_zooms: true,
            print_preview_rulers: true,
            print_preview_strip: true,
            print_preview_options: true,
            open_view: OpenView::default(),
            open_zoom_percent: default_open_zoom_percent(),
            toolbox: Vec::new(),
            custom_arrowheads: Vec::new(),
            custom_dashes: Vec::new(),
            page_sizes: Vec::new(),
            outline_units: default_outline_units(),
            text_units: default_outline_units(),
            text_size_by_caps: false,
            document_defaults: DocumentDefaults::default(),
            object_style_library: Vec::new(),
            startup: Startup::default(),
            undo_levels: default_undo_levels(),
            undo_selects_changed: false,
            show_tooltips: true,
            hover_opens_lists: false,
            arrowhead_list_preview: false,
            font_manager: Default::default(),
            tracecut: Default::default(),
            hide_bbox_curve_tools: false,
            node_tracking: false,
            live_transform_preview: false,
            transform_outline_over_objects: true,
            clip_contents_outline: false,
            wire_layer_colors: false,
            simple_wireframe: false,
            guides_grouped: false,
            progress_every_file: false,
            close_quit_keys: false,
            size_by_measure: false,
            page_copy_next_number: false,
            extract_frees_frame: false,
            smooth_bitmaps: true,
            fine_resampling: false,
            export_supersample: 1,
            symbols_in_place: false,
            clip_frame_outline: false,
            auto_pan: true,
            touch_keys: true,
            touch_selection_bar: true,
            selection_bar_mouse: false,
            handles_turn_with_object: false,
            styles_on_text_ranges: false,
            touch_bar_place: crate::touch_bars::BarPlace::BesideSelection,
            preview_page_border: true,
            page_border_above: false,
            bleed_above: false,
            preview_background: default_preview_background(),
            preview_fit_page: false,
            preview_middle_pan: false,
            preview_background_custom: false,
            page_margins_linked: false,
            page_look: PageLook::default(),
            constrain_angle: default_constrain_angle(),
            symmetry_show_lines: true,
            symmetry_full_preview: false,
            corners_preview: true,
            precision: default_precision(),
            nodes: NodePrefs::default(),
            clip_frame: ClipFramePrefs::default(),
            backup: BackupPrefs::default(),
            text_increment_pt: default_text_increment(),
            default_tab_mm: default_tab_spacing(),
            treat_all_filled: true,
            text_on_letters: false,
            text_click_inside_shape: false,
            text_frames_grow: false,
            text_fit_frame_double_click: false,
            text_edit_unwarped: false,
            focus_visibility: default_focus_visibility(),
            focus_double_click: true,
            focus_double_click_back: true,
            comment_author: String::new(),
            follow_text_size: true,
            follow_high_contrast: true,
            marquee_touching: false,
            marquee_by_direction: false,
            shaping_frees_pictures: false,
            fill_gallery: Vec::new(),
            pick_windows_keys: false,
            eraser_reduce_nodes: false,
            ellipse_clockwise: false,
            spiral_expansion: 100,
            angular_dimension: Default::default(),
            add_dimensions_gap: crate::dimensions::ADD_DIMENSIONS_GAP,
            delete_dimensions_with_object: false,
            connector_geometric_anchors: false,
            connector_gap: 0.0,
            upgrades: UPGRADES,
            crosshair_cursor: false,
            crosshair_to_edges: false,
            crosshair_with_lines: false,
            custom_miter_limit: false,
            new_miter_limit: default_new_miter_limit(),
            trim_last_cuts: false,
            options_advanced: false,
            contour_keep_shapes: false,
            frame_follows_shape: false,
            live_fills_as_objects: false,
            group_text_on_path: false,
            opentype_near_selection: false,
            opentype_previews: false,
            copy_target_pointer: false,
            lean_property_bar: false,
            text_fields_first: false,
            pattern_brush: false,
            curves_with_copies: false,
            crop_handle_crosshair: false,
            builder_minus_cursor: false,
            one_transparency_tool: false,
            transparency_slider: false,
            live_draw_size: false,
            screen_ppi: default_screen_ppi(),
            zoom_right_click_out: true,
            zoom_relative_1to1: true,
            wheel_zoom_centers: false,
            ctrl_wheel_zooms: false,
            smooth_scroll_pans: false,
            tool_key_keeps_tool: false,
            grid_along_constrained: false,
            copy_area_selection: false,
            knife_open_cut: false,
            effects_scale_with_object: false,
            copy_whole_layers: false,
            background_not_exported: false,
            more_envelope_presets: false,
            more_arrowheads: false,
            butt_shapes: false,
            mirror_from_origin: false,
            watch_fonts: false,
            table_style_many: false,
            table_arrows_any: false,
            objects_arrow_keys: false,
            type_measures: false,
            combine_text_loose: false,
            paste_equations: false,
            upscale_simple: false,
            line_profile: crate::line_profile::LineProfile::None,
            line_profile_scale_mm: default_line_profile_scale(),
            magnific: Default::default(),
            page_tabs_multi_select: false,
            export_all_objects_choice: false,
            color_mgmt_apply_button: false,
            smooth_zoom: false,
            zoom_wheel_speed: false,
            eased_zoom: false,
            space_shortcut: false,
            // Going to another page keeps the view (#4878, #4538).
            same_view_on_every_page: true,
            light_zoom: false,
            pan_reuse: false,
            pan_prefetch: false,
            font_gallery: false,
            trace_noise: false,
            sharpen_reduced: false,
            tiny_text_strips: false,
            quick_curves: false,
            benchmarks: Vec::new(),
            benchmark_resume: None,
            wheel_zoom_step: default_wheel_zoom_step(),
            key_zoom_fixed: false,
            key_zoom_step: default_key_zoom_step(),
            pan_right_click_out: false,
            pan_inertia: false,
            palette: PalettePrefs::default(),
            palette_bars: Vec::new(),
            main_palette: String::new(),
            palette_names: Default::default(),
            user_palettes: Vec::new(),
            tools: ToolPrefs::default(),
            view: ViewPrefs::default(),
            panels: PanelPrefs::default(),
            autocorrect: crate::autocorrect::AutocorrectPrefs::default(),
            spelling: SpellingPrefs::default(),
            thesaurus_file: None,
            show_new_document_dialog: true,
            show_scrollbars: true,
            new_document: crate::new_document::NewDocSettings::default(),
            desktop_rgb: default_desktop(),
            desktop_custom: false,
            status_info: crate::ui::status::StatusInfo::default(),
            toolbox_hidden: Vec::new(),
            toolbox_hidden_tools: Vec::new(),
            button_size: ButtonSize::Small,
            fit_page_margin: 0.0,
            fit_page_preview: true,
            toolbox_button_size: None,
            toolbox_captions: Captions::ImageOnly,
            ui_size: 0.0,
            sharp_ui: false,
            effect_rows_alike: false,
            symbol_handles_blue: false,
            arrowheads_drawn: false,
            tall_number_boxes: false,
            alt_node_icons: false,
            symbols_four_lines: false,
            print_preview_tabs: false,
            effects_one_list: false,
            properties_text_everyday: false,
            properties_compact: false,
            propbar_names_above: false,
            value_bars: false,
            graduated_sliders: false,
            help_strip: false,
            fx_window: false,
            drawing_bar_compact: false,
            node_bar_one_transparency: false,
            show_splash: true,
            splash_seconds: 0.0,
            hardware_acceleration: true,
            gpu_adapter: String::new(),
            gpu_effects: false,
            working_renderer: String::new(),
            gl_drawn: false,
            system_title_bar: true,
            system_save_dialog: default_system_save_dialog(),
            system_save_options: false,
            single_instance: false,
            center_dialogs: false,
            ui_shadows: true,
            stars_milestone_shown: false,
            translucent_menus: false,
            menu_opacity: default_menu_opacity(),
            colored_icons: false,
            drag_number_boxes: false,
            object_size_live: false,
            docker_tabs_icons_only: false,
            grid_presets: Vec::new(),
            theme: String::new(),
            bars: crate::ui::bars::BarLayout::default(),
            bar_items: Default::default(),
            context_menus: ContextMenuPreferences::default(),
            context_macros: Vec::new(),
            window_maximized: true,
            window_size: [0.0, 0.0],
            time_tracker: TimeTrackerPrefs::default(),
            preflight: crate::preflight::PreflightPrefs::default(),
            publish_pdf: crate::ui::publish_pdf::PublishPrefs::default(),
            defaults: crate::defaults::DefaultsPrefs::default(),
            shown_bars: None,
            dockers: None,
            pixel_dockers: None,
            pixel_hints_added: false,
            pixel_panels_added: false,
            pixel_view: Default::default(),
            pixel_keep_layers: true,
            pixel_save_layers: false,
            pixel_brushes: Vec::new(),
            pixel_actions: Vec::new(),
            pixel_export: Default::default(),
            recent_fonts: Vec::new(),
            font_filter_open: false,
            font_english_names: true,
            show_recent_fonts: true,
            recent_font_count: default_recent_font_count(),
            properties_closed: Vec::new(),
            properties_classic: false,
            props_layer_effects: false,
            properties_tab: String::new(),
            style_indicators: true,
            saved_transparencies: Vec::new(),
            text_sections_closed: Vec::new(),
            text_docker_from: 0,
            text_docker_checks: false,
            text_docker_ticked: Vec::new(),
            recent_glyphs: Vec::new(),
            custom_hyphens: Vec::new(),
            hyphens_when_typing: false,
            hyphens_when_pasting: false,
            object_thumb_size: default_object_thumb(),
            master_in_front: [false; 3],
            desktop_takes_objects_beside_page: false,
            objects_all_pages: true,
            edit_across_layers: true,
            page_size_all: false,
            font_sample_px: default_font_sample(),
            workspace_parts: crate::workspace_file::WorkspaceParts::default(),
            printing: Default::default(),
            formats: Default::default(),
            ai: Default::default(),
            ai_enabled: false,
            ai_vectorize: Default::default(),
            ai_image: None,
            mcp_window: false,
            check_updates: true,
            update_check_asked: false,
            apk_update_notice: false,
            last_update_check: 0,
            skipped_update: String::new(),
            pending_update: String::new(),
            script_filters: Vec::new(),
            plugins: Vec::new(),
            window_buttons: false,
            github: Default::default(),
            tracing: Default::default(),
            warnings: Default::default(),
            curves: Default::default(),
            show_text_frames: true,
            eyedropper_sample_after_apply: false,
            eyedropper_outline_click: false,
            eyedropper_through_transparency: false,
            eyedropper_to_selection: false,
            fill_outline_keys: false,
            new_objects_take_last_style: false,
            enter_opens_tool_options: false,
            text_key_edits_selected_text: false,
            drag_selected_text: false,
            alt_arrows_scroll_typing: false,
            guide_rotate_shift_free: false,
            layer_menu_delete_empty: false,
            bitmap_size_in_mb: false,
            rgb_viewer_through_profile: false,
            macros_remember_collapsed: false,
            macros_collapsed: Default::default(),
            select_all_same_kind_first: false,
            rows_columns_live: false,
            status_area: false,
            highlight_color: crate::quick_cmds::default_highlight(),
            eyedropper_pick_after_apply: false,
            path_tick_snap: false,
            path_text_centre_snap: false,
            edit_text_whole_chain: false,
            path_tick_mm: default_path_tick(),
            screen_margins: crate::ui::screen_margins::ScreenMargins::default(),
            style_presets: Vec::new(),
            sprayer_presets: Vec::new(),
            outline_presets: Vec::new(),
            fx_presets: Vec::new(),
            fx_remember_last: false,
            fx_last: std::collections::BTreeMap::new(),
            fx_settings_only: false,
            fx_blur_previews: false,
            resample_last: None,
            fx_in_panel: false,
            shaping_live: false,
            object_apps: Vec::new(),
            object_apps_insert_saved: false,
            picture_captions: Default::default(),
        }
    }
}

/// The folder of a portable copy: a folder called `tracedraw-settings`
/// next to the program keeps its preferences there (a USB stick, a copy
/// that leaves no trace on the computer).
pub const PORTABLE_DIR: &str = "tracedraw-settings";

/// The portable settings folder next to the program `exe`, when there is
/// one.
pub fn portable_dir(exe: &std::path::Path) -> Option<PathBuf> {
    let dir = exe.parent()?.join(PORTABLE_DIR);
    dir.is_dir().then_some(dir)
}

/// The folder of TraceDraw's own working files called `name` (bitmaps
/// out for editing, auto-backups): in a portable copy inside its
/// `tracedraw-settings` folder, so it leaves nothing on the computer
/// (#3908); else in the system's temporary folder.
#[cfg(not(target_arch = "wasm32"))]
pub fn work_dir(name: &str) -> PathBuf {
    work_dir_beside(std::env::current_exe().ok().as_deref(), name)
}

/// [`work_dir`] for the program `exe`.
#[cfg(not(target_arch = "wasm32"))]
fn work_dir_beside(exe: Option<&std::path::Path>, name: &str) -> PathBuf {
    exe.and_then(portable_dir)
        .unwrap_or_else(std::env::temp_dir)
        .join(name)
}

/// [`Settings::single_instance`] as the settings file in `dir` holds it,
/// read on its own before anything else starts (the window that later
/// starts go to is claimed first thing): false without a file, or for one
/// that cannot be read.
#[cfg(not(target_arch = "wasm32"))]
pub fn one_window_only(dir: Option<&std::path::Path>) -> bool {
    #[derive(Deserialize)]
    struct Only {
        #[serde(default)]
        single_instance: bool,
    }
    let Some(dir) = dir else {
        return false;
    };
    std::fs::read(dir.join("settings.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<Only>(&b).ok())
        .is_some_and(|o| o.single_instance)
}

pub fn config_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("TRACEDRAW_CONFIG_DIR") {
        return Some(PathBuf::from(dir));
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| portable_dir(&e)) {
        return Some(dir);
    }
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join("TraceDraw"))
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME")
            .map(|p| PathBuf::from(p).join("Library/Application Support/TraceDraw"))
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")))
            .map(|p| p.join("tracedraw"))
    }
}

/// Local storage key of the settings in the browser build.
#[cfg(target_arch = "wasm32")]
const WEB_KEY: &str = "tracedraw.settings";

impl Settings {
    /// The preferences as TraceDraw comes, keeping what is history rather
    /// than choice: the recent drawings, the last folder, the bookmarked
    /// folders and the window's size.
    pub fn reset_keeping_history(&self) -> Settings {
        Settings {
            saved_palettes: self.saved_palettes.clone(),
            recent_files: self.recent_files.clone(),
            last_dir: self.last_dir.clone(),
            pattern_folder: self.pattern_folder.clone(),
            last_export_dir: self.last_export_dir.clone(),
            quick_export_folders: self.quick_export_folders.clone(),
            folder_bookmarks: self.folder_bookmarks.clone(),
            window_maximized: self.window_maximized,
            window_size: self.window_size,
            ..Settings::default()
        }
    }

    pub fn path() -> Option<PathBuf> {
        config_dir().map(|d| d.join("settings.json"))
    }

    /// Bring preferences saved by an older version up to date, once:
    /// 1. objects are treated as filled (a click inside an unfilled one
    ///    selects it), which older versions saved switched off;
    /// 2. new rectangles keep their corners; 3. the alignment and dynamic
    ///    guides start off; 4. the last export's settings are remembered;
    /// 5. Duplicate's old default offset (6.35 mm) becomes none; 6. the
    ///    Crop tool cuts a picture's pixels; 7. File > Export shows its
    ///    options again; 8. the window goes through XWayland on a
    ///    Wayland desktop without title bars for programs (#2486); 9. Save
    ///    As shows TraceDraw's Save Drawing dialog, with the type and the
    ///    version, again (#3811); 10. the PDF/X output condition left at
    ///    "FOGRA39", the old default, follows the drawing's CMYK profile
    ///    (#3829); 11. the same view on every page; 12. Shift, not
    ///    Ctrl, keeps lines being drawn to the constrain angle; 13. a
    ///    clip frame's contents show no dashed outlines; 14. corner
    ///    widgets, corners following node edits, curve direction marks,
    ///    Treat all objects as filled, a double click bringing a group
    ///    into focus, Smooth zoom, pictures imported as links, the Color
    ///    panel's Apply while choosing, Undo selecting what changed,
    ///    automatic custom hyphenation, dialogs held in the middle and
    ///    the AI features (unless a service was set up) start off.
    pub fn upgrade(mut self) -> Settings {
        self.autocorrect.upgrade();
        self.quick_export_folders
            .truncate(crate::quick_export::RECENT_FOLDER_LIMIT);
        if self.upgrades < 1 {
            self.treat_all_filled = true;
        }
        // Older versions had no way to save corners that keep their size
        // as the tool's default (scaling corners were the only default and
        // were not written down): new rectangles now keep their corners.
        if self.upgrades < 2 {
            self.tools.rect_corners.fixed = true;
        }
        // Versions before the alignment and dynamic guides existed kept
        // both switches on, with nothing behind them; once the guides
        // came they lit up for everyone with an older file. Off once,
        // as for a first start; turned on afterwards they stay on.
        if self.upgrades < 3 {
            self.snap.alignment_guides = false;
            self.snap.dynamic_guides = false;
        }
        // Remember the settings of the last export came on for new
        // preferences only (#617); files saved before kept the old off,
        // so for everyone who had used an earlier version File > Export
        // still started at SVG in each new session and the feature could
        // not be found (#691). On once; switched off afterwards it stays.
        if self.upgrades < 4 {
            self.formats.remember_last = true;
        }
        // Duplicate placed its copy 6.35 mm off by default; the copy now
        // stays in place to be moved, scaled or turned, and the next
        // Duplicate repeats that (#1494). An offset of one's own stays.
        if self.upgrades < 5 && self.duplicate_offset_mm == [6.35, 6.35] {
            self.duplicate_offset_mm = [0.0, 0.0];
        }
        // The Crop tool put a picture in a clip frame of the area by
        // default, keeping every pixel, which looked like a mask and not
        // a crop (live test of 0.41): it now cuts an upright picture's
        // pixels. On once; switched off afterwards it stays off.
        if self.upgrades < 6 {
            self.crop_picture_pixels = true;
        }
        // "Do not show filter dialog" was the preference itself, ticked
        // in the Export dialog and kept even when the dialog was then
        // cancelled, with nothing in Options to turn it back: File >
        // Export went straight to the Save dialog for good, with no
        // options (report on 0.42.1). The options show again once; the
        // setting chosen afterwards (in the dialog on OK, or in Options >
        // Global > File Formats) stays.
        if self.upgrades < 7 {
            self.formats.skip_export_dialog = false;
        }
        // On a Wayland desktop that draws no title bars for programs
        // (GNOME), the native window took no file drops from the file
        // manager (#2486). The window goes there through XWayland by
        // default now, as "Use the desktop's title bar" did; on once,
        // switched off afterwards (native Wayland) it stays off.
        if self.upgrades < 8 {
            self.system_title_bar = true;
        }
        // The system's save dialog was the default on macOS (#2965), and
        // there it shows no type list and the system's dialog has no
        // version: Save As offered no way to save a `.cdr`, nor to choose
        // its version (#3811). TraceDraw's Save Drawing dialog comes back
        // once; turned on again afterwards the system's dialog stays.
        if self.upgrades < 9 {
            self.system_save_dialog = false;
        }
        // The PDF/X output condition was "FOGRA39" by default, kept with
        // the preferences at the first export, whatever CMYK profile the
        // drawing had (#3829). Left at it, it follows the drawing now.
        if self.upgrades < 10 {
            for c in [
                &mut self.formats.output_condition,
                &mut self.publish_pdf.output_condition,
            ] {
                if c.trim() == "FOGRA39" {
                    c.clear();
                }
            }
        }
        // Same view on every page came on for new preferences (#4878,
        // #4538: going to another page should keep the view). On once;
        // switched off afterwards it stays off.
        if self.upgrades < 11 {
            self.same_view_on_every_page = true;
        }
        // Shift keeps a line being drawn to steps of the constrain angle,
        // and so straight; Ctrl is for a line already drawn (its nodes
        // and segments). Ctrl was the drawing key at first (#5655). Once;
        // Ctrl or Alt chosen afterwards in Options > Tools stays.
        if self.upgrades < 12
            && self.curves.constrain_key == crate::prefs::ConstrainKey::Ctrl
        {
            self.curves.constrain_key = crate::prefs::ConstrainKey::Shift;
        }
        // A selected clip frame showed the dashed outlines of what it
        // holds by default, past its edge too (#3804); they are hidden at
        // first now (#5656). Off once; turned on afterwards they stay.
        if self.upgrades < 13 {
            self.clip_contents_outline = false;
        }
        // These were on by default and work unlike the usual editing of
        // a vector drawing program: the Shape tool's corner widgets on
        // curves and corners rounded again after node edits, the
        // direction marks on every curve's nodes, unfilled objects picked
        // inside, a double click bringing a group into focus, the wheel
        // zoom's glide, pictures imported as links to their files, the
        // Color panel applying a colour while it is chosen, Undo and Redo
        // changing the selection, hyphenation turned on by itself for
        // custom hyphens, dialogs held in the middle of the window and
        // the AI features. Off once; turned on afterwards they stay on.
        if self.upgrades < 14 {
            self.nodes.corner_widgets = false;
            self.nodes.corners_follow_edits = false;
            self.nodes.show_direction = false;
            self.treat_all_filled = false;
            self.focus_double_click = false;
            self.smooth_zoom = false;
            self.formats.import_link_pictures = false;
            self.panels.color_live = false;
            self.undo_selects_changed = false;
            self.hyphens_when_typing = false;
            self.hyphens_when_pasting = false;
            self.center_dialogs = false;
            // AI stays on where a service was set up by the user.
            if !self.ai_set_up() {
                self.ai_enabled = false;
            }
        }
        // Tools > Options opens in Advanced mode for whoever had the
        // program before the box was there, so nothing they knew is gone.
        if self.upgrades < 15 {
            self.options_advanced = true;
        }
        // Upgrade 14 turned Treat all objects as filled off with the
        // rest, so a closed unfilled object (a plain rectangle) could be
        // selected only on its outline, not with a click inside it, as
        // users of a vector drawing program expect. On again once;
        // turned off afterwards it stays off.
        if self.upgrades < 16 {
            self.treat_all_filled = true;
        }
        // Upgrade 14 turned the double click into a group off as well, and
        // a double click on a group then did nothing (#6396, #6970). On
        // again once; turned off afterwards it stays off.
        if !self.focus_double_click_back {
            self.focus_double_click = true;
            self.focus_double_click_back = true;
        }
        self.upgrades = self.upgrades.max(UPGRADES);
        self.migrate_ai();
        migrate_command_keys(&mut self.shortcuts);
        migrate_command_keys(&mut self.node_shortcuts);
        migrate_command_keys(&mut self.text_shortcuts);
        migrate_command_keys(&mut self.effect_shortcuts);
        self
    }

    /// The user set up an AI service: a model, an address or a key of
    /// their own, for the AI features or for Vectorize with AI.
    fn ai_set_up(&self) -> bool {
        let a = &self.ai;
        let v = &self.ai_vectorize;
        [&a.model, &a.endpoint, &a.key, &a.image_model, &v.endpoint, &v.api_id, &v.key]
            .iter()
            .any(|t| !t.trim().is_empty())
            || self.ai_image.is_some()
    }

    /// Fold the separate image service of older versions into the one AI
    /// service. Safe to run again.
    pub fn migrate_ai(&mut self) {
        if let Some(image) = self.ai_image.take() {
            let (ai, kept) = migrate_ai(self.ai.clone(), image);
            self.ai = ai;
            self.ai_image = kept;
        }
    }

    pub fn load() -> Settings {
        // Unit tests start from the defaults, whatever an earlier run of
        // the program left in the folder they share (see `save`).
        if cfg!(test) {
            return Settings::default();
        }
        #[cfg(target_arch = "wasm32")]
        {
            // The browser build keeps settings in local storage.
            return match crate::web::storage_get(WEB_KEY) {
                Some(s) => serde_json::from_str::<Settings>(&s)
                    .map(Settings::upgrade)
                    .unwrap_or_default(),
                None => Settings::first_run(),
            };
        }
        #[allow(unreachable_code)]
        let Some(p) = Self::path() else {
            return Settings::first_run();
        };
        match std::fs::read_to_string(&p) {
            Ok(s) => {
                let mut settings: Settings = serde_json::from_str(&s).unwrap_or_else(|e| {
                    log::warn!("settings unreadable ({e}); using defaults");
                    Settings::default()
                });
                // Files written before the start-up choice existed.
                if !s.contains("\"startup\"") && !settings.show_welcome_on_start {
                    settings.startup = Startup::NewDocument;
                }
                settings.upgrade()
            }
            Err(_) => Settings::first_run(),
        }
    }

    /// The settings of a new install, before any were saved: the dark
    /// theme and tool icons in colour. Settings already saved keep what
    /// they hold, the light theme included; [`Settings::default`] stays
    /// as it was for them and for the tests.
    pub fn first_run() -> Settings {
        Settings {
            theme: crate::theme::Theme::Dark.id().to_string(),
            colored_icons: true,
            ..Settings::default()
        }
    }

    pub fn save(&self) {
        #[cfg(target_arch = "wasm32")]
        {
            if let Ok(s) = serde_json::to_string(self) {
                // A refusal is told to the user; the settings stay in
                // effect in this tab (#1414).
                if let Err(full) = crate::web::storage_set(WEB_KEY, &s) {
                    crate::storage_full::report(crate::storage_full::Kept::Settings, full);
                }
            }
            return;
        }
        #[allow(unreachable_code)]
        let Some(p) = Self::path() else {
            return;
        };
        match serde_json::to_string_pretty(self) {
            Ok(s) => {
                // Unit tests share one settings folder (`App::headless`):
                // preferences a test changes (shortcuts, bars shown, an
                // imported workspace) must not reach the tests that start
                // after it, so they never write the file.
                if cfg!(test) {
                    return;
                }
                if let Some(dir) = p.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                if let Err(e) = std::fs::write(&p, s) {
                    log::warn!("could not save settings: {e}");
                }
            }
            Err(e) => log::warn!("could not serialise settings: {e}"),
        }
    }

    /// Move or insert `path` at the front of the recent list, as long as
    /// Options > General sets (10 by default, #4608).
    pub fn touch_recent(&mut self, path: &std::path::Path) {
        // Browser uploads and downloads have no path to reopen.
        if crate::files::WEB {
            return;
        }
        self.recent_files.retain(|p| !same_document(p, path));
        self.recent_files.insert(0, path.to_path_buf());
        self.recent_files.truncate(self.recent_documents_kept());
    }

    /// How many documents the recent list keeps (#4608).
    pub fn recent_documents_kept(&self) -> usize {
        self.recent_documents.clamp(1, RECENT_DOCUMENTS_MAX)
    }
}

/// Whether two paths name the same document: the system's file manager
/// and the open dialog can spell one file differently (letter case, a
/// `\\?\` prefix, `/` for `\`, `.` or `..` steps), which listed it twice
/// in the recent documents (#4408).
pub fn same_document(a: &std::path::Path, b: &std::path::Path) -> bool {
    if a == b || path_key(a, cfg!(windows)) == path_key(b, cfg!(windows)) {
        return true;
    }
    matches!(
        (std::fs::canonicalize(a), std::fs::canonicalize(b)),
        (Ok(ca), Ok(cb)) if ca == cb
    )
}

/// `path` spelled one way: `\\?\` dropped, `\` as `/`, `.` and `..`
/// steps resolved, and on Windows (`fold`) in lower case.
fn path_key(path: &std::path::Path, fold: bool) -> String {
    let s = path.to_string_lossy();
    let s = s.strip_prefix(r"\\?\UNC\").map(|r| format!(r"\\{r}")).unwrap_or_else(|| {
        s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
    });
    let s = if fold { s.replace('\\', "/") } else { s };
    let mut parts: Vec<&str> = Vec::new();
    let absolute = s.starts_with('/');
    for part in s.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    let joined = format!("{}{}", if absolute { "/" } else { "" }, parts.join("/"));
    if fold {
        joined.to_lowercase()
    } else {
        joined
    }
}

/// Command keys that earlier versions wrote into a shortcut list under
/// another name, and the key they go by now. A key is renamed only when a
/// name had to go; the menus keep their keys otherwise, so a saved
/// shortcut keeps working whatever its command is called or where it sits.
pub const RENAMED_COMMAND_KEYS: [(&str, &str); 1] = [("menu.text.grammatik", "menu.text.grammar")];

/// Bring the command keys of a shortcut list (the preferences' or a
/// workspace file's) up to date. Safe to run again.
pub fn migrate_command_keys(shortcuts: &mut [(String, String)]) {
    for (key, _) in shortcuts.iter_mut() {
        if let Some((_, now)) = RENAMED_COMMAND_KEYS.iter().find(|(old, _)| *old == key) {
            *key = (*now).to_string();
        }
    }
}

/// The one AI service from the drawing service (`ai`) and the separate
/// image service (`image`) older versions saved, and the image service
/// to keep in the file when its remembered key could not be taken (see
/// `Settings::ai_image`).
///
/// The drawing service stays when it was set up; it takes the image
/// model (and the remembered key, when it had none) of an image service
/// of the same kind. When only the image service was set up, it becomes
/// the one service: Gemini as the Gemini preset, OpenAI as the OpenAI
/// preset or, at another address, an OpenAI-compatible address with the
/// image model kept.
pub fn migrate_ai(
    ai: crate::ai::AiPrefs,
    image: crate::ai_image::ImagePrefs,
) -> (crate::ai::AiPrefs, Option<crate::ai_image::ImagePrefs>) {
    use crate::ai::{AiPrefs, ImageSupport, Provider};
    use crate::ai_image::{ImagePrefs, ImageProvider};
    if image == ImagePrefs::default() {
        return (ai, None);
    }
    let image_key = if image.remember_key {
        image.key.trim().to_string()
    } else {
        String::new()
    };
    let defaults = AiPrefs {
        show_bar: ai.show_bar,
        ..AiPrefs::default()
    };
    if ai != defaults {
        // The drawing service was set up: it stays.
        let mut ai = ai;
        let same_kind = match (ai.image_support(), image.provider) {
            (ImageSupport::Gemini, ImageProvider::Gemini) => image.endpoint.trim().is_empty(),
            (ImageSupport::OpenAi, ImageProvider::OpenAi) => {
                crate::ai::api_base(&image.endpoint()) == crate::ai::OPENAI_API_BASE
            }
            (ImageSupport::Custom { base }, ImageProvider::OpenAi) => {
                crate::ai::api_base(&image.endpoint()) == base
            }
            _ => false,
        };
        if !same_kind {
            // Its remembered key stays in the file for the user to find.
            return (ai, (!image_key.is_empty()).then_some(image));
        }
        if ai.image_model.trim().is_empty() {
            ai.image_model = match ai.image_support() {
                // An address of the user's makes pictures only with a
                // model named.
                ImageSupport::Custom { .. } => image.model(),
                _ => image.model.trim().to_string(),
            };
        }
        let drawing_key = crate::ai::remembered_key(&ai);
        if drawing_key.trim().is_empty() && !image_key.is_empty() {
            ai.key = image_key;
            ai.remember_key = true;
            return (ai, None);
        }
        let lost = !image_key.is_empty() && image_key != drawing_key;
        return (ai, lost.then_some(image));
    }
    // Only the image service was set up: it becomes the one service.
    let mut out = AiPrefs {
        provider: Provider::OpenAiCompatible,
        key: image_key.clone(),
        remember_key: image.remember_key && !image_key.is_empty(),
        show_bar: ai.show_bar,
        ..AiPrefs::default()
    };
    let preset_address = |key: &str| {
        crate::ai::PRESETS
            .iter()
            .find(|(k, _, _)| *k == key)
            .map(|(_, _, e)| e.to_string())
            .unwrap_or_default()
    };
    match image.provider {
        ImageProvider::Gemini => {
            out.endpoint = preset_address("aipreset.gemini");
            out.image_model = image.model.trim().to_string();
        }
        ImageProvider::OpenRouter => {
            out.endpoint = preset_address("aipreset.openrouter");
            out.image_model = image.model.trim().to_string();
        }
        ImageProvider::OpenAi => {
            let base = crate::ai::api_base(&image.endpoint());
            if base == crate::ai::OPENAI_API_BASE {
                out.endpoint = preset_address("aipreset.openai");
                out.image_model = image.model.trim().to_string();
            } else {
                out.endpoint = format!("{base}/chat/completions");
                // The same server under another name when the address is
                // that of a chat-only preset, so that it stays one that
                // can make pictures.
                if !out.can_make_pictures() {
                    out.endpoint = if out.endpoint.contains("//localhost") {
                        out.endpoint.replacen("//localhost", "//127.0.0.1", 1)
                    } else {
                        out.endpoint.replacen("//127.0.0.1", "//localhost", 1)
                    };
                }
                out.image_model = image.model();
            }
        }
    }
    (out, None)
}

fn ai_enabled_default() -> bool {
    false
}

fn default_open_zoom_percent() -> f32 {
    100.0
}

/// The zooms Options offers for a drawing to open at, in percent.
pub const OPEN_ZOOM_RANGE: std::ops::RangeInclusive<f32> = 1.0..=10000.0;

fn default_focus_visibility() -> u8 {
    20
}

#[cfg(test)]
mod tests {
    /// The same drawing opened from the file manager and from File >
    /// Open, spelled differently, is listed once (#4408).
    #[test]
    fn a_document_opened_two_ways_is_listed_once() {
        use std::path::Path;
        let key = |p: &str| super::path_key(Path::new(p), true);
        assert_eq!(key(r"C:\Users\Ann\Logo.tdraw"), key(r"c:\users\ann\logo.tdraw"));
        assert_eq!(key(r"\\?\C:\Users\Ann\Logo.tdraw"), key("C:/Users/Ann/Logo.tdraw"));
        assert_eq!(key(r"C:\Users\Ann\.\x\..\Logo.tdraw"), key(r"C:\Users\Ann\Logo.tdraw"));
        assert_ne!(key(r"C:\Users\Ann\Logo.tdraw"), key(r"C:\Users\Ann\Logo2.tdraw"));
        // Elsewhere letter case tells files apart.
        let plain = |p: &str| super::path_key(Path::new(p), false);
        assert_ne!(plain("/home/ann/Logo.tdraw"), plain("/home/ann/logo.tdraw"));
        assert_eq!(plain("/home/ann/./Logo.tdraw"), plain("/home/ann/Logo.tdraw"));
        let dir = std::env::temp_dir().join(format!("td-recent-4408-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("a.tdraw");
        let _ = std::fs::write(&file, b"x");
        let mut s = super::Settings::default();
        s.recent_files.clear();
        s.touch_recent(&file);
        s.touch_recent(&dir.join(".").join("a.tdraw"));
        assert_eq!(s.recent_files.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Stored defaults from an earlier version (RGB black text, and any
    /// other field of their time) give a CMYK drawing CMYK black text and
    /// an RGB drawing RGB black text; a colour of the user's own stays.
    #[test]
    fn stored_black_text_defaults_follow_the_drawings_colour_mode() {
        use tracedraw_core::document::{ObjectDefaults, PrimaryColorMode};
        use tracedraw_core::{Color, Fill};
        let mut old = ObjectDefaults::for_mode(PrimaryColorMode::Rgb);
        // Something an earlier version kept differently: not "untouched".
        old.paragraph.hyphenate = !old.paragraph.hyphenate;
        let cmyk = super::defaults_for(&old, PrimaryColorMode::Cmyk);
        assert_eq!(
            cmyk.artistic_text.fill,
            Fill::Solid(PrimaryColorMode::Cmyk.black())
        );
        assert_eq!(
            cmyk.paragraph_text.fill,
            Fill::Solid(PrimaryColorMode::Cmyk.black())
        );
        assert_eq!(cmyk.paragraph, old.paragraph, "the rest is kept");
        let rgb = super::defaults_for(&old, PrimaryColorMode::Rgb);
        assert_eq!(rgb.artistic_text.fill, Fill::Solid(Color::BLACK));
        let mut red = old.clone();
        red.artistic_text.fill = Fill::Solid(Color::rgb8(200, 0, 0));
        let kept = super::defaults_for(&red, PrimaryColorMode::Cmyk);
        assert_eq!(kept.artistic_text.fill, Fill::Solid(Color::rgb8(200, 0, 0)));
        // Through the document defaults as a drawing opens.
        let mut doc = tracedraw_core::Document::default();
        doc.metadata.primary_color_mode = PrimaryColorMode::Cmyk;
        let prefs = super::DocumentDefaults {
            objects: old,
            ..Default::default()
        };
        prefs.apply(&mut doc);
        assert_eq!(
            doc.defaults.artistic_text.fill,
            Fill::Solid(PrimaryColorMode::Cmyk.black())
        );
        // The CMYK black outline stored for graphics turns RGB black in
        // an RGB drawing, a width of one's own stays (#1665).
        let mut stored = ObjectDefaults::default();
        if let Some(s) = stored.graphic.stroke.as_mut() {
            s.width = 0.5;
        }
        let rgb = super::defaults_for(&stored, PrimaryColorMode::Rgb);
        assert_eq!(
            rgb.graphic.stroke.as_ref().map(|s| (s.color, s.width)),
            Some((Color::BLACK, 0.5))
        );
    }

    /// Saved defaults: the untouched default black follows the new
    /// drawing's mode, a black the user picked stays exactly as saved,
    /// and so does any other colour (#1665).
    #[test]
    fn saved_defaults_keep_chosen_blacks() {
        use crate::defaults::DefaultChange;
        use tracedraw_core::document::PrimaryColorMode;
        use tracedraw_core::{Color, Fill};
        let k100 = PrimaryColorMode::Cmyk.black();
        let outline =
            |d: &tracedraw_core::ObjectDefaults| d.graphic.stroke.as_ref().map(|s| s.color);
        let open_in = |prefs: &super::DocumentDefaults, mode| {
            let mut doc = tracedraw_core::Document::default();
            doc.metadata.primary_color_mode = mode;
            prefs.apply(&mut doc);
            doc.defaults
        };
        // Untouched defaults saved from a CMYK drawing follow both modes.
        let mut app = crate::app::App::headless();
        app.settings.new_document.values.rgb = false;
        app.new_document();
        let untouched = super::DocumentDefaults::of(app.doc());
        let rgb = open_in(&untouched, PrimaryColorMode::Rgb);
        assert_eq!(outline(&rgb), Some(Color::BLACK));
        assert_eq!(rgb.artistic_text.fill, Fill::Solid(Color::BLACK));
        let cmyk = open_in(&untouched, PrimaryColorMode::Cmyk);
        assert_eq!(outline(&cmyk), Some(k100));
        // The user picks CMYK black for graphics' outline: it stays CMYK
        // in an RGB drawing, the untouched text black still follows.
        app.change_defaults(
            &DefaultChange::OutlineColor(Some(k100)),
            [true, false, false],
        );
        let chosen = super::DocumentDefaults::of(app.doc());
        let json = serde_json::to_string(&chosen).unwrap();
        let chosen: super::DocumentDefaults = serde_json::from_str(&json).unwrap();
        let rgb = open_in(&chosen, PrimaryColorMode::Rgb);
        assert_eq!(outline(&rgb), Some(k100));
        assert_eq!(rgb.artistic_text.fill, Fill::Solid(Color::BLACK));
        // A saved colour that is not black stays.
        let blue = Color::rgb8(0, 0, 200);
        app.change_defaults(
            &DefaultChange::Fill(Fill::Solid(blue)),
            [false, true, false],
        );
        let rgb = open_in(
            &super::DocumentDefaults::of(app.doc()),
            PrimaryColorMode::Rgb,
        );
        assert_eq!(rgb.artistic_text.fill, Fill::Solid(blue));
        // Reset in the Object Styles panel makes the outline follow again.
        app.set_default_properties(tracedraw_core::DefaultKind::Graphic, |p| {
            *p = tracedraw_core::ObjectDefaults::for_mode(PrimaryColorMode::Cmyk).graphic
        });
        let rgb = open_in(
            &super::DocumentDefaults::of(app.doc()),
            PrimaryColorMode::Rgb,
        );
        assert_eq!(outline(&rgb), Some(Color::BLACK));
    }

    /// Settings saved before the mark existed: the stock CMYK black
    /// outline and text black (the old built-in defaults) follow the
    /// drawing's mode; a black elsewhere and other colours stay.
    #[test]
    fn old_settings_with_the_stock_blacks_follow() {
        use tracedraw_core::document::PrimaryColorMode;
        use tracedraw_core::{Color, Fill};
        let k100 = PrimaryColorMode::Cmyk.black();
        let mut stored = super::DocumentDefaults::default();
        stored.objects.graphic.fill = Fill::Solid(k100);
        stored.objects.paragraph_text.fill = Fill::Solid(Color::rgb8(0, 120, 0));
        let mut json = serde_json::to_value(&stored).unwrap();
        for kind in ["graphic", "artistic_text", "paragraph_text"] {
            json["objects"][kind]
                .as_object_mut()
                .unwrap()
                .remove("follow");
        }
        let old: super::DocumentDefaults = serde_json::from_value(json).unwrap();
        assert!(old.objects.graphic.follow.is_none());
        let mut doc = tracedraw_core::Document::default();
        doc.metadata.primary_color_mode = PrimaryColorMode::Rgb;
        old.apply(&mut doc);
        let d = &doc.defaults;
        assert_eq!(
            d.graphic.stroke.as_ref().map(|s| s.color),
            Some(Color::BLACK)
        );
        assert_eq!(d.artistic_text.fill, Fill::Solid(Color::BLACK));
        assert_eq!(d.graphic.fill, Fill::Solid(k100), "a black of one's own");
        assert_eq!(d.paragraph_text.fill, Fill::Solid(Color::rgb8(0, 120, 0)));
    }

    #[test]
    fn the_page_spacing_is_saved_as_a_default_for_new_drawings() {
        let mut doc = tracedraw_core::Document::default();
        // Settings saved before the field existed keep the default.
        let old: super::DocumentDefaults = serde_json::from_str("{}").unwrap();
        old.apply(&mut doc);
        assert_eq!(doc.metadata.page_spacing(), 30.0);
        doc.metadata.page_spacing = Some(10.0);
        let saved = super::DocumentDefaults::of(&doc);
        let json = serde_json::to_string(&saved).unwrap();
        let back: super::DocumentDefaults = serde_json::from_str(&json).unwrap();
        let mut fresh = tracedraw_core::Document::default();
        back.apply(&mut fresh);
        assert_eq!(fresh.metadata.page_spacing(), 10.0);
    }

    #[test]
    fn the_desktop_text_size_and_high_contrast_are_followed_unless_turned_off() {
        use crate::system_prefs::{ContrastColors, SystemPrefs};
        let mut s = Settings::default();
        s.ui_size = 1.0;
        let big = SystemPrefs {
            text_scale: 1.5,
            high_contrast: Some(ContrastColors::BLACK),
            text_scale_known: true,
            contrast_known: true,
            dark: false,
        };
        assert!((effective_ui_size_with(&s, big) - 1.5).abs() < 1e-6);
        assert_eq!(effective_theme_with(&s, big), "high_contrast");
        s.follow_text_size = false;
        s.follow_high_contrast = false;
        assert!((effective_ui_size_with(&s, big) - 1.0).abs() < 1e-6);
        assert_eq!(effective_theme_with(&s, big), s.theme);
        // Never past the largest interface size.
        s.follow_text_size = true;
        s.ui_size = 3.0;
        assert!(effective_ui_size_with(&s, big) <= 4.0);
        assert_eq!(effective_theme_with(&s, SystemPrefs::default()), s.theme);
    }

    /// A new install starts dark with tool icons in colour; settings
    /// saved before, the light theme or none picked, are read as they
    /// were.
    #[test]
    fn a_new_install_starts_dark_with_coloured_icons_and_saved_ones_stay() {
        let s = Settings::first_run();
        assert_eq!(s.theme, "dark");
        assert!(s.colored_icons);
        assert_eq!(effective_theme_with(&s, crate::system_prefs::SystemPrefs::default()), "dark");
        let saved = Settings {
            theme: "light".into(),
            ..Settings::default()
        };
        let back: Settings = serde_json::from_str(&serde_json::to_string(&saved).expect("json")).expect("read");
        assert_eq!(back.theme, "light");
        assert!(!back.colored_icons);
        let none: Settings = serde_json::from_str(&serde_json::to_string(&Settings::default()).expect("json")).expect("read");
        assert!(none.theme.is_empty() && !none.colored_icons);
    }

    /// #2748: with no theme picked, a dark desktop gives the dark theme;
    /// a picked theme stays whatever the desktop asks.
    #[test]
    fn a_dark_desktop_gives_the_dark_theme_until_one_is_picked() {
        use crate::system_prefs::SystemPrefs;
        let mut s = Settings::default();
        assert!(s.theme.is_empty());
        let dark = SystemPrefs {
            dark: true,
            ..SystemPrefs::default()
        };
        assert_eq!(effective_theme_with(&s, dark), "dark");
        assert_eq!(effective_theme_with(&s, SystemPrefs::default()), "");
        s.theme = "light".into();
        assert_eq!(effective_theme_with(&s, dark), "light");
        s.theme = "medium_dark".into();
        assert_eq!(
            effective_theme_with(&s, SystemPrefs::default()),
            "medium_dark"
        );
    }

    /// A new installation opens the Options in the everyday view;
    /// preferences from a version without Advanced mode get it on, once,
    /// and the choice saved after that stays (also when it is off).
    #[test]
    fn advanced_options_on_for_older_preferences_only_once() {
        assert!(!Settings::default().options_advanced);
        assert!(!Settings::default().upgrade().options_advanced);
        let old: Settings =
            serde_json::from_str(r#"{"upgrades": 13}"#).expect("old preferences");
        let mut s = old.upgrade();
        assert!(s.options_advanced, "an upgrade keeps every setting in sight");
        s.options_advanced = false;
        let saved = serde_json::to_string(&s).expect("saved");
        let again: Settings = serde_json::from_str(&saved).expect("read back");
        assert!(!again.upgrade().options_advanced, "turned off, it stays off");
    }

    #[test]
    fn older_preferences_get_objects_treated_as_filled_once() {
        // Saved by an older version: switched off, no upgrades recorded.
        let old: Settings =
            serde_json::from_str(r#"{"treat_all_filled": false}"#).expect("old preferences");
        assert_eq!(old.upgrades, 0);
        let s = old.upgrade();
        // On: a click inside an unfilled object selects it.
        assert!(s.treat_all_filled);
        assert_eq!(s.upgrades, UPGRADES);
        // Switched off after the upgrade, it stays off.
        let mut s = s;
        s.treat_all_filled = false;
        let saved = serde_json::to_string(&s).expect("saved");
        let again: Settings = serde_json::from_str(&saved).expect("read back");
        assert!(!again.upgrade().treat_all_filled);
        // New preferences start up to date.
        assert_eq!(Settings::default().upgrades, UPGRADES);
    }

    #[test]
    fn behaviour_unlike_the_usual_editing_starts_off() {
        // New preferences: off.
        let fresh = Settings::default();
        assert!(!fresh.nodes.corner_widgets);
        assert!(!fresh.nodes.corners_follow_edits);
        assert!(!fresh.nodes.show_direction);
        assert!(fresh.treat_all_filled, "a click inside picks, as usual");
        assert!(fresh.focus_double_click, "a double click goes into a group");
        assert!(!fresh.smooth_zoom);
        assert!(!fresh.formats.import_link_pictures);
        assert!(!fresh.panels.color_live && !fresh.undo_selects_changed);
        assert!(!fresh.hyphens_when_typing && !fresh.hyphens_when_pasting);
        assert!(!fresh.center_dialogs && !fresh.ai_enabled);
        // Saved by 0.60 with everything on (upgrade 13 done): off once.
        let mut old = Settings::default();
        old.upgrades = 13;
        old.focus_double_click_back = false;
        old.nodes.corner_widgets = true;
        old.nodes.corners_follow_edits = true;
        old.nodes.show_direction = true;
        old.treat_all_filled = true;
        old.focus_double_click = true;
        old.smooth_zoom = true;
        old.formats.import_link_pictures = true;
        old.panels.color_live = true;
        old.undo_selects_changed = true;
        old.hyphens_when_typing = true;
        old.hyphens_when_pasting = true;
        old.center_dialogs = true;
        old.ai_enabled = true;
        let saved = serde_json::to_string(&old).expect("saved");
        let read: Settings = serde_json::from_str(&saved).expect("read");
        let s = read.upgrade();
        assert_eq!(s.upgrades, UPGRADES);
        assert!(!s.nodes.corner_widgets && !s.nodes.corners_follow_edits);
        assert!(!s.nodes.show_direction);
        // Off with upgrade 14, on again with upgrade 16.
        assert!(s.treat_all_filled);
        // Off with upgrade 14, on again once.
        assert!(s.focus_double_click && !s.smooth_zoom);
        assert!(!s.formats.import_link_pictures);
        assert!(!s.panels.color_live && !s.undo_selects_changed);
        assert!(!s.hyphens_when_typing && !s.hyphens_when_pasting);
        assert!(!s.center_dialogs && !s.ai_enabled);
        // Turned on again afterwards, each stays on.
        let mut s = s;
        s.nodes.corner_widgets = true;
        s.nodes.show_direction = true;
        s.treat_all_filled = true;
        s.focus_double_click = false;
        s.smooth_zoom = true;
        s.formats.import_link_pictures = true;
        s.panels.color_live = true;
        s.undo_selects_changed = true;
        s.center_dialogs = true;
        s.ai_enabled = true;
        let saved = serde_json::to_string(&s).expect("saved");
        let again: Settings = serde_json::from_str(&saved).expect("read back");
        let again = again.upgrade();
        assert!(again.nodes.corner_widgets && again.nodes.show_direction);
        assert!(again.treat_all_filled && !again.focus_double_click);
        assert!(again.smooth_zoom && again.formats.import_link_pictures);
        assert!(again.panels.color_live && again.undo_selects_changed);
        assert!(again.center_dialogs && again.ai_enabled);
        // Untouched choices are kept by the upgrade.
        assert_eq!(again.wheel_zooms, Settings::default().wheel_zooms);
        // AI set up with the user's own service before: it stays on.
        let mut ai = Settings::default();
        ai.upgrades = 13;
        ai.ai_enabled = true;
        ai.ai.model = "my-model".into();
        assert!(ai.upgrade().ai_enabled);
    }

    /// Duplicate's old default offset becomes none, once; an offset of
    /// one's own stays, and none set again later stays (#1494).
    #[test]
    fn the_old_default_duplicate_offset_becomes_none_once() {
        let old: Settings =
            serde_json::from_str(r#"{"upgrades": 4, "duplicate_offset_mm": [6.35, 6.35]}"#)
                .expect("old preferences");
        let s = old.upgrade();
        assert_eq!(s.duplicate_offset_mm, [0.0, 0.0]);
        assert_eq!(s.upgrades, UPGRADES);
        let own: Settings =
            serde_json::from_str(r#"{"upgrades": 4, "duplicate_offset_mm": [5.0, 2.0]}"#)
                .expect("old preferences");
        assert_eq!(own.upgrade().duplicate_offset_mm, [5.0, 2.0]);
        let mut s = Settings::default();
        assert_eq!(s.duplicate_offset_mm, [0.0, 0.0]);
        s.duplicate_offset_mm = [6.35, 6.35];
        let saved = serde_json::to_string(&s).expect("saved");
        let again: Settings = serde_json::from_str(&saved).expect("read back");
        assert_eq!(again.upgrade().duplicate_offset_mm, [6.35, 6.35]);
    }

    /// The Crop tool cuts a picture's pixels by default, and preferences
    /// saved with the old off get it on once; off again afterwards, it
    /// stays off (live test of 0.41).
    #[test]
    fn older_preferences_get_picture_pixels_cropped_once() {
        assert!(Settings::default().crop_picture_pixels);
        let old: Settings =
            serde_json::from_str(r#"{"upgrades": 5, "crop_picture_pixels": false}"#)
                .expect("old preferences");
        let mut s = old.upgrade();
        assert!(s.crop_picture_pixels);
        assert_eq!(s.upgrades, UPGRADES);
        s.crop_picture_pixels = false;
        let saved = serde_json::to_string(&s).expect("saved");
        let again: Settings = serde_json::from_str(&saved).expect("read back");
        assert!(!again.upgrade().crop_picture_pixels);
    }

    /// Preferences saved before the last export's settings were kept
    /// between sessions stored the old off (the option existed with that
    /// default), so File > Export went on starting at SVG every session
    /// for anyone upgrading, and the feature of #617 seemed missing
    /// (#691). The upgrade turns it on once; off again afterwards, it
    /// stays off.
    #[test]
    fn older_preferences_get_the_last_export_remembered_once() {
        let old: Settings = serde_json::from_str(
            r#"{"upgrades": 3, "formats": {"remember_last": false, "export_format": 3}}"#,
        )
        .expect("old preferences");
        assert!(!old.formats.remember_last);
        let s = old.upgrade();
        assert!(s.formats.remember_last);
        assert_eq!(s.formats.export_format, 3, "the other choices stay");
        assert_eq!(s.upgrades, UPGRADES);
        let mut s = s;
        s.formats.remember_last = false;
        let saved = serde_json::to_string(&s).expect("saved");
        let again: Settings = serde_json::from_str(&saved).expect("read back");
        assert!(!again.upgrade().formats.remember_last);
        assert!(Settings::default().formats.remember_last);
    }

    /// "Do not show filter dialog" could be left on by a tick in the
    /// Export dialog that was then cancelled, with no way back in Options:
    /// preferences of older versions show the export options again, once;
    /// set again afterwards, the setting stays (report on 0.42.1).
    #[test]
    fn older_preferences_show_the_export_options_again_once() {
        let old: Settings = serde_json::from_str(
            r#"{"upgrades": 6, "formats": {"skip_export_dialog": true, "export_format": 2}}"#,
        )
        .expect("old preferences");
        assert!(old.formats.skip_export_dialog);
        let s = old.upgrade();
        assert!(!s.formats.skip_export_dialog);
        assert_eq!(s.formats.export_format, 2, "the other choices stay");
        assert_eq!(s.upgrades, UPGRADES);
        let mut s = s;
        s.formats.skip_export_dialog = true;
        let saved = serde_json::to_string(&s).expect("saved");
        let again: Settings = serde_json::from_str(&saved).expect("read back");
        assert!(again.upgrade().formats.skip_export_dialog);
        assert!(!Settings::default().formats.skip_export_dialog);
    }

    #[test]
    fn rectangle_corners_keep_their_size_by_default_and_after_upgrading() {
        // A first start: new rectangles keep their corners when resized.
        assert!(Settings::default().tools.rect_corners.fixed);
        // Saved by an older version, which never wrote the value down.
        let old: Settings = serde_json::from_str(
            r#"{"upgrades": 1, "tools": {"rect_corners": {"radii": [2.0, 2.0, 2.0, 2.0], "kind": "round"}}}"#,
        )
        .expect("old preferences");
        assert!(!old.tools.rect_corners.fixed);
        let s = old.upgrade();
        assert!(s.tools.rect_corners.fixed);
        assert_eq!(s.tools.rect_corners.radii, [2.0; 4]);
        // Relative scaling turned on afterwards stays on.
        let mut s = s;
        s.tools.rect_corners.fixed = false;
        let saved = serde_json::to_string(&s).expect("saved");
        let again: Settings = serde_json::from_str(&saved).expect("read back");
        assert!(!again.upgrade().tools.rect_corners.fixed);
        // A file with no tool settings at all starts from the defaults.
        let bare: Settings = serde_json::from_str(r#"{"language":"en"}"#).expect("bare");
        assert!(bare.upgrade().tools.rect_corners.fixed);
    }

    use super::*;

    /// Each button size draws a larger icon in a larger button than the
    /// one before, and the padding around the toolbox's icon grows no
    /// faster than the icon (#1701 follow-up: the icons stayed one
    /// size). The property bar's does too up to Medium; at Large and
    /// Extra Large its icons keep a wider margin on purpose
    /// (`large_bar_icons_keep_a_margin`).
    #[test]
    fn each_button_size_has_a_larger_icon_and_proportional_padding() {
        let m: Vec<ButtonMetrics> = ButtonSize::ALL.iter().map(|s| s.metrics()).collect();
        assert_eq!(
            m.iter().map(|m| m.icon).collect::<Vec<_>>(),
            vec![16.0, 20.0, 24.0, 32.0, 40.0]
        );
        for (i, w) in m.windows(2).enumerate() {
            assert!(w[1].icon > w[0].icon, "{w:?}");
            assert!(w[1].button > w[0].button, "{w:?}");
            assert!(w[1].prop_icon > w[0].prop_icon, "{w:?}");
            assert!(w[1].prop_button > w[0].prop_button, "{w:?}");
            // The padding around the icon grows by less than the icon.
            let pad = |m: &ButtonMetrics| m.button - m.icon;
            let prop_pad = |m: &ButtonMetrics| m.prop_button - m.prop_icon;
            assert!(pad(&w[1]) >= pad(&w[0]), "{w:?}");
            assert!(pad(&w[1]) - pad(&w[0]) < w[1].icon - w[0].icon, "{w:?}");
            assert!(prop_pad(&w[1]) >= prop_pad(&w[0]), "{w:?}");
            if i < 2 {
                assert!(
                    prop_pad(&w[1]) - prop_pad(&w[0]) < w[1].prop_icon - w[0].prop_icon,
                    "{w:?}"
                );
            }
        }
        for m in &m {
            // Whole, even pixel sizes: the icon sits centred on whole
            // pixels in its button.
            for v in [m.icon, m.button, m.bar_icon, m.prop_icon, m.prop_button] {
                assert_eq!(v % 2.0, 0.0, "{m:?}");
            }
            assert!(m.icon < m.button && m.prop_icon < m.prop_button);
            assert!(m.bar_icon < m.button);
        }
        // The bars' icons grow at every step too.
        for w in m.windows(2) {
            assert!(w[1].bar_icon > w[0].bar_icon, "{w:?}");
        }
        // Medium keeps the 32 px buttons it had.
        assert_eq!(ButtonSize::Medium.metrics().button, 32.0);
        assert_eq!(ButtonSize::Medium.metrics().prop_button, 28.0);
    }

    /// At Large and Extra Large the standard and property bars draw their
    /// icons at about 5/6 of the toolbox's box, leaving 7 and 9 px of
    /// margin each side; the smaller sizes and the toolbox are as before.
    #[test]
    fn large_bar_icons_keep_a_margin() {
        let row = |s: ButtonSize| {
            let m = s.metrics();
            (m.icon, m.button, m.bar_icon, m.prop_icon, m.prop_button)
        };
        assert_eq!(row(ButtonSize::ExtraSmall), (16.0, 22.0, 16.0, 14.0, 20.0));
        assert_eq!(row(ButtonSize::Small), (20.0, 26.0, 20.0, 18.0, 24.0));
        assert_eq!(row(ButtonSize::Medium), (24.0, 32.0, 24.0, 22.0, 28.0));
        assert_eq!(row(ButtonSize::Large), (32.0, 42.0, 28.0, 24.0, 38.0));
        assert_eq!(row(ButtonSize::ExtraLarge), (40.0, 52.0, 34.0, 28.0, 46.0));
        for (size, margin) in [(ButtonSize::Large, 7.0), (ButtonSize::ExtraLarge, 9.0)] {
            let m = size.metrics();
            assert_eq!((m.button - m.bar_icon) / 2.0, margin, "{size:?}");
            assert_eq!((m.prop_button - m.prop_icon) / 2.0, margin, "{size:?}");
            // About 5/6 of the toolbox's icon box.
            let share = m.bar_icon / m.icon;
            assert!((0.8..=0.9).contains(&share), "{size:?} {share}");
        }
        for size in [
            ButtonSize::ExtraSmall,
            ButtonSize::Small,
            ButtonSize::Medium,
        ] {
            let m = size.metrics();
            assert_eq!(m.bar_icon, m.icon, "{size:?}");
        }
    }

    /// Settings saved with three sizes read as they did; the new sizes
    /// round-trip.
    #[test]
    fn saved_button_sizes_keep_their_meaning() {
        for (json, size) in [
            ("\"small\"", ButtonSize::Small),
            ("\"medium\"", ButtonSize::Medium),
            ("\"large\"", ButtonSize::Large),
            ("\"Medium\"", ButtonSize::Medium),
            ("\"extra_small\"", ButtonSize::ExtraSmall),
            ("\"extra_large\"", ButtonSize::ExtraLarge),
        ] {
            let read: ButtonSize = serde_json::from_str(json).expect(json);
            assert_eq!(read, size, "{json}");
        }
        for size in ButtonSize::ALL {
            let json = serde_json::to_string(&size).expect("write");
            assert_eq!(serde_json::from_str::<ButtonSize>(&json).ok(), Some(size));
        }
        let s: Settings =
            serde_json::from_str(r#"{"button_size": "medium", "toolbox_button_size": "large"}"#)
                .expect("settings");
        assert_eq!(s.button_size, ButtonSize::Medium);
        assert_eq!(s.toolbox_button_size, Some(ButtonSize::Large));
    }

    /// Ctrl+wheel steps the button sizes and the swatch size within
    /// their ranges; preferences written before the swatch size existed
    /// keep the 20 px swatches.
    #[test]
    fn the_wheel_steps_the_button_and_swatch_sizes_within_their_ranges() {
        assert_eq!(ButtonSize::Small.stepped(1), ButtonSize::Medium);
        assert_eq!(ButtonSize::Small.stepped(2), ButtonSize::Large);
        assert_eq!(ButtonSize::Small.stepped(3), ButtonSize::ExtraLarge);
        assert_eq!(ButtonSize::Small.stepped(5), ButtonSize::ExtraLarge);
        assert_eq!(ButtonSize::Large.stepped(-1), ButtonSize::Medium);
        assert_eq!(ButtonSize::Small.stepped(-1), ButtonSize::ExtraSmall);
        assert_eq!(ButtonSize::Small.stepped(-5), ButtonSize::ExtraSmall);
        assert_eq!(ButtonSize::Medium.stepped(0), ButtonSize::Medium);
        // One notch at a time walks through all five sizes and holds at
        // the ends.
        let mut size = ButtonSize::ExtraSmall;
        let mut seen = vec![size];
        for _ in 0..6 {
            size = size.stepped(1);
            seen.push(size);
        }
        assert_eq!(&seen[..5], &ButtonSize::ALL[..]);
        assert_eq!(seen[5], ButtonSize::ExtraLarge);
        assert_eq!(seen[6], ButtonSize::ExtraLarge);
        for _ in 0..6 {
            size = size.stepped(-1);
        }
        assert_eq!(size, ButtonSize::ExtraSmall);
        assert_eq!(swatch_resized(20, 1), 22);
        assert_eq!(swatch_resized(20, -1), 18);
        assert_eq!(swatch_resized(20, 100), SWATCH_MAX);
        assert_eq!(swatch_resized(20, -100), SWATCH_MIN);
        assert_eq!(swatch_resized(47, 1), SWATCH_MAX);
        assert_eq!(swatch_resized(0, 0), SWATCH_MIN);
        assert_eq!(swatch_resized(20, i32::MAX), SWATCH_MAX);
        let old: Settings = serde_json::from_str(r#"{"palette":{"rows":2}}"#).expect("old");
        assert_eq!(old.palette.swatch_size, SWATCH_DEFAULT);
        assert_eq!(old.palette.swatch_size(), 20.0);
        assert_eq!(rows_of(old.palette.rows), Some(2));
        let odd = PalettePrefs {
            swatch_size: 200,
            ..PalettePrefs::default()
        };
        assert_eq!(odd.swatch_size(), f32::from(SWATCH_MAX));
    }

    #[test]
    fn recent_list_dedups_and_caps() {
        let mut s = Settings::default();
        for i in 0..12 {
            s.touch_recent(std::path::Path::new(&format!("/f{i}.tdraw")));
        }
        s.touch_recent(std::path::Path::new("/f11.tdraw"));
        assert_eq!(s.recent_files.len(), 10);
        assert_eq!(s.recent_files[0], PathBuf::from("/f11.tdraw"));
    }

    /// Options > General sets how many documents the recent list keeps
    /// (#4608); a settings file without it keeps 10.
    #[test]
    fn recent_list_keeps_as_many_as_set() {
        let mut s = Settings::default();
        s.recent_documents = 100;
        for i in 0..120 {
            s.touch_recent(std::path::Path::new(&format!("/f{i}.tdraw")));
        }
        assert_eq!(s.recent_files.len(), 100);
        assert_eq!(s.recent_files[0], PathBuf::from("/f119.tdraw"));
        let old: Settings = serde_json::from_str("{}").expect("settings");
        assert_eq!(old.recent_documents, 10);
    }

    /// A settings file of an older version keeps its language, whatever
    /// the installer or the system say; a new one has none picked.
    #[test]
    fn old_settings_files_keep_their_language() {
        for code in ["en", "de", "pt-BR"] {
            let old: Settings =
                serde_json::from_str(&format!("{{\"language\":\"{code}\"}}")).expect("old file");
            assert_eq!(
                crate::i18n::startup_language(&old.language, Some("ja"), &["fr-FR"]),
                code
            );
        }
        let fresh: Settings = serde_json::from_str("{}").expect("empty file");
        assert_eq!(fresh.language, "");
        assert_eq!(Settings::default().language, "");
        assert_eq!(
            crate::i18n::startup_language(&fresh.language, Some("ja"), &["fr-FR"]),
            "ja"
        );
        assert_eq!(
            crate::i18n::startup_language(&fresh.language, None, &["fr-FR"]),
            "fr"
        );
        // System language picked in Options is saved as such.
        let mut s = Settings::default();
        s.language = crate::i18n::SYSTEM.into();
        let back: Settings =
            serde_json::from_str(&serde_json::to_string(&s).expect("json")).expect("back");
        assert_eq!(back.language, crate::i18n::SYSTEM);
    }

    #[test]
    fn round_trip_json() {
        let s = Settings::default();
        let j = serde_json::to_string(&s).unwrap();
        let back: Settings = serde_json::from_str(&j).unwrap();
        assert_eq!(back.nudge_mm, s.nudge_mm);
        let partial: Settings = serde_json::from_str("{\"language\":\"de\"}").unwrap();
        assert_eq!(partial.language, "de");
        assert!(
            partial.wheel_zooms,
            "old settings files keep the zoom default"
        );
        // Print Preview shows everything, as before (#3603).
        assert!(
            partial.print_preview_rulers
                && partial.print_preview_strip
                && partial.print_preview_options
        );
        assert!(partial.zoom_relative_1to1 && !partial.wheel_zoom_centers);
        // Each notch zooms at once (Smooth zoom off), 15 % a notch, for
        // settings from before (#1648).
        assert!(!partial.smooth_zoom);
        assert_eq!(partial.wheel_zoom_step, 15.0);
        assert!((partial.wheel_zoom_factor() - 1.15).abs() < 1e-6);
        let mut odd = Settings::default();
        odd.wheel_zoom_step = 500.0;
        assert_eq!(odd.wheel_zoom_factor(), 2.0);
        odd.wheel_zoom_step = f32::NAN;
        assert!((odd.wheel_zoom_factor() - 1.15).abs() < 1e-6);
        // Zoom In and Out by the list of levels, unless asked (#5886).
        assert!(!partial.key_zoom_fixed);
        assert_eq!(partial.key_zoom_factor(), None);
        odd.key_zoom_fixed = true;
        assert_eq!(odd.key_zoom_factor(), Some(1.25));
        odd.key_zoom_step = 0.0;
        assert!((odd.key_zoom_factor().unwrap_or(0.0) - 1.01).abs() < 1e-6);
        assert!(!partial.pan_right_click_out);
        assert!(!partial.pan_inertia, "pan inertia is off at first (#831)");
        assert!(partial.snap.guides);
    }

    #[test]
    fn a_reset_keeps_history_and_nothing_else() {
        let mut s = Settings::default();
        s.recent_files = vec!["/a.tdraw".into()];
        s.last_dir = Some("/drawings".into());
        s.last_export_dir = Some("/exports".into());
        s.window_maximized = false;
        s.window_size = [1200.0, 800.0];
        s.shortcuts = vec![("menu.file.export".into(), "Ctrl+Shift+X".into())];
        s.ui_size = 1.5;
        s.language = "de".into();
        s.shown_bars = Some(ShownBars {
            status_bar: false,
            ..ShownBars::default()
        });
        let r = s.reset_keeping_history();
        assert_eq!(r.recent_files, s.recent_files);
        assert_eq!(r.last_dir, s.last_dir);
        assert_eq!(r.last_export_dir, s.last_export_dir);
        assert_eq!(
            (r.window_maximized, r.window_size),
            (false, [1200.0, 800.0])
        );
        assert!(r.shortcuts.is_empty() && r.shown_bars.is_none());
        assert_eq!((r.ui_size, r.language.as_str()), (0.0, ""));
    }

    #[test]
    fn a_settings_folder_next_to_the_program_makes_it_portable() {
        let base = std::env::temp_dir().join(format!("tracedraw-portable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("dir");
        let exe = base.join("tracedraw.exe");
        assert_eq!(portable_dir(&exe), None);
        std::fs::create_dir_all(base.join(PORTABLE_DIR)).expect("dir");
        assert_eq!(portable_dir(&exe), Some(base.join(PORTABLE_DIR)));
        // Its working files stay in that folder too, not in the system's
        // temporary folder (#3908).
        assert_eq!(
            work_dir_beside(Some(&exe), "tracedraw-edit"),
            base.join(PORTABLE_DIR).join("tracedraw-edit")
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// The portable zip ships the settings folder (see the Package step
    /// of the build workflow), under the name the program looks for.
    #[test]
    fn the_portable_zip_ships_the_settings_folder() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let folder = root.join("packaging/windows/portable").join(PORTABLE_DIR);
        assert!(folder.join("README.txt").is_file(), "{folder:?}");
        let workflow =
            std::fs::read_to_string(root.join(".github/workflows/build.yml")).expect("workflow");
        assert!(workflow.contains(&format!("packaging\\windows\\portable\\{PORTABLE_DIR}")));
        assert!(workflow.contains(&format!("\\{PORTABLE_DIR}\",")));
    }

    /// A file from before the guides existed had both switches on with
    /// nothing behind them: off once at upgrade, and left alone after.
    #[test]
    fn inherited_guide_switches_go_off_once() {
        let old = migrated(
            r#"{"upgrades": 2, "snap": {"alignment_guides": true, "dynamic_guides": true}}"#,
        );
        assert!(!old.snap.alignment_guides && !old.snap.dynamic_guides);
        assert_eq!(old.upgrades, UPGRADES);
        // Turned on by the user since: kept.
        let kept = migrated(
            r#"{"upgrades": 3, "snap": {"alignment_guides": true, "dynamic_guides": false}}"#,
        );
        assert!(kept.snap.alignment_guides && !kept.snap.dynamic_guides);
        assert!(!Settings::default().snap.alignment_guides);
    }

    /// Preferences as an older version saved them, migrated as at start.
    /// A first start snaps to guidelines, the page and objects, within
    /// 10 screen pixels (objects were off at first from #1814 on); a
    /// choice saved before is kept, either way, and the app takes it.
    #[test]
    fn new_installs_snap_to_objects_and_saved_choices_stay() {
        let s = Settings::default();
        assert!(s.snap.objects, "snapping to objects starts on");
        assert!(s.snap.guides && s.snap.page && !s.snap.off);
        assert_eq!(s.snap.threshold_px, 10.0);
        let on = migrated(r#"{"upgrades": 5, "snap": {"objects": true, "page": true}}"#);
        assert!(on.snap.objects);
        let off = migrated(r#"{"upgrades": 5, "snap": {"objects": false, "page": true}}"#);
        assert!(!off.snap.objects, "a saved choice of off stays");
        let old = migrated(r#"{"snap": {"objects": true, "page": false}}"#);
        assert!(old.snap.objects && !old.snap.page);
        let mut app = crate::app::App::headless();
        app.apply_settings(Settings::default());
        assert!(app.snap.objects && app.snap.page && app.snap.guides);
        app.apply_settings(off);
        assert!(!app.snap.objects);
        app.apply_settings(on);
        assert!(app.snap.objects);
    }

    /// Lines being drawn keep to the constrain angle with Shift (#5655):
    /// new preferences start so, and Ctrl saved by an older version
    /// becomes Shift once; a key chosen afterwards stays.
    #[test]
    fn shift_is_the_key_that_constrains_lines_being_drawn() {
        use crate::prefs::ConstrainKey;
        assert_eq!(Settings::default().curves.constrain_key, ConstrainKey::Shift);
        let old = migrated(r#"{"upgrades": 11, "curves": {"constrain_key": "ctrl"}}"#);
        assert_eq!(old.curves.constrain_key, ConstrainKey::Shift);
        let chosen = migrated(r#"{"upgrades": 12, "curves": {"constrain_key": "ctrl"}}"#);
        assert_eq!(chosen.curves.constrain_key, ConstrainKey::Ctrl);
        let alt = migrated(r#"{"upgrades": 11, "curves": {"constrain_key": "alt"}}"#);
        assert_eq!(alt.curves.constrain_key, ConstrainKey::Alt);
    }

    fn migrated(json: &str) -> Settings {
        let s: Settings = serde_json::from_str(json).expect("old preferences");
        s.upgrade()
    }

    /// A shortcut saved for the grammar checker under its old key goes
    /// by the new key; the other shortcuts, and one already under the new
    /// key, stay as they are.
    #[test]
    fn a_shortcut_saved_under_the_old_grammar_key_moves_to_the_new_one() {
        let s = migrated(
            r#"{"shortcuts": [["menu.text.grammatik", "Ctrl+Shift+G"],
                ["menu.file.open", "Ctrl+Shift+O"], ["menu.text.grammar", "F7"]]}"#,
        );
        assert_eq!(
            s.shortcuts,
            [
                ("menu.text.grammar".to_string(), "Ctrl+Shift+G".to_string()),
                ("menu.file.open".into(), "Ctrl+Shift+O".into()),
                ("menu.text.grammar".into(), "F7".into()),
            ]
        );
        // An empty shortcut (a built-in one taken away) moves too.
        let s = migrated(r#"{"shortcuts": [["menu.text.grammatik", ""]]}"#);
        assert_eq!(
            s.shortcuts,
            [("menu.text.grammar".to_string(), String::new())]
        );
        // Running the migration again changes nothing.
        let mut list = s.shortcuts.clone();
        migrate_command_keys(&mut list);
        assert_eq!(list, s.shortcuts);
        // Every renamed key names a command that exists now, not one that
        // was itself renamed.
        for (old, now) in RENAMED_COMMAND_KEYS {
            assert_ne!(old, now);
            assert!(!RENAMED_COMMAND_KEYS.iter().any(|(o, _)| *o == now));
            assert!(
                crate::i18n::english_keys().iter().any(|k| k == now),
                "{now}"
            );
            assert!(
                !crate::i18n::english_keys().iter().any(|k| k == old),
                "{old}"
            );
        }
    }

    #[test]
    fn an_older_image_service_alone_becomes_the_one_service() {
        use crate::ai::{ImageSupport, Provider};
        use crate::ai_image::ImageProvider;
        // Gemini: the Gemini preset with that key.
        let s = migrated(
            r#"{"ai_image": {"provider": "gemini", "model": "gemini-3-pro-image-preview",
                "key": "g-key", "remember_key": true}}"#,
        );
        assert!(s.ai_image.is_none(), "folded in");
        assert_eq!(s.ai.provider, Provider::OpenAiCompatible);
        assert_eq!(crate::ai::preset_of(&s.ai), Some(2));
        assert_eq!(s.ai.image_support(), ImageSupport::Gemini);
        assert_eq!(crate::ai::remembered_key(&s.ai), "g-key");
        let p = s.ai.image_prefs().expect("pictures");
        assert_eq!(
            (p.provider, p.model()),
            (ImageProvider::Gemini, "gemini-3-pro-image-preview".into())
        );
        // OpenAI at its usual address: the OpenAI preset.
        let s = migrated(
            r#"{"ai_image": {"provider": "open_ai", "key": "o-key", "remember_key": true}}"#,
        );
        assert_eq!(crate::ai::preset_of(&s.ai), Some(1));
        assert_eq!(crate::ai::remembered_key(&s.ai), "o-key");
        assert_eq!(
            s.ai.image_prefs().map(|p| p.model()),
            Some("gpt-image-1".into())
        );
        // OpenAI-compatible at the user's address: a custom address with
        // the image model kept.
        let s = migrated(
            r#"{"ai_image": {"provider": "open_ai", "endpoint": "http://box:7000/v1/",
                "model": "sd-xl"}}"#,
        );
        assert_eq!(s.ai.endpoint, "http://box:7000/v1/chat/completions");
        assert_eq!(crate::ai::preset_of(&s.ai), None);
        let p = s.ai.image_prefs().expect("pictures");
        assert_eq!(
            (p.endpoint(), p.model()),
            ("http://box:7000/v1".into(), "sd-xl".into())
        );
        assert!(!s.ai.remember_key && s.ai.key.is_empty());
        // The usual local image server shares its address with a chat-only
        // preset: it stays a custom address that makes pictures.
        let s = migrated(
            r#"{"ai_image": {"provider": "open_ai", "endpoint": "http://localhost:8080/v1"}}"#,
        );
        assert_eq!(s.ai.endpoint, "http://127.0.0.1:8080/v1/chat/completions");
        assert!(s.ai.can_make_pictures());
        assert_eq!(
            s.ai.image_prefs().map(|p| p.model()),
            Some("gpt-image-1".into())
        );
        // The prompt bar switch is kept.
        let s = migrated(r#"{"ai": {"show_bar": false}, "ai_image": {"provider": "open_ai"}}"#);
        assert!(!s.ai.show_bar);
        // Saved again, only the one service is written; read back it stays.
        let json = serde_json::to_string(&s).expect("saved");
        assert!(!json.contains("\"ai_image\""));
        let again = migrated(&json);
        assert_eq!(again.ai, s.ai);
    }

    #[test]
    fn an_older_drawing_service_stays_and_no_remembered_key_is_lost() {
        use crate::ai::Provider;
        // Both set up, of the same kind: the drawing service stays and
        // takes the image model; its own key wins.
        let s = migrated(
            r#"{"ai": {"provider": "open_ai_compatible", "model": "gpt-5", "key": "d-key",
                "remember_key": true},
                "ai_image": {"provider": "open_ai", "model": "dall-e-3", "key": "d-key",
                "remember_key": true}}"#,
        );
        assert_eq!(
            (s.ai.model.as_str(), s.ai.image_model.as_str()),
            ("gpt-5", "dall-e-3")
        );
        assert_eq!(crate::ai::remembered_key(&s.ai), "d-key");
        assert!(s.ai_image.is_none());
        // The drawing service without a remembered key takes the image
        // service's key of the same kind.
        let s = migrated(
            r#"{"ai": {"provider": "open_ai_compatible",
                "endpoint": "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions",
                "model": "gemini-2.5-flash"},
                "ai_image": {"provider": "gemini", "key": "g-key", "remember_key": true}}"#,
        );
        assert_eq!(crate::ai::remembered_key(&s.ai), "g-key");
        assert_eq!(s.ai.model, "gemini-2.5-flash");
        assert!(s.ai_image.is_none());
        // Different kinds (the Messages API and Gemini pictures): the
        // drawing service stays, and the image key stays in the file.
        let s = migrated(
            r#"{"ai": {"key": "a-key", "remember_key": true},
                "ai_image": {"provider": "gemini", "key": "g-key", "remember_key": true}}"#,
        );
        assert_eq!(s.ai.provider, Provider::Anthropic);
        assert_eq!(crate::ai::remembered_key(&s.ai), "a-key");
        assert!(!s.ai.can_make_pictures());
        let json = serde_json::to_string(&s).expect("saved");
        assert!(json.contains("a-key") && json.contains("g-key"));
        let again = migrated(&json);
        assert_eq!(again.ai, s.ai);
        assert!(again.ai_image.is_some(), "still kept");
        // Two different remembered keys of the same kind: both kept.
        let s = migrated(
            r#"{"ai": {"provider": "open_ai_compatible", "key": "one", "remember_key": true},
                "ai_image": {"provider": "open_ai", "key": "two", "remember_key": true}}"#,
        );
        assert_eq!(crate::ai::remembered_key(&s.ai), "one");
        assert_eq!(s.ai_image.as_ref().map(|i| i.key.as_str()), Some("two"));
        // An image service left as it came: nothing to fold in.
        let s = migrated(r#"{"ai_image": {}}"#);
        assert_eq!(s.ai, crate::ai::AiPrefs::default());
        assert!(s.ai_image.is_none());
    }

    /// #3829: the PDF/X output condition kept at "FOGRA39", the old
    /// default, follows the drawing's CMYK profile once; another typed
    /// stays, and so does "FOGRA39" chosen again afterwards.
    #[test]
    fn the_old_default_output_condition_follows_the_drawing() {
        let old = migrated(
            r#"{"upgrades": 9, "formats": {"output_condition": "FOGRA39"}, "publish_pdf": {"output_condition": "FOGRA39"}}"#,
        );
        assert!(old.formats.output_condition.is_empty());
        assert!(old.publish_pdf.output_condition.is_empty());
        let typed = migrated(r#"{"upgrades": 9, "formats": {"output_condition": "FOGRA51"}}"#);
        assert_eq!(typed.formats.output_condition, "FOGRA51");
        let chosen = migrated(r#"{"upgrades": 10, "formats": {"output_condition": "FOGRA39"}}"#);
        assert_eq!(chosen.formats.output_condition, "FOGRA39");
    }

    /// #3811: Save As shows TraceDraw's Save Drawing dialog, with the type
    /// and the version, by default on every system, and once for
    /// preferences that had the system's dialog on (the macOS default
    /// before); chosen again afterwards, the system's dialog stays.
    #[test]
    fn save_as_offers_the_type_and_version_by_default() {
        assert!(!Settings::default().system_save_dialog);
        let old = migrated(r#"{"upgrades": 8, "system_save_dialog": true}"#);
        assert!(!old.system_save_dialog);
        let chosen = migrated(r#"{"upgrades": 9, "system_save_dialog": true}"#);
        assert!(chosen.system_save_dialog, "a choice made since stays");
        let mut app = crate::app::App::headless();
        app.settings = Settings::default();
        app.save_as_dialog();
        assert!(matches!(app.dialog, crate::ui::dialogs::Dialog::SaveAs(_)));
    }
}

#[cfg(test)]
mod context_menu_preference_tests {
    use super::{ContextMenuPreferences, Settings};

    #[test]
    fn older_settings_show_existing_and_future_context_menu_rows() {
        let settings: Settings = serde_json::from_str("{}").expect("old settings");
        assert!(settings.context_menus.is_default());
        assert!(settings
            .context_menus
            .is_visible("canvas_object", "menu.edit.copy"));
        assert!(settings
            .context_menus
            .is_visible("future_menu", "future.command"));
    }

    #[test]
    fn hidden_context_menu_rows_survive_settings_serialization() {
        let mut settings = Settings::default();
        settings
            .context_menus
            .set_visible("canvas_object", "menu.edit.copy", false);
        settings
            .context_menus
            .set_visible("page_tabs", "menu.layout.rename_page", false);
        let encoded = serde_json::to_string(&settings).expect("saved settings");
        let restored: Settings = serde_json::from_str(&encoded).expect("restored settings");
        assert_eq!(settings.context_menus, restored.context_menus);
        assert!(!restored
            .context_menus
            .is_visible("canvas_object", "menu.edit.copy"));
        assert!(restored
            .context_menus
            .is_visible("canvas_text", "menu.edit.copy"));
        assert!(restored
            .context_menus
            .is_visible("canvas_object", "new.command"));
    }

    #[test]
    fn restoring_one_context_menu_keeps_other_hidden_rows() {
        let mut prefs = ContextMenuPreferences::default();
        prefs.set_visible("canvas_object", "menu.edit.copy", false);
        prefs.set_visible("canvas_text", "menu.edit.copy", false);
        prefs.reset_menu("canvas_object");
        assert!(prefs.is_visible("canvas_object", "menu.edit.copy"));
        assert!(!prefs.is_visible("canvas_text", "menu.edit.copy"));
        prefs.reset_all();
        assert!(prefs.is_default());
        assert!(prefs.is_visible("canvas_text", "menu.edit.copy"));
    }

    #[test]
    fn menu_overrides_include_unknown_operations_but_not_empty_sets() {
        let mut prefs: ContextMenuPreferences = serde_json::from_str(
            r#"{"canvas_page":["future.command"],"canvas_object":[],"future_menu":["future.other"]}"#,
        )
        .expect("preferences from a newer version");
        assert!(prefs.has_overrides("canvas_page"));
        assert!(prefs.has_overrides("future_menu"));
        assert!(!prefs.has_overrides("canvas_object"));
        assert!(!prefs.has_overrides("canvas_text"));
        prefs.reset_menu("canvas_page");
        assert!(!prefs.has_overrides("canvas_page"));
        assert!(prefs.is_visible("canvas_page", "future.command"));
        assert!(prefs.has_overrides("future_menu"));
        assert!(!prefs.is_visible("future_menu", "future.other"));
    }

    #[test]
    fn showing_the_last_hidden_row_removes_the_menu_override() {
        let mut prefs = ContextMenuPreferences::default();
        prefs.set_visible("canvas_object", "menu.edit.copy", true);
        assert!(prefs.is_default());
        prefs.set_visible("canvas_object", "menu.edit.copy", false);
        prefs.set_visible("canvas_object", "menu.edit.copy", false);
        assert_eq!(prefs.hidden_items("canvas_object").len(), 1);
        prefs.set_visible("canvas_object", "menu.edit.copy", true);
        assert!(prefs.is_default());
        assert_eq!(serde_json::to_string(&prefs).expect("preferences"), "{}");
    }

    #[test]
    fn stable_context_menu_action_keys_do_not_depend_on_target_names() {
        let prefs: ContextMenuPreferences =
            serde_json::from_str(r#"{"objects_object":["docker.move_to_layer"]}"#)
                .expect("stable action keys");
        assert!(!prefs.is_visible("objects_object", "docker.move_to_layer"));
        assert!(prefs.is_visible("objects_object", "Layer 1"));
        assert!(prefs.is_visible("objects_object", "Layer 2"));
        assert!(prefs.is_visible("canvas_object", "docker.move_to_layer"));
    }

    #[test]
    fn context_menu_orders_round_trip_without_changing_legacy_visibility() {
        let mut prefs: ContextMenuPreferences =
            serde_json::from_str(r#"{"canvas_object":["menu.edit.copy"]}"#)
                .expect("legacy visibility preferences");
        prefs.set_order("canvas_object", "", &["menu.edit.delete", "menu.edit.copy"]);
        prefs.set_order(
            "canvas_object",
            "menu.object.order",
            &["menu.object.back_one", "menu.object.forward_one"],
        );
        let encoded = serde_json::to_string(&prefs).expect("saved preferences");
        let restored: ContextMenuPreferences = serde_json::from_str(&encoded).expect("preferences");
        assert_eq!(prefs, restored);
        assert!(!restored.is_visible("canvas_object", "menu.edit.copy"));
        assert!(restored.is_visible("canvas_object", "menu.edit.delete"));
        assert_eq!(
            restored.order("canvas_object", ""),
            ["menu.edit.delete", "menu.edit.copy"]
        );
        assert!(restored.has_order("canvas_object"));
        assert!(!restored.has_order("canvas_text"));
    }

    #[test]
    fn context_menu_sibling_order_is_isolated_by_complete_parent_path() {
        let mut prefs = ContextMenuPreferences::default();
        let first = "bars.customize/bars.default_button_size";
        let second = "bars.customize/bars.toolbox_toolbar/bars.button_size";
        let defaults = ["bars.size_small", "bars.size_medium", "bars.size_large"];
        prefs.set_order(
            "toolbar",
            first,
            &["bars.size_large", "bars.size_small", "bars.size_medium"],
        );
        assert_eq!(
            prefs.ordered_items("toolbar", first, &defaults),
            ["bars.size_large", "bars.size_small", "bars.size_medium"]
        );
        assert_eq!(prefs.ordered_items("toolbar", second, &defaults), defaults);
        assert_eq!(prefs.ordered_items("palette", first, &defaults), defaults);
        assert_eq!(prefs.menu_orders("toolbar").len(), 1);
        assert!(prefs.has_overrides("toolbar"));
    }

    #[test]
    fn context_menu_order_ignores_unknown_keys_and_keeps_new_rows_in_default_order() {
        let mut prefs = ContextMenuPreferences::default();
        prefs.set_order("menu", "", &["future.action", "c", "a", "c", ""]);
        assert_eq!(prefs.order("menu", ""), ["future.action", "c", "a"]);
        assert_eq!(
            prefs.ordered_items("menu", "", &["a", "b", "c", "d"]),
            ["c", "a", "b", "d"]
        );
        prefs.set_order("menu", "", &["a", "c", "b", "d"]);
        assert!(prefs
            .order("menu", "")
            .contains(&"future.action".to_owned()));
        prefs.set_order("menu", "", &[]);
        assert!(prefs.is_default());
    }

    #[test]
    fn context_menu_order_input_normalizes_duplicate_and_empty_entries() {
        let prefs: ContextMenuPreferences = serde_json::from_str(
            r#"{"hidden":{"empty":[]},"order":{"menu":{"": ["b","a","b",""]},"empty":{"":[]}}}"#,
        )
        .expect("preferences with redundant entries");
        assert_eq!(prefs.order("menu", ""), ["b", "a"]);
        assert!(!prefs.has_overrides("empty"));
        assert_eq!(prefs.ordered_items("menu", "", &["a", "b"]), ["b", "a"]);
    }

    #[test]
    fn resetting_context_menus_restores_order_and_visibility_together() {
        let mut prefs = ContextMenuPreferences::default();
        prefs.set_visible("first", "a", false);
        prefs.set_order("first", "", &["b", "a"]);
        prefs.set_order("first", "branch", &["d", "c"]);
        prefs.set_visible("second", "x", false);
        prefs.set_order("second", "", &["y", "x"]);
        prefs.reset_menu("first");
        assert!(!prefs.has_overrides("first"));
        assert!(prefs.is_visible("first", "a"));
        assert!(prefs.has_order("second"));
        assert!(!prefs.is_visible("second", "x"));
        prefs.reset_all();
        assert!(prefs.is_default());
        assert_eq!(serde_json::to_string(&prefs).expect("preferences"), "{}");
    }
}

/// Image > Resample's settings kept for its next opening (#4184): the
/// method and the file format by their place in their lists, the JPEG
/// quality, the target size, whether the aspect is kept, and the paper
/// last fitted to (mm), if any.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ResampleLast {
    pub method: u8,
    pub format: u8,
    pub quality: u8,
    pub target_kb: f64,
    pub keep_aspect: bool,
    pub paper: Option<(f64, f64)>,
}

fn default_new_miter_limit() -> f64 {
    5.0
}

/// How Page Overview lays out the pages (#5721).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PageOverviewLayout {
    /// Rows that wrap at the window's edge, as before.
    #[default]
    Grid,
    /// One page under the other.
    Vertical,
    /// One page beside the other, in one row.
    Horizontal,
}

impl PageOverviewLayout {
    pub const ALL: [PageOverviewLayout; 3] = [
        PageOverviewLayout::Grid,
        PageOverviewLayout::Vertical,
        PageOverviewLayout::Horizontal,
    ];

    pub fn key(self) -> &'static str {
        match self {
            PageOverviewLayout::Grid => "page_overview.grid",
            PageOverviewLayout::Vertical => "page_overview.vertical",
            PageOverviewLayout::Horizontal => "page_overview.horizontal",
        }
    }
}

fn default_page_overview_gap() -> f32 {
    12.0
}
