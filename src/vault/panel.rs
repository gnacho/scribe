//! What Scribe Vault draws around the editor.
//!
//! Four pieces, all fed from the same index and all built here so that the
//! window only has to place them:
//!
//! - `head`, top of the sidebar: which vault is open, and the button that
//!   starts a note.
//! - `nav`, under the search entry: the views of the vault (everything,
//!   favorites, conflicts, trash) and the tree of notebooks.
//! - `library`, in place of the editor: the notes of whatever is selected on
//!   the left, as cards or as a list.
//! - `inspector`, on the right: what there is to know and to do about the
//!   note being edited.
//!
//! The layout follows Helion Notes, which gets this right: a switcher on top,
//! one obvious button, a library you can read at a glance. What is under it
//! is different, and it shows in the details: there is no database here, a
//! notebook is a folder and a vault is a folder, so everything this module
//! does ends in a rename, a `mkdir` or a small text file inside the vault.
//!
//! The panel never reads the index by itself. The window hands it over in
//! `refresh`, the panel copies the little it needs, and everything it wants
//! done to the window (open a note, rescan, move an open document) goes
//! through `Hooks`. That keeps the borrow of the index in one place.

use gettextrs::gettext;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::complete::{self, Choice};
use super::conflict::conflict_original;
use super::format::Edit;
use super::icons;
use super::inspector::{self, Ask, Inspector, Known, Reading};
use super::look::{self, Look};
use super::registry::{self, Registry};
use super::tree::{Counts, Favorites, Notebook, Trashed};
use super::weblink::{self, WebLink};
use super::{civil_from_unix, FolderStyle, FolderStyles, Vault};

/// What the library is showing.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Scope {
    /// Every note of the vault.
    #[default]
    All,
    Favorites,
    /// The "conflicted copy" files a sync left behind.
    Conflicts,
    Trash,
    /// The notebooks themselves, a card each.
    Notebooks,
    /// The notes with a task in them.
    Tasks,
    /// A notebook and the notebooks inside it, by relative path.
    Notebook(String),
}

/// Called with a note that moved: where it was and where it is.
pub type Relocate = Rc<dyn Fn(&Path, &Path)>;

/// What the panel asks of the window.
pub struct Hooks {
    /// Open a note just created, with the cursor under its title.
    pub open_new: Rc<dyn Fn(&Path)>,
    /// Open this note in the editor.
    pub open: Rc<dyn Fn(&Path)>,
    /// The vault changed on disk: read it again and repaint.
    pub rescan: Rc<dyn Fn()>,
    /// Only what is shown changed: repaint without reading the disk.
    pub repaint: Rc<dyn Fn()>,
    /// Open this folder as the vault.
    pub switch_to: Rc<dyn Fn(&Path)>,
    /// Ask the user for a folder and open it as a vault.
    pub add_vault: Rc<dyn Fn()>,
    /// Show the library (`true`) or the editor (`false`).
    pub show_library: Rc<dyn Fn(bool)>,
    /// A note moved on disk. If it is open, the document has to follow it.
    pub relocate: Relocate,
    /// A note is about to leave the vault. Close its tab if it has one, and
    /// say no if that cannot be done without losing text.
    pub release: Rc<dyn Fn(&Path) -> bool>,
    pub toast: Rc<dyn Fn(&str)>,
    /// Change the text of the open document.
    pub edit: Rc<dyn Fn(&Edit)>,
    /// The text selected in the open document.
    pub selected: Rc<dyn Fn() -> String>,
    /// The open document, as it is now.
    pub document: Rc<dyn Fn() -> Option<Document>>,
    /// The link the cursor is in, or the place for one.
    pub web_link: Rc<dyn Fn() -> Option<WebLink>>,
    /// Let the user choose a picture for the open document.
    pub insert_image: Rc<dyn Fn()>,
    /// How notes are read, and change it.
    pub reading: Rc<dyn Fn() -> Reading>,
    pub set_reading: Rc<dyn Fn(Reading)>,
}

/// A document being written, for the status bar.
pub struct Document {
    pub text: String,
    /// The line the cursor is in, from 1, and how many there are.
    pub line: i32,
    pub lines: i32,
    /// It has changes that are not in the file yet.
    pub unsaved: bool,
}

impl Document {
    fn facts(&self) -> String {
        let counts = super::tree::count(&self.text);
        let mut facts = Vec::new();
        if self.unsaved {
            facts.push(format!("\u{25cf} {}", gettext("Unsaved")));
        }
        facts.extend([
            gettext("Line {line} of {lines}")
                .replace("{line}", &self.line.to_string())
                .replace("{lines}", &self.lines.to_string()),
            words_text(counts.words),
            gettext("{} characters").replace("{}", &self.text.chars().count().to_string()),
        ]);
        let tasks = counts.todo + counts.done;
        if tasks > 0 {
            facts.push(
                gettext("{done} of {tasks} tasks done")
                    .replace("{done}", &counts.done.to_string())
                    .replace("{tasks}", &tasks.to_string()),
            );
        }
        facts.join("  \u{b7}  ")
    }
}

/// A note, as much of it as a card needs.
#[derive(Debug, Clone)]
struct Card {
    path: PathBuf,
    rel: String,
    title: String,
    notebook: String,
    counts: Counts,
    preview: String,
    text: std::sync::Arc<str>,
    modified: SystemTime,
}

/// What the look being edited belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A notebook of the open vault, by relative path.
    Notebook(String),
    /// A vault of the list, by folder.
    Vault(PathBuf),
}

/// The copy of the index the panel works from between two refreshes.
#[derive(Debug, Default)]
struct Snapshot {
    root: Option<PathBuf>,
    cards: Vec<Card>,
    notebooks: Vec<Notebook>,
    styles: FolderStyles,
    trashed: Vec<Trashed>,
    favorites: Favorites,
    filter: String,
    /// Last edited first, or by name.
    recent: bool,
}

impl Snapshot {
    /// The notes of a view that match the search, in the order they are shown.
    fn shown(&self, scope: &Scope) -> Vec<&Card> {
        let mut cards: Vec<&Card> = self
            .cards
            .iter()
            .filter(|c| match scope {
                Scope::All => true,
                Scope::Favorites => self.favorites.contains(&c.rel),
                Scope::Conflicts => conflict_original(&c.rel).is_some(),
                Scope::Tasks => c.counts.todo + c.counts.done > 0,
                Scope::Notebook(rel) => super::tree::is_under(&c.notebook, rel),
                Scope::Trash | Scope::Notebooks => false,
            })
            .filter(|c| self.matches(&c.title, &c.rel) || c.text.contains(&self.filter))
            .collect();
        // The note you are looking for is usually the last one you touched,
        // which is why that is the order to begin with.
        cards.sort_by_key(|c| c.rel.to_lowercase());
        if self.recent {
            cards.sort_by_key(|c| std::cmp::Reverse(c.modified));
        }
        cards
    }

    fn matches(&self, title: &str, rel: &str) -> bool {
        self.filter.is_empty()
            || title.to_lowercase().contains(&self.filter)
            || rel.to_lowercase().contains(&self.filter)
    }
}

/// The GNOME palette, one step of each hue. Light enough to read on the dark
/// sidebar and dark enough for the light one.
///
/// The grey is not the one of `FolderStyle::default`, which means that no
/// color was chosen.
pub const COLORS: &[&str] = &[
    "#3584e4", "#33d17a", "#e5a50a", "#ff7800", "#e01b24", "#9141ac", "#986a44", "#77767b",
];

const CSS: &str = "
.vault-brand { font-size: 1.35em; font-weight: 800; }
.vault-rail { padding: 0 13px 14px 13px; }
.vault-new-note { border-radius: 9px; padding: 9px 11px; font-weight: 700; }
.vault-new-note:hover { background-image: image(alpha(white, 0.14)); }
.vault-switcher > button { border-radius: 9px; padding: 5px 10px; font-weight: 700; }
.vault-rail entry { border-radius: 10px; min-height: 34px; margin: 9px 0; }
.vault-rail list { background: none; padding: 0; }
.vault-rail list > row {
  margin: 0 0 3px 0;
  padding: 0 9px;
  min-height: 33px;
  border-radius: 8px;
}
.vault-rail list.vault-views > row { min-height: 38px; }
.vault-rail expander-widget { margin-left: 0; }
.vault-section { font-size: 0.95em; font-weight: 700; opacity: 0.63; }
.vault-card { border-radius: 14px; padding: 0; }
.vault-card-band { min-height: 46px; border-radius: 13px 13px 0 0; }
.vault-card-band button { color: inherit; }
.vault-badge { border-radius: 24%; font-weight: 800; }
.vault-card-band .vault-badge { background: none; }
.vault-card-body { padding: 12px 14px 14px 14px; }
.vault-card-title { font-weight: 800; font-size: 1.1em; }
.vault-library-title { font-weight: 800; font-size: 1.35em; }
.vault-swatch { min-width: 22px; min-height: 22px; border-radius: 99px; padding: 0; }
.vault-count { font-size: 0.85em; }
.vault-icon-grid { background: none; }
.vault-icon-grid > child { border-radius: 9px; padding: 11px; }
.vault-chip { padding: 3px 8px; font-weight: normal; }
.vault-complete { background: none; }
.vault-complete row { border-radius: 8px; padding: 6px 10px; }
.vault-inspector { background-color: @window_bg_color; }
.vault-inspector button { border-radius: 9px; }
.vault-tabs button { padding: 4px 6px; font-size: 0.91em; font-weight: 500; }
.vault-tabs button:checked { font-weight: 700; }
.vault-inspector .vault-tool {
  padding: 6px 3px;
  min-width: 0;
  font-size: 0.93em;
  font-weight: normal;
  border-radius: 8px;
  background: alpha(currentColor, 0.065);
}
.vault-inspector .vault-insert, .vault-linked > button {
  padding: 7px 9px;
  font-weight: normal;
  background: none;
  border: 1px solid alpha(currentColor, 0.10);
}
.vault-inspector .vault-insert label { font-weight: normal; }
.vault-library { background-color: @window_bg_color; }
.vault-library .vault-card { background-color: @popover_bg_color; }
.vault-preview { line-height: 1.3; }
.vault-library flowboxchild { padding: 3px; border-radius: 17px; }
.vault-fade { background-image: linear-gradient(to bottom, alpha(@popover_bg_color, 0), @popover_bg_color); }
.vault-canvas { background-color: mix(@window_bg_color, @window_fg_color, 0.045); }
.vault-status { padding: 0 24px 7px 24px; }
.vault-sheet {
  margin: 14px 18px 7px 18px;
  border-radius: 16px;
  background-color: @view_bg_color;
  border: 1px solid alpha(@window_fg_color, 0.10);
  box-shadow: 0 2px 10px alpha(black, 0.10);
}
.vault-cover {
  margin: 16px 16px 0 16px;
  padding: 0 18px;
  min-height: 76px;
  border-radius: 12px;
  background-image:
    radial-gradient(circle at 88% 20%, alpha(white, 0.22) 0, alpha(white, 0.22) 46px, transparent 47px),
    radial-gradient(circle at 74% 120%, alpha(white, 0.14) 0, alpha(white, 0.14) 74px, transparent 75px),
    linear-gradient(115deg, alpha(black, 0.16), transparent 65%);
}
.vault-cover-name { font-size: 1.7em; font-weight: 800; padding: 8px 0; }
.vault-cover .vault-badge { background: alpha(white, 0.24); }
";

struct Inner {
    head: gtk4::Box,
    nav: gtk4::Box,
    library: gtk4::Box,
    inspector: gtk4::Revealer,
    tools: Inspector,

    page: gtk4::Box,
    back: gtk4::Button,
    status_bar: gtk4::Box,
    status_place: gtk4::Label,
    status_facts: gtk4::Label,
    sheet: gtk4::Box,
    cover: gtk4::Box,

    switcher_icon: gtk4::Box,
    switcher_label: gtk4::Label,
    switcher: gtk4::MenuButton,
    vaults_list: gtk4::ListBox,

    nav_list: gtk4::ListBox,
    tree_box: gtk4::Box,
    notes_box: gtk4::Box,
    notes_title: gtk4::Label,
    notes_list: gtk4::ListBox,
    rail: RefCell<Option<gtk4::Box>>,
    tree_list: gtk4::ListBox,
    tree_empty: gtk4::Label,

    lib_title: gtk4::Label,
    lib_subtitle: gtk4::Label,
    lib_stack: gtk4::Stack,
    lib_empty: adw::StatusPage,
    flow: gtk4::FlowBox,
    empty_trash: gtk4::Button,
    lib_look: gtk4::Button,

    info_stack: gtk4::Stack,
    info_title: gtk4::Label,
    info_where: gtk4::Label,
    info_meta: gtk4::Label,
    info_fav: gtk4::ToggleButton,
    info_fav_content: adw::ButtonContent,
    info_move: gtk4::DropDown,
    style_title: gtk4::Label,
    style_box: gtk4::Box,

    scope: RefCell<Scope>,
    /// What each row of the two lists and each card stands for, by position.
    nav_scopes: RefCell<Vec<Scope>>,
    tree_rels: RefCell<Vec<String>>,
    flow_paths: RefCell<Vec<PathBuf>>,
    notes_paths: RefCell<Vec<PathBuf>>,
    /// The library is on screen, and not a note.
    browsing: Cell<bool>,
    title: RefCell<Option<adw::WindowTitle>>,
    move_rels: RefCell<Vec<String>>,
    snapshot: RefCell<Snapshot>,
    active_note: RefCell<Option<PathBuf>>,
    link_waiting: Cell<bool>,
    registry: RefCell<Registry>,
    /// Where the list of vaults is kept, or nowhere: the tests build a window
    /// and must not write into the configuration of whoever runs them.
    registry_path: Option<PathBuf>,
    hooks: RefCell<Option<Rc<Hooks>>>,
    css: gtk4::CssProvider,
    /// Set while the panel fills its own widgets, so that the signals that
    /// fires are not taken for the user's hand.
    painting: Cell<bool>,
    monitors: RefCell<Vec<gio::FileMonitor>>,
    monitored: RefCell<Vec<PathBuf>>,
    pending_rescan: Rc<Cell<Option<glib::SourceId>>>,
}

#[derive(Clone)]
pub struct Panel {
    inner: Rc<Inner>,
}

fn css_class(prefix: &str, key: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut h);
    format!("{prefix}-{:x}", h.finish())
}

/// Key of the color of a vault, which no notebook can have: a relative path
/// does not start with a slash.
fn vault_key(root: &Path) -> String {
    format!("/vault/{}", root.to_string_lossy())
}

fn clear(parent: &gtk4::Box) {
    while let Some(child) = parent.first_child() {
        parent.remove(&child);
    }
}

fn vault_badge(entry: &registry::Entry, side: i32) -> gtk4::Widget {
    let color = css_class("vault-band", &vault_key(&entry.root));
    look::badge(&entry.icon, &entry.name, &entry.root, side, &[&color])
}

fn label(text: &str, classes: &[&str]) -> gtk4::Label {
    let l = gtk4::Label::builder()
        .label(text)
        .halign(gtk4::Align::Start)
        .xalign(0.0)
        .build();
    for c in classes {
        l.add_css_class(c);
    }
    l
}

fn section_title(text: &str) -> gtk4::Label {
    let l = label(text, &["vault-section"]);
    l.set_margin_top(12);
    l.set_margin_bottom(4);
    l
}

fn words_text(words: usize) -> String {
    match words {
        1 => gettext("1 word"),
        n => gettext("{} words").replace("{}", &n.to_string()),
    }
}

fn notes_text(notes: usize) -> String {
    match notes {
        1 => gettext("1 note"),
        n => gettext("{} notes").replace("{}", &n.to_string()),
    }
}

fn stem_of(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default()
}

/// The beginning of the note, as tall as the card has room for. What does not
/// fit fades out: a line cut through the middle looks like a mistake.
fn preview_of(card: &Card) -> gtk4::Widget {
    let text = gtk4::Label::builder()
        .use_markup(true)
        .label(&card.preview)
        .css_classes(vec!["vault-preview".to_string()])
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .xalign(0.0)
        .yalign(0.0)
        .valign(gtk4::Align::Start)
        .build();
    let fade = gtk4::Box::builder()
        .height_request(26)
        .valign(gtk4::Align::End)
        .css_classes(vec!["vault-fade".to_string()])
        .build();
    // Over an empty box, because what is laid over does not count for the
    // size: every card is as tall as the rest, whatever its note says.
    let frame = gtk4::Overlay::builder()
        .child(&gtk4::Box::new(gtk4::Orientation::Vertical, 0))
        .overflow(gtk4::Overflow::Hidden)
        .height_request(136)
        .vexpand(true)
        .margin_top(6)
        .can_target(false)
        .build();
    frame.add_overlay(&text);
    frame.add_overlay(&fade);
    frame.upcast()
}

fn notebook_card(nb: &Notebook, snap: &Snapshot) -> gtk4::Widget {
    let band = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    band.add_css_class("vault-card-band");
    band.add_css_class(&css_class("vault-band", &nb.rel));
    let icon = look::badge(
        &snap.styles.inherited(&nb.rel).icon,
        &nb.name,
        snap.root.as_deref().unwrap_or(Path::new("")),
        48,
        &[],
    );
    icon.set_margin_start(14);
    icon.set_margin_top(18);
    icon.set_margin_bottom(18);
    band.append(&icon);
    let body = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    body.add_css_class("vault-card-body");
    let title = label(&nb.name, &["vault-card-title"]);
    title.set_ellipsize(gtk4::pango::EllipsizeMode::End);
    title.set_max_width_chars(22);
    body.append(&title);
    let place = nb.rel.rsplit_once('/').map_or(String::new(), |(above, _)| {
        format!("{}  ·  ", above.replace('/', " › "))
    });
    let meta = label(
        &format!("{place}{}", notes_text(nb.total)),
        &["dim-label", "caption"],
    );
    meta.set_ellipsize(gtk4::pango::EllipsizeMode::Middle);
    meta.set_max_width_chars(26);
    body.append(&meta);
    let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    outer.add_css_class("card");
    outer.add_css_class("vault-card");
    outer.set_size_request(226, -1);
    outer.append(&band);
    outer.append(&body);
    outer.upcast()
}

fn failed(what: &str, e: &dyn std::fmt::Display) -> String {
    format!("{what}: {e}")
}

fn day_of(time: SystemTime) -> String {
    let secs = time
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (y, m, d) = civil_from_unix(secs);
    format!("{y:04}-{m:02}-{d:02}")
}

fn flat_button(text: String) -> gtk4::Button {
    gtk4::Button::builder()
        .label(text)
        .css_classes(vec!["flat".to_string()])
        .build()
}

impl Panel {
    /// Build the four pieces, empty. `registry_path` is where the list of
    /// vaults lives; without one the list is kept in memory only.
    pub fn new(registry_path: Option<PathBuf>) -> Panel {
        // ------------------------------ head ------------------------------
        let switcher_icon = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        let switcher_label = gtk4::Label::builder()
            .label(gettext("No Vault"))
            .hexpand(true)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .build();
        let switcher_content = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        switcher_content.append(&switcher_icon);
        switcher_content.append(&switcher_label);
        switcher_content.append(&gtk4::Image::from_icon_name("pan-down-symbolic"));

        let vaults_list = gtk4::ListBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .css_classes(vec!["navigation-sidebar".to_string()])
            .build();
        let add_vault = flat_button(gettext("Add a Folder as Vault…"));
        let pop_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        pop_box.set_width_request(260);
        pop_box.append(&vaults_list);
        pop_box.append(&add_vault);
        let popover = gtk4::Popover::builder().child(&pop_box).build();
        let switcher = gtk4::MenuButton::builder()
            .child(&switcher_content)
            .popover(&popover)
            .tooltip_text(gettext("Switch Vault"))
            .css_classes(vec!["vault-switcher".to_string()])
            .build();

        let new_content = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        new_content.append(&gtk4::Image::from_icon_name("list-add-symbolic"));
        new_content.append(&gtk4::Label::new(Some(&gettext("New Note"))));
        let new_note = gtk4::Button::builder()
            .child(&new_content)
            .css_classes(vec!["vault-new-note".to_string()])
            .build();

        let head = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(9)
            .margin_top(6)
            .visible(false)
            .build();
        head.append(&switcher);
        head.append(&new_note);

        // ------------------------------- nav ------------------------------
        let nav_list = gtk4::ListBox::builder()
            .selection_mode(gtk4::SelectionMode::Single)
            .css_classes(vec![
                "navigation-sidebar".to_string(),
                "vault-views".to_string(),
            ])
            .build();
        let tree_list = gtk4::ListBox::builder()
            .selection_mode(gtk4::SelectionMode::Single)
            .css_classes(vec!["navigation-sidebar".to_string()])
            .build();
        let tree_empty = gtk4::Label::builder()
            .label(gettext("No notebooks yet"))
            .xalign(0.0)
            .margin_start(9)
            .margin_top(4)
            .css_classes(vec!["dim-label".to_string()])
            .build();
        let new_notebook = gtk4::MenuButton::builder()
            .icon_name("folder-new-symbolic")
            .tooltip_text(gettext("New Notebook"))
            .css_classes(vec!["flat".to_string()])
            .halign(gtk4::Align::End)
            .hexpand(true)
            .build();
        let notebook_entry = gtk4::Entry::builder()
            .placeholder_text(gettext("Notebook name"))
            .width_chars(22)
            .build();
        let notebook_hint = gtk4::Label::builder()
            .xalign(0.0)
            .css_classes(vec!["caption".to_string(), "dim-label".to_string()])
            .build();
        let notebook_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        notebook_box.append(&notebook_hint);
        notebook_box.append(&notebook_entry);
        let notebook_pop = gtk4::Popover::builder().child(&notebook_box).build();
        new_notebook.set_popover(Some(&notebook_pop));
        let tree_header = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        tree_header.append(&section_title(&gettext("Notebooks")));
        tree_header.append(&new_notebook);

        let nav = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .visible(false)
            .build();
        // Under the views, what there is to choose from where one is: in the
        // library, the notebooks and the notes it shows; with a note open,
        // the notes around it.
        let tree_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        tree_box.append(&tree_header);
        tree_box.append(&tree_list);
        tree_box.append(&tree_empty);
        let notes_title = section_title("");
        let notes_list = gtk4::ListBox::builder()
            .selection_mode(gtk4::SelectionMode::Single)
            .css_classes(vec!["navigation-sidebar".to_string()])
            .build();
        let notes_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        notes_box.append(&notes_title);
        notes_box.append(&notes_list);
        nav.append(&nav_list);
        nav.append(&tree_box);
        nav.append(&notes_box);

        // ----------------------------- library ----------------------------
        let lib_title = label("", &["vault-library-title"]);
        let lib_subtitle = label("", &["dim-label"]);
        let titles = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        titles.set_hexpand(true);
        titles.append(&lib_title);
        titles.append(&lib_subtitle);
        let empty_trash = gtk4::Button::builder()
            .label(gettext("Empty Trash"))
            .css_classes(vec!["destructive-action".to_string()])
            .valign(gtk4::Align::Center)
            .visible(false)
            .build();
        let lib_look = gtk4::Button::builder()
            .icon_name("applications-graphics-symbolic")
            .tooltip_text(gettext("Customize the Notebook"))
            .valign(gtk4::Align::Center)
            .visible(false)
            .build();
        let sort = gtk4::ToggleButton::builder()
            .icon_name("view-sort-descending-symbolic")
            .tooltip_text(gettext("Sort by Last Edited"))
            .action_name("win.vault-sort-recent")
            .valign(gtk4::Align::Center)
            .build();
        let as_grid = gtk4::ToggleButton::builder()
            .icon_name("view-grid-symbolic")
            .tooltip_text(gettext("Cards"))
            .active(true)
            .build();
        let as_list = gtk4::ToggleButton::builder()
            .icon_name("view-list-symbolic")
            .tooltip_text(gettext("List"))
            .group(&as_grid)
            .build();
        let view_mode = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .css_classes(vec!["linked".to_string()])
            .valign(gtk4::Align::Center)
            .build();
        view_mode.append(&as_grid);
        view_mode.append(&as_list);
        let lib_header = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(12)
            .margin_start(28)
            .margin_end(28)
            .margin_top(22)
            .margin_bottom(10)
            .build();
        lib_header.append(&titles);
        lib_header.append(&empty_trash);
        lib_header.append(&lib_look);
        lib_header.append(&sort);
        lib_header.append(&view_mode);

        let flow = gtk4::FlowBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .activate_on_single_click(true)
            .homogeneous(true)
            .halign(gtk4::Align::Start)
            .min_children_per_line(1)
            .max_children_per_line(6)
            .column_spacing(16)
            .row_spacing(16)
            .margin_start(24)
            .margin_end(24)
            .margin_bottom(24)
            .valign(gtk4::Align::Start)
            .build();
        let lib_empty = adw::StatusPage::builder()
            .icon_name("accessories-text-editor-symbolic")
            .vexpand(true)
            .build();
        let lib_stack = gtk4::Stack::new();
        lib_stack.add_named(
            &gtk4::ScrolledWindow::builder()
                .hscrollbar_policy(gtk4::PolicyType::Never)
                .vexpand(true)
                .child(&flow)
                .build(),
            Some("cards"),
        );
        lib_stack.add_named(&lib_empty, Some("empty"));
        let library = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        library.add_css_class("vault-library");
        library.append(&lib_header);
        library.append(&lib_stack);

        // ------------------------------- note -----------------------------
        // The note is a sheet of paper on a darker table, as in Helion: what
        // is written is set apart from what surrounds it. The way back to the
        // library goes in the header bar, where the window puts it.
        let back = gtk4::Button::builder()
            .child(
                &adw::ButtonContent::builder()
                    .icon_name("go-previous-symbolic")
                    .label(gettext("Back"))
                    .build(),
            )
            .tooltip_text(gettext("Back to the Library"))
            .visible(false)
            .build();
        // Under it, in small: where the note is, and what is in it.
        let status = |align: gtk4::Align, ellipsize| {
            gtk4::Label::builder()
                .halign(align)
                .ellipsize(ellipsize)
                .css_classes(["caption", "dim-label", "numeric"])
                .build()
        };
        let status_place = status(gtk4::Align::Start, gtk4::pango::EllipsizeMode::Middle);
        status_place.set_hexpand(true);
        let status_facts = status(gtk4::Align::End, gtk4::pango::EllipsizeMode::End);
        let status_bar = gtk4::Box::builder()
            .spacing(18)
            .css_classes(["vault-status"])
            .visible(false)
            .build();
        status_bar.append(&status_place);
        status_bar.append(&status_facts);
        let cover = gtk4::Box::builder().spacing(14).visible(false).build();
        let sheet = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .vexpand(true)
            .build();
        sheet.append(&cover);
        let page = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        page.append(&sheet);
        page.append(&status_bar);

        // ---------------------------- inspector ---------------------------
        let info_title = label("", &["title-3"]);
        info_title.set_wrap(true);
        let info_where = label("", &["dim-label"]);
        info_where.set_wrap(true);
        info_where.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
        let info_meta = label("", &["dim-label", "caption"]);
        // Icon and text: a button takes one or the other unless it is given
        // both as its content.
        let info_fav_content = adw::ButtonContent::builder()
            .icon_name("non-starred-symbolic")
            .label(gettext("Favorite"))
            .build();
        let info_fav = gtk4::ToggleButton::builder()
            .child(&info_fav_content)
            .build();
        let info_move = gtk4::DropDown::from_strings(&[]);
        info_fav.add_css_class("vault-insert");
        info_fav_content.set_halign(gtk4::Align::Start);
        let duplicate = inspector::wide("edit-copy-symbolic", &gettext("Duplicate Note"));
        let trash = inspector::wide("user-trash-symbolic", &gettext("Move to Trash"));
        trash.add_css_class("error");
        let style_title = section_title("");
        style_title.set_margin_start(0);
        let style_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);

        let look_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        look_box.append(&style_title);
        look_box.append(&style_box);

        let note_page = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(6)
            .margin_start(14)
            .margin_end(14)
            .margin_top(14)
            .margin_bottom(14)
            .build();
        let heading = |text: String| {
            let l = section_title(&text);
            l.set_margin_start(0);
            l
        };
        note_page.append(&info_title);
        note_page.append(&info_where);
        note_page.append(&heading(gettext("Notebook")));
        note_page.append(&info_move);
        note_page.append(&heading(gettext("Statistics")));
        note_page.append(&info_meta);
        note_page.append(&heading(gettext("Actions")));
        note_page.append(&info_fav);
        note_page.append(&duplicate);
        note_page.append(&trash);

        let info_stack = gtk4::Stack::new();
        info_stack.add_named(
            &adw::StatusPage::builder()
                .icon_name("help-about-symbolic")
                .description(gettext("Open a note of the vault to see its details"))
                .css_classes(vec!["compact".to_string()])
                .build(),
            Some("none"),
        );
        info_stack.add_named(&note_page, Some("note"));
        // The panel does not exist yet and the buttons need it: they find it
        // here once it does.
        let myself: Rc<RefCell<std::rc::Weak<Inner>>> = Rc::default();
        let tools = {
            let known = Known {
                notes: {
                    let myself = myself.clone();
                    Rc::new(move |text: &str| {
                        let inner = myself.borrow().upgrade();
                        inner.map_or(Vec::new(), |inner| {
                            complete::matches(&Panel { inner }.link_choices(), text)
                        })
                    })
                },
                selected: {
                    let myself = myself.clone();
                    Rc::new(move || {
                        let inner = myself.borrow().upgrade();
                        inner
                            .and_then(|inner| Panel { inner }.hooks())
                            .map_or(String::new(), |h| (h.selected)())
                    })
                },
            };
            let myself = myself.clone();
            Inspector::new(
                move |ask| {
                    let inner = myself.borrow().upgrade();
                    if let Some(inner) = inner {
                        Panel { inner }.answer(ask);
                    }
                },
                known,
                &look_box,
                &info_stack,
            )
        };
        let inspector_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        inspector_box.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));
        inspector_box.append(&tools.root);
        let inspector = gtk4::Revealer::builder()
            .transition_type(gtk4::RevealerTransitionType::SlideLeft)
            .child(&inspector_box)
            .reveal_child(false)
            .build();

        // ------------------------------ styles ----------------------------
        let css = gtk4::CssProvider::new();
        if let Some(display) = gtk4::gdk::Display::default() {
            let fixed = gtk4::CssProvider::new();
            fixed.load_from_string(CSS);
            gtk4::style_context_add_provider_for_display(
                &display,
                &fixed,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
            gtk4::style_context_add_provider_for_display(
                &display,
                &css,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
            );
        }

        let registry = registry_path
            .as_deref()
            .map(Registry::load)
            .unwrap_or_default();

        let panel = Panel {
            inner: Rc::new(Inner {
                head,
                nav,
                library,
                inspector,
                tools,
                page,
                back,
                status_bar,
                status_place,
                status_facts,
                sheet,
                cover,
                switcher_icon,
                switcher_label,
                switcher,
                vaults_list,
                nav_list,
                tree_box,
                notes_box,
                notes_title,
                notes_list,
                rail: RefCell::new(None),
                tree_list,
                tree_empty,
                lib_title,
                lib_subtitle,
                lib_stack,
                lib_empty,
                flow,
                empty_trash,
                lib_look,
                info_stack,
                info_title,
                info_where,
                info_meta,
                info_fav,
                info_fav_content,
                info_move,
                style_title,
                style_box,
                scope: RefCell::new(Scope::All),
                nav_scopes: RefCell::new(Vec::new()),
                tree_rels: RefCell::new(Vec::new()),
                flow_paths: RefCell::new(Vec::new()),
                notes_paths: RefCell::new(Vec::new()),
                browsing: Cell::new(false),
                title: RefCell::new(None),
                move_rels: RefCell::new(Vec::new()),
                snapshot: RefCell::new(Snapshot::default()),
                active_note: RefCell::new(None),
                link_waiting: Cell::new(false),
                registry: RefCell::new(registry),
                registry_path,
                hooks: RefCell::new(None),
                css,
                painting: Cell::new(false),
                monitors: RefCell::new(Vec::new()),
                monitored: RefCell::new(Vec::new()),
                pending_rescan: Rc::new(Cell::new(None)),
            }),
        };

        // ------------------------------ signals ---------------------------
        // Every handler holds the panel weakly: the widgets own the handlers
        // and the panel owns the widgets.
        let weak = Rc::downgrade(&panel.inner);
        macro_rules! with_panel {
            (|$p:ident $(, $arg:ident)*| $body:block) => {{
                let weak = weak.clone();
                move |$($arg),*| {
                    let Some(inner) = weak.upgrade() else { return; };
                    let $p = Panel { inner };
                    $body
                }
            }};
        }

        panel.inner.back.connect_clicked(with_panel!(|p, _b| {
            if let Some(h) = p.hooks() {
                (h.show_library)(true);
            }
        }));
        panel.inner.lib_look.connect_clicked(with_panel!(|p, _b| {
            if let Scope::Notebook(rel) = p.scope() {
                p.edit_look(Target::Notebook(rel));
            }
        }));
        new_note.connect_clicked(with_panel!(|p, _b| { p.create_note() }));
        add_vault.connect_clicked(with_panel!(|p, _b| {
            p.inner.switcher.popdown();
            if let Some(h) = p.hooks() {
                (h.add_vault)();
            }
        }));
        panel
            .inner
            .vaults_list
            .connect_row_activated(with_panel!(|p, _l, row| {
                let root = {
                    let reg = p.inner.registry.borrow();
                    reg.entries
                        .get(row.index() as usize)
                        .map(|e| e.root.clone())
                };
                p.inner.switcher.popdown();
                if let (Some(root), Some(h)) = (root, p.hooks()) {
                    *p.inner.scope.borrow_mut() = Scope::All;
                    (h.switch_to)(&root);
                    (h.show_library)(true);
                }
            }));
        panel
            .inner
            .nav_list
            .connect_row_activated(with_panel!(|p, _l, row| {
                let scope = p
                    .inner
                    .nav_scopes
                    .borrow()
                    .get(row.index() as usize)
                    .cloned();
                match (scope, p.hooks()) {
                    (Some(scope), _) => p.set_scope(scope),
                    // The last row is not a view: it adds a vault.
                    (None, Some(h)) => (h.add_vault)(),
                    _ => {}
                }
            }));
        panel
            .inner
            .notes_list
            .connect_row_activated(with_panel!(|p, _l, row| {
                let path = p
                    .inner
                    .notes_paths
                    .borrow()
                    .get(row.index() as usize)
                    .cloned();
                if let (Some(path), Some(h)) = (path, p.hooks()) {
                    (h.open)(&path);
                    (h.show_library)(false);
                }
            }));
        panel
            .inner
            .tree_list
            .connect_row_activated(with_panel!(|p, _l, row| {
                let rel = p
                    .inner
                    .tree_rels
                    .borrow()
                    .get(row.index() as usize)
                    .cloned();
                if let Some(rel) = rel {
                    p.set_scope(Scope::Notebook(rel));
                }
            }));
        notebook_pop.connect_show({
            let weak = weak.clone();
            let notebook_hint = notebook_hint.clone();
            let notebook_entry = notebook_entry.clone();
            move |_| {
                let Some(inner) = weak.upgrade() else { return };
                // The new notebook goes inside the one selected, and the
                // popover says so before the name is typed.
                let text = match &*inner.scope.borrow() {
                    Scope::Notebook(rel) => gettext("Inside {}").replace("{}", rel),
                    _ => gettext("At the top of the vault"),
                };
                notebook_hint.set_label(&text);
                notebook_entry.set_text("");
                notebook_entry.grab_focus();
            }
        });
        notebook_entry.connect_activate({
            let weak = weak.clone();
            let notebook_pop = notebook_pop.clone();
            move |entry| {
                let Some(inner) = weak.upgrade() else { return };
                let name = entry.text().to_string();
                notebook_pop.popdown();
                if !name.trim().is_empty() {
                    Panel { inner }.create_notebook(&name);
                }
            }
        });
        panel
            .inner
            .flow
            .connect_child_activated(with_panel!(|p, _f, child| {
                let path = p
                    .inner
                    .flow_paths
                    .borrow()
                    .get(child.index() as usize)
                    .cloned();
                let scope = p.scope();
                if let (Scope::Notebooks, Some(rel)) = (&scope, &path) {
                    p.set_scope(Scope::Notebook(rel.to_string_lossy().to_string()));
                    return;
                }
                let in_trash = scope == Scope::Trash;
                // What is in the trash is not opened: it is put back first.
                if let (Some(path), Some(h), false) = (path, p.hooks(), in_trash) {
                    (h.open)(&path);
                    (h.show_library)(false);
                }
            }));
        as_list.connect_toggled(with_panel!(|p, b| {
            p.inner
                .flow
                .set_max_children_per_line(if b.is_active() { 1 } else { 6 });
        }));
        panel
            .inner
            .empty_trash
            .connect_clicked(with_panel!(|p, _b| { p.empty_trash() }));
        panel.inner.info_fav.connect_toggled(with_panel!(|p, _b| {
            if p.inner.painting.get() {
                return;
            }
            let path = p.inner.active_note.borrow().clone();
            if let Some(path) = path {
                p.toggle_favorite(&path);
            }
        }));
        panel
            .inner
            .info_move
            .connect_selected_notify(with_panel!(|p, d| {
                if p.inner.painting.get() {
                    return;
                }
                let dest = p
                    .inner
                    .move_rels
                    .borrow()
                    .get(d.selected() as usize)
                    .cloned();
                let path = p.inner.active_note.borrow().clone();
                if let (Some(dest), Some(path)) = (dest, path) {
                    // Not from inside the choice: moving the note fills this
                    // list again, and GTK is still using the row that was
                    // pressed. It died there.
                    let weak = Rc::downgrade(&p.inner);
                    gtk4::glib::idle_add_local_once(move || {
                        if let Some(inner) = weak.upgrade() {
                            Panel { inner }.move_note(&path, &dest);
                        }
                    });
                }
            }));
        *myself.borrow_mut() = Rc::downgrade(&panel.inner);
        duplicate.connect_clicked(with_panel!(|p, _b| {
            let path = p.inner.active_note.borrow().clone();
            if let Some(path) = path {
                p.duplicate_note(&path);
            }
        }));
        trash.connect_clicked(with_panel!(|p, _b| {
            let path = p.inner.active_note.borrow().clone();
            if let Some(path) = path {
                p.trash_note(&path);
            }
        }));

        panel
    }

    // ------------------------------ surface ------------------------------

    pub fn head(&self) -> &gtk4::Box {
        &self.inner.head
    }
    pub fn nav(&self) -> &gtk4::Box {
        &self.inner.nav
    }
    pub fn library(&self) -> &gtk4::Box {
        &self.inner.library
    }
    pub fn inspector(&self) -> &gtk4::Revealer {
        &self.inner.inspector
    }
    /// What is on the inspector, tab by tab.
    pub fn tools(&self) -> &Inspector {
        &self.inner.tools
    }
    /// The way back to the library. It is not for everybody: see `show_sheet`.
    pub fn back(&self) -> &gtk4::Button {
        &self.inner.back
    }
    /// The title of the window says the name and the folder of the document.
    /// With a note in its sheet the band and the status bar say it already,
    /// and in the library there is no document to name.
    pub fn watch_title(&self, title: &adw::WindowTitle) {
        *self.inner.title.borrow_mut() = Some(title.clone());
        let weak = Rc::downgrade(&self.inner);
        self.inner.cover.connect_visible_notify(move |_| {
            if let Some(inner) = weak.upgrade() {
                Panel { inner }.show_title();
            }
        });
        self.show_title();
        // It changes when the document is saved, and nothing else tells.
        let weak = Rc::downgrade(&self.inner);
        title.connect_title_notify(move |_| {
            if let Some(inner) = weak.upgrade() {
                Panel { inner }.look_at_cursor();
            }
        });
    }

    fn show_title(&self) {
        let inner = &self.inner;
        if let Some(title) = inner.title.borrow().as_ref() {
            title.set_visible(!inner.cover.get_visible() && !inner.browsing.get());
        }
    }

    /// Put the editor in its sheet. The boxes are there for everybody, and
    /// look like nothing until there is a vault: see `show_sheet`.
    pub fn wrap_editor(&self, editor: &impl IsA<gtk4::Widget>) -> gtk4::Box {
        self.inner.sheet.append(editor);
        self.inner.page.clone()
    }

    /// The box of the sidebar everything of this panel is in, with what the
    /// window puts there itself. It takes the look of the vault with it.
    pub fn set_rail(&self, rail: &gtk4::Box) {
        *self.inner.rail.borrow_mut() = Some(rail.clone());
    }

    /// The window went from the note to the library or back.
    pub fn set_browsing(&self, on: bool) {
        self.inner.browsing.set(on);
        self.show_title();
        // The status bar is on the page with the sheet, and comes and goes
        // with it: it says whether there is a vault.
        let inside = self.inner.status_bar.get_visible();
        self.inner.back.set_visible(inside && !on);
        match self.hooks().filter(|_| on) {
            // What was written since it was last seen is in the index, and
            // the cards show it from there.
            Some(h) => (h.repaint)(),
            None => self.paint_nav(),
        }
    }

    fn show_sheet(&self, on: bool) {
        let inner = &self.inner;
        inner.status_bar.set_visible(on);
        inner.back.set_visible(on && !inner.browsing.get());
        if let Some(rail) = &*inner.rail.borrow() {
            if on {
                rail.add_css_class("vault-rail");
            } else {
                rail.remove_css_class("vault-rail");
            }
        }
        if on {
            inner.page.add_css_class("vault-canvas");
            inner.sheet.add_css_class("vault-sheet");
            inner.sheet.set_overflow(gtk4::Overflow::Hidden);
        } else {
            inner.page.remove_css_class("vault-canvas");
            inner.sheet.remove_css_class("vault-sheet");
            inner.sheet.set_overflow(gtk4::Overflow::Visible);
            inner.cover.set_visible(false);
        }
    }

    pub fn set_hooks(&self, hooks: Hooks) {
        *self.inner.hooks.borrow_mut() = Some(Rc::new(hooks));
    }
    pub fn scope(&self) -> Scope {
        self.inner.scope.borrow().clone()
    }

    /// The folder of the vault that was open last time, for the window to
    /// start from.
    pub fn remembered_root(&self) -> Option<PathBuf> {
        self.inner
            .registry
            .borrow()
            .current()
            .map(|e| e.root.clone())
    }

    /// Titles of the cards on screen, in order. For the tests.
    pub fn card_titles(&self) -> Vec<String> {
        let snap = self.inner.snapshot.borrow();
        self.inner
            .flow_paths
            .borrow()
            .iter()
            .map(|path| {
                snap.cards
                    .iter()
                    .find(|c| &c.path == path)
                    .map(|c| c.title.clone())
                    .unwrap_or_else(|| path.to_string_lossy().to_string())
            })
            .collect()
    }

    /// Title of each card and what its notebook is drawn with, in order; a
    /// note at the top of the vault is in no notebook. For the tests.
    pub fn card_rows(&self) -> Vec<(String, Option<String>)> {
        let titles = self.card_titles();
        let snap = self.inner.snapshot.borrow();
        let paths = self.inner.flow_paths.borrow();
        paths
            .iter()
            .zip(titles)
            .map(|(path, title)| {
                let look = snap
                    .cards
                    .iter()
                    .find(|c| &c.path == path && !c.notebook.is_empty())
                    .map(|c| snap.styles.inherited(&c.notebook).icon);
                (title, look)
            })
            .collect()
    }

    /// Relative paths of the rows of the notebook tree. For the tests.
    pub fn tree_rows(&self) -> Vec<String> {
        self.inner.tree_rels.borrow().clone()
    }

    fn hooks(&self) -> Option<Rc<Hooks>> {
        self.inner.hooks.borrow().clone()
    }

    fn toast(&self, text: &str) {
        if let Some(h) = self.hooks() {
            (h.toast)(text);
        }
    }

    fn rescan(&self) {
        if let Some(h) = self.hooks() {
            (h.rescan)();
        }
    }

    fn root(&self) -> Option<PathBuf> {
        self.inner.snapshot.borrow().root.clone()
    }

    /// A vault that is only its root, to reach the operations that need
    /// nothing else.
    fn disk(&self) -> Option<Vault> {
        Some(Vault {
            root: self.root()?,
            ..Default::default()
        })
    }

    /// The notes listed in the sidebar and the one marked as open.
    #[allow(dead_code)]
    pub fn sidebar_notes(&self) -> (Vec<PathBuf>, Option<PathBuf>) {
        let inner = &self.inner;
        let paths = inner.notes_paths.borrow().clone();
        let open = inner
            .notes_list
            .selected_row()
            .and_then(|r| paths.get(r.index() as usize).cloned());
        (paths, open)
    }

    pub fn set_scope(&self, scope: Scope) {
        *self.inner.scope.borrow_mut() = scope;
        if let Some(h) = self.hooks() {
            // Showing it paints it.
            if self.inner.browsing.get() {
                (h.repaint)();
            } else {
                (h.show_library)(true);
            }
        }
    }

    // ------------------------------ refresh ------------------------------

    /// Take the index as it is now and repaint everything. `None` is "no
    /// vault": no folder has been chosen, or it could not be read.
    pub fn refresh(&self, index: Option<&Vault>, filter: &str, recent: bool) {
        let inner = &self.inner;
        inner.head.set_visible(true);
        self.show_sheet(true);
        inner.nav.set_visible(index.is_some());
        {
            let mut snap = inner.snapshot.borrow_mut();
            *snap = match index {
                Some(index) => Snapshot {
                    root: Some(index.root.clone()),
                    cards: index
                        .notes
                        .iter()
                        .map(|n| Card {
                            path: n.path.clone(),
                            rel: n.rel.clone(),
                            title: n.display_name().to_string(),
                            notebook: n.notebook().to_string(),
                            counts: n.counts,
                            preview: n.preview.clone(),
                            text: n.text.clone(),
                            modified: n.modified,
                        })
                        .collect(),
                    notebooks: index.notebooks(),
                    styles: index.styles.clone(),
                    trashed: index.trashed(),
                    favorites: Favorites::load(&index.root),
                    filter: filter.trim().to_lowercase(),
                    recent,
                },
                None => Snapshot::default(),
            };
            // A notebook that is gone cannot stay selected.
            let mut scope = inner.scope.borrow_mut();
            if let Scope::Notebook(rel) = &*scope {
                if !snap.notebooks.iter().any(|n| &n.rel == rel) {
                    *scope = Scope::All;
                }
            }
        }
        self.follow_registry();
        self.paint_css();
        self.paint_switcher();
        self.paint_nav();
        self.paint_library();
        self.paint_inspector();
        self.watch();
    }

    /// Hide everything: the vault is off.
    pub fn hide(&self) {
        self.inner.head.set_visible(false);
        self.show_sheet(false);
        self.inner.nav.set_visible(false);
        *self.inner.snapshot.borrow_mut() = Snapshot::default();
        self.paint_library();
        self.inner.monitors.borrow_mut().clear();
        self.inner.monitored.borrow_mut().clear();
    }

    /// The note being edited changed (another tab, a save).
    pub fn set_active_note(&self, path: Option<&Path>) {
        *self.inner.active_note.borrow_mut() = path.map(Path::to_path_buf);
        self.paint_notes();
        self.paint_inspector();
        self.look_at_cursor();
    }

    /// The link the cursor is in, in the dialog that changes it.
    pub fn edit_link(&self) {
        self.answer(Ask::Link);
    }

    /// Follow a document while it is written, for the button of the links and
    /// for the status bar.
    pub fn watch_cursor(&self, buffer: &impl IsA<gtk4::TextBuffer>) {
        let weak = Rc::downgrade(&self.inner);
        let look = move || {
            if let Some(inner) = weak.upgrade() {
                Panel { inner }.look_at_cursor();
            }
        };
        buffer.as_ref().connect_cursor_position_notify({
            let look = look.clone();
            move |_| look()
        });
        // Deleting forward does not move it.
        buffer.as_ref().connect_changed(move |_| look());
    }

    /// A moment after the cursor stops: finding out takes reading the note.
    fn look_at_cursor(&self) {
        if self.inner.link_waiting.replace(true) {
            return;
        }
        let weak = Rc::downgrade(&self.inner);
        glib::timeout_add_local_once(std::time::Duration::from_millis(150), move || {
            let Some(inner) = weak.upgrade() else { return };
            inner.link_waiting.set(false);
            let p = Panel { inner };
            let link = p.hooks().and_then(|h| (h.web_link)());
            p.inner.tools.show_link(link.is_some_and(|l| l.exists));
            let facts = p.hooks().and_then(|h| (h.document)());
            p.inner
                .status_facts
                .set_label(&facts.map(|d| d.facts()).unwrap_or_default());
        });
    }

    /// Whoever opened the vault (the folder dialog, a setting, a test), the
    /// list of vaults follows: the open folder is in it and is the open one.
    fn follow_registry(&self) {
        let Some(root) = self.root() else {
            return;
        };
        let changed = {
            let mut reg = self.inner.registry.borrow_mut();
            let before = (reg.entries.len(), reg.active);
            reg.open(&root);
            before != (reg.entries.len(), reg.active)
        };
        if changed {
            self.save_registry();
        }
    }

    fn save_registry(&self) {
        if let Some(path) = &self.inner.registry_path {
            if let Err(e) = self.inner.registry.borrow().save(path) {
                eprintln!("scribe: the list of vaults could not be saved: {e}");
            }
        }
    }

    fn paint_css(&self) {
        let snap = self.inner.snapshot.borrow();
        let mut css = String::new();
        let mut rule = |key: &str, color: &str| {
            css.push_str(&format!(
                ".{} {{ background-color: {color}; color: {}; }}\n",
                css_class("vault-band", key),
                look::ink_on(color),
            ));
        };
        let reg = self.inner.registry.borrow();
        // A note in no notebook has the color of its vault.
        let own = reg
            .current()
            .filter(|e| snap.root.as_ref() == Some(&e.root))
            .map_or(registry::DEFAULT_COLOR, |e| e.color.as_str());
        rule("", own);
        for nb in &snap.notebooks {
            rule(&nb.rel, &snap.styles.inherited(&nb.rel).color_or_accent());
        }
        for entry in &reg.entries {
            rule(&vault_key(&entry.root), &entry.color);
        }
        // The sidebar takes the color of the vault, so that one vault is not
        // taken for another.
        css.push_str(&format!(
            ".vault-new-note {{ background-color: {own}; color: {}; }}
.vault-rail list > row:selected {{ background-color: alpha({own}, 0.2); color: inherit; font-weight: 600; }}
.vault-inspector .vault-tabs button:checked, .vault-inspector .vault-tool:hover, .vault-linked > button {{ background: alpha({own}, 0.18); }}
.vault-linked > button:hover, .vault-inspector .vault-insert:hover {{ background: alpha({own}, 0.26); }}
.vault-inspector .vault-tool:checked {{ background: alpha({own}, 0.2); box-shadow: inset 0 0 0 1px alpha({own}, 0.7); }}\n",
            look::ink_on(own)
        ));
        for color in COLORS {
            css.push_str(&format!(
                ".{} {{ background-color: {color}; }}\n",
                css_class("vault-swatch", color)
            ));
        }
        self.inner.css.load_from_string(&css);
    }

    fn paint_switcher(&self) {
        let inner = &self.inner;
        let reg = inner.registry.borrow();
        let open = inner.snapshot.borrow().root.is_some();
        match reg.current().filter(|_| open) {
            Some(entry) => {
                inner.switcher_label.set_label(&entry.name);
                clear(&inner.switcher_icon);
                inner.switcher_icon.append(&vault_badge(entry, 22));
            }
            None => {
                inner.switcher_label.set_label(&gettext("Choose a Vault"));
                clear(&inner.switcher_icon);
                inner
                    .switcher_icon
                    .append(&gtk4::Image::from_icon_name(registry::DEFAULT_ICON));
            }
        }
        while let Some(child) = inner.vaults_list.first_child() {
            inner.vaults_list.remove(&child);
        }
        for (i, entry) in reg.entries.iter().enumerate() {
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            row.append(&vault_badge(entry, 26));
            let texts = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            texts.set_hexpand(true);
            texts.append(&label(&entry.name, &[]));
            let place = label(&entry.root.to_string_lossy(), &["caption", "dim-label"]);
            place.set_ellipsize(gtk4::pango::EllipsizeMode::Start);
            place.set_max_width_chars(28);
            texts.append(&place);
            row.append(&texts);
            let edit = gtk4::Button::builder()
                .icon_name("applications-graphics-symbolic")
                .tooltip_text(gettext("Customize the Vault"))
                .css_classes(vec!["flat".to_string(), "circular".to_string()])
                .valign(gtk4::Align::Center)
                .build();
            edit.connect_clicked({
                let weak = Rc::downgrade(&self.inner);
                let root = entry.root.clone();
                move |_| {
                    let Some(inner) = weak.upgrade() else { return };
                    inner.switcher.popdown();
                    Panel { inner }.edit_look(Target::Vault(root.clone()));
                }
            });
            row.append(&edit);
            if i == reg.active && open {
                row.append(&gtk4::Image::from_icon_name("object-select-symbolic"));
            } else {
                // Forgetting a vault takes it off this list and leaves the
                // folder alone, which the tooltip says: the icon is the one
                // of closing, not the one of deleting.
                let forget = gtk4::Button::builder()
                    .icon_name("window-close-symbolic")
                    .tooltip_text(gettext("Take off this list (the folder stays)"))
                    .css_classes(vec!["flat".to_string(), "circular".to_string()])
                    .valign(gtk4::Align::Center)
                    .build();
                let weak = Rc::downgrade(&self.inner);
                let root = entry.root.clone();
                forget.connect_clicked(move |_| {
                    let Some(inner) = weak.upgrade() else { return };
                    let p = Panel { inner };
                    let position = p.inner.registry.borrow().position(&root);
                    if let Some(position) = position {
                        p.inner.registry.borrow_mut().forget(position);
                        p.save_registry();
                        p.paint_switcher();
                    }
                });
                row.append(&forget);
            }
            inner.vaults_list.append(&row);
        }
    }

    fn paint_nav(&self) {
        let inner = &self.inner;
        inner.painting.set(true);
        let snap = inner.snapshot.borrow();
        let scope = inner.scope.borrow().clone();
        let browsing = inner.browsing.get();

        while let Some(child) = inner.nav_list.first_child() {
            inner.nav_list.remove(&child);
        }
        let conflicts = snap
            .cards
            .iter()
            .filter(|c| conflict_original(&c.rel).is_some())
            .count();
        // No figures, but for the conflicts: how many notes there are is said
        // over the cards.
        let mut rows: Vec<(Scope, &str, String, usize)> = vec![
            (
                Scope::All,
                "view-app-grid-symbolic",
                gettext("All Notes"),
                0,
            ),
            (
                Scope::Favorites,
                "starred-symbolic",
                gettext("Favorites"),
                0,
            ),
        ];
        // The row exists only while there is something to settle: a view
        // that is empty nearly always is one more row to read past.
        if conflicts > 0 {
            rows.push((
                Scope::Conflicts,
                "dialog-warning-symbolic",
                gettext("Conflicts"),
                conflicts,
            ));
        }
        rows.push((
            Scope::Trash,
            if snap.trashed.is_empty() {
                "user-trash-symbolic"
            } else {
                "user-trash-full-symbolic"
            },
            gettext("Trash"),
            0,
        ));
        rows.push((Scope::Notebooks, "folder-symbolic", gettext("Notebooks"), 0));
        rows.push((
            Scope::Tasks,
            "checkbox-checked-symbolic",
            gettext("Tasks"),
            0,
        ));
        let mut scopes = Vec::new();
        for (row_scope, icon, text, count) in rows {
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
            let image = gtk4::Image::from_icon_name(icon);
            if row_scope == Scope::Conflicts {
                image.add_css_class("warning");
            }
            row.append(&image);
            let text = label(&text, &[]);
            text.set_hexpand(true);
            row.append(&text);
            if count > 0 {
                row.append(&label(&count.to_string(), &["dim-label", "vault-count"]));
            }
            inner.nav_list.append(&row);
            if row_scope == scope && browsing {
                let last = inner.nav_list.row_at_index(scopes.len() as i32);
                inner.nav_list.select_row(last.as_ref());
            }
            scopes.push(row_scope);
        }
        let add = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
        add.append(&gtk4::Image::from_icon_name("list-add-symbolic"));
        add.append(&label(&gettext("New Vault"), &[]));
        add.set_tooltip_text(Some(&gettext("Add a Folder as Vault…")));
        inner.nav_list.append(&add);
        if let Some(row) = inner.nav_list.row_at_index(scopes.len() as i32) {
            row.set_selectable(false);
        }
        if matches!(scope, Scope::Notebook(_)) || !browsing {
            inner.nav_list.unselect_all();
        }
        *inner.nav_scopes.borrow_mut() = scopes;

        while let Some(child) = inner.tree_list.first_child() {
            inner.tree_list.remove(&child);
        }
        let root = snap.root.clone().unwrap_or_default();
        let mut rels = Vec::new();
        for nb in &snap.notebooks {
            let style = snap.styles.inherited(&nb.rel);
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
            row.set_margin_start(16 * nb.depth as i32);
            row.append(&look::badge(
                &style.icon,
                &nb.name,
                &root,
                22,
                &[&css_class("vault-band", &nb.rel)],
            ));
            let text = label(&nb.name, &[]);
            text.set_hexpand(true);
            text.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            row.append(&text);
            if nb.total > 0 {
                row.append(&label(&nb.total.to_string(), &["dim-label", "vault-count"]));
            }
            row.set_tooltip_text(Some(&nb.rel));
            inner.tree_list.append(&row);
            // The second button, where a menu is looked for, and the
            // keyboard has the button of the library header.
            if let Some(row) = inner.tree_list.row_at_index(rels.len() as i32) {
                let click = gtk4::GestureClick::builder().button(3).build();
                let weak = Rc::downgrade(&self.inner);
                let rel = nb.rel.clone();
                click.connect_pressed(move |_, _, _, _| {
                    if let Some(inner) = weak.upgrade() {
                        Panel { inner }.edit_look(Target::Notebook(rel.clone()));
                    }
                });
                row.add_controller(click);
            }
            if scope == Scope::Notebook(nb.rel.clone()) {
                let last = inner.tree_list.row_at_index(rels.len() as i32);
                inner.tree_list.select_row(last.as_ref());
            }
            rels.push(nb.rel.clone());
        }
        if !matches!(scope, Scope::Notebook(_)) {
            inner.tree_list.unselect_all();
        }
        inner.tree_empty.set_visible(rels.is_empty());
        *inner.tree_rels.borrow_mut() = rels;
        inner.tree_box.set_visible(browsing);
        inner.painting.set(false);
        drop(snap);
        self.paint_notes();
    }

    /// The list of notes of the sidebar: with the library on screen, the ones
    /// it shows; with a note, the ones of its notebook.
    fn paint_notes(&self) {
        let inner = &self.inner;
        let snap = inner.snapshot.borrow();
        let active = inner.active_note.borrow();
        let browsing = inner.browsing.get();
        let scope = inner.scope.borrow();
        let shown: Vec<&Card> = if browsing {
            match *scope {
                // What these show are not notes that can be opened.
                Scope::Trash | Scope::Notebooks => Vec::new(),
                _ => snap.shown(&scope),
            }
        } else {
            let notebook = snap
                .cards
                .iter()
                .find(|c| Some(&c.path) == active.as_ref())
                .map(|c| &c.notebook);
            let mut around: Vec<&Card> = snap
                .cards
                .iter()
                .filter(|c| Some(&c.notebook) == notebook)
                .collect();
            around.sort_by_key(|c| c.rel.to_lowercase());
            around
        };
        inner.notes_box.set_visible(!shown.is_empty());
        inner.notes_title.set_label(&if browsing {
            gettext("Notes")
        } else {
            gettext("Index")
        });
        while let Some(child) = inner.notes_list.first_child() {
            inner.notes_list.remove(&child);
        }
        for (i, card) in shown.iter().enumerate() {
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
            row.append(&gtk4::Image::from_icon_name(
                if snap.favorites.contains(&card.rel) {
                    "starred-symbolic"
                } else {
                    "text-x-generic-symbolic"
                },
            ));
            let text = label(&card.title, &[]);
            text.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            row.append(&text);
            row.set_tooltip_text(Some(&card.rel));
            inner.notes_list.append(&row);
            if !browsing && Some(&card.path) == active.as_ref() {
                let last = inner.notes_list.row_at_index(i as i32);
                inner.notes_list.select_row(last.as_ref());
            }
        }
        *inner.notes_paths.borrow_mut() = shown.iter().map(|c| c.path.clone()).collect();
    }

    fn paint_library(&self) {
        let inner = &self.inner;
        let snap = inner.snapshot.borrow();
        let scope = inner.scope.borrow().clone();
        while let Some(child) = inner.flow.first_child() {
            inner.flow.remove(&child);
        }
        let mut paths = Vec::new();

        let title = match &scope {
            Scope::All => gettext("All Notes"),
            Scope::Favorites => gettext("Favorites"),
            Scope::Conflicts => gettext("Conflicts"),
            Scope::Trash => gettext("Trash"),
            Scope::Notebooks => gettext("Notebooks"),
            Scope::Tasks => gettext("Tasks"),
            Scope::Notebook(rel) => rel.replace('/', " › "),
        };
        inner.lib_title.set_label(&title);
        inner
            .empty_trash
            .set_visible(scope == Scope::Trash && !snap.trashed.is_empty());

        inner
            .lib_look
            .set_visible(matches!(scope, Scope::Notebook(_)));

        if scope == Scope::Trash {
            for t in snap.trashed.iter().filter(|t| snap.matches(&t.rel, &t.rel)) {
                inner.flow.append(&self.trash_card(t));
                paths.push(t.path.clone());
            }
        } else if scope == Scope::Notebooks {
            for nb in snap
                .notebooks
                .iter()
                .filter(|n| snap.matches(&n.name, &n.rel))
            {
                inner.flow.append(&notebook_card(nb, &snap));
                paths.push(PathBuf::from(&nb.rel));
            }
        } else {
            for card in snap.shown(&scope) {
                inner
                    .flow
                    .append(&self.note_card(card, &snap, scope == Scope::Tasks));
                paths.push(card.path.clone());
            }
        }

        let count = paths.len();
        inner.lib_subtitle.set_label(&match (&scope, count) {
            (Scope::Notebooks, 1) => gettext("1 notebook"),
            (Scope::Notebooks, n) => gettext("{} notebooks").replace("{}", &n.to_string()),
            (_, n) => notes_text(n),
        });
        if count == 0 {
            let (icon, title, description) = if snap.root.is_none() {
                (
                    "folder-open-symbolic",
                    gettext("No Vault Open"),
                    gettext(
                        "A vault is a folder of Markdown notes. Add one from the switcher on the left.",
                    ),
                )
            } else if !snap.filter.is_empty() {
                (
                    "edit-find-symbolic",
                    gettext("No Results"),
                    gettext("No note here matches the search."),
                )
            } else {
                match scope {
                    Scope::Trash => (
                        "user-trash-symbolic",
                        gettext("The Trash Is Empty"),
                        String::new(),
                    ),
                    Scope::Favorites => (
                        "starred-symbolic",
                        gettext("No Favorites Yet"),
                        gettext("Mark a note with the star on its card."),
                    ),
                    Scope::Notebooks => (
                        "folder-symbolic",
                        gettext("No Notebooks Yet"),
                        gettext("A notebook is a folder inside the vault."),
                    ),
                    Scope::Tasks => (
                        "checkbox-checked-symbolic",
                        gettext("No Tasks Yet"),
                        gettext("The notes with a checkbox in them are shown here."),
                    ),
                    _ => (
                        "accessories-text-editor-symbolic",
                        gettext("No Notes Here Yet"),
                        gettext("“New Note” starts one in this notebook."),
                    ),
                }
            };
            inner.lib_empty.set_icon_name(Some(icon));
            inner.lib_empty.set_title(&title);
            inner.lib_empty.set_description(Some(&description));
            inner.lib_stack.set_visible_child_name("empty");
        } else {
            inner.lib_stack.set_visible_child_name("cards");
        }
        *inner.flow_paths.borrow_mut() = paths;
    }

    fn note_card(&self, card: &Card, snap: &Snapshot, tasks: bool) -> gtk4::Widget {
        let style = snap.styles.inherited(&card.notebook);
        let band = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        band.add_css_class("vault-card-band");
        band.add_css_class(&css_class("vault-band", &card.notebook));
        let icon = look::badge(
            &style.icon,
            card.notebook.rsplit('/').next().unwrap_or(""),
            snap.root.as_deref().unwrap_or(Path::new("")),
            26,
            &[],
        );
        icon.set_margin_start(12);
        icon.set_margin_end(8);
        band.append(&icon);
        // A label asks for the width of its whole text unless it is told how
        // many characters are enough, and a card that asks for the width of
        // its excerpt is a card per row.
        let title = label(&card.title, &["vault-card-title"]);
        title.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        title.set_max_width_chars(16);
        title.set_hexpand(true);
        title.set_tooltip_text(Some(&card.title));
        band.append(&title);

        let is_fav = snap.favorites.contains(&card.rel);
        let star = gtk4::Button::builder()
            .icon_name(if is_fav {
                "starred-symbolic"
            } else {
                "non-starred-symbolic"
            })
            .tooltip_text(if is_fav {
                gettext("Remove from Favorites")
            } else {
                gettext("Add to Favorites")
            })
            .css_classes(vec!["flat".to_string(), "circular".to_string()])
            .valign(gtk4::Align::Center)
            .margin_end(6)
            .build();
        {
            let weak = Rc::downgrade(&self.inner);
            let path = card.path.clone();
            star.connect_clicked(move |_| {
                if let Some(inner) = weak.upgrade() {
                    Panel { inner }.toggle_favorite(&path);
                }
            });
        }
        band.append(&star);

        let body = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        body.add_css_class("vault-card-body");
        let place = if card.notebook.is_empty() {
            String::new()
        } else {
            format!("{}  ·  ", card.notebook.replace('/', " › "))
        };
        let meta = label(
            &if tasks {
                format!(
                    "{}  ·  {}",
                    gettext("{} to do").replace("{}", &card.counts.todo.to_string()),
                    gettext("{} done").replace("{}", &card.counts.done.to_string())
                )
            } else {
                format!("{place}{}", words_text(card.counts.words))
            },
            &["dim-label", "caption"],
        );
        meta.set_ellipsize(gtk4::pango::EllipsizeMode::Middle);
        meta.set_max_width_chars(26);
        body.append(&meta);
        body.append(&preview_of(card));

        let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        outer.add_css_class("card");
        outer.add_css_class("vault-card");
        outer.set_size_request(226, 244);
        outer.append(&band);
        outer.append(&body);
        outer.upcast()
    }

    fn trash_card(&self, trashed: &Trashed) -> gtk4::Widget {
        let body = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        body.add_css_class("vault-card-body");
        let name = trashed.rel.rsplit('/').next().unwrap_or(&trashed.rel);
        let title = label(name, &["vault-card-title"]);
        title.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        title.set_max_width_chars(22);
        body.append(&title);
        let from = trashed
            .rel
            .rsplit_once('/')
            .map(|(dir, _)| dir)
            .unwrap_or("");
        if !from.is_empty() {
            body.append(&label(&from.replace('/', " › "), &["dim-label", "caption"]));
        }
        let restore = gtk4::Button::builder()
            .label(gettext("Put Back"))
            .halign(gtk4::Align::Start)
            .valign(gtk4::Align::End)
            .vexpand(true)
            .build();
        {
            let weak = Rc::downgrade(&self.inner);
            let path = trashed.path.clone();
            restore.connect_clicked(move |_| {
                let Some(inner) = weak.upgrade() else { return };
                let p = Panel { inner };
                let Some(disk) = p.disk() else { return };
                match disk.restore(&path) {
                    Ok(_) => p.rescan(),
                    Err(e) => p.toast(&failed(&gettext("The note could not be put back"), &e)),
                }
            });
        }
        body.append(&restore);
        let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        outer.add_css_class("card");
        outer.add_css_class("vault-card");
        outer.set_size_request(210, 110);
        outer.append(&body);
        outer.upcast()
    }

    /// What is around the sheet: the color and the icon of the notebook of the
    /// note, and where it is. A document that is not a note of this vault has
    /// neither.
    fn paint_surroundings(&self, card: Option<&Card>, snap: &Snapshot) {
        let inner = &self.inner;
        let place = card.map(|c| format!("{}.md", c.rel.replace('/', " / ")));
        inner
            .status_place
            .set_label(place.as_deref().unwrap_or_default());
        inner.cover.set_visible(card.is_some());
        let Some(card) = card else { return };
        inner
            .cover
            .set_css_classes(&["vault-cover", &css_class("vault-band", &card.notebook)]);
        clear(&inner.cover);
        inner.cover.append(&look::badge(
            &snap.styles.inherited(&card.notebook).icon,
            card.notebook.rsplit('/').next().unwrap_or(""),
            snap.root.as_deref().unwrap_or(Path::new("")),
            44,
            &[],
        ));
        let name = card.rel.rsplit('/').next().unwrap_or(&card.rel);
        inner.cover.append(
            &gtk4::Label::builder()
                .label(name)
                .tooltip_text(name)
                .xalign(0.0)
                .hexpand(true)
                .wrap(true)
                .wrap_mode(gtk4::pango::WrapMode::WordChar)
                .lines(2)
                .ellipsize(gtk4::pango::EllipsizeMode::End)
                .css_classes(["vault-cover-name"])
                .build(),
        );
    }

    fn paint_inspector(&self) {
        let inner = &self.inner;
        inner.painting.set(true);
        let snap = inner.snapshot.borrow();
        let active = inner.active_note.borrow().clone();
        let card = active
            .as_ref()
            .and_then(|path| snap.cards.iter().find(|c| &c.path == path));
        self.paint_surroundings(card, &snap);
        if let Some(h) = self.hooks() {
            inner.tools.show_reading((h.reading)());
        }
        let Some(card) = card else {
            inner.info_stack.set_visible_child_name("none");
            clear(&inner.style_box);
            inner.style_title.set_visible(false);
            inner.painting.set(false);
            return;
        };
        inner.info_stack.set_visible_child_name("note");
        inner.info_title.set_label(&card.title);
        inner.info_where.set_label(&format!("{}.md", card.rel));
        inner.info_meta.set_label(
            &[
                words_text(card.counts.words),
                gettext("{} characters").replace("{}", &card.text.chars().count().to_string()),
                gettext("{} to do").replace("{}", &card.counts.todo.to_string()),
                gettext("{} done").replace("{}", &card.counts.done.to_string()),
                gettext("Last change: {}").replace("{}", &day_of(card.modified)),
            ]
            .join("\n"),
        );
        let is_fav = snap.favorites.contains(&card.rel);
        inner.info_fav.set_active(is_fav);
        inner.info_fav_content.set_icon_name(if is_fav {
            "starred-symbolic"
        } else {
            "non-starred-symbolic"
        });

        // Where the note can go: the top of the vault and every notebook.
        let mut rels = vec![String::new()];
        rels.extend(snap.notebooks.iter().map(|n| n.rel.clone()));
        let top = gettext("Top of the vault");
        let names: Vec<&str> = rels
            .iter()
            .map(|r| {
                if r.is_empty() {
                    top.as_str()
                } else {
                    r.as_str()
                }
            })
            .collect();
        inner
            .info_move
            .set_model(Some(&gtk4::StringList::new(&names)));
        let at = rels.iter().position(|r| r == &card.notebook).unwrap_or(0);
        inner.info_move.set_selected(at as u32);
        *inner.move_rels.borrow_mut() = rels;

        // Icon and color of the notebook the note is in. A note at the top
        // of the vault is in no notebook, so there is nothing to style.
        while let Some(child) = inner.style_box.first_child() {
            inner.style_box.remove(&child);
        }
        inner.style_title.set_visible(!card.notebook.is_empty());
        if !card.notebook.is_empty() {
            inner.style_title.set_label(
                &gettext("Look of “{}”")
                    .replace("{}", card.notebook.rsplit('/').next().unwrap_or("")),
            );
            let current = snap.styles.inherited(&card.notebook);
            let content = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
            content.append(&look::badge(
                &current.icon,
                card.notebook.rsplit('/').next().unwrap_or(""),
                snap.root.as_deref().unwrap_or(Path::new("")),
                26,
                &[&css_class("vault-band", &card.notebook)],
            ));
            content.append(&gtk4::Label::new(Some(&gettext("Customize…"))));
            let edit = gtk4::Button::builder().child(&content).build();
            let weak = Rc::downgrade(&self.inner);
            let notebook = card.notebook.clone();
            edit.connect_clicked(move |_| {
                if let Some(inner) = weak.upgrade() {
                    Panel { inner }.edit_look(Target::Notebook(notebook.clone()));
                }
            });
            // The colors at hand; the dialog has the rest.
            let colors = gtk4::Box::builder().homogeneous(true).build();
            for color in COLORS {
                let b = gtk4::Button::builder()
                    .css_classes(["vault-swatch".to_string(), css_class("vault-swatch", color)])
                    .halign(gtk4::Align::Center)
                    .focus_on_click(false)
                    .tooltip_text(*color)
                    .build();
                if color.eq_ignore_ascii_case(&current.color) {
                    b.set_child(Some(&gtk4::Image::from_icon_name("object-select-symbolic")));
                }
                let weak = Rc::downgrade(&self.inner);
                let (notebook, icon) = (card.notebook.clone(), current.icon.clone());
                b.connect_clicked(move |_| {
                    if let Some(inner) = weak.upgrade() {
                        Panel { inner }.set_look(
                            &Target::Notebook(notebook.clone()),
                            Some(FolderStyle {
                                icon: icon.clone(),
                                color: color.to_string(),
                            }),
                        );
                    }
                });
                colors.append(&b);
            }
            inner.style_box.append(&colors);
            inner.style_box.append(&edit);
        }
        inner.painting.set(false);
    }

    // ------------------------------ actions ------------------------------

    /// The notebook a new note or a new notebook goes into: the one selected,
    /// or the top of the vault.
    fn target_notebook(&self) -> String {
        match &*self.inner.scope.borrow() {
            Scope::Notebook(rel) => rel.clone(),
            _ => String::new(),
        }
    }

    /// Do what a button of the inspector wants.
    fn answer(&self, ask: Ask) {
        let Some(h) = self.hooks() else { return };
        match ask {
            Ask::Edit(Edit::Inline(text)) if text.is_empty() => {
                (h.edit)(&Edit::Inline(super::today_stamp()))
            }
            Ask::Edit(edit) => (h.edit)(&edit),
            Ask::Image => (h.insert_image)(),
            Ask::LinkedNote(name) => self.create_linked(&name),
            Ask::LinkTo(target) => (h.edit)(&Edit::LinkTo(target)),
            Ask::Link => {
                let window = self.inner.library.root().and_downcast::<gtk4::Window>();
                if let (Some(window), Some(link)) = (window, (h.web_link)()) {
                    weblink::ask(&window, link, h.edit.clone());
                }
            }
            Ask::NewNote => self.create_note(),
            Ask::Reading(reading) => {
                (h.set_reading)(reading);
                self.inner.tools.show_reading((h.reading)());
            }
        }
    }

    /// A new note next to the open one, and a link to it where the cursor is.
    /// The open note stays open: what was being written is there.
    fn create_linked(&self, name: &str) {
        let (Some(disk), Some(h)) = (self.disk(), self.hooks()) else {
            return;
        };
        let active = self.inner.active_note.borrow().clone();
        let notebook = active
            .and_then(|path| self.notebook_of(&path))
            .unwrap_or_default();
        // If it is there already, it is that one that is meant.
        let there = self
            .link_choices()
            .into_iter()
            .find(|c| c.name.to_lowercase() == name.to_lowercase());
        if let Some(there) = there {
            (h.edit)(&Edit::LinkTo(there.target));
            return;
        }
        match disk.create_note_under(&notebook, name) {
            Ok(path) => {
                self.rescan();
                let target = self
                    .link_choices_with_path()
                    .into_iter()
                    .find(|(at, _)| *at == path)
                    .map(|(_, c)| c.target)
                    .unwrap_or_else(|| stem_of(&path));
                (h.edit)(&Edit::LinkTo(target));
            }
            Err(e) => self.toast(&failed(&gettext("The note could not be created"), &e)),
        }
    }

    /// The notes of the vault and what a link to each has to say: the name of
    /// its file, and the whole path only if another note has the same name.
    fn link_choices_with_path(&self) -> Vec<(PathBuf, Choice)> {
        let snap = self.inner.snapshot.borrow();
        let mut times: HashMap<String, usize> = HashMap::new();
        for card in &snap.cards {
            *times.entry(stem_of(&card.path).to_lowercase()).or_default() += 1;
        }
        snap.cards
            .iter()
            .map(|card| {
                let stem = stem_of(&card.path);
                let only = times.get(&stem.to_lowercase()) == Some(&1);
                (
                    card.path.clone(),
                    Choice {
                        name: card.title.clone(),
                        target: if only { stem } else { card.rel.clone() },
                        place: card.notebook.clone(),
                    },
                )
            })
            .collect()
    }

    /// What can be linked to. Nothing with no vault.
    pub fn link_choices(&self) -> Vec<Choice> {
        self.link_choices_with_path()
            .into_iter()
            .map(|(_, c)| c)
            .collect()
    }

    /// A copy of a note in the same notebook, open to be changed. It is the
    /// copy of what is saved.
    fn duplicate_note(&self, path: &Path) {
        let (Some(disk), Some(h)) = (self.disk(), self.hooks()) else {
            return;
        };
        let notebook = self.notebook_of(path).unwrap_or_default();
        let name = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let name = gettext("{} (copy)").replace("{}", &name);
        let done = std::fs::read(path).and_then(|text| {
            let copy = disk.create_note_under(&notebook, &name)?;
            std::fs::write(&copy, text)?;
            Ok(copy)
        });
        match done {
            Ok(copy) => {
                self.rescan();
                (h.open)(&copy);
            }
            Err(e) => self.toast(&failed(&gettext("The note could not be copied"), &e)),
        }
    }

    fn create_note(&self) {
        let Some(disk) = self.disk() else {
            // No vault yet: the one obvious button leads to choosing one.
            if let Some(h) = self.hooks() {
                (h.add_vault)();
            }
            return;
        };
        match disk.create_note_under(&self.target_notebook(), &gettext("Untitled")) {
            Ok(path) => {
                self.rescan();
                if let Some(h) = self.hooks() {
                    (h.open_new)(&path);
                    (h.show_library)(false);
                }
            }
            Err(e) => self.toast(&failed(&gettext("The note could not be created"), &e)),
        }
    }

    fn create_notebook(&self, name: &str) {
        let Some(disk) = self.disk() else { return };
        match disk.create_notebook(&self.target_notebook(), name) {
            Ok(rel) => {
                *self.inner.scope.borrow_mut() = Scope::Notebook(rel);
                self.rescan();
                if let Some(h) = self.hooks() {
                    (h.show_library)(true);
                }
            }
            Err(e) => self.toast(&failed(&gettext("The notebook could not be created"), &e)),
        }
    }

    fn rel_of(&self, path: &Path) -> Option<String> {
        self.inner
            .snapshot
            .borrow()
            .cards
            .iter()
            .find(|c| c.path == path)
            .map(|c| c.rel.clone())
    }

    fn notebook_of(&self, path: &Path) -> Option<String> {
        self.inner
            .snapshot
            .borrow()
            .cards
            .iter()
            .find(|c| c.path == path)
            .map(|c| c.notebook.clone())
    }

    fn toggle_favorite(&self, path: &Path) {
        let (Some(rel), Some(root)) = (self.rel_of(path), self.root()) else {
            return;
        };
        let mut favs = Favorites::load(&root);
        favs.toggle(&rel);
        if let Err(e) = favs.save(&root) {
            self.toast(&failed(&gettext("The favorite could not be saved"), &e));
            return;
        }
        if let Some(h) = self.hooks() {
            (h.repaint)();
        }
    }

    fn move_note(&self, path: &Path, notebook: &str) {
        let Some(disk) = self.disk() else { return };
        // A favorite is a path: it has to follow the note.
        let old_rel = self.rel_of(path);
        match disk.move_note(path, notebook) {
            Ok(dest) if dest != path => {
                if let Some(old_rel) = old_rel {
                    let mut favs = Favorites::load(&disk.root);
                    if favs.contains(&old_rel) {
                        favs.toggle(&old_rel);
                        if let Ok(rel) = dest.strip_prefix(&disk.root) {
                            favs.toggle(
                                &rel.with_extension("").to_string_lossy().replace('\\', "/"),
                            );
                        }
                        let _ = favs.save(&disk.root);
                    }
                }
                if let Some(h) = self.hooks() {
                    (h.relocate)(path, &dest);
                }
                *self.inner.active_note.borrow_mut() = Some(dest);
                self.rescan();
            }
            Ok(_) => {}
            Err(e) => {
                self.toast(&failed(&gettext("The note could not be moved"), &e));
                self.paint_inspector();
            }
        }
    }

    fn trash_note(&self, path: &Path) {
        let Some(disk) = self.disk() else { return };
        let Some(h) = self.hooks() else { return };
        if !(h.release)(path) {
            self.toast(&gettext("Save the note before moving it to the trash"));
            return;
        }
        match disk.trash_note(path) {
            Ok(_) => {
                self.toast(&gettext("Moved to the trash"));
                self.rescan();
                (h.show_library)(true);
            }
            Err(e) => self.toast(&failed(&gettext("The note could not be moved"), &e)),
        }
    }

    fn empty_trash(&self) {
        let Some(disk) = self.disk() else { return };
        let Some(window) = self.inner.library.root().and_downcast::<gtk4::Window>() else {
            return;
        };
        // It says what goes, which is not only notes: whatever another
        // program left in the folder goes too.
        let dialog = adw::MessageDialog::new(
            Some(&window),
            Some(&gettext("Empty the Trash?")),
            Some(
                &gettext("Files that will go to the trash of the system: {}.")
                    .replace("{}", &disk.trash_file_count().to_string()),
            ),
        );
        dialog.add_response("cancel", &gettext("_Cancel"));
        dialog.add_response("empty", &gettext("_Empty Trash"));
        dialog.set_response_appearance("empty", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let weak = Rc::downgrade(&self.inner);
        dialog.choose(gio::Cancellable::NONE, move |response| {
            if response != "empty" {
                return;
            }
            let Some(inner) = weak.upgrade() else { return };
            let p = Panel { inner };
            let sent = disk.empty_trash_into(|path| {
                gio::File::for_path(path)
                    .trash(gio::Cancellable::NONE)
                    .map_err(|e| std::io::Error::other(e.message().to_string()))
            });
            p.rescan();
            if let Err(e) = sent {
                p.delete_trash(&window, disk, &e.to_string());
            }
        });
    }

    /// Some disks have no trash (a network folder, a USB stick). Deleting is
    /// then the only way to empty ours, and that cannot be undone, so it is
    /// asked apart and never done as a consequence of the first answer.
    fn delete_trash(&self, window: &gtk4::Window, disk: Vault, reason: &str) {
        let dialog = adw::MessageDialog::new(
            Some(window),
            Some(&gettext("Delete for Good?")),
            Some(&format!(
                "{}\n\n{reason}",
                gettext("Files that could not go to the trash of the system: {}. Deleting them cannot be undone.")
                    .replace("{}", &disk.trash_file_count().to_string())
            )),
        );
        dialog.add_response("cancel", &gettext("_Cancel"));
        dialog.add_response("delete", &gettext("_Delete for Good"));
        dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let weak = Rc::downgrade(&self.inner);
        dialog.choose(gio::Cancellable::NONE, move |response| {
            if response != "delete" {
                return;
            }
            let Some(inner) = weak.upgrade() else { return };
            let p = Panel { inner };
            if let Err(e) = disk.empty_trash() {
                p.toast(&failed(&gettext("The trash could not be emptied"), &e));
            }
            p.rescan();
        });
    }

    // -------------------------------- look -------------------------------

    /// What something is called and drawn with now, and the vault its own
    /// pictures are in.
    fn look_of(&self, target: &Target) -> Option<(String, PathBuf, FolderStyle)> {
        match target {
            Target::Notebook(rel) => {
                let root = self.root()?;
                let mut style = self.inner.snapshot.borrow().styles.inherited(rel);
                style.color = style.color_or_accent();
                let name = rel.rsplit('/').next().unwrap_or(rel).to_string();
                Some((name, root, style))
            }
            Target::Vault(root) => {
                let reg = self.inner.registry.borrow();
                let entry = reg.entries.get(reg.position(root)?)?;
                let style = FolderStyle {
                    icon: entry.icon.clone(),
                    color: entry.color.clone(),
                };
                Some((entry.name.clone(), root.clone(), style))
            }
        }
    }

    /// Write a look down and repaint. `None` goes back to the one it had
    /// before anybody chose.
    pub fn set_look(&self, target: &Target, style: Option<FolderStyle>) {
        match target {
            Target::Notebook(rel) => {
                let Some(root) = self.root() else { return };
                let mut styles = FolderStyles::load(&root);
                match style {
                    Some(style) => styles.set(rel, style),
                    None => styles.unset(rel),
                }
                match styles.save(&root) {
                    Ok(()) => self.rescan(),
                    Err(e) => self.toast(&failed(&gettext("The look could not be saved"), &e)),
                }
            }
            Target::Vault(root) => {
                let style = style.unwrap_or(FolderStyle {
                    icon: registry::DEFAULT_ICON.to_string(),
                    color: registry::DEFAULT_COLOR.to_string(),
                });
                {
                    let mut reg = self.inner.registry.borrow_mut();
                    let Some(i) = reg.position(root) else { return };
                    reg.entries[i].icon = style.icon;
                    reg.entries[i].color = style.color;
                }
                self.save_registry();
                self.paint_css();
                self.paint_switcher();
            }
        }
    }

    /// The dialog where a notebook or a vault gets its icon and its color.
    /// Each choice is applied as it is made, so what is being decided is seen
    /// in the sidebar and not only here.
    pub fn edit_look(&self, target: Target) {
        let Some((name, root, style)) = self.look_of(&target) else {
            return;
        };
        let color_key = match &target {
            Target::Notebook(rel) => rel.clone(),
            Target::Vault(root) => vault_key(root),
        };
        let current = Rc::new(RefCell::new(style));
        let filling = Rc::new(Cell::new(false));

        let preview = gtk4::Box::builder().halign(gtk4::Align::Center).build();
        let kinds = [
            gettext("Icon"),
            gettext("First Letter"),
            gettext("Initials"),
            gettext("Initials (camelCase)"),
            gettext("Initials (snake_case)"),
            gettext("Your Own Image"),
        ];
        let kinds: Vec<&str> = kinds.iter().map(String::as_str).collect();
        let kind = adw::ComboRow::builder()
            .title(gettext("Shown As"))
            .model(&gtk4::StringList::new(&kinds))
            .build();
        let pick = gtk4::Button::builder()
            .label(gettext("Choose…"))
            .valign(gtk4::Align::Center)
            .build();
        let pick_row = adw::ActionRow::builder()
            .title(gettext("Image"))
            .subtitle(gettext("A small copy is kept in the vault"))
            .build();
        pick_row.add_suffix(&pick);
        let color_button = gtk4::ColorDialogButton::new(Some(
            gtk4::ColorDialog::builder().with_alpha(false).build(),
        ));
        color_button.set_valign(gtk4::Align::Center);
        let color_row = adw::ActionRow::builder()
            .title(gettext("Another Color"))
            .build();
        color_row.add_suffix(&color_button);

        let icons = gtk4::FlowBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .homogeneous(true)
            .min_children_per_line(6)
            .max_children_per_line(8)
            .build();
        let swatches = gtk4::Box::builder()
            .spacing(10)
            .halign(gtk4::Align::Center)
            .build();
        let group = adw::PreferencesGroup::new();
        group.add(&kind);
        group.add(&pick_row);
        let color_group = adw::PreferencesGroup::new();
        color_group.add(&color_row);
        let reset = flat_button(gettext("Back to the Default"));
        reset.set_halign(gtk4::Align::Center);

        let body = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(16)
            .margin_start(18)
            .margin_end(18)
            .margin_top(6)
            .margin_bottom(18)
            .build();
        body.append(&preview);
        body.append(&group);
        body.append(&icons);
        body.append(&swatches);
        body.append(&color_group);
        body.append(&reset);

        let mut icon_buttons: Vec<(&'static str, gtk4::Button)> = Vec::new();
        for icon in icons::AT_HAND {
            let b = gtk4::Button::builder()
                .child(&icons::Glyph::new(icon, 20))
                .tooltip_text(icon.replace('-', " "))
                .css_classes(["flat"])
                .build();
            icons.append(&b);
            icon_buttons.push((icon, b));
        }
        // The rest of them. It is marked when the one in use is from there.
        let more = gtk4::Button::builder()
            .tooltip_text(gettext("More Icons…"))
            .css_classes(["flat"])
            .build();
        icons.append(&more);
        let mut color_buttons: Vec<(&'static str, gtk4::Button)> = Vec::new();
        for color in COLORS {
            let b = gtk4::Button::builder()
                .css_classes(vec![
                    "vault-swatch".to_string(),
                    css_class("vault-swatch", color),
                ])
                .tooltip_text(*color)
                .build();
            swatches.append(&b);
            color_buttons.push((color, b));
        }

        // Everything in the dialog is set from `current`, in one place.
        let show: Rc<dyn Fn()> = {
            let (current, filling) = (current.clone(), filling.clone());
            let (preview, kind) = (preview.clone(), kind.clone());
            let (icons, pick_row, more) = (icons.clone(), pick_row.clone(), more.clone());
            let (icon_buttons, color_buttons) = (icon_buttons.clone(), color_buttons.clone());
            let color_button = color_button.clone();
            let (name, root) = (name.clone(), root.clone());
            Rc::new(move || {
                let style = current.borrow().clone();
                filling.set(true);
                clear(&preview);
                preview.append(&look::badge(
                    &style.icon,
                    &name,
                    &root,
                    72,
                    &[&css_class("vault-band", &color_key)],
                ));
                let at = match Look::parse(&style.icon) {
                    Some(Look::First) => 1,
                    Some(Look::Initials) => 2,
                    Some(Look::Camel) => 3,
                    Some(Look::Snake) => 4,
                    Some(Look::Image(_)) => 5,
                    _ => 0,
                };
                kind.set_selected(at);
                icons.set_visible(at == 0);
                pick_row.set_visible(at == 5);
                let chosen = match Look::parse(&style.icon) {
                    Some(Look::Lucide(name)) => name,
                    // The plain notebook.
                    Some(Look::Icon(name)) if name == FolderStyle::default().icon => {
                        "folder".to_string()
                    }
                    _ => String::new(),
                };
                let mark = |b: &gtk4::Button, on: bool| {
                    b.set_css_classes(&[if on { "suggested-action" } else { "flat" }])
                };
                for (icon, b) in &icon_buttons {
                    mark(b, *icon == chosen);
                }
                mark(
                    &more,
                    !chosen.is_empty() && !icon_buttons.iter().any(|(icon, _)| *icon == chosen),
                );
                for (color, b) in &color_buttons {
                    b.set_child(
                        color
                            .eq_ignore_ascii_case(&style.color)
                            .then(|| gtk4::Image::from_icon_name("object-select-symbolic"))
                            .as_ref(),
                    );
                }
                if let Ok(rgba) = gtk4::gdk::RGBA::parse(&style.color) {
                    color_button.set_rgba(&rgba);
                }
                filling.set(false);
            })
        };
        let apply: Rc<dyn Fn(Option<FolderStyle>)> = {
            let weak = Rc::downgrade(&self.inner);
            let (current, show) = (current.clone(), show.clone());
            Rc::new(move |style| {
                let Some(inner) = weak.upgrade() else { return };
                let p = Panel { inner };
                p.set_look(&target, style);
                if let Some((_, _, style)) = p.look_of(&target) {
                    *current.borrow_mut() = style;
                }
                show();
            })
        };
        let with_look: Rc<dyn Fn(Look)> = {
            let (current, apply) = (current.clone(), apply.clone());
            Rc::new(move |look| {
                let color = current.borrow().color.clone();
                apply(Some(FolderStyle {
                    icon: look.store(),
                    color,
                }));
            })
        };
        let with_color: Rc<dyn Fn(String)> = {
            let (current, apply) = (current.clone(), apply.clone());
            Rc::new(move |color| {
                let icon = current.borrow().icon.clone();
                apply(Some(FolderStyle { icon, color }));
            })
        };

        for (icon, b) in &icon_buttons {
            let (icon, with_look) = (*icon, with_look.clone());
            b.connect_clicked(move |_| with_look(Look::Lucide(icon.to_string())));
        }
        more.set_child(Some(&icons::Glyph::new("plus", 20)));
        more.connect_clicked({
            let with_look = with_look.clone();
            move |b| {
                let with_look = with_look.clone();
                icons::choose(b, move |name| with_look(Look::Lucide(name.to_string())));
            }
        });
        for (color, b) in &color_buttons {
            let (color, with_color) = (*color, with_color.clone());
            b.connect_clicked(move |_| with_color(color.to_string()));
        }
        color_button.connect_rgba_notify({
            let filling = filling.clone();
            move |b| {
                if filling.get() {
                    return;
                }
                let c = b.rgba();
                let part = |v: f32| (v * 255.0).round() as u8;
                with_color(format!(
                    "#{:02x}{:02x}{:02x}",
                    part(c.red()),
                    part(c.green()),
                    part(c.blue())
                ));
            }
        });
        kind.connect_selected_notify({
            let (with_look, icons, pick_row) = (with_look.clone(), icons.clone(), pick_row.clone());
            move |row| {
                if filling.get() {
                    return;
                }
                match row.selected() {
                    1 => with_look(Look::First),
                    2 => with_look(Look::Initials),
                    3 => with_look(Look::Camel),
                    4 => with_look(Look::Snake),
                    // There is no picture yet: the row to choose one shows
                    // up and what is drawn does not change until it is.
                    5 => {
                        icons.set_visible(false);
                        pick_row.set_visible(true);
                    }
                    _ => with_look(Look::Icon(FolderStyle::default().icon)),
                }
            }
        });
        reset.connect_clicked(move |_| apply(None));
        pick.connect_clicked({
            let weak = Rc::downgrade(&self.inner);
            move |b| {
                let filter = gtk4::FileFilter::new();
                filter.set_name(Some(&gettext("Images")));
                filter.add_pixbuf_formats();
                let filters = gio::ListStore::new::<gtk4::FileFilter>();
                filters.append(&filter);
                let chooser = gtk4::FileDialog::builder()
                    .title(gettext("Choose an Image"))
                    .filters(&filters)
                    .build();
                let window = b.root().and_downcast::<gtk4::Window>();
                let (weak, root, with_look) = (weak.clone(), root.clone(), with_look.clone());
                chooser.open(window.as_ref(), gio::Cancellable::NONE, move |chosen| {
                    let Some(path) = chosen.ok().and_then(|f| f.path()) else {
                        return;
                    };
                    match look::import_image(&root, &path) {
                        Ok(look) => with_look(look),
                        Err(e) => {
                            if let Some(inner) = weak.upgrade() {
                                Panel { inner }
                                    .toast(&failed(&gettext("The image could not be used"), &e));
                            }
                        }
                    }
                });
            }
        });
        show();

        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        view.set_content(Some(
            &gtk4::ScrolledWindow::builder()
                .hscrollbar_policy(gtk4::PolicyType::Never)
                .propagate_natural_height(true)
                .child(&body)
                .build(),
        ));
        let dialog = adw::Dialog::builder()
            .title(gettext("Customize “{}”").replace("{}", &name))
            .content_width(420)
            .child(&view)
            .build();
        dialog.present(Some(&self.inner.library.root().map_or_else(
            || self.inner.head.clone().upcast::<gtk4::Widget>(),
            |r| r.upcast(),
        )));
    }

    // ------------------------------ watching -----------------------------

    /// Notice what somebody else writes into the vault: a file manager, a
    /// script, a program that keeps the folder in step with another machine. A
    /// GIO monitor watches one folder, not a tree, so there is one per
    /// notebook, and they are set again only when the notebooks change.
    fn watch(&self) {
        let inner = &self.inner;
        let mut dirs: Vec<PathBuf> = Vec::new();
        {
            let snap = inner.snapshot.borrow();
            if let Some(root) = &snap.root {
                dirs.push(root.clone());
                // A vault with thousands of folders would hit the limit of
                // inotify watches of the whole session; the top of the tree
                // is what changes most.
                dirs.extend(snap.notebooks.iter().take(400).map(|n| root.join(&n.rel)));
            }
        }
        if *inner.monitored.borrow() == dirs {
            return;
        }
        let mut monitors = Vec::new();
        for dir in &dirs {
            let Ok(monitor) = gio::File::for_path(dir)
                .monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)
            else {
                continue;
            };
            let weak = Rc::downgrade(&self.inner);
            monitor.connect_changed(move |_, file, _, event| {
                // Our own bookkeeping and half-written files are not news.
                let name = file.basename().unwrap_or_default();
                let name = name.to_string_lossy();
                if name.starts_with('.') || name.ends_with(".part") || name.ends_with('~') {
                    return;
                }
                if matches!(
                    event,
                    gio::FileMonitorEvent::AttributeChanged | gio::FileMonitorEvent::PreUnmount
                ) {
                    return;
                }
                let Some(inner) = weak.upgrade() else { return };
                // One save is several events, and a sync is hundreds: the
                // vault is read once, when they stop.
                if let Some(previous) = inner.pending_rescan.take() {
                    previous.remove();
                }
                let pending = inner.pending_rescan.clone();
                let weak = Rc::downgrade(&inner);
                let id = glib::timeout_add_local_once(Duration::from_millis(600), move || {
                    pending.set(None);
                    if let Some(inner) = weak.upgrade() {
                        Panel { inner }.rescan();
                    }
                });
                inner.pending_rescan.set(Some(id));
            });
            monitors.push(monitor);
        }
        *inner.monitors.borrow_mut() = monitors;
        *inner.monitored.borrow_mut() = dirs;
    }
}

impl FolderStyle {
    /// The color of a notebook that was never given one is the accent of
    /// the vault, not the grey of a plain folder: a library that is all grey
    /// bands reads as disabled.
    fn color_or_accent(&self) -> String {
        if self.color == FolderStyle::default().color {
            registry::DEFAULT_COLOR.to_string()
        } else {
            self.color.clone()
        }
    }
}
