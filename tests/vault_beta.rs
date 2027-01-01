//! El aviso de beta del vault (#288): se enseña la primera vez que se
//! enciende el modo, por cualquiera de sus dos caminos, y no vuelve.
//!
//! Run: dbus-run-session -- xvfb-run -a cargo test --test vault_beta \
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
        .is_some_and(|schema| schema.has_key("vault-mode") && schema.has_key("vault-beta-seen"))
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "scribe-beta-{tag}-{}-{}",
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

/// El diálogo abierto, si lo hay: el único toplevel visible que no es la
/// ventana principal.
fn dialogo(principal: &libadwaita::ApplicationWindow) -> Option<gtk4::Window> {
    let principal = principal.clone().upcast::<gtk4::Window>();
    gtk4::Window::list_toplevels()
        .into_iter()
        .filter_map(|w| w.downcast::<gtk4::Window>().ok())
        .find(|w| w.is_visible() && w.as_ptr() != principal.as_ptr())
}

/// ¿Hay escrita en alguna parte del árbol una etiqueta con este texto?
fn hay_etiqueta(raiz: &gtk4::Widget, texto: &str) -> bool {
    if let Some(l) = raiz.downcast_ref::<gtk4::Label>() {
        if l.label() == texto {
            return true;
        }
    }
    let mut hijo = raiz.first_child();
    while let Some(c) = hijo {
        if hay_etiqueta(&c, texto) {
            return true;
        }
        hijo = c.next_sibling();
    }
    false
}

/// Junta los nombres de icono escritos en los botones e imágenes del árbol.
///
/// Un nombre que el tema no tiene no da error ni aviso: GTK dibuja el icono
/// de «falta esto» y la aplicación sigue como si nada, así que solo se ve
/// mirando. `link-symbolic`, que no existe en Adwaita, entró así (#288).
fn iconos(raiz: &gtk4::Widget, out: &mut Vec<String>) {
    if let Some(img) = raiz.downcast_ref::<gtk4::Image>() {
        if let Some(n) = img.icon_name() {
            out.push(n.to_string());
        }
    }
    if let Some(b) = raiz.downcast_ref::<gtk4::Button>() {
        if let Some(n) = b.icon_name() {
            out.push(n.to_string());
        }
    }
    let mut hijo = raiz.first_child();
    while let Some(c) = hijo {
        iconos(&c, out);
        hijo = c.next_sibling();
    }
}

#[test]
#[ignore = "requiere display: dbus-run-session -- xvfb-run -a cargo test --test vault_beta -- --ignored --test-threads=1"]
fn el_aviso_de_beta_se_ensena_una_vez_y_la_marca_se_queda() {
    std::env::set_var("GSETTINGS_BACKEND", "memory");

    gtk4::init().expect("GTK necesita un display; ejecuta bajo xvfb-run");
    libadwaita::init().expect("libadwaita init");

    let app = libadwaita::Application::builder()
        .application_id("io.github.gnacho.Scribe.BetaTest")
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

    let root = temp_dir("vault");
    std::fs::write(root.join("una.md"), "# Una\n").expect("escribir la nota");

    let settings = Rc::new(AppSettings::new());
    settings.set_vault_mode(false);
    settings.set_vault_beta_seen(false);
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

    assert!(
        dialogo(&win.window).is_none(),
        "el aviso es de encender el modo, no de abrir la ventana"
    );

    // ---- primera vez: avisa ----
    activar(&win, "toggle-vault");
    pump(&ctx, 900);
    let dlg = dialogo(&win.window).expect("la primera vez que se enciende, avisa");
    let heading = dlg
        .clone()
        .downcast::<libadwaita::MessageDialog>()
        .map(|d| {
            libadwaita::prelude::MessageDialogExt::heading(&d)
                .unwrap_or_default()
                .to_string()
        })
        .unwrap_or_default();
    assert!(
        heading.contains("beta"),
        "y el aviso dice de qué avisa. Visto: {heading:?}"
    );
    assert!(
        settings.vault_beta_seen(),
        "se da por visto al enseñarlo, no al responder: cerrarlo con Escape \
         también es haberlo visto, y volver a sacarlo sería un incordio"
    );
    dlg.close();
    pump(&ctx, 300);

    // ---- la marca de la sección se queda ----
    // El aviso se va en cuanto se cierra; quien encendió el modo hace semanas
    // necesita algo que siga diciéndolo.
    assert!(
        hay_etiqueta(&win.window.clone().upcast(), "Beta"),
        "la sección del vault lleva su marca mientras el modo esté encendido"
    );

    // ---- segunda vez: ya no ----
    activar(&win, "toggle-vault");
    pump(&ctx, 500);
    assert!(!settings.vault_mode(), "la orden apaga el modo");
    activar(&win, "toggle-vault");
    pump(&ctx, 900);
    assert!(
        dialogo(&win.window).is_none(),
        "un aviso que vuelve cada vez se aprende a cerrar sin leerlo"
    );

    // ---- y los iconos que se ven existen ----
    // Con el modo encendido la barra lateral enseña las órdenes del vault,
    // que es donde se coló el nombre que no existía.
    settings.set_vault_mode(true);
    win.refresh_vault();
    pump(&ctx, 500);
    let display = gtk4::prelude::WidgetExt::display(&win.window);
    let tema = gtk4::IconTheme::for_display(&display);
    // Los iconos propios van dentro del binario y los registra `main`, que aquí
    // no corre. Sin esto el test solo pasa donde Scribe ya está instalado.
    let propios = gtk4::gio::Resource::from_data(&gtk4::glib::Bytes::from_static(include_bytes!(
        concat!(env!("OUT_DIR"), "/icons.gresource")
    )))
    .expect("leer los iconos empaquetados");
    gtk4::gio::resources_register(&propios);
    tema.add_resource_path("/io/github/gnacho/Scribe/icons");
    let mut nombres = Vec::new();
    iconos(&win.window.clone().upcast(), &mut nombres);
    assert!(
        !nombres.is_empty(),
        "algo habrá que mirar: si no se recoge ningún icono, la comprobación \
         no comprueba nada"
    );
    let faltan: Vec<&String> = nombres.iter().filter(|n| !tema.has_icon(n)).collect();
    assert!(
        faltan.is_empty(),
        "el tema de iconos no tiene estos nombres, y GTK los dibuja como el \
         icono de «falta esto» sin decir nada: {faltan:?}"
    );

    win.window.close();
    pump(&ctx, 200);
    std::fs::remove_dir_all(&root).ok();
}
