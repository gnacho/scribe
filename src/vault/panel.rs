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
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::registry::{self, Registry};
use super::sync;
use super::tree::{Favorites, Notebook, Trashed};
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
    /// A notebook and the notebooks inside it, by relative path.
    Notebook(String),
}

/// Called with a note that moved: where it was and where it is.
pub type Relocate = Rc<dyn Fn(&Path, &Path)>;

/// What the panel asks of the window.
pub struct Hooks {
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
}

/// A note, as much of it as a card needs.
#[derive(Debug, Clone)]
struct Card {
    path: PathBuf,
    rel: String,
    title: String,
    notebook: String,
    words: usize,
    excerpt: String,
    modified: SystemTime,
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
}

/// Icons offered for a notebook. All of them are in the Adwaita theme: a name
/// that is not there is drawn as a broken image.
const ICONS: &[&str] = &[
    "folder-symbolic",
    "folder-documents-symbolic",
    "user-bookmarks-symbolic",
    "user-home-symbolic",
    "x-office-calendar-symbolic",
    "accessories-text-editor-symbolic",
    "applications-science-symbolic",
    "applications-engineering-symbolic",
    "applications-graphics-symbolic",
    "applications-games-symbolic",
    "folder-pictures-symbolic",
    "folder-music-symbolic",
    "folder-videos-symbolic",
    "folder-download-symbolic",
    "emblem-favorite-symbolic",
    "emblem-shared-symbolic",
];

/// The GNOME palette, one step of each hue. Light enough to read on the dark
/// sidebar and dark enough for the light one.
const COLORS: &[&str] = &[
    "#3584e4", "#33d17a", "#e5a50a", "#ff7800", "#e01b24", "#9141ac", "#986a44", "#9a9996",
];

const CSS: &str = "
.vault-new-note { border-radius: 9px; padding: 8px 12px; font-weight: 700; }
.vault-switcher { border-radius: 9px; padding: 6px 10px; font-weight: 700; }
.vault-card { border-radius: 14px; padding: 0; }
.vault-card-band { min-height: 46px; border-radius: 13px 13px 0 0; color: white; }
.vault-card-band button { color: white; }
.vault-card-body { padding: 12px 14px 14px 14px; }
.vault-card-title { font-weight: 800; font-size: 1.1em; }
.vault-library-title { font-weight: 800; font-size: 1.35em; }
.vault-swatch { min-width: 22px; min-height: 22px; border-radius: 99px; padding: 0; }
.vault-count { font-size: 0.85em; }
";

struct Inner {
    head: gtk4::Box,
    nav: gtk4::Box,
    library: gtk4::Box,
    inspector: gtk4::Revealer,

    switcher_icon: gtk4::Image,
    switcher_label: gtk4::Label,
    switcher: gtk4::MenuButton,
    vaults_list: gtk4::ListBox,
    sync_button: gtk4::Button,
    sync_status: gtk4::Label,

    nav_list: gtk4::ListBox,
    tree_list: gtk4::ListBox,
    tree_empty: gtk4::Label,

    lib_title: gtk4::Label,
    lib_subtitle: gtk4::Label,
    lib_stack: gtk4::Stack,
    lib_empty: adw::StatusPage,
    flow: gtk4::FlowBox,
    empty_trash: gtk4::Button,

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
    move_rels: RefCell<Vec<String>>,
    snapshot: RefCell<Snapshot>,
    active_note: RefCell<Option<PathBuf>>,
    registry: RefCell<Registry>,
    /// Where the list of vaults is kept, or nowhere: the tests build a window
    /// and must not write into the configuration of whoever runs them.
    registry_path: Option<PathBuf>,
    hooks: RefCell<Option<Rc<Hooks>>>,
    css: gtk4::CssProvider,
    /// Set while the panel fills its own widgets, so that the signals that
    /// fires are not taken for the user's hand.
    painting: Cell<bool>,
    syncing: Cell<bool>,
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
    let l = label(text, &["heading", "dim-label"]);
    l.set_margin_start(12);
    l.set_margin_top(14);
    l.set_margin_bottom(4);
    l
}

fn words_text(words: usize) -> String {
    match words {
        1 => gettext("1 word"),
        n => gettext("{} words").replace("{}", &n.to_string()),
    }
}

fn failed(what: &str, e: &dyn std::fmt::Display) -> String {
    format!("{what}: {e}")
}

/// `2027-01-01 101500`, the stamp of a conflicted copy, in UTC.
fn stamp_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (y, m, d) = civil_from_unix(secs);
    let rest = secs.rem_euclid(86_400);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}{:02}{:02}",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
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
        let switcher_icon = gtk4::Image::from_icon_name(registry::DEFAULT_ICON);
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
        let remote_button = flat_button(gettext("OpenCloud Location…"));
        let sync_button = flat_button(gettext("Sync Now"));
        let sync_status = gtk4::Label::builder()
            .wrap(true)
            .xalign(0.0)
            .max_width_chars(32)
            .margin_start(10)
            .margin_end(10)
            .css_classes(vec!["caption".to_string(), "dim-label".to_string()])
            .visible(false)
            .build();
        let pop_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        pop_box.set_width_request(260);
        pop_box.append(&vaults_list);
        pop_box.append(&add_vault);
        pop_box.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
        pop_box.append(&remote_button);
        pop_box.append(&sync_button);
        pop_box.append(&sync_status);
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
            .css_classes(vec![
                "suggested-action".to_string(),
                "vault-new-note".to_string(),
            ])
            .build();

        let head = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(8)
            .margin_start(12)
            .margin_end(12)
            .margin_top(4)
            .margin_bottom(2)
            .visible(false)
            .build();
        head.append(&switcher);
        head.append(&new_note);

        // ------------------------------- nav ------------------------------
        let nav_list = gtk4::ListBox::builder()
            .selection_mode(gtk4::SelectionMode::Single)
            .css_classes(vec!["navigation-sidebar".to_string()])
            .build();
        let tree_list = gtk4::ListBox::builder()
            .selection_mode(gtk4::SelectionMode::Single)
            .css_classes(vec!["navigation-sidebar".to_string()])
            .build();
        let tree_empty = gtk4::Label::builder()
            .label(gettext("No notebooks yet"))
            .xalign(0.0)
            .margin_start(20)
            .margin_top(4)
            .css_classes(vec!["dim-label".to_string()])
            .build();
        let new_notebook = gtk4::MenuButton::builder()
            .icon_name("folder-new-symbolic")
            .tooltip_text(gettext("New Notebook"))
            .css_classes(vec!["flat".to_string()])
            .halign(gtk4::Align::End)
            .hexpand(true)
            .margin_end(6)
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
        nav.append(&nav_list);
        nav.append(&tree_header);
        nav.append(&tree_list);
        nav.append(&tree_empty);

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
        library.add_css_class("view");
        library.append(&lib_header);
        library.append(&lib_stack);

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
        let trash = gtk4::Button::builder()
            .label(gettext("Move to Trash"))
            .css_classes(vec!["destructive-action".to_string()])
            .build();
        let style_title = section_title("");
        style_title.set_margin_start(0);
        let style_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);

        let note_page = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(8)
            .margin_start(14)
            .margin_end(14)
            .margin_top(14)
            .margin_bottom(14)
            .build();
        note_page.append(&info_title);
        note_page.append(&info_where);
        note_page.append(&info_meta);
        note_page.append(&info_fav);
        let move_title = section_title(&gettext("Notebook"));
        move_title.set_margin_start(0);
        note_page.append(&move_title);
        note_page.append(&info_move);
        note_page.append(&style_title);
        note_page.append(&style_box);
        note_page.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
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
        info_stack.add_named(
            &gtk4::ScrolledWindow::builder()
                .hscrollbar_policy(gtk4::PolicyType::Never)
                .child(&note_page)
                .build(),
            Some("note"),
        );
        info_stack.set_width_request(280);
        let inspector_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        inspector_box.append(&gtk4::Separator::new(gtk4::Orientation::Vertical));
        inspector_box.append(&info_stack);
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
                switcher_icon,
                switcher_label,
                switcher,
                vaults_list,
                sync_button,
                sync_status,
                nav_list,
                tree_list,
                tree_empty,
                lib_title,
                lib_subtitle,
                lib_stack,
                lib_empty,
                flow,
                empty_trash,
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
                move_rels: RefCell::new(Vec::new()),
                snapshot: RefCell::new(Snapshot::default()),
                active_note: RefCell::new(None),
                registry: RefCell::new(registry),
                registry_path,
                hooks: RefCell::new(None),
                css,
                painting: Cell::new(false),
                syncing: Cell::new(false),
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

        new_note.connect_clicked(with_panel!(|p, _b| { p.create_note() }));
        add_vault.connect_clicked(with_panel!(|p, _b| {
            p.inner.switcher.popdown();
            if let Some(h) = p.hooks() {
                (h.add_vault)();
            }
        }));
        remote_button.connect_clicked(with_panel!(|p, _b| {
            p.inner.switcher.popdown();
            p.ask_remote();
        }));
        panel
            .inner
            .sync_button
            .connect_clicked(with_panel!(|p, _b| { p.sync_now() }));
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
                if let Some(scope) = scope {
                    p.set_scope(scope);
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
                let in_trash = *p.inner.scope.borrow() == Scope::Trash;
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
                    p.move_note(&path, &dest);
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

    pub fn set_scope(&self, scope: Scope) {
        *self.inner.scope.borrow_mut() = scope;
        if let Some(h) = self.hooks() {
            (h.repaint)();
            (h.show_library)(true);
        }
    }

    // ------------------------------ refresh ------------------------------

    /// Take the index as it is now and repaint everything. `None` is "no
    /// vault": no folder has been chosen, or it could not be read.
    pub fn refresh(&self, index: Option<&Vault>, filter: &str) {
        let inner = &self.inner;
        inner.head.set_visible(true);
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
                            words: n.words,
                            excerpt: n.excerpt.clone(),
                            modified: n.modified,
                        })
                        .collect(),
                    notebooks: index.notebooks(),
                    styles: index.styles.clone(),
                    trashed: index.trashed(),
                    favorites: Favorites::load(&index.root),
                    filter: filter.trim().to_lowercase(),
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
        self.inner.nav.set_visible(false);
        *self.inner.snapshot.borrow_mut() = Snapshot::default();
        self.inner.monitors.borrow_mut().clear();
        self.inner.monitored.borrow_mut().clear();
    }

    /// The note being edited changed (another tab, a save).
    pub fn set_active_note(&self, path: Option<&Path>) {
        *self.inner.active_note.borrow_mut() = path.map(Path::to_path_buf);
        self.paint_inspector();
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
                ".{} {{ color: {color}; }}\n.{} {{ background-color: alpha({color}, 0.82); }}\n",
                css_class("vault-ink", key),
                css_class("vault-band", key),
            ));
        };
        rule("", registry::DEFAULT_COLOR);
        for nb in &snap.notebooks {
            rule(&nb.rel, &snap.styles.inherited(&nb.rel).color_or_accent());
        }
        for entry in &self.inner.registry.borrow().entries {
            css.push_str(&format!(
                ".{} {{ color: {}; }}\n",
                css_class("vault-id", &entry.root.to_string_lossy()),
                entry.color
            ));
        }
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
                inner.switcher_icon.set_icon_name(Some(&entry.icon));
                inner
                    .switcher_icon
                    .set_css_classes(&[&css_class("vault-id", &entry.root.to_string_lossy())]);
            }
            None => {
                inner.switcher_label.set_label(&gettext("Choose a Vault"));
                inner
                    .switcher_icon
                    .set_icon_name(Some(registry::DEFAULT_ICON));
            }
        }
        while let Some(child) = inner.vaults_list.first_child() {
            inner.vaults_list.remove(&child);
        }
        for (i, entry) in reg.entries.iter().enumerate() {
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            let icon = gtk4::Image::from_icon_name(&entry.icon);
            icon.add_css_class(&css_class("vault-id", &entry.root.to_string_lossy()));
            row.append(&icon);
            let texts = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
            texts.set_hexpand(true);
            texts.append(&label(&entry.name, &[]));
            let place = label(&entry.root.to_string_lossy(), &["caption", "dim-label"]);
            place.set_ellipsize(gtk4::pango::EllipsizeMode::Start);
            place.set_max_width_chars(28);
            texts.append(&place);
            row.append(&texts);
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
        let remote = reg.current().map(|e| e.remote.clone()).unwrap_or_default();
        inner
            .sync_button
            .set_sensitive(open && !remote.is_empty() && !inner.syncing.get());
        if remote.is_empty() {
            inner.sync_status.set_visible(false);
        }
    }

    fn paint_nav(&self) {
        let inner = &self.inner;
        inner.painting.set(true);
        let snap = inner.snapshot.borrow();
        let scope = inner.scope.borrow().clone();

        while let Some(child) = inner.nav_list.first_child() {
            inner.nav_list.remove(&child);
        }
        let conflicts = snap
            .cards
            .iter()
            .filter(|c| sync::conflict_original(&c.rel).is_some())
            .count();
        let favorites = snap
            .cards
            .iter()
            .filter(|c| snap.favorites.contains(&c.rel))
            .count();
        let mut rows: Vec<(Scope, &str, String, usize)> = vec![
            (
                Scope::All,
                "view-grid-symbolic",
                gettext("All Notes"),
                snap.cards.len(),
            ),
            (
                Scope::Favorites,
                "starred-symbolic",
                gettext("Favorites"),
                favorites,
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
            snap.trashed.len(),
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
            if row_scope == scope {
                let last = inner.nav_list.row_at_index(scopes.len() as i32);
                inner.nav_list.select_row(last.as_ref());
            }
            scopes.push(row_scope);
        }
        if matches!(scope, Scope::Notebook(_)) {
            inner.nav_list.unselect_all();
        }
        *inner.nav_scopes.borrow_mut() = scopes;

        while let Some(child) = inner.tree_list.first_child() {
            inner.tree_list.remove(&child);
        }
        let mut rels = Vec::new();
        for nb in &snap.notebooks {
            let style = snap.styles.inherited(&nb.rel);
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
            row.set_margin_start(16 * nb.depth as i32);
            let image = gtk4::Image::from_icon_name(&style.icon);
            image.add_css_class(&css_class("vault-ink", &nb.rel));
            row.append(&image);
            let text = label(&nb.name, &[]);
            text.set_hexpand(true);
            text.set_ellipsize(gtk4::pango::EllipsizeMode::End);
            row.append(&text);
            if nb.total > 0 {
                row.append(&label(&nb.total.to_string(), &["dim-label", "vault-count"]));
            }
            row.set_tooltip_text(Some(&nb.rel));
            inner.tree_list.append(&row);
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
        inner.painting.set(false);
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
            Scope::Notebook(rel) => rel.replace('/', " › "),
        };
        inner.lib_title.set_label(&title);
        inner
            .empty_trash
            .set_visible(scope == Scope::Trash && !snap.trashed.is_empty());

        let matches = |title: &str, rel: &str| {
            snap.filter.is_empty()
                || title.to_lowercase().contains(&snap.filter)
                || rel.to_lowercase().contains(&snap.filter)
        };

        if scope == Scope::Trash {
            for t in snap.trashed.iter().filter(|t| matches(&t.rel, &t.rel)) {
                inner.flow.append(&self.trash_card(t));
                paths.push(t.path.clone());
            }
        } else {
            let mut cards: Vec<&Card> = snap
                .cards
                .iter()
                .filter(|c| match &scope {
                    Scope::All => true,
                    Scope::Favorites => snap.favorites.contains(&c.rel),
                    Scope::Conflicts => sync::conflict_original(&c.rel).is_some(),
                    Scope::Notebook(rel) => super::tree::is_under(&c.notebook, rel),
                    Scope::Trash => false,
                })
                .filter(|c| matches(&c.title, &c.rel))
                .collect();
            // The note you are looking for is usually the last one you
            // touched.
            cards.sort_by(|a, b| {
                b.modified
                    .cmp(&a.modified)
                    .then_with(|| a.rel.to_lowercase().cmp(&b.rel.to_lowercase()))
            });
            for card in cards {
                inner.flow.append(&self.note_card(card, &snap));
                paths.push(card.path.clone());
            }
        }

        let count = paths.len();
        inner.lib_subtitle.set_label(&match count {
            1 => gettext("1 note"),
            n => gettext("{} notes").replace("{}", &n.to_string()),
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

    fn note_card(&self, card: &Card, snap: &Snapshot) -> gtk4::Widget {
        let style = snap.styles.inherited(&card.notebook);
        let band = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        band.add_css_class("vault-card-band");
        band.add_css_class(&css_class("vault-band", &card.notebook));
        let icon = gtk4::Image::from_icon_name(&style.icon);
        icon.set_margin_start(14);
        icon.set_hexpand(true);
        icon.set_halign(gtk4::Align::Start);
        band.append(&icon);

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
        // A label asks for the width of its whole text unless it is told how
        // many characters are enough, and a card that asks for the width of
        // its excerpt is a card per row.
        let title = label(&card.title, &["vault-card-title"]);
        title.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        title.set_max_width_chars(22);
        body.append(&title);
        let place = if card.notebook.is_empty() {
            String::new()
        } else {
            format!("{}  ·  ", card.notebook.replace('/', " › "))
        };
        let meta = label(
            &format!("{place}{}", words_text(card.words)),
            &["dim-label", "caption"],
        );
        meta.set_ellipsize(gtk4::pango::EllipsizeMode::Middle);
        meta.set_max_width_chars(26);
        body.append(&meta);
        let excerpt = label(&card.excerpt, &[]);
        excerpt.set_wrap(true);
        excerpt.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
        excerpt.set_lines(3);
        excerpt.set_max_width_chars(26);
        excerpt.set_ellipsize(gtk4::pango::EllipsizeMode::End);
        excerpt.set_yalign(0.0);
        excerpt.set_vexpand(true);
        excerpt.set_margin_top(4);
        body.append(&excerpt);

        let outer = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        outer.add_css_class("card");
        outer.add_css_class("vault-card");
        outer.set_size_request(210, 168);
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

    fn paint_inspector(&self) {
        let inner = &self.inner;
        inner.painting.set(true);
        let snap = inner.snapshot.borrow();
        let active = inner.active_note.borrow().clone();
        let card = active
            .as_ref()
            .and_then(|path| snap.cards.iter().find(|c| &c.path == path));
        let Some(card) = card else {
            inner.info_stack.set_visible_child_name("none");
            inner.painting.set(false);
            return;
        };
        inner.info_stack.set_visible_child_name("note");
        inner.info_title.set_label(&card.title);
        inner.info_where.set_label(&format!("{}.md", card.rel));
        inner.info_meta.set_label(&format!(
            "{}  ·  {}",
            words_text(card.words),
            day_of(card.modified)
        ));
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
            let icons = gtk4::FlowBox::builder()
                .selection_mode(gtk4::SelectionMode::None)
                .max_children_per_line(6)
                .min_children_per_line(6)
                .build();
            for icon in ICONS {
                let b = gtk4::Button::builder().icon_name(*icon).build();
                if *icon == current.icon {
                    b.add_css_class("suggested-action");
                } else {
                    b.add_css_class("flat");
                }
                let weak = Rc::downgrade(&self.inner);
                let notebook = card.notebook.clone();
                let color = current.color.clone();
                b.connect_clicked(move |_| {
                    if let Some(inner) = weak.upgrade() {
                        Panel { inner }.style_notebook(&notebook, icon, &color);
                    }
                });
                icons.append(&b);
            }
            inner.style_box.append(&icons);
            let colors = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            for color in COLORS {
                let b = gtk4::Button::builder()
                    .css_classes(vec![
                        "vault-swatch".to_string(),
                        css_class("vault-swatch", color),
                    ])
                    .tooltip_text(*color)
                    .build();
                if color.eq_ignore_ascii_case(&current.color) {
                    b.set_child(Some(&gtk4::Image::from_icon_name("object-select-symbolic")));
                }
                let weak = Rc::downgrade(&self.inner);
                let notebook = card.notebook.clone();
                let icon = current.icon.clone();
                b.connect_clicked(move |_| {
                    if let Some(inner) = weak.upgrade() {
                        Panel { inner }.style_notebook(&notebook, &icon, color);
                    }
                });
                colors.append(&b);
            }
            inner.style_box.append(&colors);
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
                    (h.open)(&path);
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
        let count = self.inner.snapshot.borrow().trashed.len();
        let Some(window) = self.inner.library.root().and_downcast::<gtk4::Window>() else {
            return;
        };
        // The one thing in the vault that cannot be undone, so it asks, and
        // says how many.
        let dialog = adw::MessageDialog::new(
            Some(&window),
            Some(&gettext("Empty the Trash?")),
            Some(
                &gettext("{} notes will be deleted for good. This cannot be undone.")
                    .replace("{}", &count.to_string()),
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
            if let Err(e) = disk.empty_trash() {
                p.toast(&failed(&gettext("The trash could not be emptied"), &e));
            }
            p.rescan();
        });
    }

    fn style_notebook(&self, notebook: &str, icon: &str, color: &str) {
        let Some(root) = self.root() else {
            return;
        };
        let mut styles = FolderStyles::load(&root);
        styles.set(
            notebook,
            FolderStyle {
                icon: icon.to_string(),
                color: color.to_string(),
            },
        );
        match styles.save(&root) {
            Ok(()) => self.rescan(),
            Err(e) => self.toast(&failed(&gettext("The look could not be saved"), &e)),
        }
    }

    // ------------------------------- sync --------------------------------

    /// Notice what somebody else writes into the vault: the OpenCloud client
    /// bringing a change from another machine, a file manager, a script. A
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

    /// Ask where this vault syncs to.
    fn ask_remote(&self) {
        let Some(window) = self.inner.head.root().and_downcast::<gtk4::Window>() else {
            return;
        };
        let current = self
            .inner
            .registry
            .borrow()
            .current()
            .map(|e| e.remote.clone())
            .unwrap_or_default();
        let dialog = adw::MessageDialog::new(
            Some(&window),
            Some(&gettext("OpenCloud Location")),
            Some(&gettext(
                "Leave this empty if the OpenCloud client already syncs the folder of this vault: nothing else is needed.\n\nTo sync without the client, paste the WebDAV address of the Space. OpenCloud shows it in the details of the Space once “Show WebDAV info” is on in your account settings. Sign in with an app token when asked.",
            )),
        );
        let entry = gtk4::Entry::builder()
            .text(current)
            .placeholder_text("davs://cloud.example.com/remote.php/dav/spaces/…/")
            .activates_default(true)
            .build();
        dialog.set_extra_child(Some(&entry));
        dialog.add_response("cancel", &gettext("_Cancel"));
        dialog.add_response("save", &gettext("_Save"));
        dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("save"));
        dialog.set_close_response("cancel");
        let weak = Rc::downgrade(&self.inner);
        dialog.choose(gio::Cancellable::NONE, move |response| {
            if response != "save" {
                return;
            }
            let Some(inner) = weak.upgrade() else { return };
            let p = Panel { inner };
            let remote = remote_uri(&entry.text());
            if let Some(current) = p.inner.registry.borrow_mut().current_mut() {
                current.remote = remote;
            }
            p.save_registry();
            p.paint_switcher();
        });
    }

    /// Sync the open vault with its OpenCloud location.
    pub fn sync_now(&self) {
        let inner = &self.inner;
        if inner.syncing.get() {
            return;
        }
        let (Some(root), Some(remote)) = (
            self.root(),
            inner
                .registry
                .borrow()
                .current()
                .map(|e| e.remote.clone())
                .filter(|r| !r.is_empty()),
        ) else {
            return;
        };
        inner.syncing.set(true);
        inner.sync_button.set_sensitive(false);
        self.status(&gettext("Syncing…"));

        // The location has to be mounted before anything can be listed. GVfs
        // asks for the user and the app token through this operation and
        // offers to keep them in the keyring; this application never sees
        // them again.
        let window = inner.head.root().and_downcast::<gtk4::Window>();
        let operation = gtk4::MountOperation::new(window.as_ref());
        let weak = Rc::downgrade(&self.inner);
        gio::File::for_uri(&remote).mount_enclosing_volume(
            gio::MountMountFlags::NONE,
            Some(&operation),
            gio::Cancellable::NONE,
            move |mounted| {
                let Some(inner) = weak.upgrade() else { return };
                let p = Panel { inner };
                if let Err(e) = mounted {
                    // Already mounted is the usual case from the second sync
                    // on, and a local folder needs no mounting at all.
                    if !(e.matches(gio::IOErrorEnum::AlreadyMounted)
                        || e.matches(gio::IOErrorEnum::NotSupported))
                    {
                        p.sync_done(Err(e.to_string()));
                        return;
                    }
                }
                let stamp = stamp_now();
                glib::spawn_future_local(async move {
                    // Off the main loop: a sync is as slow as the network.
                    let result =
                        gio::spawn_blocking(move || sync::run(&root, &remote, &stamp)).await;
                    p.sync_done(match result {
                        Ok(result) => result,
                        Err(_) => Err("the sync stopped unexpectedly".to_string()),
                    });
                });
            },
        );
    }

    fn sync_done(&self, result: Result<sync::Report, String>) {
        self.inner.syncing.set(false);
        let text = match &result {
            Ok(r) if r.is_quiet() => gettext("Everything is up to date"),
            Ok(r) => {
                let mut parts = vec![gettext("{up} sent, {down} received")
                    .replace("{up}", &r.uploaded.to_string())
                    .replace("{down}", &r.downloaded.to_string())];
                if r.binned > 0 {
                    parts.push(
                        gettext("{} moved to the trash").replace("{}", &r.binned.to_string()),
                    );
                }
                if !r.conflicts.is_empty() {
                    parts.push(
                        gettext("{} conflicts: both versions were kept")
                            .replace("{}", &r.conflicts.len().to_string()),
                    );
                }
                parts.join(", ")
            }
            Err(e) => failed(&gettext("The sync did not finish"), e),
        };
        self.status(&format!("{}  ·  {text}", stamp_now()));
        self.toast(&text);
        self.rescan();
    }

    fn status(&self, text: &str) {
        self.inner.sync_status.set_label(text);
        self.inner.sync_status.set_visible(true);
    }
}

/// What the user pasted, as a location GIO can open. OpenCloud shows the
/// address as `https://`, and GVfs calls the same thing `davs://`.
pub fn remote_uri(text: &str) -> String {
    let text = text.trim();
    if let Some(rest) = text.strip_prefix("https://") {
        format!("davs://{rest}")
    } else if let Some(rest) = text.strip_prefix("http://") {
        format!("dav://{rest}")
    } else {
        text.to_string()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn la_direccion_que_ensena_opencloud_se_convierte_en_la_de_gvfs() {
        assert_eq!(
            remote_uri(" https://cloud.example.com/remote.php/dav/spaces/abc/ "),
            "davs://cloud.example.com/remote.php/dav/spaces/abc/"
        );
        assert_eq!(remote_uri("http://nas.local/dav/"), "dav://nas.local/dav/");
        assert_eq!(remote_uri("davs://ya/esta"), "davs://ya/esta");
        assert_eq!(remote_uri(""), "");
    }

    #[test]
    fn el_sello_de_una_copia_en_conflicto_tiene_fecha_y_hora() {
        let sello = stamp_now();
        assert_eq!(sello.len(), "2027-01-01 101500".len());
        assert_eq!(sello.as_bytes()[10], b' ');
    }
}
