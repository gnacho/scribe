//! Cerrar una pestaña no puede tragarse lo último tecleado (#308).
//!
//! Hermano de `save_covenant`: allí se comprueba que un guardado cuyo buffer
//! se movió deja el documento marcado y con su copia de recuperación. Eso, en
//! un cierre, es una mitigación y no un arreglo: la pestaña se cerraba igual,
//! y las últimas pulsaciones solo sobrevivían como copia que se ofrece al
//! arrancar la próxima vez. Aquí se comprueba lo otro: que el cierre se
//! **aborta**, la pestaña se queda donde estaba y el usuario puede volver a
//! guardar.
//!
//! Run: lo ejecuta `make check-gui`.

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
use libadwaita::prelude::MessageDialogExt;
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

/// El diálogo «¿Guardar los cambios?» que la ventana acaba de abrir.
///
/// Es un `adw::MessageDialog`, o sea una ventana, así que se encuentra entre
/// las de nivel superior. Contestarle es emitir su respuesta, que es lo mismo
/// que hace pulsar el botón.
fn dialogo_de_cierre() -> Option<libadwaita::MessageDialog> {
    gtk4::Window::list_toplevels()
        .into_iter()
        .find_map(|w| w.downcast::<libadwaita::MessageDialog>().ok())
        .filter(|d| d.is_visible())
}

/// Un solo test por fichero: `gtk4::init()` solo corre una vez por proceso.
#[test]
#[ignore = "requiere display: lo ejecuta make check-gui"]
fn cerrar_no_se_traga_lo_que_se_tecleo_mientras_guardaba() {
    let app = libadwaita::Application::builder()
        .application_id("io.github.gnacho.Scribe.TestCloseCovenant")
        .build();
    libadwaita::init().expect("GTK necesita un display; ejecuta bajo xvfb-run");

    let dir = temp_dir("close-covenant");
    let ruta = dir.join("nota.md");
    std::fs::write(&ruta, "uno\n").expect("crear la nota");

    let settings = Rc::new(AppSettings::new());
    let win = ScribeWindow::new(&app, &settings);
    win.present();
    let ctx = gtk4::glib::MainContext::default();
    pump(&ctx, 300);

    win.open_path(&ruta);
    pump(&ctx, 500);
    let paginas_antes = win.page_count();

    let buffer = win.active_buffer().expect("el documento abierto");
    buffer.set_text("uno\ndos\n");
    pump(&ctx, 200);
    assert_eq!(
        win.active_is_modified(),
        Some(true),
        "editar tiene que marcar el documento"
    );

    // Cerrar la pestaña con cambios: sale el diálogo.
    gtk4::prelude::ActionGroupExt::activate_action(&win.window, "close-tab", None);
    pump(&ctx, 400);
    let dialogo = dialogo_de_cierre().expect("el diálogo de guardar al cerrar");

    // «Guardar». El diálogo entrega su respuesta por el bucle, no en el
    // acto, así que hay que darle las vueltas justas para que la escritura
    // arranque y tome el texto de ahora. Ni una de más: lo que se quiere
    // reproducir es el hueco entre que la escritura empieza y termina.
    dialogo.response("save");
    for _ in 0..3 {
        ctx.iteration(false);
    }

    // La pulsación de después, la que el cierre podría tragarse: en local la
    // ventana dura milisegundos; sobre una carpeta en red, lo que tarde la
    // escritura.
    buffer.set_text("uno\ndos\ntres\n");

    pump(&ctx, 2000);

    let en_disco = std::fs::read_to_string(&ruta).expect("releer la nota");
    let en_pantalla = buffer
        .text(&buffer.start_iter(), &buffer.end_iter(), true)
        .to_string();
    if en_disco == en_pantalla {
        // Si algún día la escritura recoge el texto más reciente, no hay nada
        // que abortar y este test deja de tener sentido: mejor decirlo que
        // pasar en verde sin probar nada.
        panic!("la escritura recogió el texto de después; revisa este test");
    }

    // Contar pestañas no basta: al cerrar la última se abre una virgen en su
    // sitio y el número no se mueve. Lo que distingue «sigue abierta la mía»
    // es que el documento activo tenga mi texto.
    let activo = win
        .active_buffer()
        .map(|b| b.text(&b.start_iter(), &b.end_iter(), true).to_string());
    assert_eq!(
        activo.as_deref(),
        Some(en_pantalla.as_str()),
        "el disco tiene {en_disco:?} y la pantalla {en_pantalla:?}: cerrar la \
         pestaña dejaría lo último tecleado solo en la copia de recuperación, \
         así que el cierre tiene que abortarse"
    );
    assert_eq!(
        win.page_count(),
        paginas_antes,
        "no se abren ni cierran pestañas"
    );
    assert_eq!(
        win.active_is_modified(),
        Some(true),
        "el documento sigue teniendo cambios sin guardar"
    );

    std::fs::remove_dir_all(&dir).ok();
}
