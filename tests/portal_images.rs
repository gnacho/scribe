//! Documentos servidos por el portal de documentos (#316): sin carpeta hermana
//! las imágenes no se pueden guardar ni cargar, y el aviso sale una sola vez.
//!
//! El portal no se monta de verdad en el test: `ruta_de_portal` solo mira la
//! ruta (`/run/user/<uid>/doc/...`), así que basta con fijar esa carpeta base.
//! El `mkdir` de `images/` no debe llegar a intentarse, de modo que el directorio
//! que no existe no es un problema.
//!
//! Un solo test por binario a propósito: GTK solo se inicializa una vez por
//! proceso.
//!
//! Ejecutar: xvfb-run -a cargo test --test portal_images -- --ignored --test-threads=1

#![allow(dead_code)]

#[path = "../src/tema.rs"]
mod tema;

#[path = "../src/editor.rs"]
mod editor;
#[path = "../src/esquema.rs"]
mod esquema;
#[path = "../src/guardado.rs"]
mod guardado;
#[path = "../src/linediff.rs"]
mod linediff;
#[path = "../src/markdown_render.rs"]
mod markdown_render;
#[path = "../src/markdown_view.rs"]
mod markdown_view;
#[path = "../src/settings.rs"]
mod settings;

use gtk4::glib;
use gtk4::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

/// Bombea el bucle principal hasta que `condicion` se cumple, o hasta agotar
/// `ms`. La escritura de la copia es asíncrona: sin bombear no pasa nada.
fn espera_hasta(ms: u64, condicion: impl Fn() -> bool) -> bool {
    let ctx = glib::MainContext::default();
    let t = std::time::Instant::now();
    while t.elapsed() < std::time::Duration::from_millis(ms) {
        while ctx.iteration(false) {}
        if condicion() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    condicion()
}

/// PNG de 1x1 válido: `bytes_a_png` lo decodifica con gdk-pixbuf.
fn png_minimo() -> Vec<u8> {
    let pixbuf = gtk4::gdk_pixbuf::Pixbuf::new(gtk4::gdk_pixbuf::Colorspace::Rgb, false, 8, 1, 1)
        .expect("pixbuf 1x1");
    pixbuf.fill(0xff0000ff);
    pixbuf
        .save_to_bufferv("png", &[])
        .expect("codificar el PNG de prueba")
        .to_vec()
}

fn valor_de_ficheros(ficheros: &[gtk4::gio::File]) -> glib::Value {
    gtk4::gdk::FileList::from_array(ficheros).to_value()
}

/// Carpeta base con forma de portal: no existe, pero `ruta_de_portal` la
/// reconoce por su ruta, que es lo único que se comprueba aquí.
fn base_portal() -> gtk4::gio::File {
    gtk4::gio::File::for_path("/run/user/1000/doc/1Wbk_g27S0XU8mlT1GDnsA")
}

/// Captura los avisos (toasts) que emita el editor.
fn captura_avisos(ed: &editor::Editor) -> Rc<RefCell<Vec<String>>> {
    let avisos: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    {
        let avisos = avisos.clone();
        ed.connect_toast(move |msg| avisos.borrow_mut().push(msg.to_string()));
    }
    avisos
}

/// Soltar una imagen sobre un documento del portal avisa con el mensaje
/// específico y no intenta escribir (no llega al `mkdir` de `images/`).
#[test]
#[ignore = "requiere display: lo ejecuta make check-gui"]
fn soltar_sobre_un_documento_del_portal_avisa_sin_escribir() {
    let _guardia = markdown_view::tests::gtk_compartido();

    let ed = editor::Editor::new();
    let window = gtk4::Window::new();
    window.set_default_size(700, 500);
    window.set_child(Some(&ed.widget));
    window.present();

    ed.set_base_dir(Some(base_portal()));
    let avisos = captura_avisos(&ed);

    let raiz = std::env::temp_dir().join(format!("scribe-portal-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&raiz);
    std::fs::create_dir_all(&raiz).expect("carpeta de origen");
    let png = png_minimo();
    std::fs::write(raiz.join("una.png"), &png).expect("imagen de origen");

    let valor = valor_de_ficheros(&[gtk4::gio::File::for_path(raiz.join("una.png"))]);
    assert!(
        ed.soltar_para_prueba(&valor, 10.0, 10.0),
        "el soltado se acepta"
    );

    assert!(
        espera_hasta(5000, || !avisos.borrow().is_empty()),
        "tiene que salir el aviso del portal, avisos: {:?}",
        avisos.borrow()
    );
    assert_eq!(avisos.borrow().len(), 1, "un solo aviso");
    assert_eq!(
        avisos.borrow()[0],
        "Images cannot be saved next to a document that was opened without its folder. Save the document somewhere else first."
    );
    assert!(
        ed.text().is_empty(),
        "no se inserta ningún enlace: {}",
        ed.text()
    );
}

/// El aviso de apertura sale una sola vez por documento.
#[test]
#[ignore = "requiere display: lo ejecuta make check-gui"]
fn el_aviso_del_portal_no_se_repite() {
    let _guardia = markdown_view::tests::gtk_compartido();

    let ed = editor::Editor::new();
    let window = gtk4::Window::new();
    window.set_default_size(700, 500);
    window.set_child(Some(&ed.widget));
    window.present();

    ed.set_text("![alt](imagen.svg)\n");
    ed.set_base_dir(Some(base_portal()));
    let avisos = captura_avisos(&ed);

    ed.avisar_portal_si_procede();
    ed.avisar_portal_si_procede();

    assert_eq!(avisos.borrow().len(), 1, "el aviso sale una sola vez");
    assert_eq!(
        avisos.borrow()[0],
        "This document was opened without its folder, so the images stored next to it cannot be shown."
    );
}
