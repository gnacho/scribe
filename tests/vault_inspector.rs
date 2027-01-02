//! The right side of Scribe Vault: its buttons do to the note what they say.
//!
//! Run: dbus-run-session -- xvfb-run -a cargo test --test vault_inspector \
//!          -- --ignored --test-threads=1

#![allow(dead_code)]

#[path = "../src/tema.rs"]
mod tema;

#[path = "../src/editor.rs"]
mod editor;
#[path = "../src/esquema.rs"]
mod esquema;
#[path = "../src/export_css.rs"]
mod export_css;
#[path = "../src/export_pdf.rs"]
mod export_pdf;
#[path = "../src/export_themes.rs"]
mod export_themes;
#[path = "../src/file_manager.rs"]
mod file_manager;
#[path = "../src/guardado.rs"]
mod guardado;
#[path = "../src/identidad.rs"]
mod identidad;
#[path = "../src/linediff.rs"]
mod linediff;
#[path = "../src/markdown_render.rs"]
mod markdown_render;
#[path = "../src/markdown_view.rs"]
mod markdown_view;
#[path = "../src/preferences.rs"]
mod preferences;
#[path = "../src/preview.rs"]
mod preview;
#[path = "../src/recovery.rs"]
mod recovery;
#[path = "../src/settings.rs"]
mod settings;
#[path = "../src/vault.rs"]
mod vault;
#[path = "../src/vault_report.rs"]
mod vault_report;
#[path = "../src/window.rs"]
mod window;

use gtk4::prelude::*;
use libadwaita::prelude::*;
use settings::AppSettings;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};
use window::ScribeWindow;

fn pump(ctx: &gtk4::glib::MainContext, ms: u64) {
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(ms) {
        while ctx.iteration(false) {}
        std::thread::sleep(Duration::from_millis(4));
    }
}

/// ¿El esquema que GLib va a cargar trae ya las claves del vault? Pedir una
/// que no existe no da error: aborta el proceso.
fn schema_has_vault_keys() -> bool {
    gtk4::gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup("io.github.gnacho.Scribe", true))
        .is_some_and(|schema| schema.has_key("vault-mode"))
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "scribe-look-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after the epoch")
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("crear la carpeta");
    dir
}

/// El botón con este texto de ayuda, si se ve.
fn boton(raiz: &gtk4::Widget, ayuda: &str) -> Option<gtk4::Button> {
    if let Some(b) = raiz.downcast_ref::<gtk4::Button>() {
        if b.tooltip_text().is_some_and(|t| t == ayuda) && b.is_mapped() {
            return Some(b.clone());
        }
    }
    let mut hijo = raiz.first_child();
    while let Some(c) = hijo {
        if let Some(b) = boton(&c, ayuda) {
            return Some(b);
        }
        hijo = c.next_sibling();
    }
    None
}

/// The entry with this text in it while it is empty, seen or not.
fn entry(root: &gtk4::Widget, hint: &str) -> Option<gtk4::Entry> {
    if let Some(e) = root.downcast_ref::<gtk4::Entry>() {
        if e.placeholder_text().is_some_and(|t| t == hint) {
            return Some(e.clone());
        }
    }
    let mut child = root.first_child();
    while let Some(c) = child {
        if let Some(e) = entry(&c, hint) {
            return Some(e);
        }
        child = c.next_sibling();
    }
    None
}

fn find<T: IsA<gtk4::Widget>>(root: &gtk4::Widget, ok: &dyn Fn(&T) -> bool) -> Option<T> {
    if let Some(w) = root.downcast_ref::<T>() {
        if ok(w) {
            return Some(w.clone());
        }
    }
    let mut child = root.first_child();
    while let Some(c) = child {
        if let Some(w) = find(&c, ok) {
            return Some(w);
        }
        child = c.next_sibling();
    }
    None
}

#[test]
#[ignore = "needs a display: dbus-run-session -- xvfb-run -a cargo test --test vault_inspector -- --ignored --test-threads=1"]
fn the_buttons_of_the_inspector_change_the_open_note() {
    std::env::set_var("GSETTINGS_BACKEND", "memory");
    gtk4::init().expect("GTK needs a display; run under xvfb-run");
    libadwaita::init().expect("libadwaita init");
    let app = libadwaita::Application::builder()
        .application_id("io.github.gnacho.Scribe.InspectorTest")
        .build();
    app.register(gtk4::gio::Cancellable::NONE)
        .expect("register the test application; run under dbus-run-session");
    if !schema_has_vault_keys() {
        eprintln!("the visible GSettings schema has no vault keys: run `make check`");
        return;
    }

    let root = temp_dir("inspector");
    std::fs::create_dir_all(root.join("Work")).expect("create the notebook");
    let note = root.join("Work/one.md");
    std::fs::write(&note, "one two\n").expect("write the note");

    let settings = Rc::new(AppSettings::new());
    settings.set_vault_mode(true);
    settings.set_vault_uri(&gtk4::gio::File::for_path(&root).uri());
    if settings.vault_uri().is_empty() {
        eprintln!("no GSettings schema: settings are not kept, nothing to test");
        std::fs::remove_dir_all(&root).ok();
        return;
    }
    let win = ScribeWindow::new(&app, &settings);
    win.present();
    let ctx = gtk4::glib::MainContext::default();
    pump(&ctx, 300);
    win.refresh_vault();
    win.open_path(&note);
    pump(&ctx, 700);

    let all: gtk4::Widget = win.window.clone().upcast();
    let press = |hint: &str| {
        boton(&all, hint)
            .unwrap_or_else(|| panic!("there is a button \u{201c}{hint}\u{201d} on screen"))
            .emit_clicked();
        pump(&ctx, 400);
    };
    let buffer = win.active_buffer().expect("a note is open");
    let text = || {
        buffer
            .text(&buffer.start_iter(), &buffer.end_iter(), true)
            .to_string()
    };
    let select = |from: i32, to: i32| {
        buffer.select_range(&buffer.iter_at_offset(to), &buffer.iter_at_offset(from));
    };

    press("Note Details");
    assert_eq!(win.vault_panel().tools().tab(), "format");

    // ---- format ----
    select(4, 7);
    press("Bold");
    assert_eq!(text(), "one **two**\n");
    press("Bold");
    assert_eq!(text(), "one two\n", "the word is still selected");
    press("Heading 1");
    assert_eq!(text(), "# one two\n");
    buffer.undo();
    assert_eq!(text(), "one two\n", "one press is one undo");

    // ---- the status bar says where the note is and what is in it ----
    let says = |what: &str| {
        find::<gtk4::Label>(&all, &|l| l.is_mapped() && l.label().contains(what)).is_some()
    };
    buffer.set_text("one two\n- [x] three\n- [ ] four\n");
    buffer.place_cursor(&buffer.iter_at_offset(10));
    pump(&ctx, 400);
    assert!(says("Work / one.md"));
    // And the band, the name of the note.
    assert!(find::<gtk4::Label>(&all, &|l| {
        l.is_mapped() && l.has_css_class("vault-cover-name") && l.label() == "one"
    })
    .is_some());
    assert!(says("Line 2 of 4"));
    assert!(says("1 of 2 tasks done"));
    // The title of the window does not repeat it, and what it told apart from
    // that, that there is something to save, is here.
    assert!(says("Unsaved"));
    assert!(
        find::<libadwaita::WindowTitle>(&all, &|t| t.is_mapped() && t.title().contains("one"))
            .is_none()
    );
    buffer.set_text("one two\n");

    // ---- insert ----
    press("Insert");
    buffer.place_cursor(&buffer.iter_at_offset(3));
    press("Link to a Note");
    assert_eq!(text(), "one[[]] two\n");
    buffer.undo();
    buffer.place_cursor(&buffer.iter_at_offset(7));
    let name = entry(&all, "Name of the note").expect("a place for the name");
    name.set_text("Second");
    name.emit_activate();
    pump(&ctx, 500);
    assert_eq!(text(), "one two[[Second]]\n");
    assert!(
        root.join("Work/Second.md").exists(),
        "the new note is next to the open one"
    );
    assert_eq!(
        win.active_file_and_cursor().map(|(path, _)| path),
        Some(note.clone()),
        "and the open one stays open"
    );

    // What is selected is not lost: it goes inside.
    buffer.set_text("one two\n");
    select(4, 7);
    press("Code Block");
    assert_eq!(text(), "one \n\n```\ntwo\n```\n");
    buffer.set_text("one two\n");
    select(4, 7);
    press("Link");
    let asked = || {
        gtk4::Window::list_toplevels()
            .into_iter()
            .filter_map(|w| w.downcast::<libadwaita::MessageDialog>().ok())
            .find(|d| d.is_visible())
            .expect("the address is asked for")
    };
    let field = |title: &str| {
        find::<libadwaita::EntryRow>(asked().upcast_ref(), &|r| r.title() == title)
            .expect("a field")
    };
    assert_eq!(text(), "one two\n", "nothing is written before the answer");
    assert_eq!(field("Text").text(), "two");
    field("Address").set_text("example.com");
    asked().response("put");
    pump(&ctx, 400);
    assert_eq!(text(), "one [two](https://example.com)\n");
    // The same button changes the link the cursor is in, and takes it away.
    buffer.place_cursor(&buffer.iter_at_offset(6));
    pump(&ctx, 300);
    press("Edit Link\u{2026}");
    assert_eq!(field("Address").text(), "https://example.com");
    field("Text").set_text("three");
    asked().response("put");
    pump(&ctx, 400);
    assert_eq!(text(), "one [three](https://example.com)\n");
    buffer.place_cursor(&buffer.iter_at_offset(6));
    pump(&ctx, 300);
    press("Edit Link\u{2026}");
    asked().response("remove");
    pump(&ctx, 400);
    assert_eq!(text(), "one three\n");
    // A link to a note is changed too, and not given another one inside.
    buffer.set_text("one [[Second]]\n");
    buffer.place_cursor(&buffer.iter_at_offset(8));
    pump(&ctx, 300);
    press("Edit Link\u{2026}");
    assert_eq!(field("Note").text(), "Second");
    field("Text").set_text("that");
    asked().response("put");
    pump(&ctx, 400);
    assert_eq!(text(), "one [[Second|that]]\n");
    // The context menu does the same.
    let view = find::<gtk4::TextView>(&all, &|v| {
        v.is_mapped() && v.buffer() == *buffer.upcast_ref::<gtk4::TextBuffer>()
    })
    .expect("the text");
    buffer.place_cursor(&buffer.iter_at_offset(8));
    view.activate_action("link.edit", None).expect("an action");
    pump(&ctx, 300);
    asked().response("cancel");
    view.activate_action("link.remove", None)
        .expect("an action");
    pump(&ctx, 300);
    assert_eq!(text(), "one that\n");
    // An address is a link at once, and one that is seen.
    buffer.set_text("https://example.com\n");
    select(0, 19);
    press("Link");
    assert_eq!(text(), "<https://example.com>\n");
    buffer.set_text("one two\n");
    select(4, 7);
    name.set_text("Second");
    name.emit_activate();
    pump(&ctx, 500);
    assert_eq!(text(), "one [[Second|two]]\n", "no second note is made");
    assert!(!root.join("Work/Second 2.md").exists());

    // ---- the names of the notes while a link is written ----
    buffer.set_text("see \n");
    buffer.place_cursor(&buffer.iter_at_offset(4));
    find::<gtk4::TextView>(&all, &|v| {
        v.is_mapped() && v.buffer() == *buffer.upcast_ref::<gtk4::TextBuffer>()
    })
    .expect("the text")
    .grab_focus();
    buffer.insert_at_cursor("[[sec");
    pump(&ctx, 400);
    let list = find::<gtk4::ListBox>(&all, &|l| {
        l.has_css_class("vault-complete") && l.is_mapped()
    })
    .expect("the notes are offered");
    list.emit_by_name::<()>("row-activated", &[&list.row_at_index(0).expect("one")]);
    pump(&ctx, 400);
    assert_eq!(text(), "see [[Second]]\n");
    assert!(!list.is_mapped(), "and the list goes away");

    // ---- every heading there is ----
    press("Format");
    buffer.set_text("one\n");
    for level in 1..=6 {
        buffer.place_cursor(&buffer.start_iter());
        press(&format!("Heading {level}"));
        assert_eq!(text(), format!("{} one\n", "#".repeat(level)));
    }

    // ---- to another notebook, choosing in the list as a click does ----
    press("Info");
    let drop = find::<gtk4::DropDown>(&all, &|d| d.is_mapped()).expect("the notebooks");
    let rows = find::<gtk4::ListView>(drop.upcast_ref(), &|_| true).expect("its list");
    drop.emit_by_name::<()>("activate", &[]);
    pump(&ctx, 500);
    rows.model().expect("its rows").select_item(0, true);
    rows.first_child().expect("the first row").activate();
    // GTK is still using that row: filling the list again from in there was
    // a crash, though not every time.
    assert!(note.exists(), "nothing moves until the press is over");
    pump(&ctx, 600);
    assert!(root.join("one.md").exists(), "moved to the top");
    assert!(!note.exists());

    // ---- style ----
    press("Style");
    press("Serif");
    assert_eq!(settings.font_family(), settings::FontFamily::Serif);
    let size = settings.font_size();
    press("Larger Text");
    press("Larger Text");
    assert_eq!(settings.font_size(), size + 2);

    // ---- the library has no use for it ----
    press("Back to the Library");
    pump(&ctx, 400);
    assert!(boton(&all, "Style").is_none());
    press("Return to the Open Document");
    pump(&ctx, 400);
    assert!(
        boton(&all, "Style").is_some(),
        "and it comes back as it was"
    );

    // ---- a new note is written under its title ----
    press("Insert");
    press("New Note");
    pump(&ctx, 500);
    let buffer = win.active_buffer().expect("the new note is open");
    buffer.insert_at_cursor("words");
    assert_eq!(
        buffer
            .text(&buffer.start_iter(), &buffer.end_iter(), true)
            .trim_end(),
        "# Untitled\n\nwords"
    );

    win.window.close();
    pump(&ctx, 200);
    std::fs::remove_dir_all(&root).ok();
}
