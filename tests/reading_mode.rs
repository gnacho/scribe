//! Modo lectura (#269): el documento renderizado ocupando la ventana, con el
//! editor quitado de en medio, y la vuelta a editar.
//!
//! Run: dbus-run-session -- xvfb-run -a cargo test --test reading_mode \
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

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "scribe-reading-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after the epoch")
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("crear la carpeta");
    dir
}

fn write(root: &Path, rel: &str, body: &str) {
    std::fs::write(root.join(rel), body).expect("escribir el documento");
}

fn activar(win: &ScribeWindow, accion: &str) {
    gtk4::prelude::ActionGroupExt::activate_action(&win.window, accion, None);
}

#[test]
#[ignore = "requiere display: dbus-run-session -- xvfb-run -a cargo test --test reading_mode -- --ignored --test-threads=1"]
fn el_modo_lectura_deja_el_panel_solo_y_devuelve_el_editor_al_salir() {
    std::env::set_var("GSETTINGS_BACKEND", "memory");

    gtk4::init().expect("GTK necesita un display; ejecuta bajo xvfb-run");
    libadwaita::init().expect("libadwaita init");

    let app = libadwaita::Application::builder()
        .application_id("io.github.gnacho.Scribe.ReadingTest")
        .build();
    app.register(gtk4::gio::Cancellable::NONE)
        .expect("registrar la app de test; ejecuta bajo dbus-run-session");

    let root = temp_dir("docs");
    write(&root, "doc.md", "# Doc\n\nAlgo que leer.\n");

    let settings = Rc::new(AppSettings::new());
    settings.set_show_preview(false);

    let win = ScribeWindow::new(&app, &settings);
    win.present();
    let ctx = gtk4::glib::MainContext::default();
    pump(&ctx, 300);
    win.open_path(&root.join("doc.md"));
    pump(&ctx, 700);

    // ---- de partida: el editor solo ----
    assert_eq!(
        win.reading_layout(),
        (true, false),
        "sin pedir nada, la ventana es el editor y nada más"
    );

    // ---- el modo esconde el editor y abre el panel si hacía falta ----
    // Pedir leer con el panel cerrado tiene que enseñar algo: abrirlo es
    // parte de la orden, no un paso previo que el usuario deba recordar.
    activar(&win, "reading-mode");
    pump(&ctx, 900);
    assert_eq!(
        win.reading_layout(),
        (false, true),
        "leyendo: el panel puesto y el editor fuera de la vista"
    );

    // Concentración y máquina de escribir actúan sobre el editor; con el
    // editor escondido no harían nada, y una entrada de menú que alterna algo
    // invisible es peor que una gris.
    assert!(
        !win.action_enabled("focus-mode") && !win.action_enabled("typewriter-mode"),
        "los modos que actúan sobre el editor se apagan mientras no hay editor"
    );

    // ---- la salida por Escape ----
    // Escape no puede ser de la ventana siempre: lo quieren los popovers, los
    // diálogos y la barra de búsqueda. La acción solo está habilitada
    // mientras se lee, y una acción deshabilitada deja pasar la tecla.
    assert!(
        win.action_enabled("exit-reading"),
        "leyendo, Escape tiene a quién ir"
    );
    activar(&win, "exit-reading");
    pump(&ctx, 900);
    assert_eq!(
        win.reading_layout(),
        (true, false),
        "Escape devuelve el editor: esconderlo esconde el cursor, así que la \
         salida no puede estar solo en el menú"
    );
    assert!(
        !win.action_enabled("exit-reading"),
        "y fuera del modo la acción se apaga, que es lo que impide que la \
         ventana se quede con la tecla cuando no le toca"
    );

    // ---- salir devuelve exactamente lo que había ----
    activar(&win, "reading-mode");
    pump(&ctx, 900);
    assert_eq!(win.reading_layout(), (false, true), "leyendo otra vez");
    // El panel estaba cerrado antes de leer, así que al salir vuelve a estar
    // cerrado: pedir «leer» y acabar con la ventana partida sería un efecto
    // secundario que nadie pidió.
    activar(&win, "reading-mode");
    pump(&ctx, 900);
    assert_eq!(
        win.reading_layout(),
        (true, false),
        "al salir, la ventana es la que era: el editor solo"
    );
    assert!(
        win.action_enabled("focus-mode") && win.action_enabled("typewriter-mode"),
        "y los modos del editor vuelven a estar disponibles"
    );

    // ---- entrando desde la vista dividida se sale a la vista dividida ----
    activar(&win, "toggle-preview");
    pump(&ctx, 700);
    assert_eq!(win.reading_layout(), (true, true), "vista dividida");
    activar(&win, "reading-mode");
    pump(&ctx, 900);
    assert_eq!(win.reading_layout(), (false, true), "leyendo");
    activar(&win, "reading-mode");
    pump(&ctx, 900);
    assert_eq!(
        win.reading_layout(),
        (true, true),
        "quien entró partiendo la ventana vuelve a la ventana partida, no a \
         un panel que se le cierra de golpe"
    );

    // ---- cerrar el panel estando dentro no deja la ventana vacía ----
    // Es el caso que convierte el modo en una trampa: el editor escondido y
    // el panel fuera dejarían una ventana sin nada que mirar ni dónde
    // escribir.
    activar(&win, "reading-mode");
    pump(&ctx, 900);
    assert_eq!(win.reading_layout(), (false, true), "leyendo otra vez");
    activar(&win, "toggle-preview");
    pump(&ctx, 900);
    let (editor, panel) = win.reading_layout();
    assert!(
        editor,
        "cerrar el panel mientras se lee devuelve el editor en vez de dejar \
         la ventana vacía; tenía editor={editor} panel={panel}"
    );
    assert!(!panel, "y el panel se cierra, que es lo que se pidió");

    win.window.close();
    pump(&ctx, 200);
    std::fs::remove_dir_all(&root).ok();
}
