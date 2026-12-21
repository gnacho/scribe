//! Canario del bug de GTK que obliga a Scribe a no usar texto invisible.
//!
//! GTK aborta en `gtk_text_iter_set_visible_line_index` («byte index off the
//! end of the line») cuando un buffer contiene texto invisible y un índice de
//! la maquetación perezosa apunta más allá del contenido visible de una línea
//! (GNOME/gtk#8346). El fix es el MR !10228, aún sin publicar en ninguna
//! versión de GTK. Mientras siga así,
//! `settings::gtk_hides_invisible_safely()` debe devolver `false` y el
//! ocultado se hace encogiendo el texto, no excluyéndolo del layout.
//!
//! El experimento mata el proceso cuando el GTK del sistema es vulnerable: un
//! `g_error` dentro de GTK no se puede capturar desde Rust. Por eso corre en
//! un **subproceso** y el test mira cómo murió (#301). Antes el test era el
//! experimento a pelo, así que cuando el canario cantaba - que es lo que hace
//! hoy, y lo correcto - el resultado era un test en rojo con un volcado de
//! core, indistinguible de una rotura de verdad.
//!
//! Este test falla cuando GTK **deja** de ser vulnerable, que es el aviso que
//! se quiere: entonces hay que abrir la puerta en `settings.rs`.
//!
//! Necesita display. Lo ejecuta `make check-gui`, o a mano:
//!
//! ```sh
//! xvfb-run -a cargo test --test gtk_invisible_canary -- --ignored
//! ```

use gtk4::prelude::*;

/// Variable que distingue al hijo. El hijo hace el experimento; el padre lee
/// el certificado de defunción.
const HIJO: &str = "SCRIBE_CANARIO_INVISIBLE_HIJO";
const NOMBRE: &str = "gtk_aborta_con_texto_invisible";

/// Pide el índice visible 6 en una línea cuyo contenido visible son 4 bytes.
/// En un GTK vulnerable el escaneo cruza a la línea siguiente y aborta con
/// `g_error`; con el MR !10228 el iterador se queda dentro del buffer.
fn experimento() {
    gtk4::init().expect("GTK necesita un display; ejecuta bajo xvfb-run");
    let buffer = gtk4::TextBuffer::new(None::<&gtk4::TextTagTable>);
    let tag = gtk4::TextTag::builder()
        .name("hide")
        .invisible(true)
        .build();
    buffer.tag_table().add(&tag);
    buffer.set_text("abcdef\nghijkl\n");
    // Oculta "cd": la longitud visible de la línea 0 pasa de 6 a 4 bytes.
    let s = buffer.iter_at_offset(2);
    let e = buffer.iter_at_offset(4);
    buffer.apply_tag(&tag, &s, &e);
    let mut it = buffer.iter_at_line(0).unwrap();
    it.set_visible_line_index(6);
    assert!(it.line() <= 1);
}

#[test]
#[ignore = "requiere display: lo ejecuta make check-gui"]
fn gtk_aborta_con_texto_invisible() {
    if std::env::var_os(HIJO).is_some() {
        // Dentro del hijo. Si esto vuelve, GTK ya no es vulnerable.
        experimento();
        return;
    }

    let exe = std::env::current_exe().expect("la ruta de este binario de test");
    let salida = std::process::Command::new(exe)
        .args(["--ignored", "--exact", NOMBRE, "--test-threads=1"])
        .env(HIJO, "1")
        .output()
        .expect("lanzar el subproceso del canario");

    let murio_por_senal = salida.status.code().is_none();
    let texto = String::from_utf8_lossy(&salida.stderr);
    let dijo_lo_suyo = texto.contains("off the end of the line");

    assert!(
        murio_por_senal || !salida.status.success(),
        "el GTK de este sistema ya no aborta con texto invisible: si trae el \
         MR !10228 de gtk#8346, `settings::gtk_hides_invisible_safely()` \
         puede devolver `true` y el ocultado deja de necesitar el truco de \
         encoger el texto. Comprobadlo y abrid la puerta."
    );
    assert!(
        dijo_lo_suyo,
        "el subproceso murió, pero no por lo que este canario vigila. Su \
         salida de error fue:\n{texto}"
    );
}
