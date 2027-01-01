//! El pacto entre el buffer y el disco (#247).
//!
//! Guardar es asíncrono: se toma el texto, se abre el fichero, se escribe y
//! se cierra, y entre esos pasos el bucle de GLib sigue corriendo, así que
//! quien escribe puede seguir tecleando. Lo que no puede pasar es que al
//! acabar se dé el documento por guardado: el texto que se escribió es el de
//! antes, y las pulsaciones de en medio solo están en el buffer.
//!
//! La invariante: **un documento sin la marca de modificado tiene su
//! contenido en disco**. De ella dependen el «•» de la pestaña, la pregunta
//! al cerrar y el borrado de la copia de recuperación, es decir, las tres
//! cosas que separan «sigo teniendo mi texto» de «lo he perdido».
//!
//! Run: dbus-run-session -- xvfb-run -a cargo test --test save_covenant \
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

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("scribe-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("crear el directorio de la prueba");
    dir
}

/// Un solo test por fichero: `gtk4::init()` solo corre una vez por proceso.
#[test]
#[ignore = "requiere display: lo ejecuta make check-gui"]
fn guardar_no_da_por_escrito_lo_que_se_tecleo_despues() {
    let app = libadwaita::Application::builder()
        .application_id("io.github.gnacho.Scribe.TestSaveCovenant")
        .build();
    libadwaita::init().expect("GTK necesita un display; ejecuta bajo xvfb-run");

    let dir = temp_dir("save-covenant");
    let ruta = dir.join("nota.md");
    std::fs::write(&ruta, "uno\n").expect("crear la nota");

    let settings = Rc::new(AppSettings::new());
    let win = ScribeWindow::new(&app, &settings);
    win.present();
    let ctx = gtk4::glib::MainContext::default();
    pump(&ctx, 300);

    win.open_path(&ruta);
    pump(&ctx, 500);

    let buffer = win.active_buffer().expect("el documento abierto");
    buffer.set_text("uno\ndos\n");
    pump(&ctx, 200);
    assert_eq!(
        win.active_is_modified(),
        Some(true),
        "editar tiene que marcar el documento"
    );

    // Ctrl+S. La escritura queda en vuelo: sus callbacks no corren hasta que
    // el bucle vuelve a iterar, que es exactamente lo que pasa de verdad
    // mientras alguien sigue tecleando.
    gtk4::prelude::ActionGroupExt::activate_action(&win.window, "save", None);

    // La pulsación de después del Ctrl+S. En local la ventana dura
    // milisegundos; sobre una carpeta en red, lo que tarde la escritura.
    buffer.set_text("uno\ndos\ntres\n");

    pump(&ctx, 1500);

    let en_disco = std::fs::read_to_string(&ruta).expect("releer la nota");
    let en_pantalla = buffer
        .text(&buffer.start_iter(), &buffer.end_iter(), true)
        .to_string();

    // Que en disco esté el texto de antes no es el fallo: se escribió lo que
    // había al pedirlo. El fallo es lo que la ventana dice de ello.
    if en_disco == en_pantalla {
        // Si algún día la escritura recoge el texto más reciente, este test
        // deja de tener sentido y hay que decirlo en vez de pasar en verde.
        panic!("la escritura recogió el texto de después; revisa este test");
    }

    assert_eq!(
        win.active_is_modified(),
        Some(true),
        "el disco tiene {en_disco:?} y la pantalla {en_pantalla:?}: el \
         documento sigue teniendo cambios sin guardar, y decir lo contrario \
         quita el «•» de la pestaña, deja cerrar sin preguntar y borra la \
         copia de recuperación"
    );

    std::fs::remove_dir_all(&dir).ok();
}
