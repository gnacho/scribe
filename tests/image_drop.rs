//! Soltar imágenes en el editor (#261): se copian a `images/` junto al
//! documento, se enlazan en el punto donde se soltaron y, si la imagen ya vive
//! dentro de la carpeta del documento, se enlaza sin copiarla.
//!
//! El arrastre no se provoca: no hay gestor de ventanas ni proceso que lo
//! inicie, así que el test entra por `Editor::soltar_para_prueba`, que es el
//! mismo camino que el controlador de GTK. Lo que se comprueba es qué acaba
//! escrito y dónde, que es lo que se rompe.
//!
//! Un solo test a propósito: GTK solo se inicializa una vez por proceso.
//!
//! Ejecutar: xvfb-run -a cargo test --test image_drop -- --ignored --test-threads=1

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
#[path = "../src/vault.rs"]
mod vault;

use gtk4::glib;
use gtk4::prelude::*;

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

/// PNG de 1x1 válido: `bytes_a_png` lo decodifica con gdk-pixbuf, así que no
/// vale cualquier relleno.
fn png_minimo() -> Vec<u8> {
    let pixbuf = gtk4::gdk_pixbuf::Pixbuf::new(gtk4::gdk_pixbuf::Colorspace::Rgb, false, 8, 1, 1)
        .expect("pixbuf 1x1");
    pixbuf.fill(0xff0000ff);
    pixbuf
        .save_to_bufferv("png", &[])
        .expect("codificar el PNG de prueba")
        .to_vec()
}

/// Texto actual del documento.
fn texto_de(ed: &editor::Editor) -> String {
    let b = ed.buffer();
    b.text(&b.start_iter(), &b.end_iter(), true).to_string()
}

fn valor_de_ficheros(ficheros: &[gtk4::gio::File]) -> glib::Value {
    gtk4::gdk::FileList::from_array(ficheros).to_value()
}

#[test]
#[ignore = "requiere display: xvfb-run -a cargo test --test image_drop -- --ignored --test-threads=1"]
fn soltar_imagenes_las_copia_a_images_y_las_enlaza() {
    let _guardia = markdown_view::tests::gtk_compartido();

    let raiz = std::env::temp_dir().join(format!("scribe-drop-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&raiz);
    let doc = raiz.join("doc");
    let fuera = raiz.join("fuera");
    std::fs::create_dir_all(doc.join("images")).expect("carpeta del documento");
    std::fs::create_dir_all(&fuera).expect("carpeta de origen");

    let png = png_minimo();
    std::fs::write(fuera.join("una.png"), &png).expect("imagen de origen");
    std::fs::write(fuera.join("otra.png"), &png).expect("segunda imagen de origen");
    std::fs::write(fuera.join("notas.txt"), b"no soy una imagen").expect("fichero no imagen");
    std::fs::write(doc.join("images/dentro.png"), &png).expect("imagen ya dentro");

    let ed = editor::Editor::new();
    let window = gtk4::Window::new();
    window.set_default_size(700, 500);
    window.set_child(Some(&ed.widget));
    window.present();
    ed.set_text("");
    ed.set_base_dir(Some(gtk4::gio::File::for_path(&doc)));

    // Dos imágenes de fuera, soltadas a la vez: se copian las dos y los
    // enlaces salen en el orden en que venían, no en el que conteste el disco.
    let valor = valor_de_ficheros(&[
        gtk4::gio::File::for_path(fuera.join("una.png")),
        gtk4::gio::File::for_path(fuera.join("otra.png")),
    ]);
    assert!(
        ed.soltar_para_prueba(&valor, 10.0, 10.0),
        "el soltado de ficheros se acepta"
    );
    // Se espera por el enlace, no por el fichero: el fichero existe un
    // instante antes de que se inserte, y esperar por él deja carrera.
    assert!(
        espera_hasta(5000, || texto_de(&ed).contains("images/otra.png")),
        "las dos imágenes tienen que acabar enlazadas, texto: {}",
        texto_de(&ed)
    );
    assert!(
        doc.join("images/una.png").exists() && doc.join("images/otra.png").exists(),
        "y copiadas en images/"
    );
    let texto = texto_de(&ed);
    let pos_una = texto.find("images/una.png").expect("enlace de la primera");
    let pos_otra = texto.find("images/otra.png").expect("enlace de la segunda");
    assert!(
        pos_una < pos_otra,
        "el orden de los enlaces es el del soltado, no el de las respuestas: {texto}"
    );

    // Una imagen que ya vive en la carpeta del documento se enlaza tal cual,
    // sin duplicarla.
    ed.set_text("");
    let valor = valor_de_ficheros(&[gtk4::gio::File::for_path(doc.join("images/dentro.png"))]);
    assert!(ed.soltar_para_prueba(&valor, 10.0, 10.0));
    assert!(
        espera_hasta(5000, || texto_de(&ed).contains("images/dentro.png")),
        "la imagen de dentro se enlaza sin copiarse"
    );
    assert!(
        !doc.join("images/dentro-2.png").exists(),
        "y no se duplica con otro nombre"
    );

    // Lo que no es una imagen no se acepta ni ensucia el documento.
    ed.set_text("");
    let valor = valor_de_ficheros(&[gtk4::gio::File::for_path(fuera.join("notas.txt"))]);
    assert!(
        !ed.soltar_para_prueba(&valor, 10.0, 10.0),
        "un .txt soltado no lo gestiona el editor"
    );

    // Sin documento guardado no hay dónde copiar: se avisa y no se inserta.
    ed.set_text("");
    ed.set_base_dir(None);
    let valor = valor_de_ficheros(&[gtk4::gio::File::for_path(fuera.join("una.png"))]);
    assert!(
        !ed.soltar_para_prueba(&valor, 10.0, 10.0),
        "sin carpeta del documento no se acepta el soltado"
    );

    // Y lo mismo con el documento en una ubicación de red, que es lo que trae
    // la #261. Solo si hay montaje gvfs (`gio mount localtest:///`): sin él no
    // hay nada que probar y no tiene sentido fallar.
    let remota = gtk4::gio::File::for_uri(&format!("localtest://{}", doc.display()));
    if remota.query_exists(gtk4::gio::Cancellable::NONE) {
        ed.set_text("");
        ed.set_base_dir(Some(remota));
        let valor = valor_de_ficheros(&[gtk4::gio::File::for_path(fuera.join("una.png"))]);
        assert!(ed.soltar_para_prueba(&valor, 10.0, 10.0));
        assert!(
            espera_hasta(10000, || texto_de(&ed).contains("images/")),
            "soltar sobre un documento remoto también enlaza, texto: {}",
            texto_de(&ed)
        );
        // El nombre ya estaba cogido por el soltado local de antes, así que la
        // copia remota se numera: prueba de que la búsqueda de nombre libre
        // también pregunta por gvfs.
        assert!(
            doc.join("images/una-2.png").exists(),
            "la copia remota se escribe con el siguiente nombre libre"
        );
    } else {
        eprintln!("sin montaje gvfs: no se prueba el soltado remoto");
    }

    let _ = std::fs::remove_dir_all(&raiz);
}
