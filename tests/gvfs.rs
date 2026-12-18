//! Lectura y escritura contra un montaje gvfs de verdad (#250).
//!
//! Los tests del pacto de bytes prueban el código con ficheros locales y con
//! URIs sintéticos: demuestran que la entrada y la salida ya no exigen una ruta
//! local, no que un montaje real se comporte. Esto último solo se puede probar
//! contra un demonio gvfs vivo, que no existe en el CI, así que estos tests van
//! marcados `#[ignore]` y se lanzan a mano:
//!
//! ```sh
//! gio mount localtest:///
//! cargo test --test gvfs -- --ignored --nocapture
//! ```
//!
//! `localtest://` es el backend de pruebas que trae gvfs: sirve ficheros
//! locales a través del demonio, con el mismo recorrido por D-Bus que `smb://`
//! o `sftp://`, y sin necesidad de un servidor. Es lo más parecido a un disco
//! de red que se puede montar en una máquina sola.
//!
//! No son decorativos: fueron los que descubrieron que
//! `replace_contents_async` aborta el proceso cuando el backend no devuelve
//! un `etag`, que es justo lo que hace gvfs. Ningún test con ficheros locales
//! ni con URIs sintéticos lo habría visto.
//!
//! Qué prueban y qué no: el fichero es un `GDaemonFile`, así que la lectura y
//! la escritura pasan de verdad por gvfs. Lo que no cubren es el caso de un
//! montaje **sin** ruta local: con `gvfsd-fuse` en marcha, un montaje gvfs
//! tiene ruta bajo `/run/user/<uid>/gvfs`, y `g_file_get_path()` la devuelve.
//! La rama sin ruta se da cuando no hay fuse (sandbox de Flatpak) o cuando el
//! backend no se deja exponer así, y de esa solo hay cobertura con URIs
//! sintéticos.

// Al incluir el módulo vía #[path] solo se ejercita parte de su API; el resto
// aparecería como código muerto aunque la app sí lo use (mismo criterio que
// tests/covenant.rs).
#![allow(dead_code)]

#[path = "../src/guardado.rs"]
mod guardado;

// `query_exists` llega por el trait `FileExt` de gio, no por el prelude de gtk4.
use gio::prelude::*;
use guardado::prueba::esperar;
use guardado::{documento_escribible, escribir_texto_async, leer_texto_async};

/// Directorio de trabajo de estos tests, en local, servido luego por gvfs.
fn preparar(nombre: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("scribe-gvfs-{}-{nombre}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("directorio temporal");
    dir
}

/// El mismo directorio, visto como URI de gvfs.
fn como_uri(ruta: &std::path::Path) -> String {
    format!("localtest://{}", ruta.display())
}

#[test]
#[ignore = "necesita un montaje gvfs: gio mount localtest:///"]
fn un_documento_servido_por_gvfs_se_lee_y_se_guarda() {
    let dir = preparar("ida-y-vuelta");
    let fichero = dir.join("nota.md");
    let original = "# nota\r\n\r\ncuerpo sin salto final";
    std::fs::write(&fichero, original).expect("preparar el documento");

    let remoto = gio::File::for_uri(&como_uri(&fichero));
    assert!(
        remoto.query_exists(gio::Cancellable::NONE),
        "el montaje no responde: ¿está hecho el `gio mount localtest:///`?"
    );

    // Leer: los bytes llegan tal cual, CRLF y falta de salto final incluidos.
    let texto = esperar(|fin| leer_texto_async(&remoto, None, fin))
        .map_err(|e| e.mensaje)
        .expect("Scribe abre el documento remoto");
    assert_eq!(texto, original);

    // Guardar: se escribe de verdad, y lo escrito es byte a byte lo que había.
    esperar(|fin| escribir_texto_async(&remoto, &texto, None, fin))
        .expect("Scribe guarda en el documento remoto");
    assert_eq!(
        std::fs::read(&fichero).expect("leer el resultado"),
        original.as_bytes(),
        "guardar sin editar sobre gvfs debe ser byte a byte"
    );

    // Y una edición llega al fichero.
    esperar(|fin| escribir_texto_async(&remoto, "# nota\r\n\r\ncuerpo editado\r\n", None, fin))
        .expect("segundo guardado");
    assert_eq!(
        std::fs::read_to_string(&fichero).expect("leer"),
        "# nota\r\n\r\ncuerpo editado\r\n"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "necesita un montaje gvfs: gio mount localtest:///"]
fn guardar_crea_el_documento_si_todavia_no_existe() {
    // «Guardar como» sobre una carpeta remota: el fichero no está aún.
    let dir = preparar("crear");
    let fichero = dir.join("nuevo.md");
    let remoto = gio::File::for_uri(&como_uri(&fichero));

    assert!(!remoto.query_exists(gio::Cancellable::NONE));
    assert!(
        documento_escribible(&remoto),
        "un destino remoto se intenta, no se descarta antes de tiempo"
    );

    esperar(|fin| escribir_texto_async(&remoto, "# nuevo\n", None, fin))
        .expect("se crea el documento remoto");
    assert_eq!(
        std::fs::read_to_string(&fichero).expect("leer"),
        "# nuevo\n"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "necesita un montaje gvfs: gio mount localtest:///"]
fn un_documento_remoto_que_no_esta_falla_al_leerse() {
    // Un error real del backend se cuenta como error, no como documento vacío:
    // abrir una nota que ya no está no puede acabar borrándola al guardar.
    let dir = preparar("ausente");
    let remoto = gio::File::for_uri(&como_uri(&dir.join("no-esta.md")));
    let error = esperar(|fin| leer_texto_async(&remoto, None, fin)).expect_err("no está");
    assert!(error.no_encontrado, "gvfs tiene que decir que no está");
    let _ = std::fs::remove_dir_all(&dir);
}
