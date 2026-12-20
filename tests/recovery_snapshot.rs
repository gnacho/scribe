//! Recuperar varios documentos a la vez deja snapshot de TODOS (#256).
//!
//! Al recuperar, la aplicación borra los snapshots del proceso muerto, así que
//! lo recuperado solo sigue a salvo si la ventana escribe de inmediato un
//! snapshot nuevo por documento. Antes solo lo hacía uno: el que caía en la
//! pestaña virgen, porque su `set_text` disparaba el handler de cambios. Los
//! demás nacen en `create_document`, que fija el texto antes de cablear el
//! handler, y se quedaban sin snapshot aunque la pestaña saliera modificada.
//!
//! Un solo test a propósito: GTK solo se inicializa una vez por proceso.
//!
//! Ejecutar: xvfb-run -a cargo test --test recovery_snapshot -- --ignored --nocapture

// Los módulos de la app entran por #[path] y el test solo usa parte de su API.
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

/// Textos de los snapshots que hay ahora mismo en el directorio, ordenados
/// para poder compararlos sin depender del orden del sistema de ficheros.
fn textos_en_disco(dir: &std::path::Path) -> Vec<String> {
    let mut textos: Vec<String> = recovery::listar_snapshots(dir)
        .into_iter()
        .map(|s| s.texto)
        .collect();
    textos.sort();
    textos
}

#[test]
#[ignore = "requiere display: xvfb-run -a cargo test --test recovery_snapshot -- --ignored --nocapture"]
fn recuperar_varios_documentos_deja_snapshot_de_todos() {
    // El directorio de recuperación cuelga de XDG_STATE_HOME: se desvía a un
    // temporal para no tocar el estado real del usuario.
    let base = std::env::temp_dir().join(format!("scribe-rec-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).expect("base de estado");
    std::env::set_var("XDG_STATE_HOME", &base);
    let dir = recovery::dir_recuperacion();

    gtk4::init().expect("GTK necesita un display; ejecuta bajo xvfb-run");
    libadwaita::init().expect("libadwaita init");

    let app = libadwaita::Application::builder()
        .application_id("io.github.gnacho.Scribe.RecoverySnapshot")
        .build();
    app.register(gtk4::gio::Cancellable::NONE)
        .expect("registrar la app de test");

    let settings = Rc::new(AppSettings::new());
    let win = ScribeWindow::new(&app, &settings);
    win.present();

    let ctx = gtk4::glib::MainContext::default();
    pump(&ctx, 300);

    // Tres documentos recuperados de golpe, como hace el diálogo de arranque
    // con "Recuperar todo": el primero cae en la pestaña virgen y los otros
    // dos abren pestaña nueva.
    let cuerpos = [
        "primero sin guardar\n",
        "segundo sin guardar\n",
        "tercero sin guardar\n",
    ];
    for cuerpo in &cuerpos {
        win.open_recovered(cuerpo.to_string(), None);
    }

    assert_eq!(win.document_count(), 3, "tres documentos recuperados");

    // Sin bombear el bucle: el snapshot tiene que estar en disco ya, porque la
    // aplicación borra los del proceso anterior nada más recuperarlos. Esperar
    // al debounce sería dejar tres segundos en los que no hay copia de nada.
    let textos = textos_en_disco(&dir);
    assert_eq!(
        textos.len(),
        3,
        "un snapshot por documento recuperado, hay {}: {:?}",
        textos.len(),
        textos
    );
    let mut esperados: Vec<String> = cuerpos.iter().map(|c| c.to_string()).collect();
    esperados.sort();
    assert_eq!(textos, esperados, "cada snapshot guarda su propio texto");

    // Y pasado el debounce siguen siendo tres: el nombre es estable por
    // documento, así que la escritura diferida reescribe, no duplica.
    pump(&ctx, 3500);
    assert_eq!(
        textos_en_disco(&dir).len(),
        3,
        "el debounce reescribe el mismo fichero, no crea otro"
    );

    let _ = std::fs::remove_dir_all(&base);
}
