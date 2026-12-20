//! Esperar a que una ventana esté en pantalla antes de poner algo encima.
//!
//! Un diálogo modal presentado antes que su ventana se queda DEBAJO de ella
//! (#291): el compositor levanta la ventana al presentarla y el diálogo, que
//! ya estaba mapeado, desaparece de la vista sin dejar de ser modal. Lo que
//! ve quien usa la aplicación es un editor que no escribe y un menú cuyas
//! entradas no hacen nada, sin ninguna explicación en pantalla.
//!
//! La espera no termina en el `map` de la ventana sino una vuelta después:
//! dentro del propio handler la ventana todavía se está mapeando, y un
//! diálogo presentado ahí vuelve a correr la misma carrera.

use gtk4::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

/// Ejecuta `accion` cuando `ventana` ya está en pantalla, o en la siguiente
/// vuelta del bucle si ya lo estaba. Se ejecuta una sola vez aunque la
/// ventana se mapee varias veces (esconderla y volver a enseñarla).
pub fn al_estar_en_pantalla<W, F>(ventana: &W, accion: F)
where
    W: IsA<gtk4::Widget>,
    F: FnOnce() + 'static,
{
    let pendiente = Rc::new(RefCell::new(Some(accion)));
    if ventana.as_ref().is_mapped() {
        lanzar(&pendiente);
        return;
    }
    ventana.as_ref().connect_map(move |_| {
        lanzar(&pendiente);
    });
}

fn lanzar<F: FnOnce() + 'static>(pendiente: &Rc<RefCell<Option<F>>>) {
    // `take` deja el hueco vacío: un segundo `map` ya no encuentra nada que
    // lanzar y el diálogo no sale dos veces.
    if let Some(accion) = pendiente.borrow_mut().take() {
        glib::idle_add_local_once(accion);
    }
}
