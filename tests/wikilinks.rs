//! Wikilinks in the editor (#278): painted while writing, followed with the
//! keyboard, and creating the note when there is nothing behind them.
//!
//! The off switch is checked here too: with vault mode off a `[[link]]` is
//! plain text, with no tags on it and no action behind it.
//!
//! Run: dbus-run-session -- xvfb-run -a cargo test --test wikilinks \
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

/// ¿El esquema que GLib va a cargar trae ya las claves del modo vault? Pedir
/// una que no existe no da error: aborta el proceso.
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

/// Un vault con una nota que enlaza: una que existe, una que no, y una
/// tercera dentro de una valla de código, que no es un enlace.
fn make_vault() -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "scribe-wikilinks-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after the epoch")
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).expect("crear el vault");
    write(
        &root,
        "index.md",
        "# Index\n\nGoes to [[notes]] and to [[ghost]].\n\n```\n[[fenced]]\n```\n",
    );
    write(&root, "notes.md", "# Notes\n\nSomething.\n");
    root
}

/// Nombres de los tags aplicados en una posición del buffer, en caracteres.
fn tags_at(buffer: &gtksourceview5::Buffer, offset: i32) -> Vec<String> {
    buffer
        .iter_at_offset(offset)
        .tags()
        .iter()
        .filter_map(|t| t.name().map(|n| n.to_string()))
        .collect()
}

/// Primera posición, en caracteres, de un trozo de texto dentro del buffer.
/// Se busca en el texto y se traduce de bytes a caracteres, que es como
/// indexa el widget.
fn offset_of(buffer: &gtksourceview5::Buffer, needle: &str) -> i32 {
    let text = buffer
        .text(&buffer.start_iter(), &buffer.end_iter(), true)
        .to_string();
    let byte = text.find(needle).expect("el texto contiene lo buscado");
    text[..byte].chars().count() as i32
}

/// ¿Hay algún tag de wikilink en esta posición?
fn wikilink_tag(buffer: &gtksourceview5::Buffer, offset: i32) -> Option<String> {
    tags_at(buffer, offset)
        .into_iter()
        .find(|n| n == "wikilink" || n == "wikilink_broken")
}

#[test]
#[ignore = "requiere display: dbus-run-session -- xvfb-run -a cargo test --test wikilinks -- --ignored --test-threads=1"]
fn los_wikilinks_se_pintan_se_siguen_y_crean_la_nota_que_falta() {
    std::env::set_var("GSETTINGS_BACKEND", "memory");

    gtk4::init().expect("GTK necesita un display; ejecuta bajo xvfb-run");
    libadwaita::init().expect("libadwaita init");

    let app = libadwaita::Application::builder()
        .application_id("io.github.gnacho.Scribe.WikilinksTest")
        .build();
    app.register(gtk4::gio::Cancellable::NONE)
        .expect("registrar la app de test; ejecuta bajo dbus-run-session");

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

    // ---- apagado: el documento ni se entera de que hay vault ----
    win.open_path(&root.join("index.md"));
    pump(&ctx, 700);
    let buffer = win.active_buffer().expect("la nota abierta tiene buffer");
    assert_eq!(
        win.documents_with_vault_links(),
        0,
        "con el modo apagado ningún documento se conecta al vault"
    );
    let en_notes = offset_of(&buffer, "[[notes]]") + 2;
    assert_eq!(
        wikilink_tag(&buffer, en_notes),
        None,
        "con el modo apagado un [[enlace]] es texto corriente, sin pintar"
    );

    // ---- encendido: el que resuelve y el que no se pintan distinto ----
    settings.set_vault_mode(true);
    win.refresh_vault();
    pump(&ctx, 700);

    assert_eq!(
        win.documents_with_vault_links(),
        1,
        "al encender el modo el documento abierto se conecta sin tener que reabrirlo"
    );
    assert_eq!(
        wikilink_tag(&buffer, en_notes).as_deref(),
        Some("wikilink"),
        "el enlace que lleva a una nota se pinta como enlace"
    );
    let en_ghost = offset_of(&buffer, "[[ghost]]") + 2;
    assert_eq!(
        wikilink_tag(&buffer, en_ghost).as_deref(),
        Some("wikilink_broken"),
        "el enlace sin nota detrás se pinta como roto"
    );
    let en_fenced = offset_of(&buffer, "[[fenced]]") + 2;
    assert_eq!(
        wikilink_tag(&buffer, en_fenced),
        None,
        "lo que hay dentro de una valla de código no es un enlace, y no se pinta \
         como si se pudiera pulsar"
    );

    // ---- seguir un enlace roto crea la nota y la abre ----
    // Se activa la acción, que es el camino del atajo de teclado: un clic
    // sintético bajo Xvfb sin gestor de ventanas no llega a pulsar nada.
    let ghost = root.join("ghost.md");
    assert!(!ghost.exists(), "la nota del enlace roto todavía no existe");
    buffer.place_cursor(&buffer.iter_at_offset(en_ghost));
    gtk4::prelude::ActionGroupExt::activate_action(&win.window, "follow-link", None);
    pump(&ctx, 900);

    assert!(
        ghost.exists(),
        "seguir un enlace roto crea su nota: por eso se escribe el enlace primero"
    );
    let abierto = win
        .active_buffer()
        .map(|b| b.text(&b.start_iter(), &b.end_iter(), true).to_string())
        .unwrap_or_default();
    assert!(
        abierto.contains("# ghost"),
        "la nota nueva queda abierta en la pestaña activa; tenía {abierto:?}"
    );
    assert_eq!(
        win.vault_note_count(),
        Some(3),
        "la nota nueva entra en el índice sin tener que reabrir el vault"
    );
    assert_eq!(
        win.documents_with_vault_links(),
        2,
        "un documento abierto con el modo ya encendido nace conectado: si no, \
         sus enlaces serían texto hasta tocar el modo"
    );

    // ---- y el enlace deja de estar roto en la nota que lo tenía ----
    assert_eq!(
        wikilink_tag(&buffer, en_ghost).as_deref(),
        Some("wikilink"),
        "el enlace que acaba de crear su nota ya no se pinta como roto"
    );

    // ---- seguir el que ya existía abre la nota, sin duplicar nada ----
    // Antes hay que volver al índice: la acción trabaja sobre la pestaña
    // activa, y ahora mismo lo es la nota recién creada. `open_path`
    // reutiliza la pestaña que ya tiene ese fichero.
    win.open_path(&root.join("index.md"));
    pump(&ctx, 500);
    buffer.place_cursor(&buffer.iter_at_offset(en_notes));
    gtk4::prelude::ActionGroupExt::activate_action(&win.window, "follow-link", None);
    pump(&ctx, 900);
    let abierto = win
        .active_buffer()
        .map(|b| b.text(&b.start_iter(), &b.end_iter(), true).to_string())
        .unwrap_or_default();
    assert!(
        abierto.contains("# Notes"),
        "el enlace que resuelve abre su nota; tenía {abierto:?}"
    );
    assert_eq!(
        std::fs::read_dir(&root)
            .expect("leer el vault")
            .filter_map(|e| e.ok())
            .filter(|e| e.path().extension().is_some_and(|x| x == "md"))
            .count(),
        3,
        "seguir un enlace que ya resuelve no escribe ninguna nota nueva"
    );

    // ---- apagar vuelve a dejarlo como texto ----
    settings.set_vault_mode(false);
    win.refresh_vault();
    pump(&ctx, 700);
    assert_eq!(
        win.documents_with_vault_links(),
        0,
        "al apagar el modo los documentos se desconectan del vault"
    );
    assert_eq!(
        wikilink_tag(&buffer, en_notes),
        None,
        "y el pintado se retira del documento que ya estaba abierto"
    );

    win.window.close();
    pump(&ctx, 100);
    std::fs::remove_dir_all(&root).ok();
}
