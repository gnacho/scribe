//! Entrada y salida del documento: los bytes que se leen y los que se
//! escriben.
//!
//! `bytes_a_escribir` es el único punto por el que el texto del editor se
//! convierte en lo que acaba escrito en disco, y es deliberadamente pura (sin
//! GTK) para que el pacto de bytes (tests/covenant.rs) pueda probarla
//! headless, sin display, en el CI normal.
//!
//! La lectura pasa por `leer_texto`, que trabaja sobre un `gio::File` y no
//! sobre una ruta: un documento servido por gvfs no tiene ruta local y
//! `std::fs` no lo alcanza (#250).

use gettextrs::gettext;
use gio::prelude::*;
use std::path::Path;

/// Lee un documento completo como texto.
///
/// Usa GIO en vez de `std::fs` para que valga igual con un fichero local y con
/// uno servido por gvfs. El error se devuelve ya formateado para enseñarlo,
/// porque los dos modos de fallo que importan se cuentan distinto: no se pudo
/// leer, o se leyó algo que no es texto.
pub fn leer_texto(file: &gio::File) -> Result<String, String> {
    let (bytes, _etag) = file
        .load_contents(gio::Cancellable::NONE)
        .map_err(|e| e.message().to_string())?;
    // Un fichero que no es UTF-8 válido no se abre a medias ni se repara en
    // silencio: perder bytes del usuario al guardar después sería peor que no
    // abrirlo. `std::fs::read_to_string` se comportaba igual.
    String::from_utf8(bytes.to_vec()).map_err(|_| gettext("This file is not valid UTF-8 text"))
}

/// Devuelve los bytes que hay que escribir al guardar el documento.
///
/// La conversión es la identidad UTF-8, sin normalizar finales de línea y sin
/// añadir salto final: el `GtkTextBuffer` conserva los `\r` de los ficheros
/// CRLF como parte del texto de línea (véase el comentario y el test
/// `alinear_conserva_los_finales_crlf` en markdown_render.rs) y `editor.text()`
/// devuelve exactamente ese texto. Escribir esos bytes tal cual es lo que
/// garantiza que abrir y guardar sin editar sea un round-trip byte a byte.
pub fn bytes_a_escribir(texto: &str) -> Vec<u8> {
    texto.as_bytes().to_vec()
}

/// Escribe el documento completo.
///
/// Es el único punto por el que el texto del editor llega al fichero, de modo
/// que el pacto de bytes vale para los tres sitios que guardan: Ctrl+S, el
/// autoguardado y el guardado al cerrar. Antes cada uno llamaba a
/// `std::fs::write` por su cuenta y solo el primero pasaba por
/// `bytes_a_escribir` (#250).
///
/// `make_backup` va a false a propósito: Scribe no deja ficheros `~` al lado
/// de los documentos, que es lo que esperaba el usuario hasta ahora.
pub fn escribir_texto(file: &gio::File, texto: &str) -> Result<(), String> {
    file.replace_contents(
        &bytes_a_escribir(texto),
        None,
        false,
        gio::FileCreateFlags::NONE,
        gio::Cancellable::NONE,
    )
    .map(|_etag| ())
    .map_err(|e| e.message().to_string())
}

/// ¿Se puede escribir sobre este documento con la cuenta actual?
///
/// Solo se pregunta por los ficheros locales. En gvfs el atributo
/// `access::can-write` no es de fiar en todos los backends, y una respuesta
/// equivocada convertiría un Ctrl+S normal en un «Guardar como» sin motivo.
/// Para esos, más vale intentar la escritura y contar el error real.
pub fn documento_escribible(file: &gio::File) -> bool {
    match file.path() {
        Some(path) => es_escribible(&path),
        None => true,
    }
}

/// ¿Se puede escribir sobre esta ruta con la cuenta actual?
///
/// Se pregunta antes de guardar sobre un fichero ya conocido. Cuando Scribe
/// abre un documento que le presta el portal de documentos (Flatpak, p. ej.
/// desde la búsqueda del overview), la ruta vive en un montaje temporal que el
/// portal puede haber exportado de solo lectura: escribir fallaría con EACCES
/// en el primer Ctrl+S. Preguntarlo antes permite ofrecer guardar una copia en
/// vez de un error. Un fichero que ya no existe se considera escribible: el
/// guardado lo vuelve a crear, como antes (issue #211).
pub fn es_escribible(path: &Path) -> bool {
    match std::fs::OpenOptions::new().write(true).open(path) {
        Ok(_) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
        Err(_) => false,
    }
}

/// ¿La ruta la sirve el portal de documentos (`/run/user/<uid>/doc/...`)?
///
/// Ese montaje solo existe mientras dura la concesión del portal y no dice
/// dónde vive el documento de verdad, así que no aporta nada en el subtítulo
/// de la cabecera (issue #212).
pub fn ruta_de_portal(path: &Path) -> bool {
    let texto = path.to_string_lossy();
    let Some(resto) = texto.strip_prefix("/run/user/") else {
        return false;
    };
    let mut partes = resto.splitn(2, '/');
    let uid = partes.next().unwrap_or("");
    let cola = partes.next().unwrap_or("");
    !uid.is_empty() && uid.chars().all(|c| c.is_ascii_digit()) && cola.starts_with("doc/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn reconoce_las_rutas_del_portal_de_documentos() {
        assert!(ruta_de_portal(Path::new(
            "/run/user/1000/doc/1Wbk_g27S0XU8mlT1GDnsA/nota.md"
        )));
        assert!(ruta_de_portal(Path::new("/run/user/0/doc/a/b.md")));
        assert!(!ruta_de_portal(Path::new("/run/user/1000/doc")));
        assert!(!ruta_de_portal(Path::new("/run/user/1000/gvfs/x.md")));
        assert!(!ruta_de_portal(Path::new("/home/nacho/notas/nota.md")));
        assert!(!ruta_de_portal(Path::new("/run/media/doc/x.md")));
    }

    #[test]
    fn leer_texto_devuelve_los_bytes_tal_cual_y_cierra_el_round_trip() {
        let dir = std::env::temp_dir().join(format!("scribe-leer-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("directorio temporal");
        let fichero = dir.join("crlf.md");
        // Un fichero CRLF sin salto final: lo que lee y lo que escribe el
        // pacto de bytes tienen que coincidir byte a byte.
        let original = "# hola\r\n\r\nmundo";
        std::fs::write(&fichero, original).expect("escribir");

        let leido = leer_texto(&gio::File::for_path(&fichero)).expect("se lee");
        assert_eq!(leido, original);
        assert_eq!(bytes_a_escribir(&leido), original.as_bytes());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn leer_texto_distingue_no_poder_leer_de_no_ser_texto() {
        let dir = std::env::temp_dir().join(format!("scribe-leer-mal-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("directorio temporal");

        // Un fichero que no existe falla, no devuelve vacío.
        let ausente = gio::File::for_path(dir.join("no-esta.md"));
        assert!(leer_texto(&ausente).is_err());

        // Un fichero que no es UTF-8 no se abre a medias: perder bytes del
        // usuario al guardar después sería peor que no abrirlo.
        let binario = dir.join("binario.md");
        std::fs::write(&binario, [0xff, 0xfe, 0x00, 0x01]).expect("escribir");
        assert!(leer_texto(&gio::File::for_path(&binario)).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn un_documento_remoto_se_da_por_escribible_y_se_decide_al_escribir() {
        // #250: en gvfs el atributo `access::can-write` no es de fiar en todos
        // los backends, y una respuesta equivocada convertiría un Ctrl+S normal
        // en un «Guardar como» sin motivo. Más vale intentarlo y contar el
        // error real.
        let remoto = gio::File::for_uri("smb://servidor/share/notas/plan.md");
        assert_eq!(remoto.path(), None);
        assert!(documento_escribible(&remoto));
    }

    #[test]
    fn escribir_texto_falla_cuando_el_destino_no_existe() {
        // Un destino imposible devuelve error, no un guardado fantasma: es lo
        // que permite avisar al usuario en vez de dar por buena una copia que
        // no está.
        let imposible = gio::File::for_path("/no/existe/esta/carpeta/nota.md");
        assert!(escribir_texto(&imposible, "# hola\n").is_err());
    }

    #[test]
    fn un_fichero_de_solo_lectura_no_es_escribible() {
        let dir = std::env::temp_dir().join(format!("scribe-guardado-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("directorio temporal");
        let editable = dir.join("editable.md");
        let fijo = dir.join("fijo.md");
        std::fs::write(&editable, "# hola\n").expect("escribir editable");
        std::fs::write(&fijo, "# hola\n").expect("escribir fijo");
        let mut permisos = std::fs::metadata(&fijo).expect("metadata").permissions();
        permisos.set_mode(0o444);
        std::fs::set_permissions(&fijo, permisos).expect("chmod");

        assert!(es_escribible(&editable));
        assert!(!es_escribible(&fijo));
        // Un fichero que ya no está se puede volver a crear al guardar.
        assert!(es_escribible(&dir.join("todavia-no-existe.md")));

        let mut permisos = std::fs::metadata(&fijo).expect("metadata").permissions();
        permisos.set_mode(0o644);
        let _ = std::fs::set_permissions(&fijo, permisos);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
