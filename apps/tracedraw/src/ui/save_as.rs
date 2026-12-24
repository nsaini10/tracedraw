//! File > Save As (and Save of a drawing without a file): the Save
//! Drawing dialog. One window chooses the folder (path bar, Up, New folder,
//! shortcuts and the folder's contents), the file name, the type
//! (TraceDraw or `.cdr`), the version of either (the newest first), whether
//! the CMYK profile goes along, and the document's title,
//! subject and rating, and asks before replacing a file. In a browser,
//! where every save is a download, it keeps the name, type, version and
//! properties. See docs/behavior/files.md.

use crate::ui::btn_icons::IconUi;
use crate::app::App;
use crate::files::{self, DirEntry, Place};
use crate::i18n::{tr, trf};
use crate::theme::Tokens;
use crate::ui::dialogs::{enter_pressed, window};
use crate::ui::options::{combo, grid, row_label};
use crate::ui::tips::RichTip;
use egui::{Context, RichText, Sense, Ui};
use std::path::{Path, PathBuf};
use tracedraw_core::document::{TDRAW_FORMAT_VERSION, TDRAW_RELEASES};
use tracedraw_core::Command;

const ERROR: egui::Color32 = egui::Color32::from_rgb(0xC4, 0x2B, 0x1C);
/// The dialog's width and the height of the folder list.
const WIDTH: f32 = 760.0;
const LIST_H: f32 = 250.0;
const PLACES_W: f32 = 150.0;
/// What the list's date, type and size columns take beside the names.
const NAME_REST_W: f32 = 330.0;
/// The folders used lately shown down the left (#1391).
const RECENT_DIRS: usize = 6;
/// Letters typed in the list this many seconds apart start a new search.
const TYPE_AHEAD_PAUSE: f64 = 1.0;

/// The file types the drawing can be saved as.
pub const TDRAW: &str = "tdraw";
pub const CDR: &str = "cdr";

/// The dialog's state.
#[derive(Debug, Clone, PartialEq)]
pub struct SaveAsState {
    /// The folder shown (desktop).
    pub dir: PathBuf,
    /// The path bar (a folder typed there opens with Enter).
    pub dir_text: String,
    /// The file name, with or without its extension.
    pub name: String,
    /// `.cdr` rather than TraceDraw.
    pub cdr: bool,
    pub version: u16,
    /// The `.tdraw` format version.
    pub tdraw_version: u32,
    /// The drawing's CMYK profile (name, size in bytes), when it has one.
    pub profile: Option<(String, usize)>,
    /// The profile goes into the file (`.cdr` from version 16).
    pub embed_profile: bool,
    /// What embedding the text's fonts adds, in bytes (0: none may be).
    pub fonts_size: u64,
    /// The fonts go into the file (`.cdr` from version 16).
    pub embed_fonts: bool,
    /// The families embedding leaves out of a `.cdr` file, with the
    /// reason, named under the box so the user knows why a font is not
    /// in the file (#1219).
    pub fonts_left_out: Vec<(String, tracedraw_cdr::write::LeftOut)>,
    /// What embedding the installed fonts the text uses adds to a
    /// `.tdraw` file, in bytes (0: none may be).
    pub tdraw_fonts_size: u64,
    /// The installed fonts the text uses go into the `.tdraw` file.
    pub tdraw_embed_fonts: bool,
    /// Package (#852): the `.tdraw` file goes into a folder of its name,
    /// with its linked pictures, its font files and a report.
    pub package: bool,
    /// A PDF of the drawing goes into the package too.
    pub package_pdf: bool,
    /// Only the selected objects go into the file, on their pages and
    /// layers, where they are (#2195); the drawing open stays as it is,
    /// with its own file.
    pub selected_only: bool,
    /// Something is selected (Selected only is offered).
    pub has_selection: bool,
    pub title: String,
    pub subject: String,
    pub rating: u8,
    /// What `dir` holds.
    pub entries: Vec<DirEntry>,
    /// A file that exists, waiting for Replace.
    pub replace: Option<PathBuf>,
    /// Why nothing was saved (no name, no such folder).
    pub note: Option<String>,
    /// The entry picked in the list (a folder or a file).
    pub selected: Option<PathBuf>,
    /// The entry being renamed and the name typed so far.
    pub renaming: Option<(PathBuf, String)>,
    /// The list has the keyboard: letters jump to entries, F2 renames,
    /// Enter opens a folder, the arrows move.
    pub list_keys: bool,
    /// The letters typed in the list, and when the last came (seconds).
    pub typed: String,
    pub typed_at: f64,
    /// The list scrolls to the picked entry (the keys moved it).
    pub scroll_to: bool,
    /// The shortcuts down the left: the folders, roots and mounted
    /// drives, read once when the dialog opens (#1391).
    pub places: Vec<(Place, PathBuf)>,
    /// The folders bookmarked in the desktop's file manager, with names.
    pub desktop_bookmarks: Vec<(String, PathBuf)>,
    /// The folders bookmarked here (kept in the settings).
    pub bookmarks: Vec<PathBuf>,
    /// The folders used lately, newest first.
    pub recent: Vec<PathBuf>,
    /// The column the list is sorted by, and whether downwards (#3858).
    pub sort: (ListSort, bool),
    /// The file the system's save dialog chose, when Options asks for
    /// the version and the options after it (#5237): the folder list is
    /// left out, and that file is not asked about again.
    pub system_chosen: Option<PathBuf>,
}

/// A column of the folder list it can be sorted by (#3858).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ListSort {
    #[default]
    Name,
    Modified,
    Type,
    Size,
}

impl SaveAsState {
    /// Start in the drawing's folder (that of its file, else of the file
    /// it was read from, else the last one used, else the documents
    /// folder) with its name, its type (`.cdr` for a drawing that came
    /// from or went to one, or a new one when the options say so), the
    /// version the options set and its properties.
    pub fn new(app: &App) -> Self {
        let doc = app.doc();
        let file = app.file.as_ref();
        // A drawing read from a `.cdr` (or any other format) has no file of
        // its own until it is saved: its folder is still the one it came
        // from, not the last one any dialog used (#900).
        let from = app.opened_from.as_deref().map(files::plain_path);
        let dir = file
            .or(from.as_ref())
            .and_then(|f| f.parent())
            .map(Path::to_path_buf)
            .filter(|d| files::is_dir(d))
            .or_else(|| app.settings.last_dir.clone().filter(|d| files::is_dir(d)))
            .or_else(files::save_dir)
            .or_else(|| {
                files::places()
                    .into_iter()
                    .find(|(p, _)| *p == Place::Documents)
                    .map(|(_, d)| d)
            })
            .or_else(files::home_dir)
            .unwrap_or_default();
        let stem = file
            .or(from.as_ref())
            .and_then(|f| f.file_stem())
            .map(|s| s.to_string_lossy().to_string())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                let t = doc.title.trim();
                if t.is_empty() {
                    // The new drawing's name in the interface's language
                    // (#5519).
                    crate::app::App::untitled_name()
                } else {
                    t.to_string()
                }
            });
        // A drawing without a file of its own starts at the type Options >
        // Global > File Formats chooses for new drawings (#613).
        let cdr = file.is_some_and(|f| crate::app::is_cdr_path(f))
            || app.cdr_version.is_some()
            || (file.is_none() && app.settings.formats.save_new_as_cdr);
        // The font sizes need the system fonts: while they are still
        // being read (minutes on some machines), the dialog opens at once
        // without them rather than waiting (#4706).
        let fonts_ready = tracedraw_text::fonts_loaded();
        let cdr_faces = if fonts_ready {
            crate::app::cdr_font_faces(doc)
        } else {
            Vec::new()
        };
        let mut st = SaveAsState {
            dir_text: dir.display().to_string(),
            dir: dir.clone(),
            name: String::new(),
            cdr,
            // A drawing opened from a .cdr file starts at its own version,
            // as Save keeps it; any other at the version Options > Global >
            // File Formats sets (#613).
            version: app
                .cdr_version
                .unwrap_or(app.settings.formats.cdr_version)
                .clamp(
                    tracedraw_cdr::write::CHECKED_SINCE,
                    tracedraw_cdr::write::NEWEST_VERSION,
                ),
            tdraw_version: TDRAW_FORMAT_VERSION,
            // The drawing's CMYK profile, else the one Colour Management
            // loaded (it goes into the file when the drawing has none).
            profile: doc
                .cmyk_profile
                .as_ref()
                .map(|p| (p.name.clone(), p.data.len()))
                .or_else(|| app.settings_cmyk_profile().map(|p| (p.name, p.data.len()))),
            embed_profile: app.cdr_embed_profile,
            fonts_size: tracedraw_cdr::write::embedded_size(&cdr_faces),
            embed_fonts: app.cdr_embed_fonts,
            fonts_left_out: tracedraw_cdr::write::left_out(&cdr_faces),
            tdraw_fonts_size: if fonts_ready {
                tracedraw_text::fonts()
                    .fonts_to_embed(doc)
                    .iter()
                    .map(|f| f.data.len() as u64)
                    .sum()
            } else {
                0
            },
            tdraw_embed_fonts: app.tdraw_embed_fonts,
            package: false,
            package_pdf: false,
            selected_only: false,
            has_selection: !app.selection.is_empty(),
            title: doc.title.clone(),
            subject: doc.metadata.subject.clone(),
            rating: doc.metadata.rating,
            entries: Vec::new(),
            replace: None,
            note: None,
            selected: None,
            renaming: None,
            list_keys: false,
            typed: String::new(),
            typed_at: 0.0,
            scroll_to: false,
            places: Vec::new(),
            desktop_bookmarks: Vec::new(),
            bookmarks: app.settings.folder_bookmarks.clone(),
            recent: Vec::new(),
            sort: (ListSort::Name, false),
            system_chosen: None,
        };
        // Options > File Formats > Remember the save options of each
        // format (#5334): the choices of the last save of each format.
        let f = &app.settings.formats;
        if f.remember_save_options {
            if let Some((profile, fonts)) = f.saved_cdr_options {
                st.embed_profile = profile;
                st.embed_fonts = fonts;
            }
            if let Some((fonts, version)) = f.saved_tdraw_options {
                st.tdraw_embed_fonts = fonts;
                if version <= TDRAW_FORMAT_VERSION {
                    st.tdraw_version = version;
                }
            }
        }
        if !files::WEB && !files::ANDROID {
            st.places = files::places();
            st.desktop_bookmarks = files::desktop_bookmarks();
            st.recent = files::recent_dirs(
                app.settings.last_dir.as_deref(),
                &app.settings.recent_files,
                RECENT_DIRS,
            );
        }
        st.name = format!("{stem}.{}", st.extension());
        st.open_dir(dir);
        st
    }

    /// The chosen type's extension.
    pub fn extension(&self) -> &'static str {
        if self.cdr {
            CDR
        } else {
            TDRAW
        }
    }

    /// The name with the chosen type's extension (one it already has of
    /// either type is replaced). Typed in any script: the direction marks
    /// a right-to-left keyboard leaves and what no file name can hold
    /// go first ([`files::clean_file_name`]).
    pub fn file_name(&self) -> String {
        let clean = files::clean_file_name(&self.name);
        let name = clean.as_str();
        let lower = name.to_ascii_lowercase();
        let stem = [TDRAW, CDR]
            .iter()
            .find_map(|ext| {
                lower
                    .strip_suffix(&format!(".{ext}"))
                    .map(|s| &name[..s.len()])
            })
            .unwrap_or(name)
            .trim_end();
        format!("{stem}.{}", self.extension())
    }

    /// The file to write: in the folder (desktop) or a download named so
    /// (browser); packaged, in a folder of its name in the folder.
    pub fn target(&self) -> PathBuf {
        if files::WEB {
            PathBuf::from("/download").join(self.file_name())
        } else if self.packaged() {
            let name = self.file_name();
            let stem = name
                .strip_suffix(&format!(".{TDRAW}"))
                .unwrap_or(&name)
                .to_string();
            self.dir.join(stem).join(name)
        } else {
            self.dir.join(self.file_name())
        }
    }

    /// Saved as a package: asked for, a `.tdraw` file, on the desktop.
    /// The Android app makes packages as zip files with File > Package
    /// only (#1401): its Save As writes one document where the picker
    /// says.
    pub fn packaged(&self) -> bool {
        self.package && !self.selected_only && !self.cdr && !files::WEB && !files::ANDROID
    }

    /// Show `dir` (a folder that cannot be read shows empty).
    pub fn open_dir(&mut self, dir: PathBuf) {
        self.entries = files::list_entries(&dir);
        self.dir_text = dir.display().to_string();
        self.dir = dir;
        self.replace = None;
        self.note = None;
        self.selected = None;
        self.renaming = None;
        self.typed.clear();
    }

    /// New folder: make "New folder" (or "New folder (2)" ...) here, pick
    /// it and start renaming it, staying in this folder.
    pub fn new_folder(&mut self) {
        let base = tr("dialog.new_folder");
        let mut path = self.dir.join(&base);
        let mut n = 2;
        while path.exists() {
            path = self.dir.join(format!("{base} ({n})"));
            n += 1;
        }
        match files::create_dir(&path) {
            Ok(()) => {
                let dir = self.dir.clone();
                self.open_dir(dir);
                self.list_keys = true;
                self.start_rename(path);
            }
            Err(e) => self.note = Some(e.to_string()),
        }
    }

    /// Pick an entry; a file's name becomes the name to save as.
    pub fn select(&mut self, path: PathBuf) {
        if let Some(e) = self.entries.iter().find(|e| e.path == path) {
            if !e.is_dir {
                self.name = e.name.clone();
                self.replace = None;
            }
        }
        self.selected = Some(path);
    }

    /// Start renaming an entry of the list.
    pub fn start_rename(&mut self, path: PathBuf) {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        self.selected = Some(path.clone());
        self.renaming = Some((path, name));
    }

    /// Give the entry being renamed the name typed. A name that is empty,
    /// has a folder separator or is taken leaves it as it was and says so;
    /// false then.
    pub fn finish_rename(&mut self) -> bool {
        let Some((from, typed)) = self.renaming.take() else {
            return true;
        };
        let name = typed.trim();
        let old = from.file_name().map(|n| n.to_string_lossy().to_string());
        if old.as_deref() == Some(name) {
            return true;
        }
        if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\']) {
            self.note = Some(tr("dialog.bad_name"));
            return false;
        }
        let to = self.dir.join(name);
        match files::rename(&from, &to) {
            Ok(()) => {
                let dir = self.dir.clone();
                self.open_dir(dir);
                self.select(to);
                true
            }
            Err(e) => {
                self.note = Some(if e.kind() == std::io::ErrorKind::AlreadyExists {
                    trf("dialog.name_taken", &[("name", name)])
                } else {
                    e.to_string()
                });
                false
            }
        }
    }

    /// Letters typed in the list pick the first entry whose name starts
    /// with them; letters a second or more apart start again, and one
    /// letter typed again goes on to the next entry starting with it.
    pub fn type_ahead(&mut self, text: &str, now: f64) {
        if !(0.0..=TYPE_AHEAD_PAUSE).contains(&(now - self.typed_at)) {
            self.typed.clear();
        }
        self.typed_at = now;
        self.typed.push_str(&text.to_lowercase());
        let shown: Vec<PathBuf> = self
            .shown()
            .iter()
            .filter(|e| {
                let name = e.name.to_lowercase();
                name.starts_with(&self.typed)
            })
            .map(|e| e.path.clone())
            .collect();
        let mut chars = self.typed.chars();
        let first = chars.next();
        let repeated = first.is_some_and(|c| chars.all(|d| d == c));
        let pick = if repeated && self.typed.chars().count() > 1 && shown.is_empty() {
            // "ss": the next entry starting with "s" after the picked one.
            let c = first.unwrap_or_default().to_string();
            let same: Vec<PathBuf> = self
                .shown()
                .iter()
                .filter(|e| e.name.to_lowercase().starts_with(&c))
                .map(|e| e.path.clone())
                .collect();
            let at = same.iter().position(|p| Some(p) == self.selected.as_ref());
            match at {
                Some(i) => same.get((i + 1) % same.len()).cloned(),
                None => same.first().cloned(),
            }
        } else {
            shown.first().cloned()
        };
        if let Some(path) = pick {
            self.select(path);
            self.scroll_to = true;
        }
    }

    /// The arrow keys: the entry `by` places down (up when negative).
    pub fn step(&mut self, by: i32) {
        let shown: Vec<PathBuf> = self.shown().iter().map(|e| e.path.clone()).collect();
        if shown.is_empty() {
            return;
        }
        let at = shown.iter().position(|p| Some(p) == self.selected.as_ref());
        let next = match at {
            Some(i) => (i as i64 + by as i64).clamp(0, shown.len() as i64 - 1) as usize,
            None if by < 0 => shown.len() - 1,
            None => 0,
        };
        self.select(shown[next].clone());
        self.scroll_to = true;
    }

    /// The picked entry when it is a folder.
    fn selected_folder(&self) -> Option<PathBuf> {
        let path = self.selected.as_ref()?;
        self.entries
            .iter()
            .find(|e| &e.path == path && e.is_dir)
            .map(|e| e.path.clone())
    }

    /// The type changed: the name takes its extension.
    pub fn set_cdr(&mut self, cdr: bool) {
        self.cdr = cdr;
        self.name = self.file_name();
        self.replace = None;
    }

    /// The entries shown: folders, and files of the chosen type, folders
    /// first, sorted by the column chosen (#3858).
    pub fn shown(&self) -> Vec<&DirEntry> {
        let ext = format!(".{}", self.extension());
        let mut out: Vec<&DirEntry> = self
            .entries
            .iter()
            .filter(|e| e.is_dir || e.name.to_ascii_lowercase().ends_with(&ext))
            .collect();
        let (by, down) = self.sort;
        let kind = |e: &DirEntry| {
            Path::new(&e.name)
                .extension()
                .map(|x| x.to_string_lossy().to_lowercase())
                .unwrap_or_default()
        };
        out.sort_by(|a, b| {
            let key = match by {
                ListSort::Name => std::cmp::Ordering::Equal,
                ListSort::Modified => a.modified.cmp(&b.modified),
                ListSort::Type => kind(a).cmp(&kind(b)),
                ListSort::Size => a.size.cmp(&b.size),
            }
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
            b.is_dir
                .cmp(&a.is_dir)
                .then(if down { key.reverse() } else { key })
        });
        out
    }

    /// A click on a column's title: sorted by it, the other way round when
    /// it already was (#3858).
    pub fn sort_by(&mut self, by: ListSort) {
        self.sort = if self.sort.0 == by {
            (by, !self.sort.1)
        } else {
            (by, false)
        };
    }
}

/// "v22 (2020)" for the version lists: the file version and the release
/// that writes it.
pub fn version_label(version: u16) -> String {
    trf(
        "dialog.cdr_version_item",
        &[("v", &version.to_string()), ("name", release_name(version))],
    )
}

/// The release that saves files of `version` by default: numbers up to
/// 12, X3 to X8 for 13 to 18, then years (version 24 was saved by two
/// yearly releases).
pub fn release_name(version: u16) -> &'static str {
    match version {
        1 => "1",
        2 => "2",
        3 => "3",
        4 => "4",
        5 => "5",
        6 => "6",
        7 => "7",
        8 => "8",
        9 => "9",
        10 => "10",
        11 => "11",
        12 => "12",
        13 => "X3",
        14 => "X4",
        15 => "X5",
        16 => "X6",
        17 => "X7",
        18 => "X8",
        19 => "2017",
        20 => "2018",
        21 => "2019",
        22 => "2020",
        23 => "2021",
        24 => "2022/2023",
        25 => "2024",
        26 => "2025",
        27 => "2026",
        _ => "?",
    }
}

/// The `.tdraw` versions offered, newest first: the packed ones (#2849).
/// The plain files of 0.46 and older are not written any more (those
/// releases do not open the packed ones).
pub fn tdraw_version_choices() -> Vec<u32> {
    (tracedraw_core::document::PACKED_VERSION..=TDRAW_FORMAT_VERSION)
        .rev()
        .collect()
}

/// "v2 (TraceDraw 1.0)": the format version and the release that first
/// wrote it; just "v0" while it is the only one.
pub fn tdraw_version_label(version: u32) -> String {
    if TDRAW_FORMAT_VERSION == 0 {
        return format!("v{version}");
    }
    let release = TDRAW_RELEASES.get(version as usize).copied().unwrap_or("?");
    format!("v{version} (TraceDraw {release})")
}

/// The `.cdr` versions offered, newest first: every version saved, 27
/// down to 7.
pub fn version_choices() -> Vec<u16> {
    (tracedraw_cdr::write::CHECKED_SINCE..=tracedraw_cdr::write::NEWEST_VERSION)
        .rev()
        .collect()
}

impl App {
    /// File > Save As: the Save Drawing dialog.
    pub fn save_as_dialog(&mut self) {
        if self.settings.system_save_dialog && !files::WEB && !files::ANDROID {
            self.system_save_as();
            return;
        }
        self.dialog = crate::ui::dialogs::Dialog::SaveAs(SaveAsState::new(self));
    }

    /// Save As through the system's save dialog (#2965): the folder and
    /// name the Save Drawing dialog would offer, TraceDraw and CorelDRAW
    /// as the types (the drawing's own first), the versions the Options
    /// set; the system asks before replacing a file.
    fn system_save_as(&mut self) {
        let mut st = SaveAsState::new(self);
        let tdraw = ("TraceDraw (*.tdraw)", TDRAW);
        let cdr = ("CorelDRAW (*.cdr)", CDR);
        let (first, second) = if st.cdr { (cdr, tdraw) } else { (tdraw, cdr) };
        let mut d = files::Dialog::new()
            .add_filter(first.0, &[first.1])
            .add_filter(second.0, &[second.1])
            .set_file_name(st.file_name());
        if files::is_dir(&st.dir) {
            d = d.set_directory(st.dir.clone());
        }
        d.save_file(self, move |app, path| {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if ext == CDR || ext == TDRAW {
                st.cdr = ext == CDR;
            }
            if let Some(dir) = path.parent() {
                st.dir = dir.to_path_buf();
                st.dir_text = st.dir.display().to_string();
            }
            st.name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            // The system dialog asked about replacing already.
            st.package = false;
            if app.settings.system_save_options {
                // The version and the options of the type chosen, in a
                // short window (#5237).
                st.system_chosen = Some(st.target());
                app.dialog = crate::ui::dialogs::Dialog::SaveAs(st);
                return;
            }
            st.replace = Some(st.target());
            app.finish_save_as(&mut st);
        });
    }

    /// The type (and `.cdr` version) a drawing was saved as is where Save
    /// As starts the next time for a drawing without a file (#4195: a
    /// `.cdr` version chosen went back to the default each time).
    fn remember_save_type(&mut self, st: &SaveAsState) {
        if st.selected_only && st.has_selection {
            return;
        }
        self.settings.formats.save_new_as_cdr = st.cdr;
        if st.cdr {
            self.settings.formats.cdr_version = st.version;
        }
        // Each format keeps the options it was saved with (#5334).
        let f = &mut self.settings.formats;
        if f.remember_save_options {
            if st.cdr {
                f.saved_cdr_options = Some((st.embed_profile, st.embed_fonts));
            } else {
                f.saved_tdraw_options = Some((st.tdraw_embed_fonts, st.tdraw_version));
            }
        }
    }

    /// The dialog's Save: check the name and the folder, ask before
    /// replacing a file, keep the properties, then write. True when the
    /// dialog is done.
    pub fn finish_save_as(&mut self, st: &mut SaveAsState) -> bool {
        let stem_empty = st
            .file_name()
            .strip_suffix(&format!(".{}", st.extension()))
            .is_none_or(|s| s.trim().is_empty());
        if stem_empty {
            st.note = Some(tr("dialog.need_file_name"));
            return false;
        }
        // A folder typed in the path bar counts without Enter: Save
        // writes where the bar says (#900).
        if !files::WEB && !files::ANDROID {
            let typed = PathBuf::from(st.dir_text.trim());
            if st.dir_text.trim() != st.dir.display().to_string() && !st.dir_text.trim().is_empty()
            {
                if files::is_dir(&typed) {
                    st.open_dir(typed);
                } else {
                    st.note = Some(tr("dialog.no_such_folder"));
                    return false;
                }
            }
            if !files::is_dir(&st.dir) {
                st.note = Some(tr("dialog.no_such_folder"));
                return false;
            }
        }
        // On Android the system's picker chooses the place (and asks
        // about replacing): the drawing is written when it answers, on
        // a later frame, with the name and type chosen here.
        if files::ANDROID {
            self.apply_save_as_properties(st);
            self.remember_save_type(st);
            let cdr = st.cdr;
            let version = st.version;
            let (embed_profile, embed_fonts) = (st.embed_profile, st.embed_fonts);
            let (tdraw_embed_fonts, tdraw_version) = (st.tdraw_embed_fonts, st.tdraw_version);
            let selected_only = st.selected_only && st.has_selection;
            files::Dialog::new()
                .add_filter(st.extension().to_uppercase(), &[st.extension()])
                .set_file_name(st.file_name())
                .save_file(self, move |app, path| {
                    if selected_only {
                        app.cdr_embed_profile = embed_profile;
                        app.cdr_embed_fonts = embed_fonts;
                        app.tdraw_embed_fonts = tdraw_embed_fonts;
                        app.save_selection_to(path, cdr.then_some(version), tdraw_version);
                    } else if cdr {
                        app.cdr_embed_profile = embed_profile;
                        app.cdr_embed_fonts = embed_fonts;
                        app.save_cdr_to(path, version);
                    } else {
                        app.tdraw_embed_fonts = tdraw_embed_fonts;
                        app.tdraw_version = Some(tdraw_version);
                        app.save_to_showing_progress(path);
                    }
                });
            return true;
        }
        let path = st.target();
        // The file the drawing was opened from (a `.cdr`, say) is the one
        // Save writes back to: the dialog already showed it, so it is not
        // asked about again (#3618).
        let own = self.file.is_none()
            && self
                .opened_from
                .as_deref()
                .is_some_and(|f| files::same_path(&files::canonical(&path), f));
        let chosen = st.system_chosen.as_ref() == Some(&path);
        if files::exists(&path) && !own && !chosen && st.replace.as_ref() != Some(&path) {
            st.replace = Some(path);
            return false;
        }
        self.apply_save_as_properties(st);
        self.remember_save_type(st);
        if !files::WEB {
            self.settings.last_dir = Some(st.dir.clone());
        }
        if st.selected_only && st.has_selection {
            self.cdr_embed_profile = st.embed_profile;
            self.cdr_embed_fonts = st.embed_fonts;
            self.tdraw_embed_fonts = st.tdraw_embed_fonts;
            self.save_selection_to(path, st.cdr.then_some(st.version), st.tdraw_version);
        } else if st.cdr {
            self.cdr_embed_profile = st.embed_profile;
            self.cdr_embed_fonts = st.embed_fonts;
            self.save_cdr_to(path, st.version);
        } else {
            self.tdraw_embed_fonts = st.tdraw_embed_fonts;
            self.tdraw_version = Some(st.tdraw_version);
            if st.packaged() {
                self.save_package(path, st.package_pdf);
            } else {
                self.save_to_showing_progress(path);
            }
        }
        true
    }

    /// The properties of the Save Drawing dialog go with the file (one
    /// undo step each).
    fn apply_save_as_properties(&mut self, st: &SaveAsState) {
        if st.title.trim() != self.doc().title {
            self.run(Command::SetTitle {
                title: st.title.trim().to_string(),
            });
        }
        let md = &self.doc().metadata;
        if md.subject != st.subject || md.rating != st.rating {
            let mut metadata = md.clone();
            metadata.subject = st.subject.clone();
            metadata.rating = st.rating.min(5);
            self.run(Command::SetMetadata { metadata });
        }
    }
}

/// The drawing with only the objects `selected` names (#2195): each on
/// its own page and layer, where it is and in its order; an object
/// selected inside a group comes out of it, where the page has it. Pages
/// left with nothing are dropped (at least one stays); master layers keep
/// only what is selected on them. Everything else (styles, symbols,
/// palette, inks, profile, properties) stays.
pub fn selection_save_document(
    doc: &tracedraw_core::Document,
    selected: &[tracedraw_core::ShapeId],
) -> tracedraw_core::Document {
    use std::collections::{HashMap, HashSet};
    use tracedraw_core::{Layer, ShapeId};
    let wanted: HashSet<ShapeId> = selected.iter().copied().collect();
    // Objects selected inside a group, under the group on its layer.
    let mut inside: HashMap<ShapeId, Vec<ShapeId>> = HashMap::new();
    for id in selected {
        let up = doc.ancestors(*id);
        if up.iter().any(|a| wanted.contains(a)) {
            continue;
        }
        if let Some(top) = up.first() {
            inside.entry(*top).or_default().push(*id);
        }
    }
    let keep = |layer: &mut Layer| {
        let shapes = std::mem::take(&mut layer.shapes);
        for s in shapes {
            if wanted.contains(&s.id) {
                layer.shapes.push(s);
            } else if let Some(ids) = inside.get(&s.id) {
                layer
                    .shapes
                    .extend(ids.iter().filter_map(|id| doc.shape_on_page(*id)));
            }
        }
    };
    let mut out = doc.clone();
    for page in &mut out.pages {
        page.layers.iter_mut().for_each(keep);
    }
    out.master.iter_mut().for_each(keep);
    let master_has = out.master.iter().any(|l| !l.shapes.is_empty());
    if !master_has && out.pages.len() > 1 {
        let first_with = out
            .pages
            .iter()
            .position(|p| p.layers.iter().any(|l| !l.shapes.is_empty()))
            .unwrap_or(0);
        let mut i = 0;
        out.pages.retain(|p| {
            let k = i == first_with || p.layers.iter().any(|l| !l.shapes.is_empty());
            i += 1;
            k
        });
    }
    out.saved_view = None;
    out.selection_groups.clear();
    out
}

impl App {
    /// Save As with Selected only (#2195): the selected objects go to
    /// `path` (`.cdr` in `cdr_version` when given, else `.tdraw`), and the
    /// drawing open keeps its own file and stays unsaved as it was.
    pub fn save_selection_to(
        &mut self,
        path: PathBuf,
        cdr_version: Option<u16>,
        tdraw_version: u32,
    ) {
        self.note_recorded_line(&crate::scripting::save_script_line(&path, true));
        let doc = selection_save_document(self.engine.document(), &self.selection);
        let result = match cdr_version {
            Some(version) => {
                let mut doc = doc;
                if !self.cdr_embed_profile {
                    doc.cmyk_profile = None;
                } else if doc.cmyk_profile.is_none() {
                    doc.cmyk_profile = self.settings_cmyk_profile();
                }
                let mut previews = crate::app::cdr_previews(&doc);
                previews.embed_fonts = self.cdr_embed_fonts;
                let bytes = tracedraw_cdr::write::document_to_cdr_version_with(
                    &doc,
                    crate::app::writable_cdr_version(version),
                    &previews,
                );
                files::write(&path, bytes).map_err(|e| e.to_string())
            }
            None => {
                let fonts = tracedraw_text::fonts();
                let carried = fonts.with_carried_fonts(&doc);
                let doc = if self.tdraw_embed_fonts {
                    fonts.with_embedded_fonts(&carried)
                } else {
                    std::borrow::Cow::Borrowed(&*carried)
                };
                files::write_with(&path, |w| {
                    crate::thumbnails::write_saved(&doc, w, tdraw_version)
                })
                .map_err(|e| e.to_string())
            }
        };
        self.status = match result {
            Ok(()) => trf(
                "status.saved_selection",
                &[("p", &path.display().to_string())],
            ),
            Err(e) => trf("status.save_failed", &[("e", &e)]),
        };
    }
}

/// The shortcut's name.
fn place_name(place: Place, path: &Path) -> String {
    match place {
        Place::Home => tr("dialog.place_home"),
        Place::Desktop => tr("dialog.place_desktop"),
        Place::Documents => tr("dialog.place_documents"),
        Place::Downloads => tr("dialog.place_downloads"),
        Place::Pictures => tr("dialog.place_pictures"),
        Place::Root => path.display().to_string(),
        Place::Drive => files::drive_name(path),
        Place::Cloud => path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| path.display().to_string()),
    }
}

/// The note under Embed fonts naming the families the `.cdr` file will
/// not carry and why ("Not embedded: Raj 50 (its licence forbids
/// embedding)"); none when every face may be embedded (#1219).
pub fn fonts_left_out_text(left_out: &[(String, tracedraw_cdr::write::LeftOut)]) -> Option<String> {
    if left_out.is_empty() {
        return None;
    }
    let fonts: Vec<String> = left_out
        .iter()
        .map(|(family, why)| {
            let key = match why {
                tracedraw_cdr::write::LeftOut::Licence => "dialog.embed_font_licence",
                tracedraw_cdr::write::LeftOut::NoFile => "dialog.embed_font_no_file",
            };
            trf(key, &[("font", family)])
        })
        .collect();
    Some(trf(
        "dialog.embed_fonts_left_out",
        &[("fonts", &fonts.join(", "))],
    ))
}

/// A size as the list shows it: KB from 1 KB, MB from 1 MB.
pub fn size_text(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{} KB", bytes.div_ceil(1024))
    }
}

pub fn dialog(app: &mut App, ctx: &Context, st: &mut SaveAsState, close: &mut bool) {
    if let Some(dir) = files::take_picked("save-as-folder") {
        st.open_dir(dir);
    }
    window(ctx, tr("dialog.save_drawing")).show(ctx, |ui| {
        ui.set_width(WIDTH);
        ui.set_max_width(WIDTH);
        // No folders in a browser (a download) or on Android (the
        // system's picker chooses the place when Save is pressed).
        if !files::WEB && !files::ANDROID && st.system_chosen.is_none() {
            folder_bar(ui, st);
            ui.add_space(4.0);
            // The shortcuts and the list keep a fixed height (a vertical
            // separator would take all there is).
            ui.allocate_ui(egui::vec2(WIDTH, LIST_H), |ui| {
                ui.set_min_height(LIST_H);
                ui.set_max_height(LIST_H);
                ui.horizontal_top(|ui| {
                    places(ui, st, &app.settings.context_menus);
                    ui.separator();
                    listing(ui, st, &app.settings.context_menus);
                });
            });
            ui.add_space(6.0);
        }
        // Bookmarks made or removed here are kept at once (#1391).
        if st.bookmarks != app.settings.folder_bookmarks {
            app.settings.folder_bookmarks = st.bookmarks.clone();
        }
        fields(ui, st);
        if let Some(note) = &st.note {
            ui.label(RichText::new(note.as_str()).color(ERROR));
        }
        if files::WEB {
            ui.label(RichText::new(tr("dialog.download_hint")).color(Tokens::text_dim()));
        }
        if files::ANDROID {
            ui.label(RichText::new(tr("dialog.android_save_hint")).color(Tokens::text_dim()));
        }
        ui.add_space(6.0);
        if let Some(path) = st.replace.clone() {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            ui.label(trf("dialog.replace_question", &[("name", &name)]));
            let replace = tr("dialog.replace");
            let cancel = tr("dialog.cancel");
            match crate::ui::chrome::button_row(ui, &[&replace, &cancel], false) {
                Some(0) => {
                    if app.finish_save_as(st) {
                        *close = true;
                    }
                }
                Some(_) => st.replace = None,
                None => {}
            }
            return;
        }
        let save = tr("dialog.save");
        let cancel = tr("dialog.cancel");
        match crate::ui::chrome::button_row(ui, &[&save, &cancel], false) {
            Some(0) => {
                if app.finish_save_as(st) {
                    *close = true;
                }
            }
            Some(_) => *close = true,
            None => {
                if enter_pressed(ui) && app.finish_save_as(st) {
                    *close = true;
                }
            }
        }
    });
}

/// Up, the path bar and New folder.
fn folder_bar(ui: &mut Ui, st: &mut SaveAsState) {
    ui.horizontal(|ui| {
        let up = st.dir.parent().map(Path::to_path_buf);
        let resp = ui
            .add_enabled(
                up.is_some(),
                egui::Button::new("  ").min_size(egui::vec2(24.0, 20.0)),
            )
            .rich_tip(tr("dialog.up_folder"));
        // An arrow pointing up.
        let c = resp.rect.center();
        let colour = if up.is_some() {
            Tokens::icon()
        } else {
            Tokens::text_dim()
        };
        let stroke = egui::Stroke::new(1.5, colour);
        ui.painter().line_segment(
            [c + egui::vec2(0.0, 5.0), c + egui::vec2(0.0, -5.0)],
            stroke,
        );
        ui.painter().line_segment(
            [c + egui::vec2(-4.0, -1.0), c + egui::vec2(0.0, -5.0)],
            stroke,
        );
        ui.painter().line_segment(
            [c + egui::vec2(4.0, -1.0), c + egui::vec2(0.0, -5.0)],
            stroke,
        );
        if resp.clicked() {
            if let Some(up) = up {
                st.open_dir(up);
            }
        }
        // Room at the right for New folder and Browse.
        let width = ui.available_width() - 220.0;
        let bar = ui.add(
            egui::TextEdit::singleline(&mut st.dir_text)
                .id(egui::Id::new("save_as_path"))
                .desired_width(width.max(200.0)),
        );
        if bar.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            let typed = PathBuf::from(st.dir_text.trim());
            if files::is_dir(&typed) {
                st.open_dir(typed);
            } else {
                st.note = Some(tr("dialog.no_such_folder"));
            }
        }
        if ui.ibutton("dialog.new_folder").clicked() {
            st.new_folder();
        }
        // The system's own folder window, for the places only it knows
        // (Windows libraries, Quick access, cloud folders, #3416).
        if let files::FolderAction::PickFolder(token) = files::FolderUse::SaveDrawing.action() {
            if ui
                .ibutton("options.browse")
                .rich_tip(tr("options.browse_tip"))
                .clicked()
            {
                files::pick_folder_into(token, Some(&st.dir), "save-as-folder");
            }
        }
    });
}

/// The shortcuts down the left, scrolling when they are many: the
/// folders and roots, then Drives (mounted drives, memory cards, network
/// shares), Bookmarks (the desktop's, then those made here with a right
/// click on a folder, which a right click removes) and Recent (#1391).
fn places(
    ui: &mut Ui,
    st: &mut SaveAsState,
    context_menu_prefs: &crate::ui::context_menus::Preferences,
) {
    let mut open: Option<PathBuf> = None;
    let mut unbookmark: Option<PathBuf> = None;
    ui.vertical(|ui| {
        ui.set_width(PLACES_W);
        egui::ScrollArea::vertical()
            .id_salt("save_as_places")
            .max_height(LIST_H)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let row = |ui: &mut Ui, name: String, path: &Path| {
                    let r = ui
                        .add(egui::Button::selectable(st.dir == path, name).truncate())
                        .rich_tip(path.display().to_string());
                    r
                };
                let heading = |ui: &mut Ui, key: &str| {
                    ui.add_space(6.0);
                    ui.label(RichText::new(tr(key)).small().weak());
                };
                for (place, path) in st.places.iter().filter(|(p, _)| *p != Place::Drive) {
                    if row(ui, place_name(*place, path), path).clicked() {
                        open = Some(path.clone());
                    }
                }
                let drives: Vec<&PathBuf> = st
                    .places
                    .iter()
                    .filter(|(p, _)| *p == Place::Drive)
                    .map(|(_, d)| d)
                    .collect();
                if !drives.is_empty() {
                    heading(ui, "dialog.places_drives");
                    for path in drives {
                        if row(ui, files::drive_name(path), path).clicked() {
                            open = Some(path.clone());
                        }
                    }
                }
                let own = st.bookmarks.iter().filter(|p| files::is_dir(p));
                if !st.desktop_bookmarks.is_empty() || own.clone().next().is_some() {
                    heading(ui, "dialog.places_bookmarks");
                    for (name, path) in &st.desktop_bookmarks {
                        if row(ui, name.clone(), path).clicked() {
                            open = Some(path.clone());
                        }
                    }
                    for path in own {
                        let r = row(ui, files::drive_name(path), path);
                        if r.clicked() {
                            open = Some(path.clone());
                        }
                        crate::ui::context_menus::filter_popup(
                            egui::Popup::context_menu(&r),
                            context_menu_prefs,
                            "save_bookmark",
                        )
                        .show(|ui| {
                            let _menu = crate::ui::context_menus::Scope::new(
                                context_menu_prefs,
                                "save_bookmark",
                            );
                            if crate::ui::context_menus::show_item(ui, "dialog.remove_bookmark")
                                && ui.ibutton("dialog.remove_bookmark").clicked()
                            {
                                unbookmark = Some(path.clone());
                                ui.close();
                            }
                        });
                    }
                }
                if !st.recent.is_empty() {
                    heading(ui, "dialog.places_recent");
                    for path in &st.recent {
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| path.display().to_string());
                        if row(ui, name, path).clicked() {
                            open = Some(path.clone());
                        }
                    }
                }
            });
    });
    if let Some(path) = unbookmark {
        st.bookmarks.retain(|p| *p != path);
    }
    if let Some(path) = open {
        st.open_dir(path);
    }
}

/// Only operations offered for this file or folder keep its popup open.
fn filter_save_entry_popup<'a>(
    popup: egui::Popup<'a>,
    preferences: &crate::ui::context_menus::Preferences,
    directory: bool,
    bookmarked: bool,
) -> egui::Popup<'a> {
    let visible = preferences.is_visible("save_entry", "dialog.rename_entry")
        || directory
            && (preferences.is_visible("save_entry", "dialog.open_entry")
                || !bookmarked && preferences.is_visible("save_entry", "dialog.add_bookmark"));
    if crate::ui::menus::invoke::active() || visible {
        popup
    } else {
        egui::Popup::close_id(popup.ctx(), popup.get_id());
        popup.open(false)
    }
}

/// The folder's contents: a click picks an entry (a file's name becomes
/// the name), a double click on a folder opens it, a right click offers
/// Open and Rename. With the list picked, letters jump to entries, F2
/// renames, Enter opens a folder and the arrows move.
fn listing(
    ui: &mut Ui,
    st: &mut SaveAsState,
    context_menu_prefs: &crate::ui::context_menus::Preferences,
) {
    let tz = jiff::tz::TimeZone::system();
    let mut open: Option<PathBuf> = None;
    let mut pick: Option<PathBuf> = None;
    let mut rename: Option<PathBuf> = None;
    let mut rename_done: Option<bool> = None;
    let mut bookmark: Option<PathBuf> = None;
    list_keys(ui, st, &mut open, &mut rename);
    // The name column's share of the list: the rest is the date, type
    // and size columns (#4404).
    let name_w = (ui.available_width() - NAME_REST_W).max(140.0);
    ui.vertical(|ui| {
        egui::ScrollArea::vertical()
            .id_salt("save_as_list")
            .max_height(LIST_H)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Grid::new("save_as_grid")
                    .num_columns(4)
                    .striped(true)
                    .spacing([16.0, 4.0])
                    .show(ui, |ui| {
                        // A click on a title sorts by its column (#3858).
                        for (head, by) in [
                            ("dialog.col_name", ListSort::Name),
                            ("dialog.col_modified", ListSort::Modified),
                            ("dialog.col_type", ListSort::Type),
                            ("dialog.col_size", ListSort::Size),
                        ] {
                            let r = ui.add(
                                egui::Label::new(RichText::new(tr(head)).color(Tokens::text_dim()))
                                    .sense(Sense::click()),
                            );
                            if st.sort.0 == by {
                                // A small triangle after the title: up or down.
                                let c = egui::pos2(r.rect.right() + 7.0, r.rect.center().y);
                                let d = if st.sort.1 { 1.0 } else { -1.0 } * 3.0;
                                ui.painter().add(egui::Shape::convex_polygon(
                                    vec![
                                        egui::pos2(c.x - 3.5, c.y - d),
                                        egui::pos2(c.x + 3.5, c.y - d),
                                        egui::pos2(c.x, c.y + d),
                                    ],
                                    Tokens::text_dim(),
                                    egui::Stroke::NONE,
                                ));
                            }
                            if r.clicked() {
                                st.sort_by(by);
                            }
                        }
                        ui.end_row();
                        let picked = st.selected.clone();
                        let name = st.name.clone();
                        let entries: Vec<DirEntry> = st.shown().into_iter().cloned().collect();
                        for e in &entries {
                            let selected = picked.as_ref() == Some(&e.path)
                                || (picked.is_none() && !e.is_dir && e.name == name);
                            let editing = st
                                .renaming
                                .as_mut()
                                .filter(|(path, _)| path == &e.path)
                                .map(|(_, typed)| typed);
                            if let Some(typed) = editing {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    entry_icon(ui, e.is_dir);
                                    let field = ui.add(
                                        egui::TextEdit::singleline(typed)
                                            .id(egui::Id::new("save_as_rename"))
                                            .desired_width(220.0),
                                    );
                                    if !field.has_focus() && !field.lost_focus() {
                                        field.request_focus();
                                        field.scroll_to_me(None);
                                    }
                                    if field.lost_focus() {
                                        let cancel = ui.input(|i| i.key_pressed(egui::Key::Escape));
                                        rename_done = Some(!cancel);
                                    }
                                });
                            } else {
                                let r = ui
                                    .horizontal(|ui| {
                                        // A long name is cut with an ellipsis
                                        // and shown whole in its tip: it
                                        // widened the dialog past the screen,
                                        // Save out of reach (#4404).
                                        ui.set_max_width(name_w);
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        entry_icon(ui, e.is_dir);
                                        // Each Hebrew or Arabic word in typed
                                        // order: the shaper lays its letters
                                        // out from right to left (#6476).
                                        let shown = tracedraw_text::seen_word_order(&e.name)
                                            .unwrap_or_else(|| e.name.clone());
                                        ui.add(
                                            egui::Button::selectable(selected, shown.clone())
                                                .truncate(),
                                        )
                                        .rich_tip(shown)
                                    })
                                    .inner;
                                if selected && st.scroll_to {
                                    r.scroll_to_me(None);
                                }
                                if r.double_clicked() && e.is_dir {
                                    open = Some(e.path.clone());
                                } else if r.clicked() || r.secondary_clicked() {
                                    pick = Some(e.path.clone());
                                }
                                filter_save_entry_popup(
                                    egui::Popup::context_menu(&r),
                                    context_menu_prefs,
                                    e.is_dir,
                                    st.bookmarks.contains(&e.path),
                                )
                                .show(|ui| {
                                    let _menu = crate::ui::context_menus::Scope::new(
                                        context_menu_prefs,
                                        "save_entry",
                                    );
                                    crate::ui::context_menu_filter::ordered_menu! { ui;
                                        "dialog.open_entry" => {
                                            if e.is_dir
                                                && crate::ui::context_menus::show_item(
                                                    ui,
                                                    "dialog.open_entry",
                                                )
                                                && ui.ibutton("dialog.open_entry").clicked()
                                            {
                                                open = Some(e.path.clone());
                                                ui.close();
                                            }
                                        },
                                        "dialog.rename_entry" => {
                                            if crate::ui::context_menus::show_item(
                                                ui,
                                                "dialog.rename_entry",
                                            ) && ui.ibutton("dialog.rename_entry").clicked()
                                            {
                                                rename = Some(e.path.clone());
                                                ui.close();
                                            }
                                        },
                                        "dialog.add_bookmark" => {
                                            if e.is_dir
                                                && !st.bookmarks.contains(&e.path)
                                                && crate::ui::context_menus::show_item(
                                                    ui,
                                                    "dialog.add_bookmark",
                                                )
                                                && ui.ibutton("dialog.add_bookmark").clicked()
                                            {
                                                bookmark = Some(e.path.clone());
                                                ui.close();
                                            }
                                        }
                                    }
                                });
                            }
                            ui.label(
                                e.modified
                                    .map(|s| crate::time_tracker::date_time(s, &tz))
                                    .unwrap_or_default(),
                            );
                            ui.label(if e.is_dir {
                                tr("dialog.file_folder")
                            } else {
                                let ext = Path::new(&e.name)
                                    .extension()
                                    .map(|x| x.to_string_lossy().to_uppercase())
                                    .unwrap_or_default();
                                trf("dialog.file_of_type", &[("ext", &ext)])
                            });
                            ui.label(if e.is_dir {
                                String::new()
                            } else {
                                size_text(e.size)
                            });
                            ui.end_row();
                        }
                    });
            });
    });
    st.scroll_to = false;
    match rename_done {
        Some(true) => {
            // The Enter that ends a rename does not also save.
            ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
            st.finish_rename();
        }
        Some(false) => st.renaming = None,
        None => {}
    }
    if let Some(path) = pick {
        st.list_keys = true;
        st.select(path);
    }
    if let Some(path) = rename {
        st.list_keys = true;
        st.start_rename(path);
    }
    if let Some(dir) = bookmark {
        st.bookmarks.push(dir);
    }
    if let Some(dir) = open {
        st.list_keys = true;
        st.open_dir(dir);
    }
}

/// The keys of the list, while it is picked and no field takes typing.
fn list_keys(
    ui: &mut Ui,
    st: &mut SaveAsState,
    open: &mut Option<PathBuf>,
    rename: &mut Option<PathBuf>,
) {
    if st.renaming.is_some() {
        return;
    }
    if ui.ctx().egui_wants_keyboard_input() {
        // Typing in the name or the path bar hands the keys back.
        st.list_keys = false;
        return;
    }
    if !st.list_keys {
        return;
    }
    let now = ui.input(|i| i.time);
    let (text, f2, down, up) = ui.input(|i| {
        let text: String = i
            .events
            .iter()
            .filter_map(|e| match e {
                egui::Event::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        (
            text,
            i.key_pressed(egui::Key::F2),
            i.key_pressed(egui::Key::ArrowDown),
            i.key_pressed(egui::Key::ArrowUp),
        )
    });
    let text = text.trim();
    if !text.is_empty() {
        st.type_ahead(text, now);
    }
    if down {
        st.step(1);
    }
    if up {
        st.step(-1);
    }
    if f2 {
        if let Some(path) = st.selected.clone() {
            *rename = Some(path);
        }
    }
    if let Some(dir) = st.selected_folder() {
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)) {
            *open = Some(dir);
        }
    }
}

/// A small folder (a tab over a box), or a page with a folded corner.
fn entry_icon(ui: &mut Ui, folder: bool) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
    let p = ui.painter();
    let stroke = egui::Stroke::new(1.0, Tokens::icon());
    if folder {
        let fill = egui::Color32::from_rgb(0xF3, 0xC6, 0x5F);
        let body = egui::Rect::from_min_max(
            rect.min + egui::vec2(1.0, 4.0),
            rect.max - egui::vec2(1.0, 2.0),
        );
        let tab = egui::Rect::from_min_size(rect.min + egui::vec2(1.0, 2.0), egui::vec2(5.0, 3.0));
        p.rect_filled(tab, 1.0, fill);
        p.rect_filled(body, 1.0, fill);
        p.rect_stroke(body, 1.0, stroke, egui::StrokeKind::Inside);
    } else {
        let page = egui::Rect::from_min_max(
            rect.min + egui::vec2(3.0, 1.0),
            rect.max - egui::vec2(3.0, 1.0),
        );
        p.rect_filled(page, 0.0, egui::Color32::WHITE);
        p.rect_stroke(page, 0.0, stroke, egui::StrokeKind::Inside);
        let corner = page.right_top();
        p.line_segment(
            [
                corner + egui::vec2(-3.0, 0.0),
                corner + egui::vec2(-3.0, 3.0),
            ],
            stroke,
        );
        p.line_segment(
            [
                corner + egui::vec2(-3.0, 3.0),
                corner + egui::vec2(0.0, 3.0),
            ],
            stroke,
        );
    }
}

/// A one-line field for a file name in any script.
fn name_edit(ui: &mut Ui, text: &mut String, id: egui::Id, width: f32) -> egui::Response {
    super::name_field::edit(ui, text, id, width)
}

/// [`name_edit`] filling `rect`, as the other fields of a drawn dialog
/// (the New Document name, #3885).
pub fn name_edit_at(ui: &mut Ui, rect: egui::Rect, text: &mut String, id: egui::Id) -> egui::Response {
    super::name_field::edit_at(ui, rect, text, id)
}

/// File name, type, version and the document's properties.
fn fields(ui: &mut Ui, st: &mut SaveAsState) {
    grid("save_as_fields").show(ui, |ui| {
        row_label(ui, &tr("dialog.file_name"));
        let id = egui::Id::new("save_as_name");
        let name = name_edit(ui, &mut st.name, id, WIDTH - 140.0);
        if name.changed() {
            st.replace = None;
            st.note = None;
        }
        ui.end_row();
        row_label(ui, &tr("dialog.save_as_type"));
        let mut cdr = st.cdr;
        if combo(
            ui,
            "save_as_type",
            &mut cdr,
            &[false, true],
            |cdr| {
                if cdr {
                    tr("file.cdr_files")
                } else {
                    "TraceDraw (*.tdraw)".to_string()
                }
            },
            260.0,
        ) {
            st.set_cdr(cdr);
        }
        ui.end_row();
        // With one .tdraw format version there is nothing to choose or to
        // tell: the row stays, empty, so the dialog keeps its size.
        let one_tdraw = !st.cdr && tdraw_version_choices().len() == 1;
        if one_tdraw {
            ui.label("");
        } else {
            row_label(ui, &tr("dialog.cdr_version"));
        }
        ui.horizontal(|ui| {
            if st.cdr {
                combo(
                    ui,
                    "save_as_version",
                    &mut st.version,
                    &version_choices(),
                    version_label,
                    260.0,
                );
            } else if !one_tdraw {
                combo(
                    ui,
                    "save_as_tdraw_version",
                    &mut st.tdraw_version,
                    &tdraw_version_choices(),
                    tdraw_version_label,
                    260.0,
                );
            }
        });
        ui.end_row();
        // Only the selected objects go into the file (#2195).
        ui.label("");
        ui.add_enabled(
            st.has_selection,
            egui::Checkbox::new(&mut st.selected_only, tr("dialog.save_selected_only")),
        )
        .rich_tip(tr("dialog.save_selected_only_tip"))
        .rich_disabled_tip(tr("dialog.save_selected_only_none"));
        ui.end_row();
        if st.cdr {
            // Profiles are stored in the package of version 16 and later.
            let can = st.version >= 16;
            ui.label("");
            ui.horizontal(|ui| {
                ui.add_enabled_ui(can, |ui| {
                    let text = match &st.profile {
                        Some((_, size)) => trf(
                            "dialog.embed_color_profile",
                            &[("size", &size_text(*size as u64))],
                        ),
                        None => tr("dialog.embed_color_profile_none"),
                    };
                    let mut on = st.embed_profile && can;
                    if ui.checkbox(&mut on, text).changed() {
                        st.embed_profile = on;
                    }
                });
                let name = st
                    .profile
                    .as_ref()
                    .map(|(n, _)| n.clone())
                    .unwrap_or_else(|| tr("dialog.color_profile_missing"));
                ui.label(
                    RichText::new(trf("dialog.color_profile", &[("name", &name)]))
                        .color(Tokens::text_dim()),
                );
                ui.add_space(16.0);
                // Fonts are stored in the package of version 16 and later.
                let can = st.version >= 16;
                ui.add_enabled_ui(can, |ui| {
                    let text = if st.fonts_size > 0 {
                        trf(
                            "dialog.embed_fonts_size",
                            &[("size", &size_text(st.fonts_size))],
                        )
                    } else {
                        tr("dialog.embed_fonts")
                    };
                    let mut on = st.embed_fonts && can;
                    if ui
                        .checkbox(&mut on, text)
                        .rich_disabled_tip(tr("dialog.embed_fonts_later"))
                        .changed()
                    {
                        st.embed_fonts = on;
                    }
                    // The fonts the file will not carry, and why, so a
                    // box without a size is not a mystery (#1219).
                    if let Some(note) = fonts_left_out_text(&st.fonts_left_out) {
                        ui.label(RichText::new(note).small().color(Tokens::text_dim()));
                    }
                });
            });
            ui.end_row();
        } else {
            // The installed fonts the text uses go into the file, where
            // their licence allows it (fonts that came with a drawing go
            // either way).
            let can = st.tdraw_fonts_size > 0;
            ui.label("");
            ui.add_enabled_ui(can, |ui| {
                let text = if can {
                    trf(
                        "dialog.embed_fonts_size",
                        &[("size", &size_text(st.tdraw_fonts_size))],
                    )
                } else {
                    tr("dialog.embed_fonts")
                };
                let mut on = st.tdraw_embed_fonts && can;
                if ui
                    .checkbox(&mut on, text)
                    .rich_disabled_tip(tr("dialog.embed_fonts_none"))
                    .changed()
                {
                    st.tdraw_embed_fonts = on;
                }
            });
            ui.end_row();
            // Package (#852): a folder of the drawing's name with its
            // pictures and fonts; folders are a desktop thing.
            // On Android it is greyed with the reason: a package there
            // is one zip file, made by File > Package (#1401).
            if !files::WEB {
                ui.label("");
                ui.horizontal(|ui| {
                    if files::ANDROID {
                        st.package = false;
                    }
                    ui.add_enabled(
                        !files::ANDROID && !st.selected_only,
                        egui::Checkbox::new(&mut st.package, tr("dialog.save_package")),
                    )
                    .rich_tip(tr("dialog.save_package_tip"))
                    .rich_disabled_tip(tr("dialog.save_package_android"));
                    ui.add_enabled_ui(st.package, |ui| {
                        ui.checkbox(&mut st.package_pdf, tr("package.pdf"));
                    });
                });
                ui.end_row();
            }
        }
        row_label(ui, &tr("dialog.title"));
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut st.title).desired_width(220.0));
            ui.label(tr("dialog.subject"));
            ui.add(egui::TextEdit::singleline(&mut st.subject).desired_width(200.0));
            ui.label(tr("dialog.rating"));
            for i in 1..=5u8 {
                let colour = if st.rating >= i {
                    egui::Color32::from_rgb(0xE8, 0xA3, 0x17)
                } else {
                    egui::Color32::from_gray(0xC0)
                };
                let star = egui::RichText::new("\u{2605}").color(colour).size(15.0);
                if ui
                    .add(egui::Label::new(star).sense(egui::Sense::click()))
                    .clicked()
                {
                    st.rating = if st.rating == i { i - 1 } else { i };
                }
            }
        });
        ui.end_row();
    });
}

#[cfg(test)]
mod conditional_entry_popup_tests {
    use super::*;

    fn popup_drawn(
        preferences: &crate::ui::context_menus::Preferences,
        directory: bool,
        bookmarked: bool,
    ) -> bool {
        let context = crate::theme::ui_context();
        let id = egui::Id::new("conditional_save_entry_popup");
        egui::Popup::open_id(&context, id);
        let mut drawn = false;
        let mut output = context.run_ui(Default::default(), |ui| {
            let popup = egui::Popup::new(
                id,
                context.clone(),
                egui::PopupAnchor::Position(egui::pos2(20.0, 20.0)),
                ui.layer_id(),
            )
            .open_memory(None);
            drawn = filter_save_entry_popup(popup, preferences, directory, bookmarked)
                .show(|ui| {
                    let _ = ui.add_enabled(false, egui::Button::new("Visible row"));
                })
                .is_some();
        });
        output.textures_delta.clear();
        assert_eq!(egui::Popup::is_id_open(&context, id), drawn);
        drawn
    }

    #[test]
    fn hidden_rename_does_not_leave_directory_only_actions_in_a_file_popup() {
        let mut preferences = crate::ui::context_menus::Preferences::default();
        assert!(popup_drawn(&preferences, false, false));
        preferences.set_visible("save_entry", "dialog.rename_entry", false);
        assert!(!popup_drawn(&preferences, false, false));
        assert!(popup_drawn(&preferences, true, false));
        preferences.set_visible("save_entry", "dialog.open_entry", false);
        assert!(popup_drawn(&preferences, true, false));
        assert!(!popup_drawn(&preferences, true, true));
        preferences.set_visible("save_entry", "dialog.add_bookmark", false);
        assert!(!popup_drawn(&preferences, true, false));
        preferences.set_visible("save_entry", "dialog.rename_entry", true);
        assert!(popup_drawn(&preferences, false, false));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::dialogs::Dialog;
    use egui::{vec2, Pos2, Rect};
    use tracedraw_core::document::ShapeKind;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tracedraw-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    /// Draw the open dialog for a frame, pressing Enter when `enter`.
    fn frame(ctx: &Context, app: &mut App, enter: bool) {
        let keys = if enter {
            vec![key(egui::Key::Enter)]
        } else {
            Vec::new()
        };
        frame_with(ctx, app, keys);
    }

    fn key(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    /// Draw the open dialog for a frame with these events.
    fn frame_with(ctx: &Context, app: &mut App, events: Vec<egui::Event>) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 900.0))),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| crate::ui::dialogs::show(app, ui.ctx()));
        out.textures_delta.clear();
    }

    fn version_of(path: &Path) -> Option<u16> {
        let bytes = std::fs::read(path).ok()?;
        let (_, report) = tracedraw_cdr::open_bytes(&bytes, "t").ok()?;
        report.version.map(|v| v.0)
    }

    fn drawing() -> App {
        let mut app = App::headless();
        app.new_shape(ShapeKind::Rect {
            rect: tracedraw_core::geometry::Rect::new(10.0, 10.0, 60.0, 40.0),
            radius: 0.0,
            corners: None,
        })
        .expect("a layer");
        app
    }

    fn state(app: &mut App) -> &mut SaveAsState {
        match &mut app.dialog {
            Dialog::SaveAs(st) => st,
            other => panic!("no Save Drawing dialog: {other:?}"),
        }
    }

    /// #4404: a folder with a very long name in the list does not widen
    /// the dialog past the screen: the name is cut and Save stays in view.
    #[test]
    fn a_long_folder_name_keeps_the_dialog_on_screen() {
        let dir = temp_dir("save-as-long-name");
        let long = "a very long folder name that goes on ".repeat(6);
        let _ = std::fs::create_dir_all(dir.join(long.trim()));
        let mut app = drawing();
        app.save_as_dialog();
        state(&mut app).open_dir(dir.clone());
        let ctx = crate::theme::ui_context();
        let mut right = 0.0f32;
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1366.0, 740.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| crate::ui::dialogs::show(&mut app, ui.ctx()));
            out.textures_delta.clear();
            right = out
                .shapes
                .iter()
                .map(|c| c.shape.visual_bounding_rect())
                .filter(|r| r.is_finite())
                .map(|r| r.right())
                .fold(0.0, f32::max);
        }
        assert!(right <= 1366.0, "the dialog reaches x = {right}");
        assert!(right < WIDTH + 400.0, "the dialog reaches x = {right}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// d#2122: a Hebrew file name shows its words from right to left, in
    /// the name field and in the folder's list; the name saved is the one
    /// typed, in its own order.
    #[test]
    fn hebrew_names_read_right_to_left_in_the_dialog() {
        // "שלום עולם" and "קובץ ישן" (an old file in the folder).
        let typed = "\u{5E9}\u{5DC}\u{5D5}\u{5DD} \u{5E2}\u{5D5}\u{5DC}\u{5DD}";
        let reads = "\u{5DD}\u{5DC}\u{5D5}\u{5E2} \u{5DD}\u{5D5}\u{5DC}\u{5E9}";
        let dir = temp_dir("save-as-hebrew");
        let old = "\u{5E7}\u{5D5}\u{5D1}\u{5E5} \u{5D9}\u{5E9}\u{5DF}.tdraw";
        std::fs::write(dir.join(old), b"x").expect("file");
        let mut app = drawing();
        app.save_as_dialog();
        let st = state(&mut app);
        st.open_dir(dir.clone());
        st.name = typed.to_string();
        let ctx = crate::theme::ui_context();
        let painted = |app: &mut App, events: Vec<egui::Event>| {
            fn walk(s: &egui::Shape, out: &mut Vec<String>) {
                match s {
                    egui::Shape::Text(t) if t.fallback_color != egui::Color32::TRANSPARENT => {
                        out.push(t.galley.text().to_string());
                    }
                    egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                    _ => {}
                }
            }
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 900.0))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| crate::ui::dialogs::show(app, ui.ctx()));
            out.textures_delta.clear();
            let mut texts = Vec::new();
            for c in &out.shapes {
                walk(&c.shape, &mut texts);
            }
            texts
        };
        // Not typed in: the field shows the name as it reads.
        ctx.memory_mut(|m| m.surrender_focus(egui::Id::new("save_as_name")));
        painted(&mut app, Vec::new());
        let texts = painted(&mut app, Vec::new());
        assert!(texts.iter().any(|t| t == reads), "{texts:?}");
        assert!(!texts.iter().any(|t| t == typed), "{texts:?}");
        // The folder's Hebrew file reads right to left too.
        // In the list each word goes in typed order, for the shaper to lay
        // its letters out from right to left (#6476).
        let old_reads = tracedraw_text::seen_word_order(old).expect("Hebrew");
        // The Latin extension on the left, the first Hebrew letter on the right.
        assert_eq!(
            old_reads,
            "tdraw.\u{5D9}\u{5E9}\u{5DF} \u{5E7}\u{5D5}\u{5D1}\u{5E5}"
        );
        assert!(texts.iter().any(|t| *t == old_reads), "{texts:?}");
        // The name reads the same way inside the active edit field.
        state(&mut app).name.clear();
        ctx.memory_mut(|m| m.request_focus(egui::Id::new("save_as_name")));
        painted(&mut app, Vec::new());
        for word in typed.split_inclusive(' ') {
            let texts = painted(&mut app, vec![egui::Event::Text(word.to_string())]);
            let name = &state(&mut app).name;
            let shown = tracedraw_text::seen_order(name).expect("Hebrew");
            assert!(texts.iter().any(|t| t == &shown), "{texts:?}");
        }
        let texts = painted(&mut app, Vec::new());
        assert!(texts.iter().any(|t| t == reads), "{texts:?}");
        assert!(!texts.iter().any(|t| t == typed), "{texts:?}");
        // The name saved is the typed one.
        let st = state(&mut app);
        assert_eq!(st.file_name(), format!("{typed}.tdraw"));
        assert!(tracedraw_text::begins_right_to_left(typed));
        assert!(!tracedraw_text::begins_right_to_left(
            "logo \u{5D0}"
        ));
    }

    /// #3885: the New Document name field reads a Hebrew name right to
    /// left, as the Save Drawing one does.
    #[test]
    fn a_field_filling_a_rect_reads_hebrew_right_to_left() {
        let typed = "\u{5E9}\u{5DC}\u{5D5}\u{5DD} \u{5E2}\u{5D5}\u{5DC}\u{5DD}";
        let reads = "\u{5DD}\u{5DC}\u{5D5}\u{5E2} \u{5DD}\u{5D5}\u{5DC}\u{5E9}";
        let ctx = crate::theme::ui_context();
        let mut name = typed.to_string();
        let mut texts = Vec::new();
        for _ in 0..2 {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 100.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                name_edit_at(
                    ui,
                    Rect::from_min_size(Pos2::new(10.0, 10.0), vec2(250.0, 24.0)),
                    &mut name,
                    egui::Id::new("newdoc_name_field"),
                );
            });
            out.textures_delta.clear();
            texts.clear();
            for c in &out.shapes {
                if let egui::Shape::Text(t) = &c.shape {
                    texts.push(t.galley.text().to_string());
                }
            }
        }
        assert!(texts.iter().any(|t| t == reads), "{texts:?}");
        assert_eq!(name, typed);
    }

    #[test]
    fn save_as_chooses_folder_name_type_version_and_properties() {
        let dir = temp_dir("save-as");
        std::fs::create_dir_all(dir.join("sub")).expect("folder");
        std::fs::write(dir.join("old.cdr"), b"x").expect("file");
        std::fs::write(dir.join("notes.txt"), b"x").expect("file");
        let mut app = drawing();
        app.save_as_dialog();
        let st = state(&mut app);
        st.open_dir(dir.clone());
        // Folders and files of the type, folders first.
        let names = |st: &SaveAsState| {
            st.shown()
                .iter()
                .map(|e| e.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(st), vec!["sub".to_string()], "TraceDraw files only");
        st.set_cdr(true);
        assert_eq!(names(st), vec!["sub".to_string(), "old.cdr".into()]);
        assert!(st.name.ends_with(".cdr"));
        st.name = "poster".into();
        st.version = 15;
        st.title = "Poster".into();
        st.subject = "Fair".into();
        st.rating = 4;
        let ctx = crate::theme::ui_context();
        frame(&ctx, &mut app, false);
        frame(&ctx, &mut app, true);
        assert!(matches!(app.dialog, Dialog::None), "{:?}", app.dialog);
        let path = dir.join("poster.cdr");
        assert_eq!(version_of(&path), Some(15));
        assert_eq!(app.doc().title, "Poster");
        assert_eq!(
            (
                app.doc().metadata.subject.as_str(),
                app.doc().metadata.rating
            ),
            ("Fair", 4)
        );
        assert_eq!(app.file.as_deref(), Some(path.as_path()));
        assert_eq!(app.settings.last_dir.as_deref(), Some(dir.as_path()));
        // A new drawing's Save As starts at that type and version too
        // (#4195).
        assert!(app.settings.formats.save_new_as_cdr);
        assert_eq!(app.settings.formats.cdr_version, 15);
        // The next Save As starts there, as .cdr, at the version the
        // drawing now has, as Save keeps it (#613).
        app.save_as_dialog();
        let st = state(&mut app);
        assert_eq!(
            (st.dir.as_path(), st.name.as_str(), st.cdr, st.version),
            (dir.as_path(), "poster.cdr", true, 15)
        );
        st.version = 15;
        // An existing file asks first; Replace writes it.
        st.name = "old".into();
        frame(&ctx, &mut app, true);
        let st = state(&mut app);
        assert_eq!(st.replace.as_deref(), Some(dir.join("old.cdr").as_path()));
        assert_eq!(std::fs::read(dir.join("old.cdr")).unwrap_or_default(), b"x");
        let mut st = st.clone();
        assert!(app.finish_save_as(&mut st));
        assert_eq!(version_of(&dir.join("old.cdr")), Some(15));
        // TraceDraw files.
        app.save_as_dialog();
        let st = state(&mut app);
        st.set_cdr(false);
        st.name = "native.cdr".into();
        assert_eq!(st.file_name(), "native.tdraw");
        assert_eq!(st.tdraw_version, TDRAW_FORMAT_VERSION);
        assert_eq!(tdraw_version_choices()[0], TDRAW_FORMAT_VERSION);
        // Only the packed format is offered (#2849): nothing to choose.
        assert_eq!(tdraw_version_choices(), vec![2]);
        assert_eq!(tdraw_version_label(2), "v2 (TraceDraw 0.47)");
        let mut st = st.clone();
        assert!(app.finish_save_as(&mut st));
        let packed = |p: &std::path::Path| {
            let bytes = std::fs::read(p).unwrap_or_default();
            let text = tracedraw_core::document::tdraw_text(&bytes).unwrap_or_default();
            (
                tracedraw_core::document::is_gzip(&bytes),
                tracedraw_core::document::tdraw_text_version(&text),
            )
        };
        assert_eq!(packed(&dir.join("native.tdraw")), (true, 2));
        // A plain file of 0.46 opens, and Ctrl+S saves it packed.
        let old = app.doc().to_json_version(0).expect("plain");
        std::fs::write(dir.join("old.tdraw"), old).expect("write");
        let mut other = App::headless();
        other.open_path(dir.join("old.tdraw"));
        assert_eq!(other.tdraw_version, Some(0));
        other.save(false);
        assert_eq!(packed(&dir.join("old.tdraw")), (true, 2));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// "You can't save files with Hebrew name!": names in any script,
    /// right-to-left ones typed with their direction marks, are saved,
    /// listed, reopened and exported under the name as typed.
    #[test]
    fn names_in_every_script_save_reopen_and_export() {
        let dir = temp_dir("save-as-scripts");
        let ctx = crate::theme::ui_context();
        for name in ["שלום", "café", "文件", "שָׁלוֹם עולם", "مرحبا"] {
            let mut app = drawing();
            app.save_as_dialog();
            let st = state(&mut app);
            st.open_dir(dir.clone());
            st.set_cdr(false);
            // A right-to-left keyboard leaves marks around the name.
            st.name = format!("\u{200F}{name}.tdraw\u{200F}");
            assert_eq!(st.file_name(), format!("{name}.tdraw"));
            frame(&ctx, &mut app, true);
            assert!(
                matches!(app.dialog, Dialog::None),
                "{name}: {:?}",
                app.dialog
            );
            let path = dir.join(format!("{name}.tdraw"));
            assert!(path.is_file(), "{name} written");
            assert_eq!(app.file.as_deref(), Some(path.as_path()));
            assert_eq!(app.settings.recent_files.first(), Some(&path));
            assert_eq!(app.document_name(), name);
            assert_eq!(app.document_tab_title(app.active_doc), name);
            // The next Save As offers the name again, and Save keeps it.
            assert_eq!(SaveAsState::new(&app).name, format!("{name}.tdraw"));
            app.save(false);
            assert_eq!(app.file.as_deref(), Some(path.as_path()));
            // Opened again under its name.
            let mut other = App::headless();
            other.open_path(path.clone());
            assert_eq!(other.document_name(), name, "{name} reopened");
            let count = |a: &App| -> usize {
                a.doc()
                    .pages
                    .iter()
                    .flat_map(|p| &p.layers)
                    .map(|l| l.shapes.len())
                    .sum()
            };
            assert_eq!(count(&other), count(&app));
            // As .cdr.
            app.save_as_dialog();
            let st = state(&mut app);
            st.set_cdr(true);
            st.name = format!("{name}\u{200E}");
            assert_eq!(st.file_name(), format!("{name}.cdr"));
            let mut st = st.clone();
            assert!(app.finish_save_as(&mut st));
            let cdr = dir.join(format!("{name}.cdr"));
            assert!(version_of(&cdr).is_some(), "{name}.cdr written");
            let mut other = App::headless();
            other.open_path(cdr);
            assert_eq!(other.document_name(), name);
            // Exports.
            for ext in ["svg", "pdf", "png"] {
                let format = crate::ui::dialogs::EXPORT_FORMATS
                    .iter()
                    .position(|(_, e)| *e == ext)
                    .expect("format");
                let st = crate::ui::dialogs::ExportState {
                    format,
                    ..Default::default()
                };
                let out = dir.join(format!("{name}.{ext}"));
                crate::export::export(&mut app, &out, &st).expect("exported");
                assert!(out.is_file(), "{name}.{ext}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With the system's save dialog chosen, Save As asks the system
    /// (no Save Drawing dialog), saves in the type of the extension
    /// chosen there, and goes to that folder next time (#2965).
    #[test]
    fn the_system_save_dialog_saves_in_the_type_chosen_there() {
        let dir = std::env::temp_dir().join(format!("td-system-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let mut app = App::headless();
        app.settings.system_save_dialog = true;
        let _ = files::test_save::asked();
        files::test_save::answer(Some(dir.join("poster.cdr")));
        app.save_as_dialog();
        files::test_save::finish(&mut app);
        assert!(matches!(app.dialog, crate::ui::dialogs::Dialog::None));
        let asked = files::test_save::asked();
        assert_eq!(asked.len(), 1);
        let exts: Vec<String> = asked[0].filters().iter().flat_map(|(_, e)| e.clone()).collect();
        assert_eq!(exts, ["tdraw", "cdr"]);
        let bytes = std::fs::read(dir.join("poster.cdr")).expect("saved");
        // A CorelDRAW file: its RIFF data, alone or in its zip package.
        let corel = b"application/x-vnd.corel";
        assert!(bytes.starts_with(b"RIFF") || bytes.windows(corel.len()).any(|w| w == corel));
        assert_eq!(app.settings.last_dir.as_deref(), Some(dir.as_path()));
        // Cancel saves nothing.
        files::test_save::answer(None);
        app.save_as_dialog();
        files::test_save::finish(&mut app);
        assert!(matches!(app.dialog, crate::ui::dialogs::Dialog::None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #5237 #4490: with Options asking for them, the system's save
    /// dialog is followed by the Save Drawing window without its folder
    /// list, on the version and options of the type chosen; Save writes
    /// the file chosen there without asking about it again.
    #[test]
    fn the_system_save_dialog_can_ask_for_the_version_after() {
        let dir = std::env::temp_dir().join(format!("td-system-save-opt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let target = dir.join("poster.cdr");
        std::fs::write(&target, b"old").expect("old file");
        let mut app = App::headless();
        assert!(!app.settings.system_save_options);
        app.settings.system_save_dialog = true;
        app.settings.system_save_options = true;
        let _ = files::test_save::asked();
        files::test_save::answer(Some(target.clone()));
        app.save_as_dialog();
        files::test_save::finish(&mut app);
        let crate::ui::dialogs::Dialog::SaveAs(mut st) = std::mem::replace(&mut app.dialog, crate::ui::dialogs::Dialog::None) else {
            panic!("the version window opens");
        };
        assert!(st.cdr);
        assert_eq!(st.system_chosen.as_deref(), Some(target.as_path()));
        st.version = 16;
        assert!(app.finish_save_as(&mut st), "no question about replacing");
        assert_eq!(version_of(&target), Some(16));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn names_and_folders_are_checked() {
        let dir = temp_dir("save-as-checks");
        let mut app = drawing();
        app.save_as_dialog();
        let mut st = state(&mut app).clone();
        st.open_dir(dir.clone());
        st.name = "  ".into();
        assert!(!app.finish_save_as(&mut st));
        assert_eq!(st.note, Some(tr("dialog.need_file_name")));
        st.name = ".cdr".into();
        assert!(!app.finish_save_as(&mut st));
        st.name = "ok".into();
        st.dir = dir.join("missing");
        st.dir_text = st.dir.display().to_string();
        assert!(!app.finish_save_as(&mut st));
        assert_eq!(st.note, Some(tr("dialog.no_such_folder")));
        // Every way of typing the extension ends with the type's.
        st.cdr = true;
        for (typed, saved) in [
            ("a", "a.cdr"),
            ("a.CDR", "a.cdr"),
            ("a.tdraw", "a.cdr"),
            ("a.b", "a.b.cdr"),
        ] {
            st.name = typed.into();
            assert_eq!(st.file_name(), saved);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_dialog_draws_and_opens_folders() {
        let dir = temp_dir("save-as-draw");
        std::fs::create_dir_all(dir.join("inner")).expect("folder");
        let mut app = drawing();
        app.save_as_dialog();
        state(&mut app).open_dir(dir.clone());
        let ctx = crate::theme::ui_context();
        frame(&ctx, &mut app, false);
        frame(&ctx, &mut app, false);
        assert!(matches!(app.dialog, Dialog::SaveAs(_)));
        // New folder makes one, stays here and starts renaming it (#913).
        let st = state(&mut app);
        st.new_folder();
        let made = dir.join(tr("dialog.new_folder"));
        assert!(made.is_dir());
        assert_eq!(st.dir, dir);
        assert_eq!(st.renaming, Some((made.clone(), tr("dialog.new_folder"))));
        st.renaming = None;
        st.open_dir(made.clone());
        assert_eq!(st.dir, made);
        st.open_dir(dir.clone());
        assert_eq!(st.shown().len(), 2);
        assert_eq!(size_text(10), "1 KB");
        assert_eq!(size_text(3 * 1024 * 1024 + 1), "3.0 MB");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #3858: the folder list sorts by the column whose title is
    /// clicked, the other way round on a second click; folders stay first.
    #[test]
    fn the_folder_list_sorts_by_a_column() {
        let dir = temp_dir("save-as-sort");
        std::fs::create_dir_all(dir.join("zz")).expect("folder");
        for (name, len) in [("a.tdraw", 300), ("b.tdraw", 10), ("c.tdraw", 100)] {
            std::fs::write(dir.join(name), vec![0u8; len]).expect("file");
        }
        let mut app = drawing();
        app.save_as_dialog();
        let st = state(&mut app);
        st.open_dir(dir.clone());
        let names = |st: &SaveAsState| -> Vec<String> {
            st.shown().iter().map(|e| e.name.clone()).collect()
        };
        assert_eq!(names(st), ["zz", "a.tdraw", "b.tdraw", "c.tdraw"]);
        st.sort_by(ListSort::Size);
        assert_eq!(names(st), ["zz", "b.tdraw", "c.tdraw", "a.tdraw"]);
        st.sort_by(ListSort::Size);
        assert_eq!(names(st), ["zz", "a.tdraw", "c.tdraw", "b.tdraw"]);
        st.sort_by(ListSort::Name);
        st.sort_by(ListSort::Name);
        assert_eq!(names(st), ["zz", "c.tdraw", "b.tdraw", "a.tdraw"]);
        // The dialog draws with a sorted list.
        let ctx = crate::theme::ui_context();
        frame(&ctx, &mut app, false);
        assert!(matches!(app.dialog, Dialog::SaveAs(_)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A new folder can be renamed at once, and so can any entry; a bad or
    /// taken name leaves it as it was (#913).
    #[test]
    fn entries_of_the_folder_list_are_renamed() {
        let dir = temp_dir("save-as-rename");
        std::fs::create_dir_all(dir.join("taken")).expect("folder");
        let mut app = drawing();
        app.save_as_dialog();
        let st = state(&mut app);
        st.open_dir(dir.clone());
        st.new_folder();
        let made = dir.join(tr("dialog.new_folder"));
        // A second New folder is "New folder (2)".
        st.renaming = None;
        st.new_folder();
        assert_eq!(
            st.selected,
            Some(dir.join(format!("{} (2)", tr("dialog.new_folder"))))
        );
        st.renaming = None;
        st.start_rename(made.clone());
        st.renaming.as_mut().expect("renaming").1 = "a/b".into();
        assert!(!st.finish_rename());
        assert_eq!(st.note, Some(tr("dialog.bad_name")));
        st.start_rename(made.clone());
        st.renaming.as_mut().expect("renaming").1 = "taken".into();
        assert!(!st.finish_rename());
        assert!(made.is_dir());
        st.start_rename(made.clone());
        st.renaming.as_mut().expect("renaming").1 = " Drawings ".into();
        assert!(st.finish_rename());
        assert!(!made.exists());
        assert!(dir.join("Drawings").is_dir());
        assert_eq!(st.selected, Some(dir.join("Drawings")));
        assert_eq!(st.renaming, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Letters typed in the list jump to the entries starting with them;
    /// F2 renames, Enter opens the folder picked rather than saving (#913).
    #[test]
    fn letters_jump_through_the_folder_list() {
        let dir = temp_dir("save-as-keys");
        for d in ["apple", "banana", "berry"] {
            std::fs::create_dir_all(dir.join(d)).expect("folder");
        }
        std::fs::write(dir.join("bird.tdraw"), b"{}").expect("file");
        let mut app = drawing();
        app.save_as_dialog();
        let st = state(&mut app);
        st.set_cdr(false);
        st.open_dir(dir.clone());
        st.type_ahead("b", 0.0);
        assert_eq!(st.selected, Some(dir.join("banana")));
        st.type_ahead("E", 0.4);
        assert_eq!(st.selected, Some(dir.join("berry")));
        // After a pause the search starts again.
        st.type_ahead("b", 5.0);
        assert_eq!(st.selected, Some(dir.join("banana")));
        // The same letter again goes on to the next entry with it.
        st.type_ahead("b", 5.2);
        assert_eq!(st.selected, Some(dir.join("berry")));
        st.type_ahead("b", 5.4);
        assert_eq!(st.selected, Some(dir.join("bird.tdraw")));
        assert_eq!(st.name, "bird.tdraw");
        st.step(-3);
        assert_eq!(st.selected, Some(dir.join("apple")));

        // Through the dialog: with the list picked, letters, F2 and Enter.
        st.list_keys = true;
        st.selected = None;
        let ctx = crate::theme::ui_context();
        frame(&ctx, &mut app, false);
        frame_with(&ctx, &mut app, vec![egui::Event::Text("a".into())]);
        assert_eq!(state(&mut app).selected, Some(dir.join("apple")));
        frame_with(&ctx, &mut app, vec![key(egui::Key::F2)]);
        assert_eq!(
            state(&mut app).renaming,
            Some((dir.join("apple"), "apple".to_string()))
        );
        state(&mut app).renaming = None;
        frame_with(&ctx, &mut app, vec![key(egui::Key::Enter)]);
        assert!(matches!(app.dialog, Dialog::SaveAs(_)));
        assert_eq!(state(&mut app).dir, dir.join("apple"));
        assert!(!dir.join("apple").join("bird.tdraw").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A template written in another version starts a new drawing, which
    /// Save As offers in the version Options sets (#613).
    #[test]
    fn a_drawing_from_a_template_starts_at_the_options_version() {
        let dir = temp_dir("save-as-template");
        let doc = drawing().engine.document().clone();
        let template = dir.join("card.cdt");
        std::fs::write(
            &template,
            tracedraw_cdr::write::document_to_cdr_version(&doc, 20),
        )
        .expect("written");
        let mut app = App::headless();
        app.settings.formats.cdr_version = 15;
        app.open_path(template);
        assert_eq!(app.cdr_version, None);
        app.save_as_dialog();
        let st = state(&mut app);
        st.set_cdr(true);
        assert_eq!(st.version, 15);
    }

    /// Save of a drawing read from a `.cdr` file opens in that file's
    /// folder with its name, not in the folder another dialog used last;
    /// a folder typed in the path bar takes the file without Enter (#900).
    #[test]
    fn save_of_an_opened_cdr_starts_in_its_own_folder() {
        let dir = temp_dir("save-as-own-folder");
        let other = dir.join("downloads");
        let work = dir.join("work");
        std::fs::create_dir_all(&other).expect("folder");
        std::fs::create_dir_all(&work).expect("folder");
        let doc = drawing().engine.document().clone();
        let path = work.join("card.cdr");
        std::fs::write(
            &path,
            tracedraw_cdr::write::document_to_cdr_version(&doc, 24),
        )
        .expect("written");
        let mut app = App::headless();
        app.open_path(path.clone());
        // Another dialog went somewhere else since.
        app.settings.last_dir = Some(other.clone());
        app.engine.mark_unsaved();
        app.save(true);
        let st = state(&mut app);
        assert!(
            files::same_path(&files::canonical(&st.dir), &files::canonical(&work)),
            "{:?}",
            st.dir
        );
        assert_eq!(st.name, "card.cdr");
        let mut st = st.clone();
        // Saved back over the file it came from, it is not asked about
        // again (#3618); the drawing then has that file as its own.
        let mut back = st.clone();
        assert!(app.finish_save_as(&mut back), "{:?}", back.replace);
        assert!(back.replace.is_none());
        assert_eq!(version_of(&path), Some(24));
        assert!(app.file.is_some());
        // Another file of that name, not the one it came from, still asks.
        std::fs::write(work.join("other.cdr"), b"x").expect("written");
        let mut other_st = st.clone();
        other_st.name = "other".into();
        assert!(!app.finish_save_as(&mut other_st));
        assert!(other_st.replace.is_some());
        // Typed in the bar, not confirmed with Enter: Save writes there.
        st.dir_text = other.display().to_string();
        st.name = "copy".into();
        assert!(app.finish_save_as(&mut st));
        assert_eq!(version_of(&other.join("copy.cdr")), Some(24));
        assert!(!work.join("copy.cdr").exists());
        // A folder that does not exist says so.
        st.dir_text = dir.join("missing").display().to_string();
        assert!(!app.finish_save_as(&mut st));
        assert_eq!(st.note, Some(tr("dialog.no_such_folder")));
        assert_eq!(
            files::plain_path(Path::new(r"\\?\C:\a\b")),
            PathBuf::from(r"C:\a\b")
        );
        assert_eq!(
            files::plain_path(Path::new(r"\\?\UNC\srv\share")),
            PathBuf::from(r"\\srv\share")
        );
        assert_eq!(files::plain_path(Path::new("/a/b")), PathBuf::from("/a/b"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_drawing_opened_from_a_cdr_file_keeps_its_version() {
        let dir = temp_dir("save-as-keep");
        let doc = drawing().engine.document().clone();
        // A version TraceDraw saves in is kept: Save writes the file again
        // in it without asking, and Save As offers it.
        let kept = dir.join("kept.cdr");
        std::fs::write(
            &kept,
            tracedraw_cdr::write::document_to_cdr_version(&doc, 21),
        )
        .expect("written");
        let mut app = App::headless();
        app.open_path(kept.clone());
        assert_eq!(app.cdr_version, Some(21));
        assert_eq!(app.cdr_unsaved_version, None);
        app.engine.mark_unsaved();
        app.save(false);
        assert!(matches!(app.dialog, Dialog::None));
        assert_eq!(version_of(&kept), Some(21));
        assert!(app.file.is_some() && !app.engine.is_dirty());
        app.save_as_dialog();
        let st = state(&mut app);
        assert!(st.cdr && st.version == 21, "{st:?}");
        app.dialog = Dialog::None;
        // Versions 7 to 13 are saved like the others: a version 9 drawing
        // keeps its version and Save As offers it.
        let old = dir.join("old.cdr");
        std::fs::write(&old, tracedraw_cdr::write::document_to_cdr_version(&doc, 9))
            .expect("written");
        app.open_path(old.clone());
        assert_eq!(app.cdr_unsaved_version, None);
        assert_eq!(app.cdr_version, Some(9));
        app.save_as_dialog();
        let st = state(&mut app);
        assert!(st.cdr && st.version == 9, "{st:?}");
        st.open_dir(dir.clone());
        st.name = "copy".into();
        let mut st = st.clone();
        assert!(app.finish_save_as(&mut st));
        app.dialog = Dialog::None;
        assert_eq!(version_of(&dir.join("copy.cdr")), Some(9));
        // Versions too old or too new become the nearest saved.
        app.cdr_version = Some(3);
        assert_eq!(app.cdr_save_version(), tracedraw_cdr::write::CHECKED_SINCE);
        app.cdr_version = Some(99);
        assert_eq!(app.cdr_save_version(), tracedraw_cdr::write::CHECKED_UNTIL);
        assert_eq!(version_choices().first(), Some(&27));
        assert_eq!(version_choices().last(), Some(&7));
        assert!(version_label(15).contains("15"));
        assert!(version_label(13).contains("X3"));
        assert!(version_label(27).contains("2026"));
        // Every version is labelled the same way.
        let plain = |v: u16| {
            version_label(21)
                .replace("21", &v.to_string())
                .replace("2019", release_name(v))
        };
        assert_eq!(version_label(27), plain(27));
        assert_eq!(version_label(16), plain(16));
        assert_eq!(version_label(15), plain(15));
        assert_eq!(version_label(14), plain(14));
        assert_eq!(version_label(13), plain(13));
        assert_eq!(version_label(7), plain(7));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Save over a `.cdr` another program wrote keeps that file beside it,
    /// once: not again on the next save, and not for a file TraceDraw
    /// wrote.
    #[test]
    fn save_over_an_opened_cdr_keeps_the_original() {
        let dir = temp_dir("save-keeps-original");
        let doc = drawing().engine.document().clone();
        let path = dir.join("hall.cdr");
        // Version 9 has no package, so nothing in it says who wrote it.
        let bytes = tracedraw_cdr::write::document_to_cdr_version(&doc, 9);
        std::fs::write(&path, &bytes).expect("written");
        let mut app = App::headless();
        app.open_path(path.clone());
        for _ in 0..2 {
            app.engine.mark_unsaved();
            app.save(false);
            assert!(matches!(app.dialog, Dialog::None));
        }
        let copy = dir.join("hall_original.cdr");
        assert_eq!(std::fs::read(&copy).expect("kept"), bytes);
        assert!(!dir.join("hall_original_2.cdr").exists());
        assert_eq!(version_of(&path), Some(9));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Down the left, under the folders: Drives, Bookmarks (the
    /// desktop's and those made here) and Recent, each with its folders;
    /// a folder bookmarked here is kept in the settings (#1391).
    #[test]
    fn drives_bookmarks_and_recent_folders_are_listed() {
        let dir = temp_dir("save-as-places");
        let (stick, work, last) = (dir.join("STICK"), dir.join("work"), dir.join("last"));
        for d in [&stick, &work, &last] {
            std::fs::create_dir_all(d).expect("folder");
        }
        let mut app = drawing();
        app.settings.last_dir = Some(last.clone());
        app.save_as_dialog();
        let st = state(&mut app);
        assert_eq!(st.recent.first(), Some(&last), "the last folder is recent");
        // This computer's own places would push the rest out of sight.
        st.places = vec![(Place::Drive, stick.clone())];
        st.desktop_bookmarks = vec![("Work".into(), work.clone())];
        // An empty folder shown, so the names come from the left only.
        let empty = dir.join("empty");
        std::fs::create_dir_all(&empty).expect("folder");
        st.open_dir(empty);
        let ctx = crate::theme::ui_context();
        let texts = |ctx: &Context, app: &mut App| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 900.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| crate::ui::dialogs::show(app, ui.ctx()));
            out.textures_delta.clear();
            out.shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        texts(&ctx, &mut app);
        let shown = texts(&ctx, &mut app);
        for want in [
            tr("dialog.places_drives"),
            "STICK".to_string(),
            tr("dialog.places_bookmarks"),
            "Work".to_string(),
            tr("dialog.places_recent"),
            "last".to_string(),
        ] {
            assert!(shown.contains(&want), "{want} in {shown:?}");
        }
        // A folder bookmarked here shows and is kept.
        state(&mut app).bookmarks.push(stick.clone());
        texts(&ctx, &mut app);
        assert_eq!(app.settings.folder_bookmarks, vec![stick.clone()]);
        let st = state(&mut app);
        st.bookmarks.clear();
        texts(&ctx, &mut app);
        assert!(app.settings.folder_bookmarks.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn linux_folder_names_come_from_the_users_settings() {
        let home = Path::new("/home/ana");
        let dirs = files::parse_user_dirs(
            "# comment\nXDG_DESKTOP_DIR=\"$HOME/Área de Trabalho\"\nXDG_DOWNLOAD_DIR=\"/data/dl\"\n",
            home,
        );
        assert_eq!(
            dirs,
            vec![
                ("XDG_DESKTOP_DIR".to_string(), home.join("Área de Trabalho")),
                ("XDG_DOWNLOAD_DIR".to_string(), PathBuf::from("/data/dl")),
            ]
        );
    }

    #[test]
    fn the_cmyk_profile_goes_along_unless_left_out() {
        let dir = temp_dir("save-as-profile");
        let mut doc = drawing().engine.document().clone();
        doc.cmyk_profile = Some(tracedraw_core::DocumentProfile::new(
            "Synthetic CMYK",
            tracedraw_core::icc::test_profiles::lut16_cmyk_profile(),
        ));
        let src = dir.join("src.cdr");
        std::fs::write(
            &src,
            tracedraw_cdr::write::document_to_cdr_version(&doc, 27),
        )
        .expect("written");
        let mut app = App::headless();
        app.open_path(src);
        let has_profile = |path: &Path| {
            let bytes = std::fs::read(path).unwrap_or_default();
            bytes
                .windows(b"color/profiles/cmyk/".len())
                .any(|w| w == b"color/profiles/cmyk/")
        };
        for (embed, name) in [(true, "with"), (false, "without")] {
            app.save_as_dialog();
            let st = state(&mut app);
            let (shown, size) = st.profile.clone().expect("the profile is offered");
            assert_eq!(shown, "Synthetic CMYK");
            assert!(size > 0);
            st.embed_profile = embed;
            st.open_dir(dir.clone());
            st.name = name.into();
            let mut st = st.clone();
            assert!(app.finish_save_as(&mut st));
            app.dialog = Dialog::None;
            assert_eq!(
                has_profile(&dir.join(format!("{name}.cdr"))),
                embed,
                "{name}"
            );
        }
        // The choice stays for the next Save As.
        app.save_as_dialog();
        assert!(!state(&mut app).embed_profile);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Save As for `.tdraw` offers Embed fonts, off by default (#886): the
    /// installed fonts the text uses go into the file, when their licence
    /// allows it, only when the box is ticked; the choice stays for the
    /// next Save As (#275).
    #[test]
    fn installed_fonts_go_into_tdraw_files_unless_left_out() {
        let fonts = tracedraw_text::fonts();
        // A family of this machine whose face may be embedded.
        let family = fonts.families().into_iter().find(|family| {
            let mut doc = tracedraw_core::Document::default();
            doc.pages[0].layers[0]
                .shapes
                .push(tracedraw_core::Shape::new(
                    tracedraw_core::ShapeId(1),
                    ShapeKind::Text {
                        spans: vec![tracedraw_core::TextSpan::new("Hi", family, 12.0)],
                        origin: tracedraw_core::geometry::Point::ZERO,
                        frame: None,
                        align: Default::default(),
                        para: Default::default(),
                        on_path: None,
                    },
                ));
            !fonts.fonts_to_embed(&doc).is_empty()
        });
        let Some(family) = family else {
            eprintln!("no installed font may be embedded here; nothing to check");
            return;
        };
        let dir = temp_dir("save-as-fonts");
        let mut app = App::headless();
        app.new_shape(ShapeKind::Text {
            spans: vec![tracedraw_core::TextSpan::new("Hi", &family, 12.0)],
            origin: tracedraw_core::geometry::Point::ZERO,
            frame: None,
            align: Default::default(),
            para: Default::default(),
            on_path: None,
        })
        .expect("a layer");
        assert!(!app.tdraw_embed_fonts, "off by default");
        let fonts_in = |path: &Path| -> usize {
            let doc = tracedraw_io::load_native(path).expect("the file opens");
            doc.fonts.len()
        };
        for (embed, name) in [(true, "with"), (false, "without")] {
            app.save_as_dialog();
            let st = state(&mut app);
            assert!(!st.cdr);
            assert!(st.tdraw_fonts_size > 0, "the size is shown");
            // Off the first time, then what the last Save As chose.
            assert_eq!(st.tdraw_embed_fonts, name == "without", "{name}");
            st.tdraw_embed_fonts = embed;
            st.open_dir(dir.clone());
            st.name = name.into();
            let mut st = st.clone();
            assert!(app.finish_save_as(&mut st));
            app.dialog = Dialog::None;
            let path = dir.join(format!("{name}.tdraw"));
            assert_eq!(fonts_in(&path), usize::from(embed), "{name}");
            // The drawing itself carries nothing: the fonts are added to
            // the file alone.
            assert!(app.doc().fonts.is_empty());
        }
        // The choice stays for the next Save As.
        app.save_as_dialog();
        assert!(!state(&mut app).tdraw_embed_fonts);
        let _ = std::fs::remove_dir_all(&dir);
    }
    /// Options > File Formats > Remember the save options of each format
    /// (#5334): Save As starts at what the last save of each format
    /// chose, kept in the settings; off, the remembered ones are ignored.
    #[test]
    fn save_as_remembers_each_formats_options_when_asked() {
        let mut app = App::headless();
        app.settings.formats.saved_cdr_options = Some((false, true));
        app.settings.formats.saved_tdraw_options = Some((true, 1));
        app.save_as_dialog();
        let st = state(&mut app).clone();
        assert!(st.embed_profile && !st.embed_fonts, "off: the usual choices");
        assert!(!st.tdraw_embed_fonts);
        app.dialog = Dialog::None;
        app.settings.formats.remember_save_options = true;
        app.save_as_dialog();
        let mut st = state(&mut app).clone();
        assert!(!st.embed_profile && st.embed_fonts, "the last .cdr save's");
        assert!(st.tdraw_embed_fonts);
        assert_eq!(st.tdraw_version, 1);
        app.dialog = Dialog::None;
        // A save keeps its format's options, the other format's stay.
        st.cdr = true;
        st.embed_profile = true;
        st.embed_fonts = false;
        app.remember_save_type(&st);
        assert_eq!(app.settings.formats.saved_cdr_options, Some((true, false)));
        assert_eq!(app.settings.formats.saved_tdraw_options, Some((true, 1)));
    }

    /// Save As with Package ticked (#852): the drawing goes into a
    /// folder of its name, its linked picture into Pictures with the
    /// link pointing to the copy, and a report beside it; the drawing's
    /// file is the package's from then on.
    #[test]
    fn save_as_package_puts_the_drawing_in_a_folder_with_its_pictures() {
        let dir = temp_dir("save-as-package");
        let src = dir.join("art.png");
        image::RgbaImage::from_pixel(2, 2, image::Rgba([9, 9, 9, 255]))
            .save(&src)
            .expect("png");
        let mut app = App::headless();
        app.show_welcome = false;
        let id = app
            .new_shape(ShapeKind::Bitmap {
                rect: tracedraw_core::geometry::Rect::new(0.0, 0.0, 10.0, 10.0),
                width_px: 2,
                height_px: 2,
                png: Vec::new().into(),
                fx: None,
            })
            .expect("bitmap");
        app.run(tracedraw_core::Command::SetObjectData {
            shape: id,
            data: vec![("bitmap.link".into(), src.display().to_string())],
        });
        app.save_as_dialog();
        let st = state(&mut app);
        st.open_dir(dir.clone());
        st.name = "Menu".into();
        assert!(!st.package, "off by default");
        // Tick Package in the dialog, as a user would.
        let ctx = crate::theme::ui_context();
        let mut at = None;
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1400.0, 900.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| crate::ui::dialogs::show(&mut app, ui.ctx()));
            out.textures_delta.clear();
            fn walk(s: &egui::Shape, label: &str, at: &mut Option<Pos2>) {
                match s {
                    egui::Shape::Text(t) if t.galley.text() == label => {
                        *at = Some(t.visual_bounding_rect().center())
                    }
                    egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, label, at)),
                    _ => {}
                }
            }
            let label = tr("dialog.save_package");
            out.shapes
                .iter()
                .for_each(|c| walk(&c.shape, &label, &mut at));
        }
        let at = at.expect("Package shown");
        let press = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        frame_with(&ctx, &mut app, vec![egui::Event::PointerMoved(at)]);
        frame_with(&ctx, &mut app, vec![press(true)]);
        frame_with(&ctx, &mut app, vec![press(false)]);
        let st = state(&mut app);
        assert!(st.package && st.packaged());
        let folder = dir.join("Menu");
        assert_eq!(st.target(), folder.join("Menu.tdraw"));
        let mut st = st.clone();
        assert!(app.finish_save_as(&mut st));
        app.dialog = Dialog::None;
        assert_eq!(
            app.file.as_deref(),
            Some(folder.join("Menu.tdraw").as_path())
        );
        assert!(
            folder.join("Pictures").join("art.png").is_file(),
            "{}",
            app.status
        );
        let doc = tracedraw_io::load_native(&folder.join("Menu.tdraw")).expect("opens");
        let link = doc
            .find_shape(id)
            .and_then(|s| s.data.iter().find(|(k, _)| k == "bitmap.link").cloned())
            .map(|(_, v)| v);
        assert_eq!(link.as_deref(), Some("Pictures/art.png"));
        assert!(app.reload_linked_bitmap(id), "the relative link is read");
        assert!(std::fs::read_dir(&folder)
            .expect("folder")
            .flatten()
            .any(|e| e.path().extension().is_some_and(|x| x == "txt")));
        // A .cdr file is never packaged.
        st.cdr = true;
        assert!(!st.packaged());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The note under Embed fonts names each family left out with its
    /// reason, and is absent when every face may be embedded (#1219).
    #[test]
    fn the_fonts_left_out_are_named_with_their_reason() {
        use tracedraw_cdr::write::LeftOut;
        assert_eq!(fonts_left_out_text(&[]), None);
        let note = fonts_left_out_text(&[
            ("Raj 50".to_string(), LeftOut::Licence),
            ("Missing Sans".to_string(), LeftOut::NoFile),
        ])
        .expect("a note");
        assert!(
            note.contains("Raj 50 (its license forbids embedding)"),
            "{note}"
        );
        assert!(
            note.contains("Missing Sans (no font file to embed)"),
            "{note}"
        );
        assert!(note.starts_with("Not embedded: "), "{note}");
    }

    /// Save As with Selected only (#2195): the file holds the selected
    /// objects alone, where they are, in either type; the drawing open
    /// keeps all of its objects, its own file and its unsaved state.
    #[test]
    fn save_as_selected_only_writes_just_the_selection() {
        let dir = temp_dir("save-selected");
        let mut app = drawing();
        let keep = app
            .new_shape(ShapeKind::Rect {
                rect: tracedraw_core::geometry::Rect::new(100.0, 100.0, 130.0, 120.0),
                radius: 0.0,
                corners: None,
            })
            .expect("a layer");
        let total = |doc: &tracedraw_core::Document| {
            doc.pages
                .iter()
                .flat_map(|p| &p.layers)
                .map(|l| l.shapes.len())
                .sum::<usize>()
        };
        let before = total(app.doc());
        assert_eq!(before, 2);
        // Nothing selected: not offered.
        app.select(Vec::new());
        app.save_as_dialog();
        assert!(!state(&mut app).has_selection);
        app.select(vec![keep]);
        app.save_as_dialog();
        let st = state(&mut app);
        assert!(st.has_selection && !st.selected_only);
        st.open_dir(dir.clone());
        st.set_cdr(false);
        st.name = "part".into();
        st.selected_only = true;
        let mut st = st.clone();
        assert!(app.finish_save_as(&mut st));
        let bytes = std::fs::read(dir.join("part.tdraw")).unwrap_or_default();
        let saved = tracedraw_core::Document::from_tdraw_bytes(&bytes).expect("a drawing");
        assert_eq!(total(&saved), 1, "only the selection");
        let s = &saved.pages[0].layers.iter().flat_map(|l| &l.shapes).next();
        assert_eq!(s.map(|s| s.id), Some(keep));
        assert_eq!(total(app.doc()), before, "the drawing keeps everything");
        assert_eq!(app.file, None, "the drawing keeps no file of the part");
        assert!(app.status.contains("part.tdraw"), "{}", app.status);
        // As .cdr too.
        app.save_as_dialog();
        let st = state(&mut app);
        st.open_dir(dir.clone());
        st.set_cdr(true);
        st.name = "part".into();
        st.selected_only = true;
        let mut st = st.clone();
        assert!(app.finish_save_as(&mut st));
        let bytes = std::fs::read(dir.join("part.cdr")).unwrap_or_default();
        let (doc, _) = tracedraw_cdr::open_bytes(&bytes, "t").expect("a .cdr drawing");
        assert_eq!(total(&doc), 1, "only the selection");
        assert_eq!(app.file, None);
    }

    /// An object selected inside a group comes out alone, where the page
    /// has it; pages left empty are dropped.
    #[test]
    fn selection_document_takes_objects_out_of_groups_and_drops_empty_pages() {
        use tracedraw_core::geometry::{Affine, Rect as R};
        let mut doc =
            tracedraw_core::Document::new("t", tracedraw_core::geometry::Size::new(200.0, 200.0));
        let a = tracedraw_core::Shape::new(
            tracedraw_core::ShapeId(9001),
            ShapeKind::Rect {
                rect: R::new(0.0, 0.0, 10.0, 10.0),
                radius: 0.0,
                corners: None,
            },
        );
        let mut b = a.clone();
        b.id = tracedraw_core::ShapeId(9002);
        let mut g = tracedraw_core::Shape::new(
            tracedraw_core::ShapeId(9003),
            ShapeKind::Group {
                children: vec![a.clone(), b],
            },
        );
        g.transform = Affine::translate((50.0, 0.0));
        let mut page2 = doc.pages[0].clone();
        page2.id = tracedraw_core::PageId(77);
        page2.layers[0].shapes.clear();
        doc.pages[0].layers[0].shapes.push(g);
        doc.pages.push(page2);
        let out = selection_save_document(&doc, &[a.id]);
        assert_eq!(out.pages.len(), 1, "the empty page goes");
        let shapes = &out.pages[0].layers[0].shapes;
        assert_eq!(shapes.len(), 1);
        assert_eq!(shapes[0].id, a.id);
        assert_eq!(
            shapes[0].transform,
            Affine::translate((50.0, 0.0)),
            "where the page has it"
        );
    }
}
