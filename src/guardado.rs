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
//!
//! Desde la fase 5 de #250 la entrada y la salida son asíncronas. Con un
//! documento local daba igual, pero un servidor que tarda o que ha dejado de
//! responder congelaba la ventana entera, y el tiempo de espera de una
//! conexión muerta se cuenta en decenas de segundos. Las versiones síncronas
//! se borraron en vez de guardarlas para los tests: una copia que solo
//! ejecutan los tests acaba divergiendo de la que ejecuta la aplicación, y lo
//! que el pacto de bytes protege (`bytes_a_escribir`) es puro y lo comparten
//! las dos.

use gettextrs::gettext;
use gio::prelude::*;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// Convierte en texto los bytes que devuelve GIO.
///
/// Compartido por la lectura síncrona y la asíncrona para que las dos
/// respondan igual ante un fichero que no es texto.
fn texto_de_bytes(bytes: &[u8]) -> Result<String, String> {
    String::from_utf8(bytes.to_vec()).map_err(|_| gettext("This file is not valid UTF-8 text"))
}

/// Por qué no se pudo leer un documento.
pub struct ErrorLectura {
    /// Mensaje ya formateado para enseñar.
    pub mensaje: String,
    /// El fichero no está. Se distingue del resto porque la respuesta no es la
    /// misma: un documento borrado por fuera se conserva en el buffer para
    /// poder recrearlo al guardar, mientras que de un fallo de lectura solo se
    /// avisa. Antes esto se averiguaba preguntando aparte si el fichero
    /// existía, que contra un servidor lento costaba otro viaje de ida y
    /// vuelta; el error de la propia lectura ya lo dice.
    pub no_encontrado: bool,
}

/// Lee un documento completo como texto, sin bloquear el hilo de la interfaz.
///
/// El resultado llega al callback en ese mismo hilo, así que se puede tocar la
/// ventana desde él sin más ceremonia.
pub fn leer_texto_async<F: FnOnce(Result<String, ErrorLectura>) + 'static>(
    file: &gio::File,
    cancelable: Option<&gio::Cancellable>,
    al_terminar: F,
) {
    file.load_contents_async(cancelable, move |resultado| {
        al_terminar(match resultado {
            Ok((bytes, _etag)) => texto_de_bytes(&bytes).map_err(|mensaje| ErrorLectura {
                mensaje,
                no_encontrado: false,
            }),
            Err(e) => Err(ErrorLectura {
                mensaje: e.message().to_string(),
                no_encontrado: e.kind::<gio::IOErrorEnum>() == Some(gio::IOErrorEnum::NotFound),
            }),
        });
    });
}

/// Escribe el documento completo, sin bloquear el hilo de la interfaz.
///
/// Lo que se escribe sale de `bytes_a_escribir` y de ningún otro sitio, igual
/// que antes: el pacto de bytes no cambia por ser asíncrono.
///
/// Abre el flujo y escribe en vez de usar `replace_contents_async`, que sería
/// lo obvio. La razón no es de estilo: en gio 0.20 esa función declara el
/// `etag` de respuesta como obligatorio, y un backend que no lo devuelve (gvfs
/// no lo hace) revienta la conversión dentro de una función que no puede
/// desenrollarse, o sea que **aborta el proceso**. La versión síncrona de la
/// misma llamada sí lo declara opcional. Verificado contra un montaje gvfs
/// real: con `replace_contents_async`, guardar en un disco de red mataba la
/// aplicación. `replace_async` no pasa por ahí.
pub fn escribir_texto_async<F: FnOnce(Result<(), String>) + 'static>(
    file: &gio::File,
    texto: &str,
    cancelable: Option<&gio::Cancellable>,
    al_terminar: F,
) {
    escribir_bytes_async(file, bytes_a_escribir(texto), cancelable, al_terminar);
}

/// Escribe `bytes` tal cual, sin bloquear el hilo de la interfaz.
///
/// Es el cuerpo que usa `escribir_texto_async`, compartido porque guardar la
/// copia de una imagen junto al documento (#261) tiene exactamente el mismo
/// problema: el destino puede estar en la red, y ahí la trampa del `etag` de
/// `replace_contents_async` que se explica arriba mata el proceso igual.
pub fn escribir_bytes_async<F: FnOnce(Result<(), String>) + 'static>(
    file: &gio::File,
    bytes: Vec<u8>,
    cancelable: Option<&gio::Cancellable>,
    al_terminar: F,
) {
    let cancelable_escritura = cancelable.cloned();
    file.replace_async(
        None,
        false,
        gio::FileCreateFlags::NONE,
        glib::Priority::DEFAULT,
        cancelable,
        move |abierto| {
            let flujo = match abierto {
                Ok(f) => f,
                Err(e) => {
                    al_terminar(Err(e.message().to_string()));
                    return;
                }
            };
            let para_cerrar = flujo.clone();
            flujo.write_all_async(
                bytes,
                glib::Priority::DEFAULT,
                cancelable_escritura.as_ref(),
                move |escrito| {
                    let fallo = match escrito {
                        Ok((_bytes, _escritos, Some(e))) => Some(e.message().to_string()),
                        Ok(_) => None,
                        Err((_bytes, e)) => Some(e.message().to_string()),
                    };
                    // El cierre va siempre, también tras un fallo: `replace`
                    // escribe en un temporal y solo lo pone en su sitio al
                    // cerrar, así que dejar el flujo abierto deja basura.
                    para_cerrar.close_async(
                        glib::Priority::DEFAULT,
                        gio::Cancellable::NONE,
                        move |cerrado| {
                            al_terminar(match (fallo, cerrado) {
                                (Some(e), _) => Err(e),
                                (None, Err(e)) => Err(e.message().to_string()),
                                (None, Ok(())) => Ok(()),
                            });
                        },
                    );
                },
            );
        },
    );
}

/// Lee un fichero completo como bytes, sin bloquear el hilo de la interfaz.
///
/// A diferencia de `leer_texto_async` no interpreta nada: se usa para la
/// imagen que se suelta sobre el editor, que puede venir de un sitio tan poco
/// local como el documento (#261).
pub fn leer_bytes_async<F: FnOnce(Result<Vec<u8>, String>) + 'static>(
    file: &gio::File,
    al_terminar: F,
) {
    file.load_contents_async(gio::Cancellable::NONE, move |resultado| {
        al_terminar(match resultado {
            Ok((bytes, _etag)) => Ok(bytes.to_vec()),
            Err(e) => Err(e.message().to_string()),
        });
    });
}

/// ¿Existe el documento? Pregunta sin bloquear el hilo de la interfaz.
///
/// `query_exists` es una llamada síncrona, y contra un servidor que no
/// responde tarda lo que tarde el tiempo de espera de la conexión. Se pregunta
/// por el tipo de fichero, que es el atributo más barato.
pub fn existe_async<F: FnOnce(bool) + 'static>(file: &gio::File, al_terminar: F) {
    file.query_info_async(
        gio::FILE_ATTRIBUTE_STANDARD_TYPE,
        gio::FileQueryInfoFlags::NONE,
        glib::Priority::DEFAULT,
        gio::Cancellable::NONE,
        move |resultado| al_terminar(resultado.is_ok()),
    );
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

/// Apoyo para probar la entrada y la salida asíncronas.
///
/// Vive aquí, y no en cada fichero de tests, porque lo usan tanto los unit
/// tests de este módulo como el pacto de bytes y los tests contra un montaje
/// gvfs real, que lo incluyen con `#[path]`.
#[cfg(test)]
pub mod prueba {
    use std::cell::RefCell;
    use std::rc::Rc;

    /// Un test cada vez dentro del proceso: el contexto principal por defecto
    /// solo lo puede tener un hilo, y cargo lanza los tests en paralelo.
    static TURNO: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Lanza una operación asíncrona de GIO y devuelve su resultado.
    ///
    /// Un test no tiene bucle principal, así que hay que montarle uno, y tiene
    /// que ser el **por defecto**: contra un montaje gvfs, una operación
    /// lanzada con un contexto recién creado no llama nunca de vuelta, aunque
    /// con un fichero local funcione. Comprobado con `localtest://`. Como la
    /// aplicación siempre corre sobre el contexto por defecto, probar sobre
    /// otro tampoco mediría lo que interesa.
    pub fn esperar<T: 'static>(operacion: impl FnOnce(Box<dyn FnOnce(T)>)) -> T {
        // Si otro test dejó el cerrojo envenenado al fallar, da igual: aquí
        // solo protege el turno.
        let _turno = TURNO.lock().unwrap_or_else(|e| e.into_inner());
        let contexto = glib::MainContext::default();
        let _acceso = contexto.acquire().expect("contexto principal disponible");
        let bucle = glib::MainLoop::new(Some(&contexto), false);
        let resultado: Rc<RefCell<Option<T>>> = Rc::new(RefCell::new(None));
        let destino = resultado.clone();
        let fin = bucle.clone();
        operacion(Box::new(move |valor| {
            *destino.borrow_mut() = Some(valor);
            fin.quit();
        }));
        bucle.run();
        let valor = resultado.borrow_mut().take();
        valor.expect("la operación terminó")
    }
}

/// ¿Se puede escribir sobre este documento con la cuenta actual?
///
/// Solo se pregunta por los ficheros que viven de verdad en el disco local.
/// La pregunta se hace con `is_native` y no con «¿tiene ruta?», porque con
/// gvfs montado un documento remoto **sí** tiene ruta: la del montaje FUSE,
/// bajo `/run/user/<uid>/gvfs`. Y esa ruta no se puede abrir para escritura,
/// FUSE responde «operación no soportada», así que preguntarle convertía un
/// Ctrl+S normal sobre un disco de red en un «Guardar como» que pedía dónde
/// dejar una copia. Comprobado contra un montaje real.
///
/// Para los no nativos se da por buena la escritura y se cuenta el error real
/// si lo hay: el atributo `access::can-write` tampoco es de fiar en todos los
/// backends de gvfs.
pub fn documento_escribible(file: &gio::File) -> bool {
    if !file.is_native() {
        return true;
    }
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
    // A test cannot create files in the real mount, so it names a folder that
    // stands for it.
    #[cfg(test)]
    if let Some(mount) = std::env::var_os("SCRIBE_TEST_PORTAL") {
        return path != Path::new(&mount) && path.starts_with(&mount);
    }
    let texto = path.to_string_lossy();
    let Some(resto) = texto.strip_prefix("/run/user/") else {
        return false;
    };
    let mut partes = resto.splitn(2, '/');
    let uid = partes.next().unwrap_or("");
    let cola = partes.next().unwrap_or("");
    !uid.is_empty() && uid.chars().all(|c| c.is_ascii_digit()) && cola.starts_with("doc/")
}

/// The one of these `folders` (URIs) that holds this very `document`.
pub fn remembered_folder_of(folders: &[String], document: &gio::File) -> Option<gio::File> {
    folders
        .iter()
        .map(|uri| gio::File::for_uri(uri))
        .find(|folder| is_folder_of(folder, document))
}

/// Is `folder` the one that holds this very `document`?
///
/// The portal serves the two at different paths, so their paths do not tell.
/// Where it gives the real path of both, those decide.
///
/// Where one of the real paths is missing, as on an older portal, the folder
/// must hold a file with the same name, size and dates. The change time
/// (`ctime`) is what rules out a copy: the kernel sets it and it cannot be
/// copied, so a copy of the document in another folder does not pass, even with
/// the same content and modification time (issue #316).
///
/// Two files written at the same moment, as `git clone` does, can share even
/// the `ctime`. The access time tells them apart: opening the document changes
/// it on that file and not on the other. Two cases still pass this check:
/// a link to the document in another folder, and a file with the same dates on
/// a disk that does not record reads (`noatime`).
pub fn is_folder_of(folder: &gio::File, document: &gio::File) -> bool {
    match (host_path(folder), host_path(document)) {
        (Some(folder), Some(document)) => is_host_folder_of(&folder, &document),
        _ => document.basename().is_some_and(|name| {
            let expected = fingerprint(document);
            expected.is_some() && fingerprint(&folder.child(name)) == expected
        }),
    }
}

/// The real path of a file that the portal serves. xdg-desktop-portal gives it
/// from 1.20 on.
///
/// GIO writes the bytes that are not plain ASCII as `\xNN`, so this is for
/// comparing, not for opening the file.
fn host_path(file: &gio::File) -> Option<String> {
    let info = file
        .query_info(
            HOST_PATH_ATTRIBUTE,
            gio::FileQueryInfoFlags::NONE,
            gio::Cancellable::NONE,
        )
        .ok()?;
    let path = info.attribute_as_string(HOST_PATH_ATTRIBUTE)?;
    // Its first versions count the NUL at the end as well.
    Some(path.strip_suffix("\\x00").unwrap_or(&path).to_string())
}

/// The extended attribute `user.document-portal.host-path`, as GIO names it.
const HOST_PATH_ATTRIBUTE: &str = "xattr::document-portal.host-path";

/// Is the document directly in the folder? The portal serves a document under
/// its real name, so only the part before the name has to be compared.
fn is_host_folder_of(folder: &str, document: &str) -> bool {
    document
        .rsplit_once('/')
        .is_some_and(|(parent, _)| parent == folder)
}

/// The size and the dates of a file: what the portal passes on unchanged from
/// the real one.
fn fingerprint(file: &gio::File) -> Option<[i64; 7]> {
    let m = std::fs::metadata(file.path()?).ok()?;
    Some([
        m.size() as i64,
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec(),
        m.atime(),
        m.atime_nsec(),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use prueba::esperar;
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
    fn the_folder_of_a_copy_is_not_the_folder_of_the_document() {
        let dir = std::env::temp_dir().join(format!("scribe-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["notes", "copy", "empty"] {
            std::fs::create_dir_all(dir.join(sub)).expect("create the folder");
        }
        let original = dir.join("notes/plan.md");
        std::fs::write(&original, "# Plan\n").expect("write the document");
        // The same file at another path, which is how the portal delivers it.
        std::os::unix::fs::symlink(dir.join("notes"), dir.join("alone")).expect("create the link");
        let document = gio::File::for_path(dir.join("alone/plan.md"));

        // The closest copy possible, as `cp -p` makes it: same name, content,
        // modification time and access time. The wait is the resolution of the
        // clock the kernel dates files with: without it, both files could get
        // the same `ctime`.
        std::thread::sleep(std::time::Duration::from_millis(20));
        let copy = dir.join("copy/plan.md");
        std::fs::copy(&original, &copy).expect("copy the document");
        let m = std::fs::metadata(&original).expect("read the dates");
        let times = std::fs::FileTimes::new()
            .set_modified(m.modified().expect("modification time"))
            .set_accessed(m.accessed().expect("access time"));
        std::fs::File::options()
            .write(true)
            .open(&copy)
            .and_then(|f| f.set_times(times))
            .expect("set the same dates");

        let matches = |sub: &str| is_folder_of(&gio::File::for_path(dir.join(sub)), &document);
        assert!(matches("notes"), "the folder of the document");
        assert!(!matches("copy"), "a copy is not the document");
        assert!(!matches("empty"), "the document is not there");

        let uri = |sub: &str| gio::File::for_path(dir.join(sub)).uri().to_string();
        let found = |folders: &[String]| {
            remembered_folder_of(folders, &document).map(|folder| folder.uri().to_string())
        };
        assert_eq!(
            found(&[uri("copy"), uri("notes")]),
            Some(uri("notes")),
            "the right folder is found behind the wrong one"
        );
        assert_eq!(
            found(&[uri("copy")]),
            None,
            "no folder is better than a wrong one"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_folder_of_a_file_created_at_the_same_moment_is_not_the_folder_of_the_document() {
        let dir = std::env::temp_dir().join(format!("scribe-twins-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = |n: u32, sub: &str| dir.join(format!("{n}/{sub}/plan.md"));
        for n in 0..50 {
            for sub in ["notes", "twin"] {
                std::fs::create_dir_all(dir.join(format!("{n}/{sub}"))).expect("create the folder");
            }
        }
        // All files are written before any is looked at: reading the dates of a
        // file makes the kernel use a finer clock, and no two would match.
        for n in 0..50 {
            std::fs::write(path(n, "notes"), "# Plan\n").expect("write the document");
            std::fs::write(path(n, "twin"), "# Plan\n").expect("write its twin");
        }
        let created = |path: &Path| {
            let m = std::fs::metadata(path).expect("read the dates");
            (m.mtime(), m.mtime_nsec(), m.ctime(), m.ctime_nsec())
        };
        // On a file system where no two files get the same dates, there is
        // nothing to tell apart.
        let Some(n) = (0..50).find(|&n| created(&path(n, "notes")) == created(&path(n, "twin")))
        else {
            println!(
                "SALTADO: no two files with the same dates in {}",
                dir.display()
            );
            let _ = std::fs::remove_dir_all(&dir);
            return;
        };

        // Opening the document reads it. The wait is the resolution of the
        // kernel's clock: without it, the access time could equal the creation
        // time.
        std::thread::sleep(std::time::Duration::from_millis(20));
        let accessed = || {
            std::fs::metadata(path(n, "notes"))
                .and_then(|m| m.accessed())
                .ok()
        };
        let before = accessed();
        std::fs::read(path(n, "notes")).expect("read the document");
        // A disk mounted with `noatime` does not record reads.
        let records_reads = accessed() != before;
        if !records_reads {
            println!("SALTADO: reads are not recorded in {}", dir.display());
        }

        let document = gio::File::for_path(path(n, "notes"));
        let matches = |sub: &str| {
            is_folder_of(
                &gio::File::for_path(dir.join(format!("{n}/{sub}"))),
                &document,
            )
        };
        assert!(matches("notes"), "the folder of the document");
        assert!(!matches("twin") || !records_reads, "the folder of its twin");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_host_paths_must_match_exactly() {
        assert!(is_host_folder_of("/home/ana/notes", "/home/ana/notes/a.md"));
        assert!(!is_host_folder_of(
            "/home/ana/notes",
            "/home/ana/other/a.md"
        ));
        assert!(!is_host_folder_of(
            "/home/ana/notes",
            "/home/ana/notes2/a.md"
        ));
        assert!(!is_host_folder_of("/home/ana", "/home/ana/notes/a.md"));
        assert!(!is_host_folder_of(
            "/home/ana/notes/b",
            "/home/ana/notes/a.md"
        ));
    }

    /// With the real paths, a file that only looks like the document does not
    /// make its folder the document's: not a link to the document, and not a
    /// file written at the same moment.
    #[test]
    fn the_host_paths_refuse_a_hardlink_a_symlink_and_a_twin() {
        let dir = std::env::temp_dir().join(format!("scribe-host-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // Not ASCII, because GIO writes such a path in another form.
        let folder = |sub: &str| gio::File::for_path(dir.join(format!("café/{sub}")));
        for sub in ["notes", "twin", "hardlink", "symlink"] {
            std::fs::create_dir_all(folder(sub).path().unwrap()).expect("create the folder");
        }
        let path = |sub: &str| folder(sub).child("plan.md").path().unwrap();
        let set_host_path = |file: &gio::File, end: &str| {
            let value = format!("{}{end}", file.path().unwrap().display());
            let value: String = value.bytes().map(|b| format!("\\x{b:02x}")).collect();
            file.set_attribute_string(
                HOST_PATH_ATTRIBUTE,
                &value,
                gio::FileQueryInfoFlags::NONE,
                gio::Cancellable::NONE,
            )
        };
        for sub in ["notes", "twin", "hardlink", "symlink"] {
            if let Err(e) = set_host_path(&folder(sub), "") {
                println!("SALTADO: no extended attributes in {}: {e}", dir.display());
                let _ = std::fs::remove_dir_all(&dir);
                return;
            }
        }
        let document = folder("notes").child("plan.md");
        let twin = folder("twin").child("plan.md");
        let same_dates = (0..50).any(|_| {
            // New files each time: once the dates of a file were read, the
            // kernel dates it with a finer clock.
            for file in [&document, &twin] {
                let _ = std::fs::remove_file(file.path().unwrap());
            }
            for file in [&document, &twin] {
                std::fs::write(file.path().unwrap(), "# Plan\n").expect("write the file");
            }
            for file in [&document, &twin] {
                set_host_path(file, "").expect("set the attribute");
            }
            fingerprint(&document) == fingerprint(&twin)
        });
        // Before the links are created: a new hardlink changes the `ctime`.
        assert!(!is_folder_of(&folder("twin"), &document), "twin");
        if !same_dates {
            println!(
                "SALTADO: no two files with the same dates in {}",
                dir.display()
            );
        }

        std::fs::hard_link(path("notes"), path("hardlink")).expect("create the hardlink");
        std::os::unix::fs::symlink(path("notes"), path("symlink")).expect("create the symlink");
        for sub in ["hardlink", "symlink"] {
            assert!(!is_folder_of(&folder(sub), &document), "{sub}");
        }
        let uris =
            ["hardlink", "symlink", "twin", "notes"].map(|sub| folder(sub).uri().to_string());
        assert!(remembered_folder_of(&uris[..3], &document).is_none());
        let found = remembered_folder_of(&uris, &document).expect("the document's folder");
        assert!(found.equal(&folder("notes")));

        // The value of the attribute's first versions ends in a NUL.
        set_host_path(&folder("notes"), "\0").expect("set the attribute");
        set_host_path(&document, "\0").expect("set the attribute");
        assert!(is_folder_of(&folder("notes"), &document), "with a NUL");

        let _ = std::fs::remove_dir_all(&dir);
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

        let leido = esperar(|fin| leer_texto_async(&gio::File::for_path(&fichero), None, fin))
            .map_err(|e| e.mensaje)
            .expect("se lee");
        assert_eq!(leido, original);
        assert_eq!(bytes_a_escribir(&leido), original.as_bytes());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn leer_texto_distingue_no_poder_leer_de_no_ser_texto() {
        let dir = std::env::temp_dir().join(format!("scribe-leer-mal-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("directorio temporal");

        // Un fichero que no existe falla, no devuelve vacío, y se distingue
        // de los demás fallos: quien recarga necesita saber que el documento
        // se ha borrado para conservar el buffer en vez de solo avisar.
        let ausente = gio::File::for_path(dir.join("no-esta.md"));
        let error = esperar(|fin| leer_texto_async(&ausente, None, fin)).expect_err("no está");
        assert!(error.no_encontrado);

        // Un fichero que no es UTF-8 no se abre a medias: perder bytes del
        // usuario al guardar después sería peor que no abrirlo. Y eso no es
        // que falte: el documento está, lo que pasa es que no es texto.
        let binario = dir.join("binario.md");
        std::fs::write(&binario, [0xff, 0xfe, 0x00, 0x01]).expect("escribir");
        let error = esperar(|fin| leer_texto_async(&gio::File::for_path(&binario), None, fin))
            .expect_err("no es texto");
        assert!(!error.no_encontrado);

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
        assert!(!remoto.is_native());
        assert!(documento_escribible(&remoto));
    }

    #[test]
    fn un_documento_montado_no_se_juzga_por_su_ruta_de_fuse() {
        // El caso que se escapó en pruebas y que rompía guardar: con gvfs
        // montado, un documento remoto SÍ tiene ruta, la del montaje FUSE
        // bajo /run/user/<uid>/gvfs. Esa ruta no se puede abrir para
        // escritura (FUSE responde «operación no soportada»), así que
        // preguntarle convertía Ctrl+S en «Guardar como».
        //
        // Aquí no hay montaje, así que se comprueba lo que de verdad decide:
        // que se mira `is_native` y no la mera existencia de una ruta.
        let local = gio::File::for_path("/tmp");
        assert!(local.is_native(), "un fichero del disco sí es nativo");

        let remoto = gio::File::for_uri("sftp://host/docs/plan.md");
        assert!(!remoto.is_native());
        assert!(documento_escribible(&remoto));
    }

    #[test]
    fn escribir_texto_falla_cuando_el_destino_no_existe() {
        // Un destino imposible devuelve error, no un guardado fantasma: es lo
        // que permite avisar al usuario en vez de dar por buena una copia que
        // no está.
        let imposible = gio::File::for_path("/no/existe/esta/carpeta/nota.md");
        assert!(esperar(|fin| escribir_texto_async(&imposible, "# hola\n", None, fin)).is_err());
    }

    #[test]
    fn existe_async_responde_sin_bloquear_el_hilo() {
        let dir = std::env::temp_dir().join(format!("scribe-existe-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("directorio temporal");
        let hay = dir.join("esta.md");
        std::fs::write(&hay, "x").expect("escribir");

        assert!(esperar(|fin| existe_async(&gio::File::for_path(&hay), fin)));
        assert!(!esperar(|fin| existe_async(
            &gio::File::for_path(dir.join("no-esta.md")),
            fin
        )));

        let _ = std::fs::remove_dir_all(&dir);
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
