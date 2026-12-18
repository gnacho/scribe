use crate::guardado::bytes_a_escribir;
use gettextrs::gettext;
// `path()` y `uri()` llegan por el trait `FileExt` de gio, no por el de gtk4.
use gio::prelude::*;
use std::path::PathBuf;

/// Mensaje para una ubicación que Scribe todavía no sabe manejar.
///
/// Un fichero servido por gvfs (`smb://`, `sftp://`, `mtp://`) no tiene ruta
/// local, y el guardado y la lectura siguen pasando por `std::fs`. Antes esto
/// se trataba como si el usuario hubiera cerrado el diálogo: no se escribía
/// nada y no se decía nada, de modo que guardar en un disco de red parecía no
/// hacer nada (#250). Hasta que las fases siguientes migren el acceso a GIO,
/// al menos se avisa.
fn mensaje_sin_ruta_local(file: &gio::File) -> String {
    let donde = file.uri();
    format!(
        "{}\n{donde}",
        gettext("That location is not supported yet. Choose a folder on this computer.")
    )
}

/// ¿Es la cancelación del usuario? El diálogo la entrega como un `gio::Error`
/// `G_IO_ERROR_CANCELLED`; hay que distinguirla de un fallo real para no
/// mostrar un toast de error cada vez que se cierra el diálogo sin elegir.
fn is_cancelled(e: &glib::Error) -> bool {
    e.kind::<gio::IOErrorEnum>() == Some(gio::IOErrorEnum::Cancelled)
}

pub enum Outcome {
    Ok(PathBuf),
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
fn with_md_suffix(path: PathBuf) -> PathBuf {
    let has_markdown_suffix = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| matches!(e.to_ascii_lowercase().as_str(), "md" | "markdown"))
        .unwrap_or(false);
    if has_markdown_suffix {
        path
    } else {
        let mut name = path.into_os_string();
        name.push(".md");
        PathBuf::from(name)
    }
}

pub struct FileManager;

impl FileManager {
    pub fn new() -> Self {
        Self
    }

    pub fn open<F: Fn(OpenOutcome) + 'static>(&self, parent: &impl IsA<gtk4::Window>, callback: F) {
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
            let outcome = match result {
                // Se lee por GIO, así que vale igual para un fichero local
                // y para uno servido por gvfs (#250).
                Ok(file) => match crate::guardado::leer_texto(&file) {
                    Ok(content) => OpenOutcome::Ok((file, content)),
                    Err(e) => OpenOutcome::Error(e),
                },
                Err(e) if is_cancelled(&e) => OpenOutcome::Cancelled,
                Err(e) => OpenOutcome::Error(e.to_string()),
            };
            callback(outcome);
        });
    }

    pub fn save<F: FnOnce(Outcome) + 'static>(
        &self,
        parent: &impl IsA<gtk4::Window>,
        current: Option<&PathBuf>,
        content: &str,
        callback: F,
    ) {
        if let Some(path) = current {
            match std::fs::write(path, bytes_a_escribir(content)) {
                Ok(()) => callback(Outcome::Ok(path.clone())),
                Err(e) => callback(Outcome::Error(e.to_string())),
            }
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
        dialog.save(Some(parent), gio::Cancellable::NONE, move |result| {
            let outcome = match result {
                Ok(file) => match file.path() {
                    Some(path) => {
                        let path = with_md_suffix(path);
                        match std::fs::write(&path, bytes_a_escribir(&content)) {
                            Ok(()) => Outcome::Ok(path),
                            Err(e) => Outcome::Error(e.to_string()),
                        }
                    }
                    // El usuario eligió un destino y pulsó Guardar: tratarlo
                    // como una cancelación perdía su trabajo en silencio.
                    None => Outcome::Error(mensaje_sin_ruta_local(&file)),
                },
                Err(e) if is_cancelled(&e) => Outcome::Cancelled,
                Err(e) => Outcome::Error(e.to_string()),
            };
            callback(outcome);
        });
    }
}
