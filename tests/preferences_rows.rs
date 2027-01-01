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

/// Busca una `PreferencesRow` por su título.
fn fila(raiz: &gtk4::Widget, titulo: &str) -> Option<libadwaita::PreferencesRow> {
    if let Some(f) = raiz.downcast_ref::<libadwaita::PreferencesRow>() {
        if f.title() == titulo {
            return Some(f.clone());
        }
    }
    let mut hijo = raiz.first_child();
    while let Some(w) = hijo {
        if let Some(encontrada) = fila(&w, titulo) {
            return Some(encontrada);
        }
        hijo = w.next_sibling();
    }
    None
}

/// Las ventanas de preferencias abiertas: todo toplevel que no sea la
/// ventana de la aplicación.
fn ventanas_de_preferencias(principal: &gtk4::Widget) -> Vec<gtk4::Widget> {
    let toplevels = gtk4::Window::toplevels();
    let mut fuera = Vec::new();
    for i in 0..toplevels.n_items() {
        let Some(w) = toplevels
            .item(i)
            .and_then(|o| o.downcast::<gtk4::Widget>().ok())
        else {
            continue;
        };
        if w != *principal {
            fuera.push(w);
        }
    }
    fuera
}

/// Devuelve el tema a como estaba, pase lo que pase.
///
/// El test escribe en los ajustes de verdad, los de quien ejecuta la suite.
/// Sin esto, una aserción que falla deja el editor de esa persona con un
/// tema que no eligió, y encima mientras se depura el fallo.
struct TemaRestaurado {
    settings: Rc<AppSettings>,
    previo: String,
}

impl Drop for TemaRestaurado {
    fn drop(&mut self) {
        self.settings.set_theme(&self.previo);
    }
}

/// Un solo test a propósito: GTK solo se inicializa una vez por proceso.
#[test]
#[ignore = "requiere display: lo ejecuta make check-gui"]
fn preferencias_no_repite_ni_deja_filas_sin_dueno() {
    let app = libadwaita::Application::builder()
        .application_id("io.github.gnacho.Scribe.TestPrefs")
        .build();
    libadwaita::init().expect("GTK necesita un display; ejecuta bajo xvfb-run");

    let settings = Rc::new(AppSettings::new());
    let _restaurar = TemaRestaurado {
        settings: settings.clone(),
        previo: settings.theme(),
    };
    settings.set_theme("auto");
    let win = ScribeWindow::new(&app, &settings);
    win.present();
    let ctx = gtk4::glib::MainContext::default();
    pump(&ctx, 200);
    let principal = win.window.upcast_ref::<gtk4::Widget>().clone();

    let aplicar: Rc<dyn Fn()> = Rc::new(|| {});
    preferences::present(&win.window, &settings, aplicar.clone());
    pump(&ctx, 200);

    let mut filas = Vec::new();
    let mut esquema_sensible = None;
    for w in ventanas_de_preferencias(&principal) {
        titulos(&w, &mut filas);
        if let Some(f) = fila(&w, "Style scheme") {
            esquema_sensible = Some(f.is_sensitive());
        }
    }
    assert!(
        !filas.is_empty(),
        "no se encontró ninguna fila de preferencias"
    );

    // ---- lo que ya vive en el menú no se repite aquí (#295) ----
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

    // ---- un título no nombra dos ajustes distintos (#295) ----
    let repetidos = filas.iter().filter(|t| *t == "Color scheme").count();
    assert_eq!(
        repetidos, 1,
        "«Color scheme» tiene que nombrar una sola fila; hay {filas:?}"
    );
    assert!(
        filas.iter().any(|t| t == "Print colours"),
        "los colores del PDF tienen que tener nombre propio; hay {filas:?}"
    );

    // ---- el fondo tiene un solo dueño (#295, #297) ----
    assert_eq!(
        esquema_sensible,
        Some(true),
        "sin tema propio, el esquema lo elige quien usa la aplicación"
    );

    // Con un tema de texto elegido el esquema lo fija el tema, así que la
    // fila se apaga: dejarla viva permitía un tema oscuro sobre un esquema
    // claro, y el texto se volvía ilegible.
    for w in ventanas_de_preferencias(&principal) {
        if let Some(ventana) = w.downcast_ref::<gtk4::Window>() {
            ventana.destroy();
        }
    }
    pump(&ctx, 100);
    settings.set_theme("gruvbox-dark");
    preferences::present(&win.window, &settings, aplicar);
    pump(&ctx, 200);

    let mut con_tema = None;
    for w in ventanas_de_preferencias(&principal) {
        if let Some(f) = fila(&w, "Style scheme") {
            con_tema = Some(f.is_sensitive());
        }
    }
    assert_eq!(
        con_tema,
        Some(false),
        "con un tema de texto elegido, el esquema lo fija el tema"
    );
}
