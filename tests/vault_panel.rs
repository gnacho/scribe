//! Notebooks and library of Scribe Vault.
//!
//! A vault with folders inside folders has to show as a tree, the library
//! has to show the notes of what is selected in it, and the list of the
//! sidebar has to talk about the same notes. The model under all this is
//! unit tested in `src/vault/tree.rs`; this checks that the window is
//! actually connected to it.
//!
//! Run: dbus-run-session -- xvfb-run -a cargo test --test vault_panel \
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
// `title()` de AdwActionRow llega por el trait PreferencesRowExt de libadwaita.
use libadwaita::prelude::PreferencesRowExt;
use settings::AppSettings;
use std::path::{Path, PathBuf};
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

/// ¿El esquema que GLib va a cargar trae ya las claves del modo vault?
fn schema_has_vault_keys() -> bool {
    gtk4::gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup("io.github.gnacho.Scribe", true))
        .is_some_and(|schema| schema.has_key("vault-mode") && schema.has_key("vault-uri"))
}

fn write(root: &Path, rel: &str, body: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().expect("la nota tiene carpeta")).expect("crear carpeta");
    std::fs::write(path, body).expect("escribir la nota");
}

/// A small vault: two notes at the root, one in a folder.
fn make_vault() -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "scribe-vault-mode-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after the epoch")
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).expect("crear el vault");
    write(&root, "index.md", "---\ntitle: The index\n---\n\n# Index\n");
    write(&root, "notes.md", "# Notes\n\nSomething.\n");
    write(&root, "projects/plan.md", "# Plan\n\nSteps.\n");
    root
}

/// Rows of the first list box that holds `GtkListBoxRow` children, searched
/// depth first: with the vault on, its section is the first list in the
/// sidebar.
fn titles_of_vault_rows(w: &gtk4::Widget) -> Vec<String> {
    let mut found = Vec::new();
    collect_action_row_titles(w, &mut found);
    found
}

/// El filtro de la barra lateral, por su texto de ayuda: con el vault
/// encendido dice que filtra las dos listas.
fn sidebar_filter(w: &gtk4::Widget) -> Option<gtk4::SearchEntry> {
    if let Ok(entry) = w.clone().downcast::<gtk4::SearchEntry>() {
        if entry
            .placeholder_text()
            .is_some_and(|p| p == "Filter notes and recents…")
        {
            return Some(entry);
        }
    }
    let mut child = w.first_child();
    while let Some(c) = child {
        if let Some(found) = sidebar_filter(&c) {
            return Some(found);
        }
        child = c.next_sibling();
    }
    None
}

/// La lista del vault: la primera que cuelga de la sección, reconocible
/// porque sus filas son las notas.
fn vault_list(w: &gtk4::Widget) -> Option<gtk4::ListBox> {
    if let Ok(list) = w.clone().downcast::<gtk4::ListBox>() {
        let mut titles = Vec::new();
        collect_action_row_titles(&list.clone().upcast(), &mut titles);
        if titles.iter().any(|t| t == "The index") {
            return Some(list);
        }
    }
    let mut child = w.first_child();
    while let Some(c) = child {
        if let Some(found) = vault_list(&c) {
            return Some(found);
        }
        child = c.next_sibling();
    }
    None
}

fn fila_por_titulo(list: &gtk4::ListBox, title: &str) -> Option<gtk4::ListBoxRow> {
    let mut child = list.first_child();
    while let Some(c) = child {
        if let Ok(row) = c.clone().downcast::<libadwaita::ActionRow>() {
            if row.title() == title {
                return row.clone().upcast::<gtk4::Widget>().downcast().ok();
            }
        }
        child = c.next_sibling();
    }
    None
}

fn collect_action_row_titles(w: &gtk4::Widget, out: &mut Vec<String>) {
    if let Ok(row) = w.clone().downcast::<libadwaita::ActionRow>() {
        out.push(row.title().to_string());
    }
    let mut child = w.first_child();
    while let Some(c) = child {
        collect_action_row_titles(&c, out);
        child = c.next_sibling();
    }
}

#[test]
#[ignore = "requiere display: dbus-run-session -- xvfb-run -a cargo test --test vault_panel -- --ignored --test-threads=1"]
fn el_arbol_de_cuadernos_decide_lo_que_ensenan_la_biblioteca_y_la_lista() {
    use vault::panel::Scope;

    std::env::set_var("GSETTINGS_BACKEND", "memory");
    gtk4::init().expect("GTK necesita un display; ejecuta bajo xvfb-run");
    libadwaita::init().expect("libadwaita init");
    let app = libadwaita::Application::builder()
        .application_id("io.github.gnacho.Scribe.VaultPanelTest")
        .build();
    app.register(gtk4::gio::Cancellable::NONE)
        .expect("registrar la app de test; ejecuta bajo dbus-run-session");
    if !schema_has_vault_keys() {
        eprintln!("el esquema GSettings visible no tiene las claves del vault. No se prueba.");
        return;
    }

    // Las tres notas de siempre, más un cuaderno con otro dentro.
    let root = make_vault();
    std::fs::create_dir_all(root.join("Work/Projects")).unwrap();
    std::fs::write(root.join("Work/agenda.md"), "# Agenda\n\nLunes y martes.\n").unwrap();
    std::fs::write(
        root.join("Work/Projects/alpha.md"),
        "# Alpha\n\nEl primer proyecto.\n",
    )
    .unwrap();

    let settings = Rc::new(AppSettings::new());
    settings.set_vault_uri(&gtk4::gio::File::for_path(&root).uri());
    if settings.vault_uri().is_empty() {
        eprintln!("sin esquema GSettings: los ajustes no se guardan, no se prueba");
        std::fs::remove_dir_all(&root).ok();
        return;
    }
    settings.set_vault_mode(true);

    let win = ScribeWindow::new(&app, &settings);
    win.present();
    let ctx = gtk4::glib::MainContext::default();
    pump(&ctx, 300);
    let panel = win.vault_panel().clone();

    // ---- el árbol: padres antes que hijos ----
    let arbol = panel.tree_rows();
    let pos = |rel: &str| arbol.iter().position(|r| r == rel);
    assert!(
        pos("Work").is_some() && pos("Work") < pos("Work/Projects"),
        "el cuaderno y el que cuelga de él salen en ese orden; había {arbol:?}"
    );
    assert_eq!(
        panel.card_titles().len(),
        5,
        "todas las notas: {:?}",
        panel.card_titles()
    );

    // ---- elegir un cuaderno recorta la biblioteca y la lista ----
    panel.set_scope(Scope::Notebook("Work".to_string()));
    pump(&ctx, 200);
    assert!(
        win.library_shown(),
        "elegir un cuaderno enseña la biblioteca"
    );
    let mut tarjetas = panel.card_titles();
    tarjetas.sort();
    assert_eq!(
        tarjetas,
        vec!["agenda", "alpha"],
        "las del cuaderno y las de dentro"
    );
    let filas = titles_of_vault_rows(&win.window.clone().upcast());
    assert!(
        filas.iter().any(|t| t == "alpha") && !filas.iter().any(|t| t == "The index"),
        "la lista de la barra lateral habla de las mismas notas; había {filas:?}"
    );

    panel.set_scope(Scope::Notebook("Work/Projects".to_string()));
    pump(&ctx, 200);
    assert_eq!(panel.card_titles(), vec!["alpha"]);

    // ---- la búsqueda recorta las tarjetas sin salir del cuaderno ----
    panel.set_scope(Scope::Notebook("Work".to_string()));
    let filtro =
        sidebar_filter(&win.window.clone().upcast()).expect("el filtro de la barra lateral existe");
    filtro.set_text("agen");
    pump(&ctx, 500);
    assert_eq!(panel.card_titles(), vec!["agenda"]);
    filtro.set_text("");
    pump(&ctx, 500);

    // ---- la papelera empieza vacía, y favoritos también ----
    panel.set_scope(Scope::Trash);
    pump(&ctx, 200);
    assert!(panel.card_titles().is_empty());
    panel.set_scope(Scope::Favorites);
    pump(&ctx, 200);
    assert!(panel.card_titles().is_empty());

    // ---- un cuaderno que desaparece no se queda elegido ----
    panel.set_scope(Scope::Notebook("Work/Projects".to_string()));
    std::fs::remove_dir_all(root.join("Work/Projects")).unwrap();
    win.refresh_vault();
    pump(&ctx, 200);
    assert_eq!(panel.scope(), Scope::All);
    assert_eq!(panel.card_titles().len(), 4);

    // ---- abrir una pestaña devuelve el editor ----
    win.open_path(&root.join("notes.md"));
    pump(&ctx, 600);
    assert!(
        !win.library_shown(),
        "un documento que se abre quita la biblioteca de delante"
    );

    settings.set_vault_mode(false);
    win.refresh_vault();
    pump(&ctx, 200);
    win.window.close();
    pump(&ctx, 100);
    std::fs::remove_dir_all(&root).ok();
}
