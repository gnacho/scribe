//! Un diálogo de arranque sale ENCIMA de su ventana, no debajo (#291).
//!
//! La oferta de recuperación se construye dentro de `build_window`, antes de
//! que quien la ha construido llame a `present()`. Presentarla ahí mismo la
//! dejaba debajo de la ventana: modal, invisible y con la aplicación
//! bloqueada, sin nada en pantalla que lo explicara. Escribir no escribía y
//! las entradas del menú no hacían nada.
//!
//! Lo que se prueba es la invariante del arreglo: la acción no corre mientras
//! la ventana no esté en pantalla, y cuando corre la ventana ya lo está.
//!
//! Un solo test a propósito: GTK solo se inicializa una vez por proceso.
//!
//! Necesita display, así que está marcado `#[ignore]`. Para ejecutarlo:
//!
//! ```sh
//! xvfb-run -a cargo test --test dialog_on_top -- --ignored
//! ```

use gtk4::prelude::*;
use std::cell::Cell;
use std::rc::Rc;

#[path = "../src/presentacion.rs"]
mod presentacion;

/// Deja respirar al bucle principal unas cuantas vueltas.
fn bombear() {
    let contexto = glib::MainContext::default();
    for _ in 0..200 {
        while contexto.pending() {
            contexto.iteration(false);
        }
    }
}

#[test]
#[ignore = "requiere display: lo ejecuta make check-gui"]
fn el_dialogo_espera_a_que_la_ventana_este_en_pantalla() {
    gtk4::init().expect("GTK necesita un display; ejecuta bajo xvfb-run");

    // ---- no corre con la ventana aún sin presentar ----
    let ventana = gtk4::Window::new();
    ventana.set_default_size(400, 300);
    // Lo que vería el diálogo al presentarse: si la ventana no está mapeada,
    // acabaría debajo de ella.
    let mapeada_al_correr: Rc<Cell<Option<bool>>> = Rc::new(Cell::new(None));
    let veces = Rc::new(Cell::new(0u32));
    {
        let ventana = ventana.clone();
        let visto = mapeada_al_correr.clone();
        let veces = veces.clone();
        presentacion::al_estar_en_pantalla(&ventana.clone(), move || {
            visto.set(Some(ventana.is_mapped()));
            veces.set(veces.get() + 1);
        });
    }
    bombear();
    assert_eq!(
        mapeada_al_correr.get(),
        None,
        "la acción corrió antes de que la ventana estuviera en pantalla"
    );

    // ---- corre al presentarla, y con la ventana ya mapeada ----
    ventana.present();
    bombear();
    assert_eq!(
        mapeada_al_correr.get(),
        Some(true),
        "la acción tiene que correr con la ventana ya mapeada"
    );
    assert_eq!(veces.get(), 1, "la acción corrió más de una vez");

    // ---- esconder y volver a enseñar no estrena otro diálogo ----
    ventana.set_visible(false);
    bombear();
    ventana.present();
    bombear();
    assert_eq!(veces.get(), 1, "la acción corrió dos veces");

    // ---- con la ventana ya en pantalla, no se queda esperando ----
    assert!(ventana.is_mapped(), "la ventana tenía que estar mapeada ya");
    let tarde = Rc::new(Cell::new(false));
    {
        let tarde = tarde.clone();
        presentacion::al_estar_en_pantalla(&ventana.clone(), move || tarde.set(true));
    }
    bombear();
    assert!(
        tarde.get(),
        "con la ventana ya en pantalla la acción tiene que correr igual"
    );

    ventana.destroy();
}
