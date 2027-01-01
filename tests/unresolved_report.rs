//! Informe de enlaces que no llevan a ninguna parte (#284): qué notas faltan,
//! desde dónde se las enlaza, y las dos salidas que ofrece el diálogo.
//!
//! Como en todo lo del vault, lo primero es el interruptor: con el modo
//! apagado la orden no abre nada.
//!
//! Run: dbus-run-session -- xvfb-run -a cargo test --test unresolved_report \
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

/// ¿El esquema que GLib va a cargar trae ya las claves del vault? Pedir una
/// que no existe no da error: aborta el proceso.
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

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "scribe-unresolved-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after the epoch")
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("crear la carpeta");
    dir
}

fn activar(win: &ScribeWindow, accion: &str) {
    gtk4::prelude::ActionGroupExt::activate_action(&win.window, accion, None);
}

/// El diálogo del informe, si está abierto: el único toplevel visible que no
/// es la ventana principal.
fn dialogo(principal: &libadwaita::ApplicationWindow) -> Option<gtk4::Window> {
    gtk4::Window::list_toplevels()
        .into_iter()
        .filter_map(|w| w.downcast::<gtk4::Window>().ok())
        .find(|w| {
            w.is_visible() && w.as_ptr() != principal.clone().upcast::<gtk4::Window>().as_ptr()
        })
}

/// Recorre el árbol juntando `(tipo, título, es_sitio)` de cada fila de
/// libadwaita, que es lo que el lector ve escrito en el diálogo.
///
/// `es_sitio` mira una clase CSS y no el tipo: AdwExpanderRow se fabrica por
/// dentro otra fila para su cabecera, con el mismo título que el grupo, y
/// contarla como un sitio más diría que cada nota que falta se enlaza una vez
/// de más.
fn filas(raiz: &gtk4::Widget, out: &mut Vec<(String, String, bool)>) {
    if let Some(fila) = raiz.downcast_ref::<libadwaita::PreferencesRow>() {
        let titulo = libadwaita::prelude::PreferencesRowExt::title(fila);
        out.push((
            raiz.type_().name().to_string(),
            titulo.to_string(),
            raiz.has_css_class("scribe-unresolved-place"),
        ));
    }
    let mut hijo = raiz.first_child();
    while let Some(c) = hijo {
        filas(&c, out);
        hijo = c.next_sibling();
    }
}

/// Busca la fila de un sitio por su título, saltándose la que
/// AdwExpanderRow se fabrica para su propia cabecera.
fn fila_de_sitio(raiz: &gtk4::Widget, titulo: &str) -> Option<libadwaita::ActionRow> {
    if let Some(fila) = raiz.downcast_ref::<libadwaita::ActionRow>() {
        if raiz.has_css_class("scribe-unresolved-place")
            && libadwaita::prelude::PreferencesRowExt::title(fila) == titulo
        {
            return Some(fila.clone());
        }
    }
    let mut hijo = raiz.first_child();
    while let Some(c) = hijo {
        if let Some(encontrada) = fila_de_sitio(&c, titulo) {
            return Some(encontrada);
        }
        hijo = c.next_sibling();
    }
    None
}

/// Busca el primer botón con una etiqueta dada.
fn boton(raiz: &gtk4::Widget, etiqueta: &str) -> Option<gtk4::Button> {
    if let Some(b) = raiz.downcast_ref::<gtk4::Button>() {
        if b.label().is_some_and(|l| l == etiqueta) {
            return Some(b.clone());
        }
    }
    let mut hijo = raiz.first_child();
    while let Some(c) = hijo {
        if let Some(encontrado) = boton(&c, etiqueta) {
            return Some(encontrado);
        }
        hijo = c.next_sibling();
    }
    None
}

#[test]
#[ignore = "requiere display: dbus-run-session -- xvfb-run -a cargo test --test unresolved_report -- --ignored --test-threads=1"]
fn el_informe_agrupa_lo_que_falta_y_ofrece_las_dos_salidas() {
    std::env::set_var("GSETTINGS_BACKEND", "memory");

    gtk4::init().expect("GTK necesita un display; ejecuta bajo xvfb-run");
    libadwaita::init().expect("libadwaita init");

    let app = libadwaita::Application::builder()
        .application_id("io.github.gnacho.Scribe.UnresolvedTest")
        .build();
    app.register(gtk4::gio::Cancellable::NONE)
        .expect("registrar la app de test; ejecuta bajo dbus-run-session");

    if !schema_has_vault_keys() {
        eprintln!(
            "el esquema GSettings visible no tiene las claves del vault: \
             ejecuta `make check`, que compila el del repo. No se prueba."
        );
        return;
    }

    // Dos notas que apuntan a la misma que falta, con distinta caja, más otra
    // que falta a secas y un enlace que sí resuelve.
    let root = temp_dir("vault");
    write(&root, "a.md", "Ver [[fantasma]] y [[existe]].\n");
    write(
        &root,
        "b.md",
        "Primera linea\n\nTambien [[Fantasma]] y [[limbo]].\n",
    );
    write(&root, "existe.md", "# Existe\n");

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

    // ---- apagado: la orden no abre nada ----
    // Es la condición con la que entró el modo vault: apagado, Scribe no lee
    // la carpeta, así que no tiene nada que informar.
    activar(&win, "vault-unresolved");
    pump(&ctx, 600);
    assert!(
        dialogo(&win.window).is_none(),
        "con el modo apagado no hay vault del que informar"
    );

    // ---- encendido: lo que falta, agrupado ----
    settings.set_vault_mode(true);
    win.refresh_vault();
    pump(&ctx, 700);

    activar(&win, "vault-unresolved");
    pump(&ctx, 900);
    let dlg = dialogo(&win.window).expect("el informe se abre");
    let mut vistas = Vec::new();
    filas(&dlg.clone().upcast(), &mut vistas);

    let destinos: Vec<&str> = vistas
        .iter()
        .filter(|(tipo, _, _)| tipo == "AdwExpanderRow")
        .map(|(_, titulo, _)| titulo.as_str())
        .collect();
    assert_eq!(
        destinos,
        vec!["fantasma", "limbo"],
        "una fila por nota que falta: «fantasma» y «Fantasma» son la misma, \
         porque así las lee el vault al resolver. Visto: {vistas:?}"
    );

    let sitios: Vec<&str> = vistas
        .iter()
        .filter(|(_, _, es_sitio)| *es_sitio)
        .map(|(_, titulo, _)| titulo.as_str())
        .collect();
    assert_eq!(
        sitios,
        vec!["a", "b", "b"],
        "y dentro, los sitios desde los que se enlaza, con «existe» fuera del \
         informe porque ese enlace sí lleva a algún sitio. Visto: {vistas:?}"
    );

    // ---- ir a donde está escrito el enlace ----
    // La otra mitad del trabajo: a veces lo que falta no es la nota, es que
    // el enlace tiene una errata, y entonces lo que hace falta es llegar a
    // esa línea.
    let sitio = fila_de_sitio(&dlg.clone().upcast(), "b").expect("la fila del sitio en «b»");
    libadwaita::prelude::ActionRowExt::activate(&sitio);
    pump(&ctx, 1200);

    assert!(
        dialogo(&win.window).is_none(),
        "al ir a un sitio el diálogo se quita: taparía justo lo que se iba a \
         mirar"
    );
    let (fichero, linea) = win
        .active_file_and_cursor()
        .expect("hay una nota abierta tras el salto");
    assert_eq!(
        fichero.file_name(),
        Some(std::ffi::OsStr::new("b.md")),
        "se abre la nota donde está escrito el enlace, no la que falta"
    );
    assert_eq!(
        linea, 3,
        "y en su línea: «[[Fantasma]]» está en la tercera de «b», y aterrizar \
         al principio obligaría a buscarla a mano"
    );

    // Se vuelve a abrir el informe, que es desde donde sigue el resto.
    activar(&win, "vault-unresolved");
    pump(&ctx, 900);
    let dlg = dialogo(&win.window).expect("el informe se vuelve a abrir");

    // ---- crear la nota que falta ----
    // Es la razón de agrupar por destino: «fantasma» se enlaza desde dos
    // sitios y se arregla creándola una vez.
    let crear = boton(&dlg.clone().upcast(), "Create").expect("el botón de crear");
    crear.emit_clicked();
    pump(&ctx, 1200);

    assert!(
        root.join("fantasma.md").exists(),
        "la nota que faltaba se crea desde el informe"
    );
    assert!(
        dialogo(&win.window).is_none(),
        "y el diálogo se quita de en medio: crearla la abre en una pestaña, \
         y un diálogo encima taparía justo lo que se acaba de abrir"
    );

    // ---- y el informe de después ya no la menciona ----
    activar(&win, "vault-unresolved");
    pump(&ctx, 900);
    let dlg = dialogo(&win.window).expect("el informe se vuelve a abrir");
    let mut vistas = Vec::new();
    filas(&dlg.clone().upcast(), &mut vistas);
    let destinos: Vec<&str> = vistas
        .iter()
        .filter(|(tipo, _, _)| tipo == "AdwExpanderRow")
        .map(|(_, titulo, _)| titulo.as_str())
        .collect();
    assert_eq!(
        destinos,
        vec!["limbo"],
        "crear la nota arregla los DOS enlaces que la señalaban, no uno. \
         Visto: {vistas:?}"
    );
    dlg.close();
    pump(&ctx, 200);

    win.window.close();
    pump(&ctx, 200);
    std::fs::remove_dir_all(&root).ok();
}
