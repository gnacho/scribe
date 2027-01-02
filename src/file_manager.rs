use crate::guardado::{escribir_texto_async, ruta_de_portal};
use gettextrs::gettext;
// `path()` y `uri()` llegan por el trait `FileExt` de gio, no por el de gtk4.
use gio::prelude::*;

/// ¿Es la cancelación del usuario? El diálogo la entrega como un `gio::Error`
/// `G_IO_ERROR_CANCELLED`; hay que distinguirla de un fallo real para no
/// mostrar un toast de error cada vez que se cierra el diálogo sin elegir.
fn is_cancelled(e: &glib::Error) -> bool {
    e.kind::<gio::IOErrorEnum>() == Some(gio::IOErrorEnum::Cancelled)
}

pub enum Outcome {
    /// The file the document was saved to, or the folder that was chosen.
    Ok(gio::File),
    Cancelled,
    Error(String),
}

pub enum OpenOutcome {
    /// El fichero elegido y su contenido. Es un `gio::File` y no una ruta
    /// porque desde #250 un documento puede vivir donde `std::fs` no llega.
    Ok((gio::File, String)),
    Cancelled,
    Error(String),
}

/// Añade el sufijo `.md` si el nombre elegido no lleva una extensión
/// Markdown: el diálogo no lo pone solo y el documento acabaría sin
/// extensión reconocible.
///
/// Trabaja sobre el nombre y no sobre la ruta, así vale igual para un destino
/// local y para uno servido por gvfs (#250).
fn with_md_suffix(file: gio::File) -> gio::File {
    let Some(nombre) = file.basename() else {
        return file;
    };
    let tiene_sufijo_markdown = nombre
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| matches!(e.to_ascii_lowercase().as_str(), "md" | "markdown"))
        .unwrap_or(false);
    if tiene_sufijo_markdown {
        return file;
    }
    let mut con_sufijo = nombre.into_os_string();
    con_sufijo.push(".md");
    // Sin padre no hay dónde colgar el nombre nuevo: se deja como está en vez
    // de inventar una ubicación.
    let Some(padre) = file.parent() else {
        return file;
    };
    // Un documento que llega por el portal vive solo en su directorio, y ahí un
    // hermano se escribe SIN error y aterriza en una vista FUSE que nadie más
    // ve: el documento parecería guardado y no estaría donde se eligió (#320).
    // Guardar sin extensión es un problema mucho menor que guardar en el vacío.
    if ruta_de_portal_de(&padre) {
        return file;
    }
    match con_sufijo.to_str() {
        Some(nombre) => padre.child(nombre),
        None => file,
    }
}

/// ¿Vive este directorio bajo el portal de documentos? Reutiliza
/// `guardado::ruta_de_portal` en vez de repetir la condición (#316, #320).
fn ruta_de_portal_de(dir: &gio::File) -> bool {
    dir.path().is_some_and(|p| ruta_de_portal(&p))
}

pub struct FileManager;

impl FileManager {
    pub fn new() -> Self {
        Self
    }

    pub fn open<F: FnOnce(OpenOutcome) + 'static>(
        &self,
        parent: &impl IsA<gtk4::Window>,
        callback: F,
    ) {
        let dialog = gtk4::FileDialog::builder()
            .title(gettext("Open Document"))
            .build();

        let filter = gtk4::FileFilter::new();
        filter.add_suffix("md");
        filter.add_suffix("markdown");
        filter.add_suffix("txt");
        filter.set_name(Some(&gettext("Markdown Documents")));

        let filters = gio::ListStore::new::<gtk4::FileFilter>();
        filters.append(&filter);
        dialog.set_filters(Some(&filters));

        dialog.open(Some(parent), gio::Cancellable::NONE, move |result| {
            match result {
                // Se lee por GIO y sin bloquear: vale igual para un fichero
                // local y para uno servido por gvfs, y una lectura lenta no
                // congela la ventana (#250).
                Ok(file) => {
                    crate::guardado::leer_texto_async(&file.clone(), None, move |leido| {
                        callback(match leido {
                            Ok(content) => OpenOutcome::Ok((file, content)),
                            Err(e) => OpenOutcome::Error(e.mensaje),
                        });
                    });
                }
                Err(e) if is_cancelled(&e) => callback(OpenOutcome::Cancelled),
                Err(e) => callback(OpenOutcome::Error(e.to_string())),
            }
        });
    }

    /// Asks for the folder of a document that the portal delivered alone (#316).
    ///
    /// The dialog starts in the portal's folder, the only one known inside the
    /// sandbox. The portal translates it to the real one, so the dialog opens
    /// in the document's folder.
    pub fn request_folder<F: FnOnce(Outcome) + 'static>(
        &self,
        parent: &impl IsA<gtk4::Window>,
        document: &gio::File,
        callback: F,
    ) {
        let dialog = gtk4::FileDialog::builder()
            .title(gettext("Allow Access to This Folder?"))
            .accept_label(gettext("_Allow Access"))
            .build();
        dialog.set_initial_folder(document.parent().as_ref());
        dialog.select_folder(Some(parent), gio::Cancellable::NONE, move |result| {
            callback(match result {
                Ok(folder) => Outcome::Ok(folder),
                Err(e) if is_cancelled(&e) => Outcome::Cancelled,
                Err(e) => Outcome::Error(e.to_string()),
            });
        });
    }

    /// Elige una carpeta para abrirla como vault (#271).
    ///
    /// Entrega la carpeta y nada más: el escaneo no se hace aquí porque el
    /// índice del vault no depende de GTK y la ventana quiere decidir qué
    /// hacer con una carpeta que no se pueda indexar.
    pub fn select_vault<F: FnOnce(Outcome) + 'static>(
        &self,
        parent: &impl IsA<gtk4::Window>,
        current: Option<&gio::File>,
        callback: F,
    ) {
        let dialog = gtk4::FileDialog::builder()
            .title(gettext("Open Folder as Vault"))
            .accept_label(gettext("Open as Vault"))
            .build();
        if let Some(actual) = current {
            dialog.set_initial_folder(Some(actual));
        }

        dialog.select_folder(Some(parent), gio::Cancellable::NONE, move |result| {
            callback(match result {
                Ok(folder) => Outcome::Ok(folder),
                Err(e) if is_cancelled(&e) => Outcome::Cancelled,
                Err(e) => Outcome::Error(e.to_string()),
            });
        });
    }

    pub fn save<F: FnOnce(Outcome) + 'static>(
        &self,
        parent: &impl IsA<gtk4::Window>,
        current: Option<&gio::File>,
        content: &str,
        callback: F,
    ) {
        if let Some(file) = current {
            let file = file.clone();
            escribir_texto_async(&file.clone(), content, None, move |escrito| {
                callback(match escrito {
                    Ok(()) => Outcome::Ok(file),
                    Err(e) => Outcome::Error(e),
                });
            });
            return;
        }

        let dialog = gtk4::FileDialog::builder()
            .title(gettext("Save Document"))
            .build();

        let filter = gtk4::FileFilter::new();
        filter.add_suffix("md");
        filter.set_name(Some("Markdown"));

        let filters = gio::ListStore::new::<gtk4::FileFilter>();
        filters.append(&filter);
        dialog.set_filters(Some(&filters));

        let content = content.to_string();
        dialog.save(
            Some(parent),
            gio::Cancellable::NONE,
            move |result| match result {
                Ok(file) => {
                    let file = with_md_suffix(file);
                    escribir_texto_async(&file.clone(), &content, None, move |escrito| {
                        callback(match escrito {
                            Ok(()) => Outcome::Ok(file),
                            Err(e) => Outcome::Error(e),
                        });
                    });
                }
                Err(e) if is_cancelled(&e) => callback(Outcome::Cancelled),
                Err(e) => callback(Outcome::Error(e.to_string())),
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn el_sufijo_md_se_anade_tambien_en_una_ubicacion_remota() {
        // #250: `with_md_suffix` trabaja sobre el nombre, no sobre la ruta, así
        // que un destino sin ruta local recibe el mismo trato que uno local.
        let elegido = gio::File::for_uri("smb://servidor/share/notas/plan");
        assert_eq!(
            with_md_suffix(elegido).uri(),
            "smb://servidor/share/notas/plan.md"
        );

        // Lo que ya es Markdown se deja como está, en cualquier capitalización.
        for ya_markdown in ["plan.md", "plan.MD", "plan.markdown"] {
            let file = gio::File::for_uri(&format!("sftp://host/docs/{ya_markdown}"));
            let antes = file.uri();
            assert_eq!(with_md_suffix(file).uri(), antes);
        }
    }

    #[test]
    fn el_sufijo_md_sigue_funcionando_en_local() {
        let local = gio::File::for_path("/tmp/scribe-test/plan");
        assert_eq!(
            with_md_suffix(local).path().as_deref(),
            Some(std::path::Path::new("/tmp/scribe-test/plan.md"))
        );
    }

    #[test]
    fn un_destino_del_portal_no_recibe_el_sufijo_porque_el_hermano_no_se_ve() {
        // #320: en `/run/user/<uid>/doc/<id>/` un hermano se escribe SIN error y
        // no aparece en la carpeta que eligió el usuario. Guardar sin extensión
        // en el fichero que el portal sí concedió es el mal menor.
        let elegido = gio::File::for_path("/run/user/1000/doc/QJdz_MVe0co/notas");
        assert_eq!(
            with_md_suffix(elegido).path().as_deref(),
            Some(std::path::Path::new("/run/user/1000/doc/QJdz_MVe0co/notas"))
        );
    }

    #[test]
    fn fuera_del_portal_el_sufijo_se_sigue_poniendo() {
        // La excepción del portal no puede comerse el caso normal: un destino
        // cualquiera sin extensión sigue recibiendo `.md`.
        let elegido = gio::File::for_path("/run/user/1000/otra-cosa/notas");
        assert_eq!(
            with_md_suffix(elegido).path().as_deref(),
            Some(std::path::Path::new("/run/user/1000/otra-cosa/notas.md"))
        );
    }

    #[test]
    fn la_raiz_no_se_toca_porque_no_hay_donde_colgar_el_nombre() {
        // Sin padre no se inventa una ubicación: se devuelve tal cual.
        let raiz = gio::File::for_path("/");
        assert_eq!(
            with_md_suffix(raiz).path().as_deref(),
            Some(std::path::Path::new("/"))
        );
    }
}
