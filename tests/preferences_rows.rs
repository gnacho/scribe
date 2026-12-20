//! Preferencias no repite lo que ya está en el menú (#295).
//!
//! El modo foco, la máquina de escribir y el desplazamiento sincronizado son
//! modos de vista: se encienden mientras se escribe, tienen atajo y salen
//! marcados en el menú. Estaban además como interruptor en Preferencias,
//! sobre las mismas claves, así que el mismo estado se enseñaba en dos sitios
//! y había que sincronizarlos a mano.
//!
//! También se mira que «Esquema de color» no nombre dos cosas distintas: ese
//! era el claro/oscuro de la aplicación y el claro/oscuro/monocromo del PDF.
//!
//! Run: dbus-run-session -- xvfb-run -a cargo test --test preferences_rows \
//!          -- --ignored --test-threads=1

#![allow(dead_code)]

#[path = "../src/tema.rs"]
mod tema;

#[path = "../src/editor.rs"]
mod editor;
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
use libadwaita::prelude::PreferencesRowExt;
use settings::AppSettings;
use std::rc::Rc;
use window::ScribeWindow;

fn pump(ctx: &gtk4::glib::MainContext, vueltas: u32) {
    for _ in 0..vueltas {
        while ctx.pending() {
            ctx.iteration(false);
        }
    }
}

/// Títulos de todas las `PreferencesRow` que cuelgan de un widget.
fn titulos(raiz: &gtk4::Widget, encontrados: &mut Vec<String>) {
    if let Some(fila) = raiz.downcast_ref::<libadwaita::PreferencesRow>() {
        encontrados.push(fila.title().to_string());
    }
    let mut hijo = raiz.first_child();
    while let Some(w) = hijo {
        titulos(&w, encontrados);
        hijo = w.next_sibling();
    }
}

#[test]
#[ignore]
fn preferencias_no_repite_los_modos_de_vista() {
    let app = libadwaita::Application::builder()
        .application_id("io.github.gnacho.Scribe.TestPrefs")
        .build();
    let app = app.clone();
    libadwaita::init().expect("GTK necesita un display; ejecuta bajo xvfb-run");

    let settings = Rc::new(AppSettings::new());
    let win = ScribeWindow::new(&app, &settings);
    win.present();
    let ctx = gtk4::glib::MainContext::default();
    pump(&ctx, 200);

    let aplicar: Rc<dyn Fn()> = Rc::new(|| {});
    preferences::present(&win.window, &settings, aplicar);
    pump(&ctx, 200);

    // La ventana de preferencias es el único toplevel que no es la ventana
    // de la aplicación.
    // `toplevels()` es un GListModel de objetos: el tipo concreto se pide
    // con un downcast, no iterando con un tipo fijo.
    let mut filas = Vec::new();
    let toplevels = gtk4::Window::toplevels();
    for i in 0..toplevels.n_items() {
        let Some(ventana) = toplevels
            .item(i)
            .and_then(|o| o.downcast::<gtk4::Widget>().ok())
        else {
            continue;
        };
        if ventana == *win.window.upcast_ref::<gtk4::Widget>() {
            continue;
        }
        titulos(&ventana, &mut filas);
    }
    assert!(
        !filas.is_empty(),
        "no se encontró ninguna fila de preferencias"
    );

    for repetida in ["Focus mode", "Typewriter mode", "Sync scrolling"] {
        assert!(
            !filas.iter().any(|t| t == repetida),
            "«{repetida}» ya está en el menú, no puede estar también en \
             Preferencias; hay {filas:?}"
        );
    }

    // Lo que sí es un ajuste se queda donde estaba.
    for esperada in ["Continue lists", "Spell checking", "Autosave"] {
        assert!(
            filas.iter().any(|t| t == esperada),
            "«{esperada}» tiene que seguir en Preferencias; hay {filas:?}"
        );
    }

    // Un título no puede nombrar dos ajustes distintos: el de la aplicación
    // se llama «Color scheme» y el del PDF, «Print colours».
    let repetidos = filas.iter().filter(|t| *t == "Color scheme").count();
    assert_eq!(
        repetidos, 1,
        "«Color scheme» tiene que nombrar una sola fila; hay {filas:?}"
    );
    assert!(
        filas.iter().any(|t| t == "Print colours"),
        "los colores del PDF tienen que tener nombre propio; hay {filas:?}"
    );
}
