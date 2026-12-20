//! Scroll sincronizado (#270): con la vista dividida abierta, mover un lado
//! mueve el otro al mismo sitio del documento, y apagarlo lo deja quieto.
//!
//! Run: dbus-run-session -- xvfb-run -a cargo test --test scroll_sync \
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
    let dir = std::env::temp_dir().join(format!(
        "scribe-scroll-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after the epoch")
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("crear la carpeta");
    dir
}

/// Un documento de densidad desigual: primero sesenta secciones muy aireadas,
/// donde diez líneas de fuente salen en dos de renderizado, y después
/// doscientas líneas de lista, donde la correspondencia es de una a una.
///
/// La desigualdad es lo que hace al documento útil aquí. Con un documento
/// uniforme, sincronizar por proporción acierta de chiripa: la razón entre
/// las dos caras es la misma en todas partes. En cuanto una parte es más
/// aireada que otra, la proporción se va a cientos de líneas de distancia, y
/// solo sirve ir línea a línea.
fn documento() -> String {
    let mut doc = String::from("# El plan\n\nPor orden.\n\n");
    for i in 1..=60 {
        doc.push_str(&format!("## Paso {i}\n\n\n\n\nQué toca.\n\n\n\n\n"));
    }
    doc.push_str("## Pendientes\n\n");
    for i in 1..=200 {
        doc.push_str(&format!("- punto {i}\n"));
    }
    doc
}

/// Cuánto pueden diferir las dos caras y seguir enseñando lo mismo.
///
/// No es holgura de cortesía: es la granularidad del propio documento. En la
/// parte aireada, una línea del panel se come la cabecera y las cuatro líneas
/// en blanco que la rodean, así que coincidir «hasta una línea del panel» es
/// coincidir exactamente, y en número de líneas de la fuente eso son cinco.
/// Lo que esta cota sí descarta es el desfase que tendría la sincronía por
/// proporción, que en este documento son cientos de líneas.
const TOLERANCIA: u32 = 6;

fn activar(win: &ScribeWindow, accion: &str) {
    gtk4::prelude::ActionGroupExt::activate_action(&win.window, accion, None);
}

#[test]
#[ignore = "requiere display: dbus-run-session -- xvfb-run -a cargo test --test scroll_sync -- --ignored --test-threads=1"]
fn los_dos_lados_ensenan_la_misma_parte_del_documento() {
    std::env::set_var("GSETTINGS_BACKEND", "memory");

    gtk4::init().expect("GTK necesita un display; ejecuta bajo xvfb-run");
    libadwaita::init().expect("libadwaita init");

    let app = libadwaita::Application::builder()
        .application_id("io.github.gnacho.Scribe.ScrollSyncTest")
        .build();
    app.register(gtk4::gio::Cancellable::NONE)
        .expect("registrar la app de test; ejecuta bajo dbus-run-session");

    let root = temp_dir("docs");
    std::fs::write(root.join("plan.md"), documento()).expect("escribir el documento");

    let settings = Rc::new(AppSettings::new());
    settings.set_show_preview(true);
    settings.set_sync_scroll(true);

    let win = ScribeWindow::new(&app, &settings);
    win.window.set_default_size(1000, 700);
    win.present();
    let ctx = gtk4::glib::MainContext::default();
    pump(&ctx, 300);
    win.open_path(&root.join("plan.md"));
    pump(&ctx, 1200);

    let (editor_adj, panel_adj) = win.scroll_adjustments();
    let editor_adj = editor_adj.expect("hay un documento abierto");
    assert!(
        editor_adj.upper() > editor_adj.page_size() * 2.0,
        "el documento tiene que dar para desplazarse: upper={} page={}",
        editor_adj.upper(),
        editor_adj.page_size()
    );

    // ---- el editor arrastra al panel ----
    // Se mueve el ajuste a mano y no con el código que sincroniza, que es
    // precisamente lo que se está probando.
    let medio = (editor_adj.upper() - editor_adj.page_size()) * 0.5;
    editor_adj.set_value(medio);
    pump(&ctx, 700);

    let (linea_editor, linea_panel) = win.scroll_probe();
    assert!(
        linea_editor > 50,
        "el editor se ha movido de verdad: línea {linea_editor}"
    );
    assert!(
        linea_panel.abs_diff(linea_editor) <= TOLERANCIA,
        "los dos lados enseñan la misma parte: el editor va por la línea \
         {linea_editor} de la fuente y el panel por la {linea_panel}"
    );

    // Lo que hace falta sincronizar es la LÍNEA y no la proporción: aquí el
    // panel está en un punto muy distinto de su propio recorrido, porque las
    // líneas en blanco y los subrayados de las cabeceras no se renderizan.
    let proporcion_editor = editor_adj.value() / (editor_adj.upper() - editor_adj.page_size());
    let proporcion_panel = panel_adj.value() / (panel_adj.upper() - panel_adj.page_size());
    assert!(
        (proporcion_editor - proporcion_panel).abs() > 0.1,
        "si las dos proporciones coincidieran, este documento no probaría \
         nada: editor={proporcion_editor:.3} panel={proporcion_panel:.3}"
    );

    // ---- el lado que se mueve manda, y nadie le contesta ----
    // Cada lado mueve al otro, así que hace falta un pestillo: el que empieza
    // el movimiento lo echa y el que llega detrás se calla. Sin él, mover el
    // editor hace que el panel le conteste, y la respuesta reengancha el
    // editor a la rejilla del panel: arrastrando la barra, el documento
    // saltaría de cabecera en cabecera en vez de seguir al ratón.
    assert!(
        (editor_adj.value() - medio).abs() < 1.0,
        "el editor se queda exactamente donde se le puso ({medio}), no donde \
         el panel le responda que debería estar ({})",
        editor_adj.value()
    );
    let (e0, p0) = (editor_adj.value(), panel_adj.value());
    pump(&ctx, 600);
    assert!(
        (editor_adj.value() - e0).abs() < 1.0 && (panel_adj.value() - p0).abs() < 1.0,
        "y los dos se quedan quietos: editor {e0} -> {} y panel {p0} -> {}",
        editor_adj.value(),
        panel_adj.value()
    );

    // ---- el panel arrastra al editor ----
    let arriba = (panel_adj.upper() - panel_adj.page_size()) * 0.15;
    panel_adj.set_value(arriba);
    pump(&ctx, 700);
    let (linea_editor, linea_panel) = win.scroll_probe();
    assert!(
        linea_editor < 300,
        "el editor ha subido siguiendo al panel: línea {linea_editor}"
    );
    assert!(
        linea_panel.abs_diff(linea_editor) <= TOLERANCIA,
        "y siguen enseñando lo mismo: editor {linea_editor}, panel {linea_panel}"
    );

    // ---- apagarlo lo apaga ----
    // No todo el mundo lee lo mismo que escribe: quien tenga el panel en una
    // sección mientras edita otra necesita que el panel se quede donde lo
    // dejó.
    activar(&win, "sync-scroll");
    pump(&ctx, 200);
    assert!(!settings.sync_scroll(), "la orden apaga el ajuste");
    let quieto = panel_adj.value();
    editor_adj.set_value((editor_adj.upper() - editor_adj.page_size()) * 0.8);
    pump(&ctx, 700);
    assert!(
        (panel_adj.value() - quieto).abs() < 1.0,
        "con el scroll sincronizado apagado el panel no se mueve: {quieto} -> {}",
        panel_adj.value()
    );

    // Y volver a encenderlo vuelve a engancharlos, que es lo que distingue un
    // interruptor de una puerta de un solo sentido.
    activar(&win, "sync-scroll");
    pump(&ctx, 200);
    assert!(settings.sync_scroll(), "la orden lo vuelve a encender");
    editor_adj.set_value((editor_adj.upper() - editor_adj.page_size()) * 0.6);
    pump(&ctx, 700);
    let (linea_editor, linea_panel) = win.scroll_probe();
    assert!(
        linea_panel.abs_diff(linea_editor) <= TOLERANCIA,
        "vuelven a ir juntos: editor {linea_editor}, panel {linea_panel}"
    );

    win.window.close();
    pump(&ctx, 200);
    std::fs::remove_dir_all(&root).ok();
}
