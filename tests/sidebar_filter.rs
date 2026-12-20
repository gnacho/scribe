//! Which search entry drives which list (#275).
//!
//! The window builds two `GtkSearchEntry`: the sidebar filter and the search
//! bar of the document. They are the same type, so when both were bound to
//! the same name the second one shadowed the first, the sidebar filter
//! filtered nothing, and typing in the search bar quietly trimmed the list of
//! recent documents. The compiler cannot see that mistake; this test can.
//!
//! Run: dbus-run-session -- xvfb-run -a cargo test --test sidebar_filter \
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
use settings::AppSettings;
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

/// Every `GtkSearchEntry` under `w`, in the order the window built them.
fn search_entries(w: &gtk4::Widget, found: &mut Vec<gtk4::SearchEntry>) {
    if let Ok(entry) = w.clone().downcast::<gtk4::SearchEntry>() {
        found.push(entry);
    }
    let mut child = w.first_child();
    while let Some(c) = child {
        search_entries(&c, found);
        child = c.next_sibling();
    }
}

/// Is there a label with this exact text anywhere under `w`?
fn has_label(w: &gtk4::Widget, text: &str) -> bool {
    if let Ok(label) = w.clone().downcast::<gtk4::Label>() {
        if label.label() == text {
            return true;
        }
    }
    let mut child = w.first_child();
    while let Some(c) = child {
        if has_label(&c, text) {
            return true;
        }
        child = c.next_sibling();
    }
    false
}

fn by_placeholder(entries: &[gtk4::SearchEntry], placeholder: &str) -> gtk4::SearchEntry {
    entries
        .iter()
        .find(|e| e.placeholder_text().is_some_and(|p| p == placeholder))
        .unwrap_or_else(|| panic!("there is a search entry with the placeholder {placeholder:?}"))
        .clone()
}

#[test]
#[ignore = "requiere display: dbus-run-session -- xvfb-run -a cargo test --test sidebar_filter -- --ignored --test-threads=1"]
fn el_filtro_de_la_barra_lateral_filtra_los_recientes_y_la_busqueda_no() {
    // Los recientes son una lista que el usuario ve: el test no puede
    // escribir en la suya.
    std::env::set_var("GSETTINGS_BACKEND", "memory");

    gtk4::init().expect("GTK necesita un display; ejecuta bajo xvfb-run");
    libadwaita::init().expect("libadwaita init");

    let app = libadwaita::Application::builder()
        .application_id("io.github.gnacho.Scribe.SidebarFilterTest")
        .build();
    app.register(gtk4::gio::Cancellable::NONE)
        .expect("registrar la app de test; ejecuta bajo dbus-run-session");

    // Un reciente que exista en disco: uno perdido se enseña como «Not found»
    // y no cuenta como fila filtrable.
    let dir = std::env::temp_dir().join(format!("scribe-sidebar-filter-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("crear el directorio del test");
    let doc = dir.join("apuntes.md");
    std::fs::write(&doc, "# Apuntes\n").expect("escribir el documento");

    let settings = Rc::new(AppSettings::new());
    settings.clear_recent_files();
    settings.push_recent_file(&gtk4::gio::File::for_path(&doc).uri());
    if settings.recent_files().is_empty() {
        eprintln!("sin esquema GSettings: no hay recientes que filtrar, no se prueba");
        std::fs::remove_dir_all(&dir).ok();
        return;
    }

    let win = ScribeWindow::new(&app, &settings);
    win.present();
    let ctx = gtk4::glib::MainContext::default();
    pump(&ctx, 300);

    let root: gtk4::Widget = win.window.clone().upcast();
    let mut entries = Vec::new();
    search_entries(&root, &mut entries);
    let filtro = by_placeholder(&entries, "Filter recents…");
    let busqueda = by_placeholder(&entries, "Search");
    assert_ne!(
        filtro, busqueda,
        "el filtro de la barra lateral y la búsqueda son dos entradas distintas"
    );

    assert!(
        !has_label(&root, "No results"),
        "de salida hay un reciente y la lista no está vacía"
    );

    // El filtro de la barra lateral sí filtra: con algo que no casa, la lista
    // de recientes se queda sin filas y lo dice.
    filtro.set_text("zzz-no-casa-con-nada");
    pump(&ctx, 500);
    assert!(
        has_label(&root, "No results"),
        "el filtro de la barra lateral tiene que filtrar los recientes (#275)"
    );

    filtro.set_text("");
    pump(&ctx, 500);
    assert!(
        !has_label(&root, "No results"),
        "al vaciar el filtro vuelven los recientes"
    );

    // La búsqueda del documento no toca los recientes: buscar un texto que no
    // está en ningún documento dejaba la lista vacía por detrás.
    busqueda.set_text("zzz-no-casa-con-nada");
    pump(&ctx, 500);
    assert!(
        !has_label(&root, "No results"),
        "buscar dentro del documento no puede vaciar la lista de recientes (#275)"
    );

    win.window.close();
    pump(&ctx, 100);
    std::fs::remove_dir_all(&dir).ok();
}
