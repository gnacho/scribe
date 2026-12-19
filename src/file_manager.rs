use crate::guardado::escribir_texto_async;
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
    /// El fichero donde quedó guardado el documento.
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
    match (file.parent(), con_sufijo.to_str()) {
        (Some(padre), Some(nombre)) => padre.child(nombre),
        _ => file,
    }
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
    fn la_raiz_no_se_toca_porque_no_hay_donde_colgar_el_nombre() {
        // Sin padre no se inventa una ubicación: se devuelve tal cual.
        let raiz = gio::File::for_path("/");
        assert_eq!(
            with_md_suffix(raiz).path().as_deref(),
            Some(std::path::Path::new("/"))
        );
    }
}
