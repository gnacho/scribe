//! The vault mode and, above all, its off switch (#274).
//!
//! The condition for bringing the vault into Scribe was that it can be turned
//! off, and that with it off nothing changes: no section in the sidebar, and
//! no folder read. That is what this file checks, along with the note list
//! opening a note in a tab like any other document.
//!
//! Run: dbus-run-session -- xvfb-run -a cargo test --test vault_mode \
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
#[ignore = "requiere display: dbus-run-session -- xvfb-run -a cargo test --test vault_mode -- --ignored --test-threads=1"]
fn el_modo_vault_se_enciende_y_se_apaga_sin_tocar_el_resto() {
    // El modo y la carpeta son ajustes del usuario: el test no escribe en los
    // suyos.
    std::env::set_var("GSETTINGS_BACKEND", "memory");

    gtk4::init().expect("GTK necesita un display; ejecuta bajo xvfb-run");
    libadwaita::init().expect("libadwaita init");

    let app = libadwaita::Application::builder()
        .application_id("io.github.gnacho.Scribe.VaultModeTest")
        .build();
    app.register(gtk4::gio::Cancellable::NONE)
        .expect("registrar la app de test; ejecuta bajo dbus-run-session");

    // Pedir una clave que el esquema instalado no tiene no devuelve error:
    // GLib aborta el proceso. Si el esquema que se va a usar es anterior al
    // modo vault, este test no se puede montar, y decirlo es mejor que morir
    // con un SIGABRT que parece un fallo de la app. `make check` compila el
    // esquema del repo en target/ y apunta ahí GSETTINGS_SCHEMA_DIR.
    if !schema_has_vault_keys() {
        eprintln!(
            "el esquema GSettings visible no tiene las claves del vault: \
             ejecuta `make check`, que compila el del repo, o exporta \
             GSETTINGS_SCHEMA_DIR. No se prueba."
        );
        return;
    }

    let root = make_vault();
    let settings = Rc::new(AppSettings::new());
    settings.set_vault_mode(false);
    settings.set_vault_uri(&gtk4::gio::File::for_path(&root).uri());
    if settings.vault_uri().is_empty() {
        eprintln!("sin esquema GSettings: los ajustes no se guardan, no se prueba");
        std::fs::remove_dir_all(&root).ok();
        return;
    }

    let win = ScribeWindow::new(&app, &settings);
    win.present();
    let ctx = gtk4::glib::MainContext::default();
    pump(&ctx, 300);

    // ---- apagado: ni índice ni filas, aunque la carpeta esté configurada ----
    assert_eq!(
        win.vault_note_count(),
        None,
        "con el modo apagado no se lee ninguna carpeta, ni habiendo vault configurado"
    );
    let rows = titles_of_vault_rows(&win.window.clone().upcast());
    assert!(
        !rows.iter().any(|t| t == "The index"),
        "con el modo apagado el vault no aparece en la barra lateral; había {rows:?}"
    );

    // ---- encendido: las tres notas, con el título del frontmatter ----
    settings.set_vault_mode(true);
    win.refresh_vault();
    pump(&ctx, 200);

    assert_eq!(
        win.vault_note_count(),
        Some(3),
        "las tres notas del vault se indexan"
    );
    let rows = titles_of_vault_rows(&win.window.clone().upcast());
    // «The index» sale del frontmatter; las otras dos, del nombre del
    // fichero tal cual, sin retocar mayúsculas.
    for esperado in ["The index", "notes", "plan"] {
        assert!(
            rows.iter().any(|t| t == esperado),
            "{esperado} tiene que salir en la lista del vault; había {rows:?}"
        );
    }

    // ---- activar una nota la abre en una pestaña ----
    // Se activa la fila, no se hace clic: un clic sintético bajo Xvfb sin
    // gestor de ventanas se queda en «el ratón está encima» y no llega a
    // pulsar nada, ni en esta lista ni en los botones de la cabecera.
    let lista = vault_list(&win.window.clone().upcast()).expect("la lista del vault existe");
    let fila = fila_por_titulo(&lista, "plan").expect("la nota «plan» está en la lista");
    let antes = win.page_count();
    lista.emit_by_name::<()>("row-activated", &[&fila]);
    pump(&ctx, 600);
    assert_eq!(
        win.page_count(),
        antes.max(1),
        "la nota se abre reutilizando la pestaña en blanco, sin dejar pestañas sueltas"
    );
    let texto = win
        .active_buffer()
        .map(|b| b.text(&b.start_iter(), &b.end_iter(), true).to_string())
        .unwrap_or_default();
    assert!(
        texto.contains("# Plan"),
        "la pestaña activa enseña la nota abierta; tenía {texto:?}"
    );

    // ---- el filtro de la barra lateral recorta las notas sin releer disco ----
    let filtro =
        sidebar_filter(&win.window.clone().upcast()).expect("el filtro de la barra lateral existe");
    filtro.set_text("plan");
    pump(&ctx, 500);
    let rows = titles_of_vault_rows(&win.window.clone().upcast());
    assert!(
        rows.iter().any(|t| t == "plan"),
        "la nota que casa con el filtro sigue en la lista; había {rows:?}"
    );
    assert!(
        !rows.iter().any(|t| t == "The index"),
        "las que no casan se van; había {rows:?}"
    );
    assert_eq!(
        win.vault_note_count(),
        Some(3),
        "filtrar no reindexa: el índice sigue con las tres notas"
    );
    filtro.set_text("");
    pump(&ctx, 500);

    // ---- apagar deja la ventana como estaba ----
    settings.set_vault_mode(false);
    win.refresh_vault();
    pump(&ctx, 200);
    assert_eq!(
        win.vault_note_count(),
        None,
        "al apagar el modo el índice se suelta"
    );
    let rows = titles_of_vault_rows(&win.window.clone().upcast());
    assert!(
        !rows.iter().any(|t| t == "The index"),
        "al apagar el modo la lista del vault desaparece; había {rows:?}"
    );

    win.window.close();
    pump(&ctx, 100);
    std::fs::remove_dir_all(&root).ok();
}
