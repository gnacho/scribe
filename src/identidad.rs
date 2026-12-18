//! Identidad de un documento: la clave con la que Scribe decide si dos
//! aperturas son el mismo fichero.
//!
//! Hasta ahora bastaba con `std::fs::canonicalize` sobre un `PathBuf`, porque
//! todo documento vivía en el disco local. Para soportar ubicaciones servidas
//! por gvfs (`smb://`, `sftp://`, `dav://`, `mtp://`) hace falta una clave que
//! también valga cuando no existe ruta local (issue #250).
//!
//! La identidad sostiene dos invariantes del diseño:
//!
//! - Una pestaña por fichero: abrir dos veces el mismo documento reenfoca la
//!   pestaña que ya lo tiene en vez de crear un segundo buffer.
//! - «Guardar como» sobre la ruta de otra pestaña abierta se aborta, porque si
//!   no el autoguardado de las dos se pisaría.
//!
//! Si dos documentos distintos comparten identidad, Scribe se niega a abrir el
//! segundo. Si un mismo documento recibe dos identidades, dos buffers escriben
//! sobre el mismo fichero. El segundo error destruye trabajo, así que ante la
//! duda esta función prefiere igualar de menos: nunca inventa equivalencias
//! que no pueda demostrar.

// `path()` y `uri()` llegan por el trait `FileExt`, no están en el tipo.
use gio::prelude::*;
use std::path::Path;

/// Clave de identidad de un documento.
///
/// Para ficheros locales se canonicaliza, que es lo que se venía haciendo:
/// resuelve enlaces simbólicos y `..`, de modo que `~/notas/a.md` y
/// `/home/x/notas/../notas/a.md` son el mismo documento. Un fichero que
/// todavía no existe no se puede canonicalizar, así que se canonicaliza su
/// directorio padre y se le vuelve a pegar el nombre: así «Guardar como» sobre
/// un fichero nuevo dentro de un directorio enlazado sigue colisionando con la
/// pestaña que ya lo tiene abierto.
///
/// Para los demás se usa el URI. No resuelve enlaces del servidor, cosa que
/// desde el cliente no se puede saber sin pedirlo, pero es estable y no
/// requiere entrada ni salida: dos aperturas de la misma ruta remota dan la
/// misma clave, que es el caso que importa.
///
/// Todavía no tiene consumidor: el documento guarda un `PathBuf` y usa
/// `identidad_local`. Entra en uso en la fase 1 de #250, cuando `current_file`
/// pase a ser un `gio::File`. Se adelanta aquí porque es la decisión que
/// bloquea el resto del trabajo y conviene tenerla fijada y probada antes.
#[allow(dead_code)]
pub fn identidad(file: &gio::File) -> String {
    match file.path() {
        Some(path) => identidad_local(&path),
        None => normalizar_uri(&file.uri()),
    }
}

/// Resuelve los `.` y `..` de la ruta de un URI.
///
/// No se puede delegar en GIO: glib 2.90 normaliza al construir el fichero y
/// glib 2.80, la de Ubuntu 24.04, no. Dejarlo en sus manos haría que la
/// identidad de un documento dependiera de la versión instalada, y con ella la
/// regla de «una pestaña por fichero». Esto es el `remove_dot_segments` del
/// RFC 3986: no inventa equivalencias, solo aplica lo que el propio estándar
/// dice que significan esos segmentos.
fn normalizar_uri(uri: &str) -> String {
    // La consulta y el fragmento no se tocan.
    let (sin_cola, cola) = match uri.find(['?', '#']) {
        Some(i) => (&uri[..i], &uri[i..]),
        None => (uri, ""),
    };

    // Se separa el prefijo `esquema://autoridad` para no comerse la barra
    // doble ni subir por encima de la raíz del servidor.
    let (prefijo, ruta) = match sin_cola.find("://") {
        Some(i) => {
            let resto = &sin_cola[i + 3..];
            match resto.find('/') {
                Some(j) => (&sin_cola[..i + 3 + j], &resto[j..]),
                None => return format!("{sin_cola}{cola}"),
            }
        }
        None => return uri.to_string(),
    };

    let absoluta = ruta.starts_with('/');
    let termina_en_barra = ruta.ends_with('/') && ruta.len() > 1;
    let mut segmentos: Vec<&str> = Vec::new();
    for segmento in ruta.split('/') {
        match segmento {
            "" | "." => {}
            ".." => {
                // Subir por encima de la raíz no lleva a ninguna parte, así
                // que se descarta en vez de escaparse del servidor.
                segmentos.pop();
            }
            otro => segmentos.push(otro),
        }
    }

    let mut salida = String::from(prefijo);
    if absoluta {
        salida.push('/');
    }
    salida.push_str(&segmentos.join("/"));
    if termina_en_barra && !segmentos.is_empty() {
        salida.push('/');
    }
    salida.push_str(cola);
    salida
}

/// Identidad de una ruta local, sin pasar por `gio::File`.
///
/// Se expone aparte porque buena parte del código sigue manejando `Path`
/// mientras dure la migración de #250.
pub fn identidad_local(path: &Path) -> String {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return ruta_como_clave(&canon);
    }
    // El fichero no existe todavía (típico de «Guardar como»). Se canonicaliza
    // lo que sí existe, el directorio, para no perder la resolución de enlaces.
    if let (Some(padre), Some(nombre)) = (path.parent(), path.file_name()) {
        if let Ok(canon) = std::fs::canonicalize(padre) {
            return ruta_como_clave(&canon.join(nombre));
        }
    }
    ruta_como_clave(path)
}

/// Las claves se comparan como cadenas, así que una ruta con bytes que no son
/// UTF-8 válido no puede pasar por `to_string_lossy`: dos rutas distintas que
/// solo difieran en esos bytes colapsarían en la misma clave y Scribe se
/// negaría a abrir la segunda. Se usa la representación de depuración de
/// `OsStr`, que es inyectiva.
fn ruta_como_clave(path: &Path) -> String {
    match path.to_str() {
        Some(texto) => texto.to_string(),
        None => format!("{:?}", path.as_os_str()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn temp_dir(nombre: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("scribe-identidad-{nombre}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn un_fichero_local_se_identifica_por_su_ruta_canonica() {
        let dir = temp_dir("canonica");
        let fichero = dir.join("nota.md");
        fs::write(&fichero, "hola").unwrap();

        let directa = identidad_local(&fichero);
        // El mismo fichero nombrado con un rodeo da la misma clave. El rodeo
        // tiene que existir: una ruta que atraviesa un directorio inexistente
        // no se puede canonicalizar y se queda tal cual, que es el
        // comportamiento que ya tenía `canonical`.
        fs::create_dir_all(dir.join("sub")).unwrap();
        let con_rodeo = identidad_local(&dir.join("sub").join("..").join("nota.md"));
        assert_eq!(directa, con_rodeo);

        // Y dos ficheros distintos no la comparten.
        let otro = dir.join("otra.md");
        fs::write(&otro, "hola").unwrap();
        assert_ne!(directa, identidad_local(&otro));

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn un_enlace_simbolico_y_su_destino_son_el_mismo_documento() {
        let dir = temp_dir("enlace");
        let real = dir.join("real.md");
        fs::write(&real, "hola").unwrap();
        let enlace = dir.join("enlace.md");
        std::os::unix::fs::symlink(&real, &enlace).unwrap();

        // Es el invariante que sostiene «una pestaña por fichero»: abrir el
        // enlace cuando el destino ya está abierto no puede crear un segundo
        // buffer, o el autoguardado de los dos se pisaría.
        assert_eq!(identidad_local(&real), identidad_local(&enlace));

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn un_fichero_que_aun_no_existe_se_identifica_por_su_directorio_canonico() {
        let dir = temp_dir("inexistente");
        let sub = dir.join("notas");
        fs::create_dir_all(&sub).unwrap();
        let atajo = dir.join("atajo");
        std::os::unix::fs::symlink(&sub, &atajo).unwrap();

        // «Guardar como» sobre un fichero que todavía no existe, nombrado a
        // través de un directorio enlazado, tiene que colisionar con la
        // pestaña que ya lo tiene abierto por su ruta real.
        let por_real = identidad_local(&sub.join("nueva.md"));
        let por_atajo = identidad_local(&atajo.join("nueva.md"));
        assert_eq!(por_real, por_atajo);

        // Y sigue distinguiendo nombres dentro del mismo directorio.
        assert_ne!(por_real, identidad_local(&sub.join("otra.md")));

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn una_ruta_inexistente_entera_no_revienta_y_sigue_distinguiendo() {
        let a = identidad_local(Path::new("/no/existe/ni/de/lejos/a.md"));
        let b = identidad_local(Path::new("/no/existe/ni/de/lejos/b.md"));
        assert!(!a.is_empty());
        assert_ne!(a, b);
    }

    #[test]
    fn una_ruta_con_bytes_no_utf8_no_colapsa_con_otra() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        // Dos nombres distintos que `to_string_lossy` convertiría los dos en
        // el mismo texto con el carácter de reemplazo. Si colapsaran, Scribe
        // se negaría a abrir el segundo creyendo que ya lo tiene abierto.
        let a = PathBuf::from(OsStr::from_bytes(b"/tmp/\xff.md"));
        let b = PathBuf::from(OsStr::from_bytes(b"/tmp/\xfe.md"));
        assert_ne!(identidad_local(&a), identidad_local(&b));
    }

    #[test]
    fn un_documento_remoto_se_identifica_por_su_uri() {
        let remoto = gio::File::for_uri("smb://servidor/share/nota.md");
        // Es el caso que hoy no existe: sin ruta local, la clave es el URI.
        assert_eq!(remoto.path(), None);
        assert_eq!(identidad(&remoto), "smb://servidor/share/nota.md");

        // Dos documentos remotos distintos no se confunden.
        let otro = gio::File::for_uri("smb://servidor/share/otra.md");
        assert_ne!(identidad(&remoto), identidad(&otro));

        // Y un remoto nunca colisiona con un local del mismo nombre.
        let local = gio::File::for_path("/share/nota.md");
        assert_ne!(identidad(&remoto), identidad(&local));
    }

    #[test]
    fn el_mismo_recurso_remoto_nombrado_dos_veces_da_la_misma_clave() {
        // No se delega en GIO: glib 2.90 normaliza el URI al construir el
        // fichero y glib 2.80 no, así que esto falló en el CI pasando en
        // local. La identidad de un documento no puede depender de la versión
        // de la librería instalada.
        let directo = gio::File::for_uri("sftp://host/home/nacho/nota.md");
        let con_rodeo = gio::File::for_uri("sftp://host/home/nacho/sub/../nota.md");
        assert_eq!(identidad(&directo), identidad(&con_rodeo));
    }

    #[test]
    fn la_normalizacion_de_uri_sigue_el_rfc_sin_escaparse_del_servidor() {
        // Casos que importan para la identidad.
        assert_eq!(
            normalizar_uri("smb://host/share/sub/../nota.md"),
            "smb://host/share/nota.md"
        );
        assert_eq!(
            normalizar_uri("smb://host/share/./nota.md"),
            "smb://host/share/nota.md"
        );
        assert_eq!(
            normalizar_uri("smb://host/share//nota.md"),
            "smb://host/share/nota.md"
        );
        // Subir más de la cuenta no puede sacarnos del servidor ni producir
        // una clave que colisione con otro recurso.
        assert_eq!(
            normalizar_uri("smb://host/../../nota.md"),
            "smb://host/nota.md"
        );
        // La autoridad se respeta: dos servidores distintos nunca colisionan.
        assert_ne!(
            normalizar_uri("smb://uno/share/nota.md"),
            normalizar_uri("smb://dos/share/nota.md")
        );
        // Sin ruta, se devuelve tal cual en vez de inventar una barra.
        assert_eq!(normalizar_uri("smb://host"), "smb://host");
        // Un directorio conserva su barra final: no es el mismo nombre que el
        // fichero homónimo.
        assert_eq!(
            normalizar_uri("sftp://host/home/sub/../notas/"),
            "sftp://host/home/notas/"
        );
        // La consulta y el fragmento se conservan intactos.
        assert_eq!(
            normalizar_uri("dav://host/a/../b.md?v=2#seccion"),
            "dav://host/b.md?v=2#seccion"
        );
        // Algo que no es un URI con autoridad se deja como está.
        assert_eq!(normalizar_uri("nota.md"), "nota.md");
    }

    #[test]
    fn se_distingue_lo_que_se_puede_abrir_hoy_de_lo_que_no() {
        // Mientras la lectura y el guardado sigan pasando por `std::fs`, esta
        // es la diferencia que evita descartar en silencio la elección del
        // usuario: un fichero sin ruta local no es una cancelación.
        assert!(gio::File::for_path("/tmp/nota.md").path().is_some());
        for uri in [
            "smb://servidor/share/nota.md",
            "mtp://movil/Documents/nota.md",
            "google-drive://cuenta/nota.md",
        ] {
            assert!(gio::File::for_uri(uri).path().is_none(), "{uri}");
        }
    }
}
