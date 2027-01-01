use gettextrs::gettext;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use crate::editor::{base_es_portal, Editor, VaultLinks};
use crate::export_pdf;
use crate::file_manager::{FileManager, OpenOutcome, Outcome};
use crate::preferences;
use crate::preview::PreviewPanel;
use crate::recovery;
use crate::settings::{AppSettings, Edicion};
use crate::vault;
use crate::vault_report;

/// Primer icono que cuelga de un widget, por nombre. Superficie de los
/// tests: AdwActionRow no deja consultar sus prefijos.
#[allow(dead_code)]
fn buscar_icono(w: &gtk4::Widget, out: &mut Option<String>) {
    if out.is_some() {
        return;
    }
    if let Ok(img) = w.clone().downcast::<gtk4::Image>() {
        *out = img.icon_name().map(|n| n.to_string());
        return;
    }
    let mut child = w.first_child();
    while let Some(c) = child {
        buscar_icono(&c, out);
        child = c.next_sibling();
    }
}

thread_local! {
    /// Hoja de estilos con el color de cada carpeta del vault (#282). Una
    /// sola para toda la aplicación, instalada la primera vez que se pinta
    /// una carpeta y recargada entera cuando cambia el vault: un provider por
    /// ventana se iría acumulando en el display, que es el error que ya se
    /// arregló con el CSS del editor (D9).
    static FOLDER_CSS: RefCell<Option<gtk4::CssProvider>> = const { RefCell::new(None) };
}

/// Clase CSS de una carpeta. El nombre no puede ir tal cual en un selector
/// (puede llevar espacios, acentos o un punto), así que se usa su hash.
fn folder_css_class(folder: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    folder.hash(&mut h);
    format!("vault-folder-{:x}", h.finish())
}

/// Recarga la hoja con un color por carpeta. Los valores ya vienen validados
/// del índice, que es donde se decide qué es un color.
fn install_folder_colors(index: &vault::Vault) {
    let mut css = String::new();
    for folder in index.folders() {
        if folder.is_empty() {
            continue;
        }
        let style = index.styles.get(&folder);
        css.push_str(&format!(
            ".{} {{ color: {}; }}\n",
            folder_css_class(&folder),
            style.color
        ));
    }
    FOLDER_CSS.with(|slot| {
        let mut slot = slot.borrow_mut();
        let provider = slot.get_or_insert_with(|| {
            let provider = gtk4::CssProvider::new();
            if let Some(display) = gtk4::gdk::Display::default() {
                gtk4::style_context_add_provider_for_display(
                    &display,
                    &provider,
                    gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
                );
            }
            provider
        });
        provider.load_from_string(&css);
    });
}

const SHORTCUTS_UI: &str = include_str!("shortcuts.ui");

/// Hueco para lo que pone el menú y las acciones del vault al día con el
/// modo; se rellena cuando las acciones existen.
type SeguirModo = Rc<RefCell<Option<Rc<dyn Fn(bool)>>>>;

/// Crea un documento nuevo en blanco.
type NewDocument = Rc<dyn Fn()>;

/// Factoría de documentos: texto inicial y fichero asociado (si lo hay).
/// Devuelve el documento creado, ya insertado en el TabView y seleccionado.
type CreateDocument = Rc<dyn Fn(String, Option<gio::File>) -> Rc<Document>>;
/// Hueco donde la ventana deja cómo enganchar un documento recién creado a
/// lo que vive fuera de él: el vault (#278) y el scroll sincronizado (#270).
/// La factoría no puede hacerlo ella misma porque esas piezas se montan
/// después, así que se queda con el hueco y lo invoca cuando ya está lleno.
type ConectarDocumento = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

/// Applies the folder the user chose for a document: `(document, folder)`.
type FolderChosen = Rc<dyn Fn(&gio::File, &gio::File)>;

/// Un documento abierto: su editor, su estado de guardado y su pestaña.
/// La ventana guarda `RefCell<Vec<Rc<Document>>>` y localiza cada documento
/// por el puntero de su `page`.
struct Document {
    editor: Rc<Editor>,
    /// Fichero del documento, o `None` si todavía no se ha guardado.
    ///
    /// Es un `gio::File` y no un `PathBuf` desde #250: un documento servido
    /// por gvfs no tiene ruta local, así que la ruta deja de ser su identidad
    /// y pasa a ser un dato derivado. Mientras la lectura y la escritura
    /// sigan en `std::fs`, se obtiene con `ruta()`.
    current_file: RefCell<Option<gio::File>>,
    is_modified: Cell<bool>,
    /// Segundos acumulados hacia el próximo autoguardado (D4: por documento).
    autosave_elapsed: Cell<i32>,
    /// true tras un fallo de autoguardado ya notificado (un aviso por racha).
    autosave_failed: Cell<bool>,
    /// Nombre base cacheado (fichero o primera cabecera del borrador); solo
    /// se recalcula para la pestaña activa, para no leer el texto de todas
    /// en cada pulsación.
    display_name: RefCell<String>,
    /// true mientras hay un dialogo de cierre pendiente para esta pestaña:
    /// evita dialogos duplicados si se pide cerrarla dos veces.
    closing: Cell<bool>,
    page: adw::TabPage,
    /// true when the file changed on disk since the last load or save. The
    /// `FileMonitor` sets it. The reload after a change, the reload on focus
    /// and F5 read it.
    external_change: Cell<bool>,
    /// Monitor del fichero en disco; vive mientras viva la pestaña.
    monitor: RefCell<Option<gio::FileMonitor>>,
    /// Decides on and runs the reload after a change on disk (the window's
    /// `maybe_reload`). The `FileMonitor` calls it, also without focus.
    reload_external: ReloadExternal,
    /// Id estable del documento para el nombre de su snapshot de recuperación
    /// (issue #23). No cambia con «guardar como» ni con el pid.
    recovery_id: Cell<u64>,
}

/// Qué hacer cuando el fichero de un documento cambia en disco (issue #20).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AccionRecarga {
    /// Releer el fichero y sustituir el buffer (limpio + fichero cambiado).
    Recargar,
    /// El buffer tiene cambios sin guardar: preguntar antes de descartarlos.
    Preguntar,
    /// No hay cambios externos que atender.
    Nada,
    /// El fichero se borró en disco: conservar el buffer, marcar sin guardar.
    MantenerSinFichero,
}

/// Decide la acción de recarga a partir del estado del buffer y del fichero.
///
/// Pura (sin GTK ni sistema de ficheros) para poder probarla en unit tests.
fn decidir_recarga(
    buffer_limpio: bool,
    hay_cambios_externos: bool,
    fichero_existe: bool,
) -> AccionRecarga {
    if !fichero_existe {
        AccionRecarga::MantenerSinFichero
    } else if hay_cambios_externos && buffer_limpio {
        AccionRecarga::Recargar
    } else if hay_cambios_externos {
        AccionRecarga::Preguntar
    } else {
        AccionRecarga::Nada
    }
}

/// Decide si cerrar un documento pide confirmación «Guardar/Descartar/
/// Cancelar». Un borrador sin título cuyo buffer está vacío no tiene nada
/// que perder: cierra directamente aunque el flag de modificado siga activo
/// (p. ej. el usuario escribió y borró todo). Pura (sin GTK) para poder
/// probarla en unit tests.
fn requiere_confirmacion_cierre(modificado: bool, tiene_fichero: bool, buffer_vacio: bool) -> bool {
    modificado && (tiene_fichero || !buffer_vacio)
}

/// Visibilidad de la barra de pestañas (issue #26): se oculta mientras haya
/// un único documento, de modo que la ventana se lea como un documento
/// simple, y se muestra a partir de dos pestañas.
fn barra_visible(n_paginas: usize) -> bool {
    n_paginas > 1
}

// Issue #133: ¿el layout de botones de ventana deja el cierre a la izquierda?
// «close,minimize,maximize:menu» invierte la barra de pestañas;
// «menu:minimize,maximize,close» no.
fn layout_invierte_pestanas(layout: &str) -> bool {
    match (layout.find(':'), layout.find("close")) {
        (Some(colon), Some(cierre)) => cierre < colon,
        _ => false,
    }
}

fn pestanas_invertidas() -> bool {
    let Some(settings) = gtk4::Settings::default() else {
        return false;
    };
    let Some(layout) = settings.gtk_decoration_layout() else {
        return false;
    };
    layout_invierte_pestanas(&layout)
}

/// El menú principal y la sección que solo existe con el vault encendido.
///
/// El vault es opcional y nace apagado, así que apagado no puede ocupar media
/// carta del menú (#293): sus órdenes de navegación entran al encenderlo y se
/// van al apagarlo. Se quedan siempre las dos que lo gobiernan, abrir una
/// carpeta como vault y el interruptor del modo; sin ellas no habría por
/// dónde entrar.
struct MenuPrincipal {
    modelo: gio::Menu,
    vault: gio::Menu,
}

impl MenuPrincipal {
    /// Pone o quita las órdenes del vault según el modo.
    fn mostrar_vault(&self, encendido: bool) {
        self.vault.remove_all();
        if !encendido {
            return;
        }
        // Navegación del vault (#282). En el menú además de en la cabecera de
        // la sección, que solo se ve con la barra lateral abierta: una orden
        // que vive únicamente en un botón pequeño es una orden que no se
        // encuentra.
        self.vault
            .append(Some(&gettext("Today's Note")), Some("win.vault-today"));
        self.vault
            .append(Some(&gettext("New Note in Inbox")), Some("win.vault-inbox"));
        self.vault.append(
            Some(&gettext("Links That Lead Nowhere…")),
            Some("win.vault-unresolved"),
        );
        self.vault.append(
            Some(&gettext("Sort Notes by Last Edited")),
            Some("win.vault-sort-recent"),
        );
    }
}

/// El menú del botón hamburguesa. Aparte de la ventana porque es el único
/// inventario de lo que la aplicación ofrece con el ratón: una función que se
/// puede leer entera, y mirar en un test, evita que una orden vuelva a quedar
/// solo en un atajo (#249).
/// Las teclas de cada acción de la ventana.
///
/// Vive aquí y no en el arranque porque es lo que sostiene al menú corto
/// (#303): una orden que sale del menú tiene que seguir teniendo tecla, y eso
/// hay que poder comprobarlo en un test sin levantar la aplicación entera.
pub const ACELERADORES: &[(&str, &[&str])] = &[
    ("win.new-document", &["<Ctrl>n"]),
    ("win.open", &["<Ctrl>o"]),
    ("win.save", &["<Ctrl>s"]),
    ("win.save-as", &["<Ctrl><Shift>s"]),
    ("win.reload", &["F5"]),
    ("win.find", &["<Ctrl>f"]),
    ("win.toggle-replace", &["<Ctrl>h"]),
    ("win.find-next", &["<Ctrl>g"]),
    ("win.find-prev", &["<Ctrl><Shift>g"]),
    ("win.close-tab", &["<Ctrl>w"]),
    ("win.tab-next", &["<Ctrl>Tab", "<Ctrl>Page_Down"]),
    ("win.tab-prev", &["<Ctrl><Shift>Tab", "<Ctrl>Page_Up"]),
    ("app.new-window", &["<Ctrl><Shift>n"]),
    ("app.quit", &["<Ctrl>q"]),
    ("win.bold", &["<Ctrl>b"]),
    ("win.italic", &["<Ctrl>i"]),
    ("win.code", &["<Ctrl>k"]),
    ("win.format-tables", &["<Ctrl><Alt>t"]),
    ("win.close-fences", &["<Ctrl><Alt>f"]),
    ("win.export-pdf", &["<Ctrl>p"]),
    ("win.toggle-sidebar", &["F9"]),
    // El vault (#274), seguir el wikilink del cursor (#278) y la navegación
    // del vault (#282).
    ("win.toggle-vault", &["<Ctrl><Shift>v"]),
    ("win.follow-link", &["<Ctrl>Return", "<Ctrl>KP_Enter"]),
    ("win.vault-today", &["<Ctrl><Shift>d"]),
    ("win.vault-inbox", &["<Ctrl><Shift>i"]),
    ("win.toggle-preview", &["<Ctrl><Shift>p"]),
    // Modo lectura (#269): Ctrl+Shift+R por «reading», libre, y al
    // lado de la vista dividida de la que es continuación. Escape es
    // la salida y se gestiona en la ventana, no aquí: solo vale
    // cuando el modo está puesto.
    ("win.reading-mode", &["<Ctrl><Shift>r"]),
    // La salida del modo lectura. El acelerador es global, pero la
    // acción solo está habilitada mientras se lee, y una acción
    // deshabilitada no consume la tecla: fuera del modo, Escape sigue
    // siendo de los popovers y de la barra de búsqueda.
    ("win.exit-reading", &["Escape"]),
    // El desplazamiento sincronizado se quedó sin tecla cuando entró
    // (#270) y vivía solo en el menú; fuera del menú (#303) necesita
    // una. Ctrl+Shift+Y por «sync»: la ese ya es «Guardar como» y la
    // ce es del portapapeles.
    ("win.sync-scroll", &["<Ctrl><Shift>y"]),
    ("win.focus-mode", &["<Ctrl><Shift>f"]),
    ("win.typewriter-mode", &["<Ctrl><Shift>t"]),
    (
        "win.zoom-in",
        &["<Ctrl>plus", "<Ctrl>equal", "<Ctrl>KP_Add"],
    ),
    ("win.zoom-out", &["<Ctrl>minus", "<Ctrl>KP_Subtract"]),
    ("win.zoom-reset", &["<Ctrl>0"]),
    ("win.preferences", &["<Ctrl>comma"]),
    ("win.show-help-overlay", &["<Ctrl>question"]),
];

fn construir_menu_principal() -> MenuPrincipal {
    let menu = gio::Menu::new();

    let file_section = gio::Menu::new();
    file_section.append(Some(&gettext("_Save")), Some("win.save"));
    file_section.append(Some(&gettext("Save _As…")), Some("win.save-as"));
    file_section.append(Some(&gettext("Export to _PDF…")), Some("win.export-pdf"));
    file_section.append(Some(&gettext("Print Pre_view…")), Some("win.preview-pdf"));
    // Scribe has no vault (#305), so it offers none. Scribe Vault is one, so
    // what it offers is adding another.
    let edicion = crate::settings::edicion();
    match edicion {
        Edicion::Scribe => {}
        Edicion::Vault => file_section.append(
            Some(&gettext("Add a Folder as _Vault…")),
            Some("win.open-vault"),
        ),
        Edicion::Suelta => file_section.append(
            Some(&gettext("Open Folder as _Vault…")),
            Some("win.open-vault"),
        ),
    }
    menu.append_section(None, &file_section);

    // Sección propia y vacía de salida: una sección sin elementos no pinta
    // nada, ni siquiera el separador, así que el menú con el modo apagado
    // queda igual que si el vault no existiera.
    let vault_section = gio::Menu::new();
    menu.append_section(None, &vault_section);

    // Lo que se usa a diario (#303). La vista dividida, el desplazamiento
    // sincronizado y la máquina de escribir se quedan fuera: se encienden
    // mientras se escribe, quien los quiere los conoce, y entraron aquí
    // (#249, #270) solo porque la ventana de atajos no los listaba. Ahora sí,
    // que es donde se buscan las teclas.
    let view_section = gio::Menu::new();
    view_section.append(Some(&gettext("Sidebar")), Some("win.toggle-sidebar"));
    // The switch only exists where the vault is a mode: Scribe never has it
    // and Scribe Vault always does.
    if edicion == Edicion::Suelta {
        view_section.append(Some(&gettext("Vault")), Some("win.toggle-vault"));
    }
    // Modo lectura (#269): cambia la ventana entera, no es un matiz de la
    // escritura, así que este sí se ofrece.
    view_section.append(Some(&gettext("Reading Mode")), Some("win.reading-mode"));
    view_section.append(Some(&gettext("Focus Mode")), Some("win.focus-mode"));
    menu.append_section(None, &view_section);

    let app_section = gio::Menu::new();
    app_section.append(Some(&gettext("_Preferences")), Some("win.preferences"));
    app_section.append(
        Some(&gettext("_Keyboard Shortcuts")),
        Some("win.show-help-overlay"),
    );
    app_section.append(
        Some(&match edicion {
            Edicion::Vault => gettext("_About Scribe Vault"),
            _ => gettext("_About Scribe"),
        }),
        Some("win.about"),
    );
    menu.append_section(None, &app_section);

    MenuPrincipal {
        modelo: menu,
        vault: vault_section,
    }
}

impl Document {
    /// El fichero del documento, venga de donde venga.
    ///
    /// Desde la fase 4 de #250 no queda nada del documento que necesite una
    /// ruta local: identidad, monitor, nombre, lectura, escritura y snapshot
    /// de recuperación trabajan sobre el `gio::File`. El único sitio que aún
    /// pregunta por la ruta es el directorio base de las imágenes, y lo hace
    /// con `base_dir_de`, que admite no tenerla.
    fn fichero(&self) -> Option<gio::File> {
        self.current_file.borrow().clone()
    }

    /// Cancela el monitor del fichero al cerrar la pestaña.
    fn cancelar_monitor(&self) {
        if let Some(monitor) = self.monitor.borrow_mut().take() {
            monitor.cancel();
        }
    }

    /// Nombre del snapshot de recuperación de este documento: estable por
    /// documento mientras viva la pestaña (issue #23).
    fn nombre_snapshot(&self) -> String {
        recovery::nombre_snapshot(std::process::id(), self.recovery_id.get())
    }

    /// Borra el snapshot de recuperación de este documento (al guardar o al
    /// descartar). Idempotente: si no existía, no hace nada.
    /// Reconcilia el estado del documento con lo que acaba de quedar en
    /// disco. `escrito` es el texto que se mandó a escribir, tomado del
    /// buffer antes de empezar.
    ///
    /// Escribir es asíncrono y pasa por tres fases (abrir, escribir, cerrar);
    /// entre ellas el bucle de GLib sigue corriendo, así que quien escribe
    /// puede seguir tecleando, y sobre una carpeta en red esa ventana dura lo
    /// que tarde la escritura. Si el buffer se movió, en disco está el texto
    /// de antes: dar el documento por guardado ahí es mentir, y de esa
    /// mentira cuelgan el «•» de la pestaña, la pregunta al cerrar y el
    /// borrado de la copia de recuperación, es decir, las tres cosas que
    /// separan conservar el texto de perderlo (#247).
    ///
    /// Devuelve si el documento quedó al día. Cuando no, se queda marcado con
    /// cambios y conserva su copia de recuperación: el «•» vuelve a aparecer
    /// y el siguiente guardado (manual o automático) escribe lo que falta.
    fn reconciliar_tras_escribir(&self, escrito: &str) -> bool {
        if self.editor.text() != escrito {
            self.is_modified.set(true);
            return false;
        }
        self.is_modified.set(false);
        self.borrar_snapshot();
        true
    }

    fn borrar_snapshot(&self) {
        let dir = recovery::dir_recuperacion();
        if let Err(e) = recovery::borrar_snapshot(&dir, &self.nombre_snapshot()) {
            glib::g_warning!(
                "scribe",
                "no se pudo borrar el snapshot de recuperación: {e}"
            );
        }
    }

    /// Escribe el snapshot de recuperación de este documento (texto + ruta +
    /// título). Se llama con debounce tras cada edición, mientras el
    /// documento esté modificado. Un fallo no interrumpe al usuario: solo se
    /// registra (la recuperación queda degradada, no el editor).
    fn escribir_snapshot(&self) {
        let dir = recovery::dir_recuperacion();
        let nombre = self.nombre_snapshot();
        let texto = self.editor.text();
        // El snapshot anota el URI, no la ruta: así un documento remoto se
        // recupera en su sitio y no como un borrador sin destino (#250).
        let ubicacion = self.fichero().map(|f| f.uri().to_string());
        let titulo = self.display_name.borrow().clone();
        if let Err(e) =
            recovery::escribir_snapshot(&dir, &nombre, &texto, ubicacion.as_deref(), &titulo)
        {
            glib::g_warning!(
                "scribe",
                "no se pudo escribir el snapshot de recuperación: {e}"
            );
        }
    }
}

/// Attaches a `gio::FileMonitor` to the document's file to detect changes on
/// disk, replacing the previous monitor if there was one. The handler sets the
/// `external_change` flag and, once the events stop, calls `reload_external`,
/// whether the window has focus or not: a clean buffer is reloaded at once, a
/// buffer with unsaved edits waits for F5 (or for the save).
fn atar_monitor(doc: &Rc<Document>) {
    if let Some(previo) = doc.monitor.borrow_mut().take() {
        previo.cancel();
    }
    let Some(file) = doc.fichero() else {
        return;
    };
    let doc_weak = Rc::downgrade(doc);
    // One write arrives as several events (or as delete and create, when the
    // other program saves through a temporary file). The reload runs once,
    // 250 ms after the last event. That is long enough for the events of one
    // save, which come within a few milliseconds, and short enough to look
    // immediate. `pending` holds the timer, so a new event restarts it.
    let pending: Rc<Cell<Option<glib::SourceId>>> = Rc::new(Cell::new(None));
    // Sistema de ficheros sin monitorización: la recarga en vivo simplemente
    // no estará disponible (degradación graciosa).
    // Se monitoriza el fichero del documento directamente: `monitor_file`
    // funciona con cualquier backend de GIO, no solo con rutas locales. En
    // gvfs puede degradar a sondeo o no estar disponible, y entonces
    // simplemente no habrá recarga en vivo.
    if let Ok(monitor) = file.monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE) {
        monitor.connect_changed(move |_, _, _, evento| {
            if !matches!(
                evento,
                gio::FileMonitorEvent::Changed
                    | gio::FileMonitorEvent::Created
                    | gio::FileMonitorEvent::Deleted
                    | gio::FileMonitorEvent::Moved
                    | gio::FileMonitorEvent::Renamed
                    | gio::FileMonitorEvent::MovedIn
                    | gio::FileMonitorEvent::MovedOut
            ) {
                return;
            }
            let Some(doc) = doc_weak.upgrade() else {
                return;
            };
            doc.external_change.set(true);
            if let Some(previous) = pending.take() {
                previous.remove();
            }
            let doc_weak = doc_weak.clone();
            let pending_cb = pending.clone();
            pending.set(Some(glib::timeout_add_local_once(
                Duration::from_millis(250),
                move || {
                    pending_cb.set(None);
                    // `maybe_reload` reloads only a buffer without unsaved
                    // edits. A buffer with unsaved edits keeps the flag and
                    // waits for F5, which asks before discarding the edits.
                    // So a reload never replaces text the user is typing.
                    // The flag is checked again because a save or a focus
                    // reload may have handled the change already.
                    if let Some(doc) = doc_weak.upgrade() {
                        if doc.external_change.get() {
                            (doc.reload_external)(&doc);
                        }
                    }
                },
            )));
        });
        *doc.monitor.borrow_mut() = Some(monitor);
    }
}

/// Relee el fichero en disco y sustituye el buffer, conservando la línea y la
/// columna del cursor (clampeadas a la longitud del contenido nuevo). Si el
/// contenido en disco coincide con el buffer (p. ej. una escritura propia del
/// guardado/autoguardado) no toca el buffer, para no resetear el cursor ni el
/// historial de deshacer.
/// Keeps the scroll position too (see `Editor::reload_text`).
fn recargar_desde_disco<F: Fn(Result<(), crate::guardado::ErrorLectura>) + 'static>(
    doc: &Rc<Document>,
    file: &gio::File,
    al_terminar: F,
) {
    let doc = doc.clone();
    crate::guardado::leer_texto_async(file, None, move |leido| {
        let contenido = match leido {
            Ok(c) => c,
            Err(e) => {
                al_terminar(Err(e));
                return;
            }
        };
        if contenido == doc.editor.text() {
            doc.external_change.set(false);
            al_terminar(Ok(()));
            return;
        }
        doc.editor.reload_text(&contenido);
        doc.is_modified.set(false);
        doc.borrar_snapshot();
        doc.external_change.set(false);
        al_terminar(Ok(()));
    });
}

/// Recarga el documento y, si el fichero ya no está, conserva el buffer y lo
/// marca sin guardar para que se pueda volver a crear al guardar.
///
/// Reúne lo que antes hacían dos pasos (comprobar que existe y leer) en uno:
/// con la lectura asíncrona, el propio error de lectura ya dice que no está, y
/// preguntarlo aparte costaba otro viaje de ida y vuelta al servidor.
fn recargar_o_avisar_de_borrado(
    doc: &Rc<Document>,
    file: &gio::File,
    refresh_tabs: Rc<dyn Fn()>,
    toast: Rc<dyn Fn(&str)>,
) {
    let doc_err = doc.clone();
    let refresh_err = refresh_tabs.clone();
    recargar_desde_disco(doc, file, move |r| match r {
        Ok(()) => refresh_tabs(),
        Err(e) if e.no_encontrado => {
            // Borrado externo: conservar el buffer, marcar sin guardar.
            doc_err.is_modified.set(true);
            doc_err.external_change.set(false);
            refresh_err();
            toast(&gettext("File deleted on disk; save to recreate it"));
        }
        Err(e) => toast(&gettext("Could not reload: {e}").replace("{e}", &e.mensaje)),
    });
}

/// Remate del cierre de una pestaña: confirma/aborta y limpia (ver
/// `finish_close` en `ScribeWindow::new`).
type FinishCloseFn = Rc<dyn Fn(&adw::TabPage, bool)>;

/// Abre un fichero y coloca el cursor en línea/columna (1-based).
type OpenPathAt = Rc<dyn Fn(&gio::File, u32, u32)>;

/// Abre un documento a partir de su fichero, venga de donde venga, y coloca
/// el cursor si se pide.
///
/// La posición va aquí dentro y no en una llamada aparte porque la lectura es
/// asíncrona desde la fase 5 de #250: al volver de `load_file` el documento
/// todavía no está abierto, así que el cursor se coloca desde el callback.
type LoadFile = Rc<dyn Fn(&gio::File, Option<(u32, u32)>)>;

/// Reacciona a un cambio externo del fichero del documento.
type ReloadExternal = Rc<dyn Fn(&Rc<Document>)>;

pub struct ScribeWindow {
    pub window: adw::ApplicationWindow,
    load_file: LoadFile,
    /// Abre un fichero y coloca el cursor en línea/columna (1-based).
    open_path_at: OpenPathAt,
    /// Abre texto como documento sin título, marcado sin guardar (stdin).
    open_untitled: Rc<dyn Fn(String)>,
    /// Abre un snapshot recuperado: texto + ubicación original (si había), marcado
    /// modificado para forzar una decisión consciente (issue #23).
    open_recovered: Rc<dyn Fn(String, Option<gio::File>)>,
    /// Ancla fuerte de la lista de documentos: los closures registrados en
    /// objetos de la ventana la capturan en Weak (R3), así que alguien tiene
    /// que poseerla. La poseen este struct (que main retiene en su registro
    /// de ventanas) y el temporizador de autoguardado. El binario no la lee
    /// directamente (solo los smoke tests via page_count/document_count),
    /// pero su presencia es estructural.
    #[allow(dead_code)]
    documents: Rc<RefCell<Vec<Rc<Document>>>>,
    /// The bar that offers access to the document's folder (#316), and what
    /// happens once a folder is chosen. Only the tests read these two: the
    /// buttons are already connected.
    #[allow(dead_code)]
    pub folder_bar: gtk4::Revealer,
    #[allow(dead_code)]
    folder_chosen: FolderChosen,
    /// Igual que `documents`: ancla del TabView y superficie de los tests.
    #[allow(dead_code)]
    tab_view: adw::TabView,
    /// Superficie del test de la barra de pestañas (issue #26).
    #[allow(dead_code)]
    tab_bar: adw::TabBar,
    /// Índice del vault, vacío mientras el modo está apagado (#274). Lo leen
    /// las fases siguientes (enlaces y backlinks) y, por ahora, los tests del
    /// interruptor del modo.
    #[allow(dead_code)]
    vault_index: Rc<RefCell<Option<vault::Vault>>>,
    /// Vuelve a leer la carpeta del vault y repinta su sección. Superficie de
    /// los tests: el modo se enciende desde los ajustes y hay que repintar sin
    /// pasar por la acción de la ventana.
    #[allow(dead_code)]
    refresh_vault: Rc<dyn Fn()>,
    /// La lista de backlinks de la barra lateral. La guarda el struct para
    /// que los tests puedan leer lo que muestra sin ir a buscarla por el
    /// árbol de widgets, donde es indistinguible de la del vault (#280).
    #[allow(dead_code)]
    backlinks_list: gtk4::ListBox,
    /// La sección que la envuelve: es la que se enseña y se esconde, y la
    /// que el usuario pliega.
    #[allow(dead_code)]
    backlinks_section: gtk4::Expander,
    /// La lista de notas del vault, superficie de los tests de orden y de
    /// estilos de carpeta (#282).
    #[allow(dead_code)]
    vault_list: gtk4::ListBox,
    /// What Scribe Vault draws around the editor: switcher, notebooks,
    /// library and inspector. Here for the tests, like the lists above.
    #[allow(dead_code)]
    vault_panel: vault::panel::Panel,
    /// The button that swaps the editor for the library.
    #[allow(dead_code)]
    library_button: gtk4::ToggleButton,
    /// El reparto editor/panel, para comprobar en los tests qué enseña el
    /// modo lectura (#269).
    #[allow(dead_code)]
    paned: gtk4::Paned,
    /// El panel renderizado, para preguntarle en los tests por dónde va
    /// (#270).
    #[allow(dead_code)]
    preview: Rc<PreviewPanel>,
    #[allow(dead_code)]
    editor_pane: gtk4::Box,
}

impl ScribeWindow {
    /// Visibilidad actual de la barra de pestañas (superficie de tests, #26).
    #[allow(dead_code)]
    pub fn barra_pestanas_visible(&self) -> bool {
        self.tab_bar.is_visible()
    }
}

fn shorten_home(path: &Path) -> String {
    let s = path.to_string_lossy().to_string();
    if let Some(home) = glib::home_dir().to_str() {
        if let Some(rest) = s.strip_prefix(home) {
            return format!("~{rest}");
        }
    }
    s
}

/// Nombre que se enseña en la pestaña.
///
/// `basename()` funciona con cualquier backend, así que un documento remoto
/// enseña su nombre igual que uno local.
fn nombre_de(file: &gio::File) -> String {
    file.basename()
        .as_deref()
        .map(file_name_of)
        .unwrap_or_else(|| gettext("Untitled"))
}

/// Folder that the document's relative images are resolved against.
///
/// It is the folder of the file itself, wherever that is: since phase 6 of
/// #250 the editor also resolves and loads images when the document lives on a
/// network drive. A document that the portal delivered alone comes without
/// its folder; then it is the one the user allowed before, if it is the
/// document's own (#316).
fn base_dir_de(file: &gio::File) -> Option<gio::File> {
    let parent = file.parent()?;
    if !base_es_portal(&parent) {
        return Some(parent);
    }
    let folders = AppSettings::new().document_folders();
    Some(crate::guardado::remembered_folder_of(&folders, file).unwrap_or(parent))
}

/// Carpeta que se enseña bajo el nombre, en la cabecera.
fn carpeta_de(file: &gio::File) -> String {
    // Para un documento que no vive en el disco local, el URI de su carpeta
    // es lo informativo: dice en qué servidor está. Se pregunta por
    // `is_native` y no por «¿tiene ruta?» porque con gvfs montado sí la
    // tiene, la del montaje FUSE, y enseñar
    // «/run/user/1000/gvfs/smb-share:server=nas,share=docs» no ayuda a nadie
    // (#255).
    if !file.is_native() {
        return file
            .parent()
            .map(|p| p.uri().to_string())
            .unwrap_or_default();
    }
    match file.path() {
        // El portal de documentos del Flatpak sirve el fichero desde un
        // montaje temporal: su directorio no dice dónde vive el documento y
        // solo confunde en la cabecera (#212).
        Some(p) if crate::guardado::ruta_de_portal(&p) => String::new(),
        Some(p) => p.parent().map(shorten_home).unwrap_or_default(),
        None => String::new(),
    }
}

/// Ubicación completa, para el tooltip de la pestaña.
fn ubicacion_de(file: &gio::File) -> String {
    match file.path() {
        Some(p) if file.is_native() => p.to_string_lossy().to_string(),
        _ => file.uri().to_string(),
    }
}

fn file_name_of(path: &Path) -> String {
    path.file_name()
        .and_then(|s| s.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| gettext("Untitled"))
}

/// La geometría solo se persiste cuando el cierre de la ventana prospera
/// (antes se guardaba aunque el usuario cancelara el diálogo de cambios).
fn persist_geometry(win: &adw::ApplicationWindow, settings: &AppSettings) {
    let (w, h) = win.default_size();
    settings.set_window_width(w);
    settings.set_window_height(h);
    settings.set_window_maximized(win.is_maximized());
}

/// Aplica las preferencias a un editor concreto. La usan tanto
/// `apply_settings` (iterando todos los documentos) como la factoría de
/// documentos (solo el editor recién creado).
fn apply_editor_settings(settings: &AppSettings, editor: &Editor) {
    let size = settings.font_size();
    editor.set_font(settings.font_family(), size, settings.line_spacing());
    editor.set_column_width(settings.column_width());
    editor.set_markup_visibility(settings.markup_visibility());
    editor.set_focus_mode(settings.focus_mode());
    editor.set_typewriter_mode(settings.typewriter_mode());
    editor.set_continue_lists(settings.continue_lists());
    editor.set_tab_width(settings.tab_width());
    editor.set_spellcheck(settings.spellcheck());
    editor.reaplicar_tema(adw::StyleManager::default().is_dark());
}

/// Refresca título y tooltip de la pestaña de `doc` (D3: «• » si está
/// modificado; needs_attention solo en las pestañas NO activas) y, si es la
/// activa, el título de la cabecera y de la ventana.
fn refresh_doc_tab(
    doc: &Document,
    window: &adw::ApplicationWindow,
    title_widget: &adw::WindowTitle,
    is_active: bool,
) {
    let file = doc.current_file.borrow();
    let (name, subtitle) = match file.as_ref() {
        Some(f) => (nombre_de(f), carpeta_de(f)),
        // Sin fichero, el borrador usa el nombre cacheado ("Untitled").
        None => (doc.display_name.borrow().clone(), gettext("Draft")),
    };
    let tooltip = match file.as_ref() {
        Some(f) => ubicacion_de(f),
        None => gettext("Unsaved draft"),
    };
    drop(file);
    if is_active {
        *doc.display_name.borrow_mut() = name.clone();
    }
    let dot = if doc.is_modified.get() { "• " } else { "" };
    doc.page.set_title(&format!("{dot}{name}"));
    doc.page.set_tooltip(&tooltip);
    doc.page
        .set_needs_attention(!is_active && doc.is_modified.get());
    if is_active {
        title_widget.set_title(&format!("{dot}{name}"));
        title_widget.set_subtitle(&subtitle);
        window.set_title(Some(&format!("{dot}{name} - Scribe")));
    }
}

fn rebuild_toc(list: &gtk4::ListBox, lines_out: &Rc<RefCell<Vec<i32>>>, text: &str) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
    let mut lines = Vec::new();
    let mut in_fence = false;

    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let level = trimmed.chars().take_while(|c| *c == '#').count();
        if level == 0 || level > 6 || !trimmed[level..].starts_with(' ') {
            continue;
        }
        let rest = trimmed[level..].trim();
        if rest.is_empty() {
            continue;
        }

        let label = gtk4::Label::builder()
            .label(rest)
            .halign(gtk4::Align::Start)
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .margin_start(12 + (level as i32 - 1) * 12)
            .margin_end(12)
            .margin_top(3)
            .margin_bottom(3)
            .build();
        if level == 1 {
            label.add_css_class("heading");
        } else if level >= 3 {
            label.add_css_class("dim-label");
        }
        list.append(
            &gtk4::ListBoxRow::builder()
                .child(&label)
                .activatable(true)
                .build(),
        );
        lines.push(idx as i32);
    }
    *lines_out.borrow_mut() = lines;
}

/// Un paso de la cadena de diálogos «Guardar/Descartar/Cancelar» del cierre
/// de ventana (como GNOME Text Editor): se muestra uno por documento
/// modificado. Cancelar —o un guardado fallido— aborta toda la secuencia;
/// al resolverlos todos se invoca `on_done` (que persiste la geometría y
/// cierra de verdad).
fn ask_save_step(
    win: adw::ApplicationWindow,
    pending: Rc<RefCell<Vec<Rc<Document>>>>,
    file_manager: Rc<FileManager>,
    toast: Rc<dyn Fn(&str)>,
    on_done: Rc<dyn Fn(&adw::ApplicationWindow)>,
    // Se invoca cuando la cadena se aborta (Cancelar o guardado fallido):
    // libera la guarda de cierre de la ventana.
    on_abort: Rc<dyn Fn()>,
) {
    let Some(doc) = pending.borrow_mut().pop() else {
        on_done(&win);
        return;
    };
    let name = doc.display_name.borrow().clone();
    let dialog = adw::MessageDialog::new(
        Some(&win),
        Some(&gettext("Save changes to “{name}”?").replace("{name}", &name)),
        Some(&gettext(
            "If you close without saving, you will lose what you have written.",
        )),
    );
    dialog.add_response("cancel", &gettext("_Cancel"));
    dialog.add_response("discard", &gettext("_Discard"));
    dialog.add_response("save", &gettext("_Save"));
    dialog.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
    dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("save"));
    dialog.set_close_response("cancel");

    // Los diálogos son one-shot y acotados: pueden capturar en fuerte (R3).
    dialog.choose(gio::Cancellable::NONE, move |response| {
        match response.as_str() {
            "discard" => {
                ask_save_step(win, pending, file_manager, toast, on_done, on_abort.clone())
            }
            "save" => {
                let path = doc.fichero();
                match path {
                    // La escritura no bloquea: la cadena de cierre continúa
                    // desde el callback, igual que ya hacía con «Guardar
                    // como» (#250 fase 5).
                    Some(p) => {
                        let doc = doc.clone();
                        let on_abort_err = on_abort.clone();
                        let toast_err = toast.clone();
                        let texto = doc.editor.text();
                        // Lo que se manda a disco, para poder reconciliar al
                        // terminar (#247).
                        let enviado = texto.clone();
                        crate::guardado::escribir_texto_async(&p, &texto, None, move |escrito| {
                            match escrito {
                                Ok(()) => {
                                    // Escribió, pero si el buffer se movió
                                    // mientras tanto, en disco está el texto
                                    // de antes: seguir cerrando dejaría lo
                                    // último tecleado solo en la copia de
                                    // recuperación (#308). Se aborta igual
                                    // que con un error, con su propio aviso.
                                    if !doc.reconciliar_tras_escribir(&enviado) {
                                        toast_err(&gettext("The document changed while saving: save again to write the latest text"));
                                        on_abort_err();
                                        return;
                                    }
                                    ask_save_step(
                                        win,
                                        pending,
                                        file_manager,
                                        toast,
                                        on_done,
                                        on_abort.clone(),
                                    );
                                }
                                Err(e) => {
                                    toast_err(&gettext("Could not save: {e}").replace("{e}", &e));
                                    on_abort_err();
                                }
                            }
                        });
                    }
                    // Documento sin fichero: se abre «Guardar como»; si el
                    // usuario cancela ahí, se aborta todo el cierre.
                    None => {
                        // El callback de «Guardar como» es otro closure: hay
                        // que clonar lo que ambos necesitan (no se puede
                        // mover lo capturado por el closure exterior, Fn).
                        let win2 = win.clone();
                        let pending2 = pending.clone();
                        let fm2 = file_manager.clone();
                        let toast2 = toast.clone();
                        let on_done2 = on_done.clone();
                        let on_abort2 = on_abort.clone();
                        let texto = doc.editor.text();
                        let enviado = texto.clone();
                        file_manager.save(&win, None, &texto, move |outcome| {
                            match outcome {
                                Outcome::Ok(p) => {
                                    doc.editor.set_base_dir(base_dir_de(&p));
                                    *doc.current_file.borrow_mut() = Some(p);
                                    // Igual que arriba: si el buffer se movió
                                    // durante la escritura, el cierre se
                                    // aborta en vez de seguir (#308).
                                    if !doc.reconciliar_tras_escribir(&enviado) {
                                        toast2(&gettext("The document changed while saving: save again to write the latest text"));
                                        on_abort2();
                                        return;
                                    }
                                    ask_save_step(
                                        win2,
                                        pending2,
                                        fm2,
                                        toast2,
                                        on_done2,
                                        on_abort2.clone(),
                                    );
                                }
                                Outcome::Error(e) => {
                                    toast2(
                                        &gettext("Could not save: {e}")
                                            .replace("{e}", &e.to_string()),
                                    );
                                    on_abort2();
                                }
                                // Cancelar el «Guardar como» aborta toda la
                                // cadena de cierre.
                                Outcome::Cancelled => on_abort2(),
                            }
                        });
                    }
                }
            }
            // Cancelar: se aborta toda la cadena; la ventana sigue abierta.
            _ => on_abort(),
        }
    });
}

impl ScribeWindow {
    pub fn new(app: &adw::Application, settings: &Rc<AppSettings>) -> Self {
        let settings = settings.clone();
        let file_manager = Rc::new(FileManager::new());
        let documents: Rc<RefCell<Vec<Rc<Document>>>> = Rc::new(RefCell::new(Vec::new()));
        let force_close = Rc::new(Cell::new(false));
        let alive = Rc::new(Cell::new(true));
        // Guarda de «cierre de ventana en curso»: sin ella, pulsar dos veces
        // el boton de cerrar con dialogos pendientes arrancaba dos cadenas
        // de «Guardar/Descartar/Cancelar» sobre los mismos documentos.
        let closing_window = Rc::new(Cell::new(false));
        let toc_lines: Rc<RefCell<Vec<i32>>> = Rc::new(RefCell::new(Vec::new()));

        let window = adw::ApplicationWindow::builder()
            .application(app)
            .default_width(settings.window_width())
            .default_height(settings.window_height())
            .build();
        if settings.window_maximized() {
            window.maximize();
        }

        // Vista previa compartida (D1/D2): hay UNA por ventana, a la derecha
        // de todas las pestañas, no dentro de ninguna página.
        let preview = Rc::new(PreviewPanel::new());
        let preview_visible = Rc::new(Cell::new(settings.show_preview()));
        // Scroll sincronizado (#270). Mover un lado mueve el otro, y mover el
        // otro movería el primero: sin un pestillo los dos se pelean y el
        // documento tiembla. Quien empieza el movimiento lo echa, y el que
        // llega detrás se calla.
        let sincronizando = Rc::new(Cell::new(false));

        // ============================ BARRA LATERAL ============================
        let sidebar_header = adw::HeaderBar::builder()
            .title_widget(&adw::WindowTitle::new(
                &match crate::settings::edicion() {
                    Edicion::Vault => "Scribe Vault".to_string(),
                    _ => gettext("Documents"),
                },
                "",
            ))
            .show_end_title_buttons(false)
            .css_classes(vec!["flat".to_string()])
            .build();

        // Nombre propio y distinto del de la barra de búsqueda del documento:
        // los dos son `GtkSearchEntry`, así que cuando este se llamaba
        // `search_entry` el otro lo tapaba y el filtro no filtraba nada,
        // mientras que buscar en el documento recortaba los recientes (#275).
        let sidebar_filter = gtk4::SearchEntry::builder()
            .placeholder_text(gettext("Filter recents…"))
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(12)
            .margin_end(12)
            .build();

        let recents_list = gtk4::ListBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .css_classes(vec!["navigation-sidebar".to_string()])
            .build();
        let toc_list = gtk4::ListBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .css_classes(vec!["navigation-sidebar".to_string()])
            .build();

        // Cada sección de la barra lateral se pliega con un clic y recuerda
        // si lo estaba (#280). Con el vault encendido son cuatro, y la
        // siguiente fase trae más: sin poder plegar, la que te interesa acaba
        // fuera de la pantalla. El estado va en una lista de ids en los
        // ajustes, no en una clave por sección.
        let section = {
            let settings = settings.clone();
            move |text: &str, id: &'static str, child: &gtk4::Widget, marca: Option<&str>| {
                let title = gtk4::Label::builder()
                    .label(text)
                    .halign(gtk4::Align::Start)
                    .css_classes(vec!["heading".to_string(), "dim-label".to_string()])
                    .build();
                // Una marca junto al título, para lo que no es tan viejo como
                // el resto del editor (#288). Va en el widget del título y no
                // dentro de la sección porque tiene que verse también con la
                // sección plegada, que es justo cuando uno no la está mirando.
                let label_widget: gtk4::Widget = match marca {
                    Some(marca) => {
                        let caja = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                        caja.append(&title);
                        let pildora = gtk4::Label::builder()
                            .label(marca)
                            .valign(gtk4::Align::Center)
                            .css_classes(vec![
                                "caption".to_string(),
                                "accent".to_string(),
                                "heading".to_string(),
                            ])
                            .build();
                        caja.append(&pildora);
                        caja.upcast()
                    }
                    None => title.upcast(),
                };
                let expander = gtk4::Expander::builder()
                    .label_widget(&label_widget)
                    .child(child)
                    .expanded(!settings.sidebar_collapsed().iter().any(|s| s == id))
                    .margin_start(12)
                    .margin_top(12)
                    .margin_bottom(2)
                    .build();
                expander.connect_expanded_notify({
                    let settings = settings.clone();
                    move |e| settings.set_section_collapsed(id, !e.is_expanded())
                });
                expander
            }
        };

        // Modo vault (#271/#274): una sección más de la barra lateral, con
        // las notas de la carpeta abierta como vault. Nace oculta y solo
        // `refresh_vault` la enseña, así que con el modo apagado la barra
        // lateral es exactamente la de siempre.
        let vault_list = gtk4::ListBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .css_classes(vec!["navigation-sidebar".to_string()])
            .build();
        // Las acciones del vault viven en la cabecera de su sección y no en
        // una sección propia: son órdenes, no listas, y la barra lateral ya
        // tiene cuatro secciones (#282). Las mismas órdenes están en el menú
        // y con atajo, que es por donde las encuentra quien no mira aquí.
        let vault_actions = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(2)
            .margin_start(6)
            .margin_end(6)
            .margin_top(2)
            .build();
        let boton = |icono: &str, tooltip: String, accion: &str| {
            gtk4::Button::builder()
                .icon_name(icono)
                .tooltip_text(tooltip)
                .action_name(accion)
                .css_classes(vec!["flat".to_string()])
                .build()
        };
        vault_actions.append(&boton(
            "x-office-calendar-symbolic",
            gettext("Today's Note"),
            "win.vault-today",
        ));
        vault_actions.append(&boton(
            "folder-download-symbolic",
            gettext("New Note in Inbox"),
            "win.vault-inbox",
        ));
        // El informe de enlaces rotos (#284) va aquí y no en una sección
        // propia: se mira de vez en cuando, no mientras se escribe.
        vault_actions.append(&boton(
            // `link-symbolic` no existe en Adwaita y GTK lo resuelve a un
            // icono roto; el eslabón de cadena es este.
            "insert-link-symbolic",
            gettext("Links That Lead Nowhere"),
            "win.vault-unresolved",
        ));
        let vault_sort_toggle = gtk4::ToggleButton::builder()
            .icon_name("view-sort-descending-symbolic")
            .tooltip_text(gettext("Sort by Last Edited"))
            .action_name("win.vault-sort-recent")
            .css_classes(vec!["flat".to_string()])
            .halign(gtk4::Align::End)
            .hexpand(true)
            .build();
        vault_actions.append(&vault_sort_toggle);

        let vault_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        vault_box.append(&vault_actions);
        vault_box.append(&vault_list);
        // El vault es lo más joven de la barra lateral y lo que más hace
        // por su cuenta: la marca lo dice mientras dure (#288).
        let vault_section = section(
            &gettext("Vault"),
            "vault",
            &vault_box.clone().upcast(),
            Some(&gettext("Beta")),
        );
        vault_section.set_visible(false);

        // Backlinks (#280): qué notas apuntan a la que se está editando. Va
        // pegada a la del vault porque es la misma idea vista del revés, y
        // nace oculta igual que ella: sin vault, no existe.
        let backlinks_list = gtk4::ListBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .css_classes(vec!["navigation-sidebar".to_string()])
            .build();
        let backlinks_section = section(
            &gettext("Backlinks"),
            "backlinks",
            &backlinks_list.clone().upcast(),
            None,
        );
        backlinks_section.set_visible(false);

        let sidebar_content = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        // What Scribe Vault puts around the editor (see `vault::panel`): the
        // switcher and the "New Note" button above the search entry, the
        // views and the notebooks under it. All of it is born hidden, like
        // the section below, and shown by `paint_vault`. The list of vaults
        // is only kept on disk by the application it belongs to.
        let panel = vault::panel::Panel::new(
            (crate::settings::edicion() == Edicion::Vault)
                .then(vault::registry::Registry::default_path),
        );
        sidebar_content.append(panel.head());
        sidebar_content.append(&sidebar_filter);
        sidebar_content.append(panel.nav());
        sidebar_content.append(&vault_section);
        sidebar_content.append(&backlinks_section);
        sidebar_content.append(&section(
            &gettext("Recents"),
            "recents",
            &recents_list.clone().upcast(),
            None,
        ));
        sidebar_content.append(&section(
            &gettext("Contents"),
            "contents",
            &toc_list.clone().upcast(),
            None,
        ));

        let sidebar_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        sidebar_box.set_width_request(280);
        sidebar_box.add_css_class("sidebar");
        sidebar_box.append(&sidebar_header);
        sidebar_box.append(
            &gtk4::ScrolledWindow::builder()
                .hscrollbar_policy(gtk4::PolicyType::Never)
                .vexpand(true)
                .child(&sidebar_content)
                .build(),
        );

        // ============================ PESTAÑAS ===============================
        // Patrón gnome-text-editor: cada página del AdwTabView es el editor
        // de un documento; el AdwTabBar va como top bar del ToolbarView.
        let tab_view = adw::TabView::new();
        tab_view.set_hexpand(true);
        tab_view.set_vexpand(true);
        let tab_bar = adw::TabBar::builder()
            .view(&tab_view)
            .autohide(false)
            .expand_tabs(true)
            .build();
        // Issue #26: la barra se oculta con un solo documento y se muestra
        // a partir de dos. Se usa la notificación de la propiedad «n-pages»:
        // conectar items-changed sobre pages() en línea dejaba el wrapper del
        // modelo efímero y la señal moría con él (la barra no reaparecía).
        tab_bar.set_visible(barra_visible(tab_view.n_pages() as usize));
        {
            let tab_bar = tab_bar.clone();
            tab_view.connect_n_pages_notify(move |view| {
                tab_bar.set_visible(barra_visible(view.n_pages() as usize));
            });
        }
        // Issue #133: con los botones de ventana a la izquierda («close» antes
        // del colon en gtk-decoration-layout) los cierres de pestaña van a la
        // izquierda. Patrón de org.gnome.TextEditor: GtkSettings más
        // AdwTabBar:inverted, reaplicado cuando el ajuste cambia.
        tab_bar.set_inverted(pestanas_invertidas());
        {
            let tab_bar = tab_bar.downgrade();
            if let Some(settings) = gtk4::Settings::default() {
                settings.connect_gtk_decoration_layout_notify(move |_| {
                    if let Some(bar) = tab_bar.upgrade() {
                        bar.set_inverted(pestanas_invertidas());
                    }
                });
            }
        }

        // ============================== BÚSQUEDA ==============================
        // Barra de búsqueda del documento activo (issue #37). Vive dentro del
        // panel del editor, no encima de la previsualización: al abrirla, el
        // editor y su barra se reparten el panel izquierdo, como en Typesetter.
        let search_entry = gtk4::SearchEntry::builder()
            .placeholder_text(gettext("Search"))
            .hexpand(true)
            .build();
        // Opciones de búsqueda (issue #50), como en gnome-text-editor:
        // «Aa» distingue mayúsculas y «.*» trata el patrón como regex.
        let case_toggle = gtk4::ToggleButton::builder()
            .label("Aa")
            .tooltip_text(gettext("Match Case"))
            .build();
        let regex_toggle = gtk4::ToggleButton::builder()
            .label(".*")
            .tooltip_text(gettext("Regular Expression"))
            .build();
        let search_count = gtk4::Label::builder()
            .css_classes(vec!["caption".to_string(), "dim-label".to_string()])
            .build();
        let search_prev_button = gtk4::Button::builder()
            .icon_name("go-up-symbolic")
            .tooltip_text(gettext("Find Previous"))
            .action_name("win.find-prev")
            .build();
        let search_next_button = gtk4::Button::builder()
            .icon_name("go-down-symbolic")
            .tooltip_text(gettext("Find Next"))
            .action_name("win.find-next")
            .build();
        // Botón para revelar la fila de reemplazar, como en gnome-text-editor:
        // un conmutador con el icono estándar edit-find-replace-symbolic.
        let replace_toggle = gtk4::ToggleButton::builder()
            .icon_name("edit-find-replace-symbolic")
            .tooltip_text(gettext("Search & Replace"))
            .build();
        let search_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        search_box.append(&search_entry);
        search_box.append(&case_toggle);
        search_box.append(&regex_toggle);
        search_box.append(&search_count);
        search_box.append(&search_prev_button);
        search_box.append(&search_next_button);
        search_box.append(&replace_toggle);

        // Fila de reemplazar (Ctrl+H), como en gnome-text-editor: aparece bajo
        // la de búsqueda al pedirla y se oculta al cerrar el modo.
        let replace_entry = gtk4::SearchEntry::builder()
            .placeholder_text(gettext("Replace"))
            .hexpand(true)
            .build();
        let replace_button = gtk4::Button::builder()
            .label(gettext("_Replace"))
            .use_underline(true)
            .build();
        let replace_all_button = gtk4::Button::builder()
            .label(gettext("Replace _All"))
            .use_underline(true)
            .build();
        let replace_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        replace_box.append(&replace_entry);
        replace_box.append(&replace_button);
        replace_box.append(&replace_all_button);
        replace_box.set_visible(false);

        let search_rows = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(6)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(6)
            .margin_end(6)
            .build();
        search_rows.append(&search_box);
        search_rows.append(&replace_box);
        let search_bar = gtk4::SearchBar::builder()
            .child(&search_rows)
            .css_classes(vec!["toolbar".to_string()])
            .build();
        search_bar.connect_entry(&search_entry);
        search_bar.set_key_capture_widget(Some(&window));

        // ============================= FOLDER BAR =============================
        // A document that arrives through the portal without its folder cannot
        // show the images next to it (issue #316). This is not an AdwBanner
        // because that one cannot be closed, and a user who does not want to
        // give access should not have to keep the bar. The CSS names are the
        // ones AdwBanner uses, which gives the bar the same look. It sits in
        // the editor pane, where the images are painted.
        let folder_label = gtk4::Label::builder()
            .label(gettext(
                "Scribe needs access to this document’s folder to show its images.",
            ))
            .wrap(true)
            .xalign(0.0)
            .hexpand(true)
            .margin_start(6)
            .build();
        let folder_allow_button = gtk4::Button::builder()
            .label(gettext("_Show Images…"))
            .use_underline(true)
            .valign(gtk4::Align::Center)
            .action_name("win.allow-folder")
            .build();
        let folder_close_button = gtk4::Button::builder()
            .icon_name("window-close-symbolic")
            .tooltip_text(gettext("Close"))
            .valign(gtk4::Align::Center)
            .css_classes(vec!["flat".to_string()])
            .build();
        let folder_row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .css_name("widget")
            .build();
        folder_row.append(&folder_label);
        folder_row.append(&folder_allow_button);
        folder_row.append(&folder_close_button);
        let folder_bar = gtk4::Revealer::builder().child(&folder_row).build();
        let folder_banner = gtk4::Box::builder().css_name("banner").build();
        folder_banner.append(&folder_bar);

        // ============================== CONTENIDO ==============================
        let editor_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        editor_pane.append(&folder_banner);
        editor_pane.append(&search_bar);
        editor_pane.append(&tab_view);

        let paned = gtk4::Paned::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .start_child(&editor_pane)
            .wide_handle(true)
            .position(680)
            .hexpand(true)
            .vexpand(true)
            .shrink_start_child(false)
            .shrink_end_child(false)
            .build();
        if preview_visible.get() {
            paned.set_end_child(Some(&preview.widget));
        }

        // ============================== CABECERA ===============================
        // Mismo reparto que GNOME Text Editor: abrir (con recientes) y nuevo a la
        // izquierda, título al centro, menú principal a la derecha.
        let header = adw::HeaderBar::new();

        let recents_menu = gio::Menu::new();
        // Issue #131: con cero recientes el popover muestra una etiqueta
        // centrada (no una fila de menú muerta que parece un botón sin
        // función), así que refresh_recents intercambia los dos popovers.
        let recents_vacias = gtk4::Label::builder()
            .label(gettext("No recent documents"))
            .css_classes(vec!["dim-label".to_string()])
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::Word)
            .justify(gtk4::Justification::Center)
            .halign(gtk4::Align::Center)
            .valign(gtk4::Align::Center)
            .margin_top(18)
            .margin_bottom(18)
            .margin_start(24)
            .margin_end(24)
            .build();
        let popover_vacias = gtk4::Popover::builder().child(&recents_vacias).build();
        let popover_menu = gtk4::PopoverMenu::from_model(Some(&recents_menu));
        let open_button = adw::SplitButton::builder()
            .label(gettext("_Open"))
            .use_underline(true)
            .tooltip_text(gettext("Open a document (Ctrl+O)"))
            .popover(&popover_menu)
            .build();
        open_button.set_action_name(Some("win.open"));
        header.pack_start(&open_button);

        let title_widget = adw::WindowTitle::new(&gettext("Untitled"), "");
        header.set_title_widget(Some(&title_widget));

        // Botón «nueva pestaña» (issue #28): icono plano que crea un
        // documento en blanco. Va a la IZQUIERDA, junto al de Abrir, como
        // estaba siempre (el usuario lo validó así).
        let new_tab_button = gtk4::Button::builder()
            .icon_name("tab-new-symbolic")
            .tooltip_text(gettext("New Tab (Ctrl+N)"))
            .action_name("win.new-document")
            .build();
        header.pack_start(&new_tab_button);

        // The library of the vault takes the place of the editor, and this
        // is the way in and the way back. Hidden, like the inspector's
        // button, until there is a vault.
        let library_button = gtk4::ToggleButton::builder()
            .icon_name("go-home-symbolic")
            .tooltip_text(gettext("Library"))
            .visible(false)
            .build();
        header.pack_start(&library_button);
        let inspector_button = gtk4::ToggleButton::builder()
            .icon_name("sidebar-show-right-symbolic")
            .tooltip_text(gettext("Note Details"))
            .visible(false)
            .build();
        inspector_button
            .bind_property("active", panel.inspector(), "reveal-child")
            .sync_create()
            .build();
        header.pack_end(&inspector_button);

        let menu_button = gtk4::MenuButton::builder()
            .icon_name("open-menu-symbolic")
            .primary(true)
            .tooltip_text(gettext("Main menu"))
            .build();
        header.pack_end(&menu_button);

        // Botón de búsqueda (issue #37): sigue el estado de la barra, de modo
        // que al cerrarla con Escape el botón se suelta solo.
        let search_button = gtk4::ToggleButton::builder()
            .icon_name("edit-find-symbolic")
            .tooltip_text(gettext("Find in the document (Ctrl+F)"))
            .build();
        search_button
            .bind_property("active", &search_bar, "search-mode-enabled")
            .bidirectional()
            .sync_create()
            .build();
        header.pack_end(&search_button);

        // Modo máquina de escribir (issue #151): comparte estado con la acción
        // y su atajo (Ctrl+Shift+T). La vista dividida sigue disponible desde
        // el teclado (Ctrl+Shift+P).
        let typewriter_button = gtk4::ToggleButton::builder()
            .icon_name("io.github.gnacho.Scribe-typewriter-symbolic")
            .tooltip_text(gettext("Typewriter Mode (Ctrl+Shift+T)"))
            .action_name("win.typewriter-mode")
            .build();
        header.pack_end(&typewriter_button);

        // ---- menú principal ----
        let menu = construir_menu_principal();
        // El menú nace con el vault que haya: arrancar con sus órdenes y
        // quitarlas después se vería como un parpadeo (#293).
        menu.mostrar_vault(settings.vault_mode());
        let menu_vault = Rc::new(menu);

        let popover = gtk4::PopoverMenu::from_model(Some(&menu_vault.modelo));
        menu_button.set_popover(Some(&popover));

        let toolbar_view = adw::ToolbarView::new();
        toolbar_view.add_top_bar(&header);
        toolbar_view.add_top_bar(&tab_bar);
        let content_stack = gtk4::Stack::new();
        content_stack.set_hexpand(true);
        content_stack.add_named(&paned, Some("editor"));
        content_stack.add_named(panel.library(), Some("library"));
        library_button.connect_toggled({
            let content_stack = content_stack.clone();
            move |b| {
                content_stack.set_visible_child_name(if b.is_active() {
                    "library"
                } else {
                    "editor"
                });
            }
        });
        let content_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        content_row.append(&content_stack);
        content_row.append(panel.inspector());
        toolbar_view.set_content(Some(&content_row));

        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&toolbar_view));

        let split_view = adw::OverlaySplitView::builder()
            .sidebar(&sidebar_box)
            .content(&toasts)
            .show_sidebar(settings.show_sidebar())
            .enable_hide_gesture(true)
            .enable_show_gesture(true)
            .build();
        window.set_content(Some(&split_view));

        let builder = gtk4::Builder::from_string(SHORTCUTS_UI);
        builder.set_translation_domain(Some("scribe"));
        if let Some(help) = builder.object::<gtk4::ShortcutsWindow>("help_overlay") {
            window.set_help_overlay(Some(&help));
        }

        // ============================== AYUDANTES ==============================
        let toast = {
            let toasts = toasts.clone();
            Rc::new(move |msg: &str| toasts.add_toast(adw::Toast::new(msg)))
        };

        // Resuelve el documento de la pestaña activa. Las acciones de
        // formato/guardado lo llaman en cada activación (D10/R7): ninguna
        // captura un editor concreto. Débil hacia la lista de documentos:
        // este closure acaba registrado en acciones y señales de la propia
        // ventana y en fuerte sería un ciclo (R3).
        let active_document: Rc<dyn Fn() -> Option<Rc<Document>>> = {
            let documents = Rc::downgrade(&documents);
            // Debil: los refrescos de la pestaña activa lo capturan y están
            // registrados en el propio TabView y en los buffers (R3).
            let tab_view = tab_view.downgrade();
            Rc::new(move || {
                let docs = documents.upgrade()?;
                let tab_view = tab_view.upgrade()?;
                let page = tab_view.selected_page()?;
                // En una expresion de cola el Ref temporal vivira mas que
                // `docs`; se fuerza su caida antes con una variable local.
                let found = docs.borrow().iter().find(|d| d.page == page).cloned();
                found
            })
        };

        // Scroll sincronizado, lado panel (#270). Va aquí y no en la factoría
        // porque el panel es uno por ventana: se conecta una vez y siempre
        // arrastra al documento que se esté mirando.
        {
            let active_document = active_document.clone();
            let preview_debil = Rc::downgrade(&preview);
            let preview_visible = preview_visible.clone();
            let settings = settings.clone();
            let sincronizando = sincronizando.clone();
            preview
                .widget
                .vadjustment()
                .connect_value_changed(move |_| {
                    if sincronizando.get() || !settings.sync_scroll() || !preview_visible.get() {
                        return;
                    }
                    let (Some(preview), Some(doc)) = (preview_debil.upgrade(), active_document())
                    else {
                        return;
                    };
                    sincronizando.set(true);
                    doc.editor.scroll_view_to_line(preview.top_source_line());
                    sincronizando.set(false);
                });
        }

        // ---- búsqueda del documento activo (issue #37) ----
        // La barra es única por ventana y siempre apunta a la pestaña activa;
        // cada documento conserva su propio contexto, así que cambiar de
        // pestaña no pierde el índice ya calculado.
        let update_find_count: Rc<dyn Fn()> = {
            let active_document = active_document.clone();
            let search_count = search_count.clone();
            Rc::new(move || {
                let (position, total) = match active_document() {
                    Some(doc) => doc.editor.search_state(),
                    None => (0, 0),
                };
                if total == 0 {
                    search_count.set_label("");
                    return;
                }
                // Traduccion: «{0}» es la coincidencia actual, «{1}» el total.
                search_count.set_label(
                    &gettext("{0} of {1}")
                        .replace("{0}", &position.to_string())
                        .replace("{1}", &total.to_string()),
                );
            })
        };

        // Reaplica el patrón de la barra al documento activo y sincroniza las
        // opciones con él: cada pestaña conserva sus propios ajustes.
        let apply_find: Rc<dyn Fn()> = {
            let active_document = active_document.clone();
            let search_entry = search_entry.clone();
            let case_toggle = case_toggle.clone();
            let regex_toggle = regex_toggle.clone();
            let update_find_count = update_find_count.clone();
            Rc::new(move || {
                let mut invalido = false;
                if let Some(doc) = active_document() {
                    doc.editor.set_search_text(&search_entry.text());
                    case_toggle.set_active(doc.editor.search_case_sensitive());
                    regex_toggle.set_active(doc.editor.search_regex());
                    invalido = doc.editor.search_pattern_has_error();
                }
                search_entry.set_css_classes(if invalido { &["error"] } else { &[] });
                update_find_count();
            })
        };

        // Refresca el título de TODAS las pestañas (punto «• », tooltip y
        // needs_attention, también en las no activas) y el título de la
        // cabecera y la ventana con la pestaña activa.
        let refresh_tabs: Rc<dyn Fn()> = {
            // Débiles: véase active_document. tab_view tambien va en debil:
            // este closure lo capturan las senales DEL PROPIO TabView y en
            // fuerte seria un ciclo (R3, revision de pestañas).
            let window = window.downgrade();
            let documents = Rc::downgrade(&documents);
            let title_widget = title_widget.clone();
            let tab_view = tab_view.downgrade();
            // Weak: the bar's own close button captures this closure.
            let folder_bar = folder_bar.downgrade();
            Rc::new(move || {
                let (Some(window), Some(docs), Some(tab_view), Some(folder_bar)) = (
                    window.upgrade(),
                    documents.upgrade(),
                    tab_view.upgrade(),
                    folder_bar.upgrade(),
                ) else {
                    return;
                };
                let selected = tab_view.selected_page();
                for doc in docs.borrow().iter() {
                    let is_active = selected.as_ref() == Some(&doc.page);
                    refresh_doc_tab(doc, &window, &title_widget, is_active);
                    if is_active {
                        folder_bar.set_reveal_child(doc.editor.offers_folder());
                    }
                }
            })
        };

        // ---- access to the document's folder (issue #316) ----
        // What happens after the choice, without the dialog: the system opens
        // the folder picker, and a test cannot click in it.
        let folder_chosen: FolderChosen = {
            let documents = Rc::downgrade(&documents);
            let settings = settings.clone();
            let toast = toast.clone();
            let refresh_tabs = refresh_tabs.clone();
            Rc::new(move |document: &gio::File, folder: &gio::File| {
                let Some(docs) = documents.upgrade() else {
                    return;
                };
                if !crate::guardado::is_folder_of(folder, document) {
                    toast(&gettext("That is not this document’s folder."));
                    return;
                }
                settings.push_document_folder(&folder.uri());
                // It applies to every tab with a document from that folder.
                for doc in docs.borrow().iter() {
                    if doc
                        .fichero()
                        .is_some_and(|f| crate::guardado::is_folder_of(folder, &f))
                    {
                        doc.editor.set_base_dir(Some(folder.clone()));
                    }
                }
                refresh_tabs();
            })
        };
        {
            let action_allow_folder = gio::SimpleAction::new("allow-folder", None);
            window.add_action(&action_allow_folder);
            // Weak: see action_preferences.
            let window = window.downgrade();
            let active_document = active_document.clone();
            let file_manager = file_manager.clone();
            let folder_chosen = folder_chosen.clone();
            let toast = toast.clone();
            action_allow_folder.connect_activate(move |_, _| {
                let (Some(window), Some(document)) = (
                    window.upgrade(),
                    active_document().and_then(|doc| doc.fichero()),
                ) else {
                    return;
                };
                let folder_chosen = folder_chosen.clone();
                let toast = toast.clone();
                file_manager.request_folder(
                    &window,
                    &document.clone(),
                    move |outcome| match outcome {
                        Outcome::Ok(folder) => folder_chosen(&document, &folder),
                        Outcome::Error(e) => toast(&e),
                        Outcome::Cancelled => {}
                    },
                );
            });
        }
        {
            let active_document = active_document.clone();
            let refresh_tabs = refresh_tabs.clone();
            folder_close_button.connect_clicked(move |_| {
                if let Some(doc) = active_document() {
                    doc.editor.dismiss_folder_offer();
                    refresh_tabs();
                }
            });
        }

        // ---- recarga en vivo (issue #20): decisión por documento ----
        // Consulta el flag del monitor y decide con la función pura. Solo se
        // recarga de forma automática el buffer limpio; el sucio con cambios
        // externos deja el flag para que F5 ofrezca el diálogo (o se reconcilia
        // al guardar).
        let maybe_reload: ReloadExternal = {
            let toast = toast.clone();
            let refresh_tabs = refresh_tabs.clone();
            Rc::new(move |doc: &Rc<Document>| {
                let buffer_limpio = !doc.is_modified.get();
                let toast = toast.clone();
                let refresh_tabs = refresh_tabs.clone();
                let fichero = doc.fichero();
                let doc = doc.clone();
                // Qué hacer con la decisión, una vez se sabe si el fichero
                // sigue estando.
                let decidir = move |fichero_existe: bool| {
                    match decidir_recarga(buffer_limpio, true, fichero_existe) {
                        AccionRecarga::Recargar => {
                            let Some(file) = doc.fichero() else {
                                return;
                            };
                            recargar_desde_disco(&doc, &file, move |r| match r {
                                Ok(()) => refresh_tabs(),
                                Err(e) => toast(
                                    &gettext("Could not reload: {e}").replace("{e}", &e.mensaje),
                                ),
                            });
                        }
                        AccionRecarga::MantenerSinFichero => {
                            doc.is_modified.set(true);
                            doc.external_change.set(false);
                            refresh_tabs();
                            toast(&gettext("File deleted on disk; save to recreate it"));
                        }
                        // Sucio con cambios externos: no se recarga solo.
                        AccionRecarga::Preguntar => {}
                        AccionRecarga::Nada => {
                            doc.external_change.set(false);
                        }
                    }
                };
                // La existencia se pregunta sin bloquear: contra un servidor
                // que no responde, `query_exists` tardaba lo que el tiempo de
                // espera de la conexión, y esto lo dispara el monitor del
                // fichero, sin que nadie lo haya pedido (#250 fase 5).
                match fichero {
                    Some(file) => crate::guardado::existe_async(&file, decidir),
                    // Sin fichero no hay nada que preguntar.
                    None => decidir(false),
                }
            })
        };

        // ---- recarga manual (F5): guard de cambios sin guardar ----
        let manual_reload: Rc<dyn Fn()> = {
            let active_document = active_document.clone();
            let toast = toast.clone();
            let refresh_tabs = refresh_tabs.clone();
            let window = window.downgrade();
            Rc::new(move || {
                let Some(doc) = active_document() else {
                    return;
                };
                let Some(file) = doc.fichero() else {
                    toast(&gettext("This document is not linked to a file"));
                    return;
                };
                if !doc.is_modified.get() || !doc.external_change.get() {
                    // Buffer limpio: recarga directa, que ya comprueba si el
                    // fichero sigue estando. Sucio pero sin cambios externos:
                    // no hay nada que recargar.
                    if !doc.is_modified.get() {
                        recargar_o_avisar_de_borrado(
                            &doc,
                            &file,
                            refresh_tabs.clone(),
                            toast.clone(),
                        );
                    }
                    return;
                }
                // Sucio y con cambios externos: diálogo recargar/cancelar.
                let Some(win) = window.upgrade() else {
                    return;
                };
                let name = doc.display_name.borrow().clone();
                let dialog = adw::MessageDialog::new(
                    Some(&win),
                    Some(&gettext("Reload “{name}” and discard changes?").replace("{name}", &name)),
                    Some(&gettext(
                        "The file changed on disk. Reloading discards your unsaved edits.",
                    )),
                );
                dialog.add_response("cancel", &gettext("_Cancel"));
                dialog.add_response("reload", &gettext("_Reload"));
                dialog.set_response_appearance("reload", adw::ResponseAppearance::Destructive);
                dialog.set_default_response(Some("cancel"));
                dialog.set_close_response("cancel");
                // Diálogo one-shot y acotado: captura el documento en fuerte.
                let refresh_tabs = refresh_tabs.clone();
                let toast = toast.clone();
                dialog.choose(gio::Cancellable::NONE, move |response| {
                    if response.as_str() != "reload" {
                        return;
                    }
                    let Some(file) = doc.fichero() else {
                        return;
                    };
                    recargar_o_avisar_de_borrado(&doc, &file, refresh_tabs, toast);
                });
            })
        };

        let refresh_recents: Rc<dyn Fn(&str)> = {
            let settings = settings.clone();
            let recents_list = recents_list.clone();
            let recents_menu = recents_menu.clone();
            let open_button = open_button.clone();
            let popover_menu = popover_menu.clone();
            let popover_vacias = popover_vacias.clone();
            Rc::new(move |filter: &str| {
                while let Some(child) = recents_list.first_child() {
                    recents_list.remove(&child);
                }
                recents_menu.remove_all();

                let needle = filter.to_lowercase();
                let mut shown = 0;
                for entry in settings.recent_files() {
                    // La lista guardaba rutas y ahora guarda URIs:
                    // `for_commandline_arg` entiende las dos, así que los
                    // recientes anteriores a #250 se siguen enseñando bien.
                    let file = gio::File::for_commandline_arg(&entry);
                    let name = nombre_de(&file);
                    if !needle.is_empty() && !name.to_lowercase().contains(&needle) {
                        continue;
                    }
                    // Un documento remoto no se comprueba: `query_exists`
                    // contra un servidor caído congelaría la lista, que se
                    // refresca al teclear en el filtro. Quitar también la
                    // comprobación local es la fase 5 de #250.
                    let existe = match file.path() {
                        Some(p) => p.exists(),
                        None => true,
                    };
                    let row = adw::ActionRow::builder()
                        .title(&name)
                        .subtitle(carpeta_de(&file))
                        .activatable(true)
                        .build();
                    row.set_action_name(Some("win.open-recent"));
                    row.set_action_target_value(Some(&entry.to_variant()));
                    if !existe {
                        row.set_subtitle(&gettext("Not found"));
                        row.set_sensitive(false);
                    }
                    recents_list.append(&row);

                    if shown < 10 && existe {
                        let item = gio::MenuItem::new(Some(&name), None);
                        item.set_action_and_target_value(
                            Some("win.open-recent"),
                            Some(&entry.to_variant()),
                        );
                        recents_menu.append_item(&item);
                    }
                    shown += 1;
                }
                if shown == 0 {
                    // Issue #131: etiqueta centrada y no interactiva en vez
                    // de una fila insensible que parecía un botón sin uso.
                    let vacio = if needle.is_empty() {
                        gettext("No recent documents")
                    } else {
                        gettext("No results")
                    };
                    let placeholder = gtk4::Label::builder()
                        .label(vacio)
                        .css_classes(vec!["dim-label".to_string()])
                        .wrap(true)
                        .wrap_mode(gtk4::pango::WrapMode::Word)
                        .justify(gtk4::Justification::Center)
                        .halign(gtk4::Align::Center)
                        .margin_top(18)
                        .margin_bottom(18)
                        .margin_start(12)
                        .margin_end(12)
                        .build();
                    let fila = gtk4::ListBoxRow::builder()
                        .activatable(false)
                        .selectable(false)
                        .child(&placeholder)
                        .build();
                    recents_list.append(&fila);
                }
                // El popover del SplitButton alterna entre el menú con los
                // recientes y la etiqueta de vacío. Con el modelo vacío el
                // popover quedaba en blanco (issue #110) y la fila de menú
                // sin acción parecía un botón muerto (issue #131).
                if recents_menu.n_items() == 0 {
                    open_button.set_popover(Some(&popover_vacias));
                } else {
                    open_button.set_popover(Some(&popover_menu));
                }
            })
        };
        refresh_recents("");

        // ---- aplicar preferencias ----
        // Ranura de la acción de estilos: `apply_settings` se construye antes
        // que las acciones, así que el estado del menú se sincroniza por aquí
        // cuando la preferencia cambia (menú ↔ Preferencias, issue #36).
        let action_color_scheme_slot: Rc<RefCell<Option<gio::SimpleAction>>> =
            Rc::new(RefCell::new(None));
        let apply_settings: Rc<dyn Fn()> = {
            let settings = settings.clone();
            let documents = Rc::downgrade(&documents);
            let preview = preview.clone();
            let refresh_recents = refresh_recents.clone();
            let action_color_scheme_slot = action_color_scheme_slot.clone();
            Rc::new(move || {
                let scheme = settings.color_scheme_nick();
                adw::StyleManager::default().set_color_scheme(match scheme.as_str() {
                    "light" => adw::ColorScheme::ForceLight,
                    "dark" => adw::ColorScheme::ForceDark,
                    _ => adw::ColorScheme::Default,
                });
                if let Some(action) = action_color_scheme_slot.borrow().as_ref() {
                    action.set_state(&scheme.to_variant());
                }
                // Las preferencias del editor son globales: se aplican a
                // todos los documentos abiertos.
                if let Some(docs) = documents.upgrade() {
                    for doc in docs.borrow().iter() {
                        apply_editor_settings(&settings, &doc.editor);
                    }
                }
                preview.apply_theme();
                preview.set_font_size(settings.font_size());
                refresh_recents("");
            })
        };
        apply_settings();

        // ======================= FACTORÍA DE DOCUMENTOS ======================
        // Crea el editor, le aplica las preferencias, monta su pestaña y
        // cablea sus señales. Todo closure registrado en el editor o en la
        // ventana captura Weak del Document o de la lista (R3); los timeouts
        // one-shot acotados pueden capturar en fuerte.
        // Hueco para conectar cada documento recién creado con el vault. La
        // pieza que lo hace necesita el índice y la forma de abrir una nota,
        // que se montan más abajo, así que la factoría se queda con el hueco
        // y este se rellena en cuanto existe (#278).
        let conectar_documento: ConectarDocumento = Rc::new(RefCell::new(None));

        let create_document: CreateDocument = {
            let settings = settings.clone();
            let conectar_documento = conectar_documento.clone();
            let documents = Rc::downgrade(&documents);
            // Debil: finish_close (que lo captura) vive en una senal del
            // propio TabView; en fuerte seria un ciclo (R3).
            let tab_view = tab_view.downgrade();
            let preview = preview.clone();
            let preview_visible = preview_visible.clone();
            let toc_list = toc_list.clone();
            let toc_lines = toc_lines.clone();
            let refresh_tabs = refresh_tabs.clone();
            let toast = toast.clone();
            let update_find_count = update_find_count.clone();
            let maybe_reload = maybe_reload.clone();
            Rc::new(move |body: String, file: Option<gio::File>| {
                // Solo puede fallar con la ventana destruyendose, cuando
                // nadie deberia crear documentos.
                let tab_view = tab_view.upgrade().expect("ventana viva al crear documento");
                let editor = Rc::new(Editor::new());
                apply_editor_settings(&settings, &editor);
                if !body.is_empty() {
                    editor.set_text(&body);
                }
                // Documento sin fichero: las imágenes relativas no se
                // resuelven y se pinta el placeholder.
                // El directorio base solo sirve para resolver imágenes
                // relativas, y eso sigue leyendo del disco: un documento sin
                // ruta local se queda sin base y pinta el placeholder, igual
                // que un borrador (fase 6 de #250).
                editor.set_base_dir(file.as_ref().and_then(base_dir_de));
                // Avisos transitorios del editor (p. ej. «guarda antes de pegar
                // imágenes») hacia el ToastOverlay de la ventana.
                {
                    let toast = toast.clone();
                    editor.connect_toast(move |msg| toast(msg));
                }
                // The folder bar follows the images in the text (#316). Weak:
                // the editor's theme handler outlives the tab and keeps this.
                {
                    let refresh_tabs = Rc::downgrade(&refresh_tabs);
                    editor.connect_folder_offer_changed(move || {
                        if let Some(refresh_tabs) = refresh_tabs.upgrade() {
                            refresh_tabs();
                        }
                    });
                }

                // El contador de búsqueda sigue al documento activo; con
                // documentos grandes el recuento llega por señal, no al fijar
                // el patrón.
                {
                    let update_find_count = update_find_count.clone();
                    editor
                        .search_context()
                        .connect_occurrences_count_notify(move |_| update_find_count());
                }

                let page = tab_view.append(&editor.widget);

                // Scroll sincronizado, lado editor (#270). Se conecta aquí, al
                // nacer el documento, y no al cambiar de pestaña: así no hay
                // que acordarse de desconectar al anterior.
                {
                    let preview = preview.clone();
                    let preview_visible = preview_visible.clone();
                    let settings = settings.clone();
                    let sincronizando = sincronizando.clone();
                    // Debil: la señal vive en un widget del propio editor;
                    // en fuerte sería un ciclo (R3).
                    let editor_debil = Rc::downgrade(&editor);
                    let tab_view_debil = tab_view.downgrade();
                    let page_debil = page.downgrade();
                    editor.widget.vadjustment().connect_value_changed(move |_| {
                        if sincronizando.get() || !settings.sync_scroll() || !preview_visible.get()
                        {
                            return;
                        }
                        // Solo manda la pestaña que se está mirando: un
                        // documento de otra pestaña moviéndose solo (una
                        // recarga, una búsqueda) no tiene por qué arrastrar
                        // el panel de lo que se está leyendo.
                        let mirando = match (tab_view_debil.upgrade(), page_debil.upgrade()) {
                            (Some(tv), Some(p)) => tv.selected_page().as_ref() == Some(&p),
                            _ => false,
                        };
                        if !mirando {
                            return;
                        }
                        let Some(editor) = editor_debil.upgrade() else {
                            return;
                        };
                        sincronizando.set(true);
                        preview.scroll_to_source_line(editor.top_line());
                        sincronizando.set(false);
                    });
                }

                let display_name = match &file {
                    Some(f) => nombre_de(f),
                    None => gettext("Untitled"),
                };
                let doc = Rc::new(Document {
                    editor,
                    current_file: RefCell::new(file),
                    is_modified: Cell::new(false),
                    autosave_elapsed: Cell::new(0),
                    autosave_failed: Cell::new(false),
                    display_name: RefCell::new(display_name),
                    closing: Cell::new(false),
                    page,
                    external_change: Cell::new(false),
                    monitor: RefCell::new(None),
                    reload_external: maybe_reload.clone(),
                    recovery_id: Cell::new(recovery::nuevo_id_doc()),
                });

                // Monitor del fichero (recarga en vivo, issue #20): vigila el
                // fichero recién abierto mientras la pestaña esté viva.
                atar_monitor(&doc);

                // ---- cableado por documento ----
                {
                    // Débil: Document → Editor → callback → Document sería un
                    // ciclo y ni la pestaña ni el editor se liberarían jamás.
                    let doc_weak = Rc::downgrade(&doc);
                    // Debil: este handler vive en el buffer, que cuelga del
                    // propio TabView; en fuerte seria un ciclo (R3).
                    let tab_view = tab_view.downgrade();
                    let refresh_tabs = refresh_tabs.clone();
                    let preview = preview.clone();
                    let preview_visible = preview_visible.clone();
                    let toc_list = toc_list.clone();
                    let toc_lines = toc_lines.clone();
                    let generation = Rc::new(Cell::new(0u64));
                    let rec_generation = Rc::new(Cell::new(0u64));
                    doc.editor.connect_changed(move |text| {
                        let Some(doc) = doc_weak.upgrade() else {
                            return;
                        };
                        if !doc.is_modified.replace(true) {
                            // Primera modificación: actualiza el «• » y el
                            // needs_attention de todas las pestañas.
                            refresh_tabs();
                        }
                        // ---- recuperación (issue #23): un snapshot por
                        // documento mientras esté modificado, con debounce
                        // corto para no escribir a disco en cada pulsación ----
                        let rec_gen = rec_generation.get().wrapping_add(1);
                        rec_generation.set(rec_gen);
                        let doc_weak_rec = doc_weak.clone();
                        let rec_generation_rec = rec_generation.clone();
                        glib::timeout_add_local_once(Duration::from_secs(3), move || {
                            if rec_generation_rec.get() != rec_gen {
                                return;
                            }
                            let Some(doc) = doc_weak_rec.upgrade() else {
                                return;
                            };
                            if doc.is_modified.get() {
                                doc.escribir_snapshot();
                            }
                        });
                        // Contadores, TOC y vista previa solo siguen a la
                        // pestaña activa.
                        let Some(tab_view) = tab_view.upgrade() else {
                            return;
                        };
                        if tab_view.selected_page().as_ref() != Some(&doc.page) {
                            return;
                        }

                        let current = generation.get().wrapping_add(1);
                        generation.set(current);
                        let text = text.to_string();
                        let generation = generation.clone();
                        let doc_weak = doc_weak.clone();
                        let tab_view = tab_view.clone();
                        let preview = preview.clone();
                        let preview_visible = preview_visible.clone();
                        let toc_list = toc_list.clone();
                        let toc_lines = toc_lines.clone();
                        glib::timeout_add_local_once(Duration::from_millis(120), move || {
                            if generation.get() != current {
                                return;
                            }
                            let Some(doc) = doc_weak.upgrade() else {
                                return;
                            };
                            // Si mientras tanto se cambió de pestaña, este
                            // refresco ya no interesa.
                            if tab_view.selected_page().as_ref() != Some(&doc.page) {
                                return;
                            }
                            if preview_visible.get() {
                                preview.update(&text);
                            }
                            rebuild_toc(&toc_list, &toc_lines, &text);
                        });
                    });
                }
                if let Some(docs) = documents.upgrade() {
                    docs.borrow_mut().push(doc.clone());
                }
                // Conectar el documento nuevo con el vault va aquí y no en
                // `page_attached`: la señal se emite al añadir la página, que
                // es antes de que el documento entre en la lista, así que allí
                // no habría a quién conectar (#278). El hueco se rellena más
                // abajo, cuando existen el índice y la forma de abrir notas.
                let conectar = conectar_documento.borrow().clone();
                if let Some(conectar) = conectar {
                    conectar();
                }
                tab_view.set_selected_page(&doc.page);
                refresh_tabs();
                let text = doc.editor.text();
                if preview_visible.get() {
                    // Otro documento del que el panel enseñaba: empieza por el
                    // principio (#265).
                    preview.show_new_document(&text);
                }
                rebuild_toc(&toc_list, &toc_lines, &text);
                doc
            })
        };

        // Inserta un fichero ya leído: deduplica por ruta canónica (D6/R5),
        // reutiliza la pestaña virgen si es la única y crea pestaña nueva en
        // cualquier otro caso.
        let open_loaded: Rc<dyn Fn(gio::File, String)> = {
            let conectar_documento = conectar_documento.clone();
            let documents = Rc::downgrade(&documents);
            let tab_view = tab_view.clone();
            let settings = settings.clone();
            let create_document = create_document.clone();
            let refresh_recents = refresh_recents.clone();
            let refresh_tabs = refresh_tabs.clone();
            Rc::new(move |file: gio::File, content: String| {
                let Some(docs) = documents.upgrade() else {
                    return;
                };
                let canon = crate::identidad::identidad(&file);
                let existing = docs
                    .borrow()
                    .iter()
                    .find(|d| {
                        d.current_file
                            .borrow()
                            .as_ref()
                            .is_some_and(|f| crate::identidad::identidad(f) == canon)
                    })
                    .cloned();
                if let Some(existing) = existing {
                    tab_view.set_selected_page(&existing.page);
                    return;
                }

                // Si solo hay una pestaña virgen (sin fichero, sin cambios y
                // vacía) se reutiliza en vez de abrir otra, como hace gedit.
                let pristine = {
                    let list = docs.borrow();
                    match list.as_slice() {
                        [d] if d.current_file.borrow().is_none()
                            && !d.is_modified.get()
                            && d.editor.text().is_empty() =>
                        {
                            Some(d.clone())
                        }
                        _ => None,
                    }
                };
                if let Some(doc) = pristine {
                    doc.editor.set_text(&content);
                    doc.editor.set_base_dir(base_dir_de(&file));
                    *doc.display_name.borrow_mut() = nombre_de(&file);
                    *doc.current_file.borrow_mut() = Some(file.clone());
                    doc.is_modified.set(false);
                    doc.external_change.set(false);
                    atar_monitor(&doc);
                    tab_view.set_selected_page(&doc.page);
                } else {
                    create_document(content, Some(file.clone()));
                }
                // El reciente se guarda como URI: así vale igual para un
                // fichero local y para uno remoto (#250).
                settings.push_recent_file(&file.uri());
                refresh_recents("");
                refresh_tabs();
                // Abrir no siempre cambia de pestaña: la primera, que nace
                // vacía, se reutiliza. Sin esto, arrancar Scribe con una nota
                // del vault no enseñaba sus backlinks hasta tocar otra
                // pestaña (#280).
                let conectar = conectar_documento.borrow().clone();
                if let Some(conectar) = conectar {
                    conectar();
                }
            })
        };

        let load_file: LoadFile = {
            let open_loaded = open_loaded.clone();
            let toast = toast.clone();
            let active_document = active_document.clone();
            let library_button = library_button.clone();
            Rc::new(move |file: &gio::File, posicion: Option<(u32, u32)>| {
                let open_loaded = open_loaded.clone();
                let toast = toast.clone();
                let active_document = active_document.clone();
                let library_button = library_button.clone();
                let file = file.clone();
                crate::guardado::leer_texto_async(&file.clone(), None, move |leido| match leido {
                    Ok(content) => {
                        open_loaded(file, content);
                        // A document that opens is a document to look at,
                        // also when it reuses the blank tab or is already
                        // open and no tab changes: the library steps aside.
                        library_button.set_active(false);
                        // `open_loaded` deja abierto el documento y lo
                        // selecciona, así que ya hay dónde poner el cursor.
                        if let Some((linea, columna)) = posicion {
                            if let Some(doc) = active_document() {
                                doc.editor.place_cursor_at(linea, columna);
                            }
                        }
                    }
                    Err(e) => toast(&gettext("Could not open: {e}").replace("{e}", &e.mensaje)),
                });
            })
        };

        let open_path_at: OpenPathAt = {
            let load_file = load_file.clone();
            Rc::new(move |file: &gio::File, line: u32, column: u32| {
                load_file(file, Some((line, column)));
            })
        };

        // ============================ MODO VAULT ==============================
        // Fase 2 de #271. El índice vive aquí, en la ventana, y se rellena
        // SOLO cuando el modo está encendido: con el modo apagado no se lee
        // ninguna carpeta, que es la condición con la que entró el modo.
        let vault_index: Rc<RefCell<Option<vault::Vault>>> = Rc::new(RefCell::new(None));
        // Ruta de cada fila pintada, por posición. La activación se atiende en
        // el ListBox y no en la fila: `AdwActionRow::activated` solo salta con
        // un widget activable detrás, y con un clic normal no se emitía.
        // Mismo patrón que la lista de contenidos.
        let vault_paths: Rc<RefCell<Vec<Option<PathBuf>>>> = Rc::new(RefCell::new(Vec::new()));

        // Carpeta del vault configurada, si hay y si se puede indexar. El
        // índice recorre el disco con `std::fs`, así que un vault sin ruta
        // local (un recurso remoto de gvfs) no se puede abrir: se trata como
        // «no hay vault» en vez de fingir que está vacío.
        let vault_root: Rc<dyn Fn() -> Option<PathBuf>> = {
            let settings = settings.clone();
            Rc::new(move || {
                let uri = settings.vault_uri();
                if uri.is_empty() {
                    return None;
                }
                gio::File::for_uri(&uri).path()
            })
        };

        // Pintar la lista y leer la carpeta son dos cosas distintas, y se
        // separan porque el filtro de la barra lateral repinta en cada tecla:
        // reindexar ahí haría un recorrido del disco por pulsación.
        let paint_vault: Rc<dyn Fn()> = {
            let settings = settings.clone();
            let vault_index = vault_index.clone();
            let vault_section = vault_section.clone();
            let vault_list = vault_list.clone();
            let vault_paths = vault_paths.clone();
            // El filtro se lee de la entrada y no llega como argumento: así no
            // hay dos ideas de lo que el usuario escribió, venga el repintado
            // de donde venga.
            let sidebar_filter = sidebar_filter.clone();
            let panel = panel.clone();
            let library_button = library_button.clone();
            let inspector_button = inspector_button.clone();
            Rc::new(move || {
                while let Some(child) = vault_list.first_child() {
                    vault_list.remove(&child);
                }
                vault_paths.borrow_mut().clear();

                let encendido = settings.vault_mode();
                library_button.set_visible(encendido);
                inspector_button.set_visible(encendido);
                if !encendido {
                    // Without a vault there is no library to be left in.
                    library_button.set_active(false);
                    inspector_button.set_active(false);
                    panel.hide();
                    vault_section.set_visible(false);
                    sidebar_filter.set_placeholder_text(Some(&gettext("Filter recents…")));
                    return;
                }

                vault_section.set_visible(true);
                // Con el vault encendido la entrada filtra las dos listas, y
                // el texto lo dice: prometer solo los recientes mientras se
                // recortan las notas confunde.
                sidebar_filter.set_placeholder_text(Some(&gettext("Filter notes and recents…")));
                panel.refresh(vault_index.borrow().as_ref(), &sidebar_filter.text());

                // Las filas que no son una nota (elegir carpeta, vault
                // vacío, sin resultados) también ocupan una posición, así que
                // entran en la lista de rutas sin ruta.
                let fila_suelta = |texto: &str, accion: Option<&str>| {
                    let row = adw::ActionRow::builder()
                        .title(texto)
                        .activatable(accion.is_some())
                        .build();
                    if let Some(accion) = accion {
                        // Esta sí es activable por acción, que GtkListBox
                        // dispara en la fila sin pasar por «activated».
                        row.set_action_name(Some(accion));
                        row.add_prefix(&gtk4::Image::from_icon_name("folder-open-symbolic"));
                    } else {
                        row.add_css_class("dim-label");
                    }
                    vault_paths.borrow_mut().push(None);
                    row
                };

                let guard = vault_index.borrow();
                let Some(index) = guard.as_ref() else {
                    // Encendido pero sin índice: o no hay carpeta elegida
                    // todavía, o la que hay no se pudo leer. La fila es el
                    // sitio donde elegir una.
                    vault_list.append(&fila_suelta(
                        &gettext("Choose a folder…"),
                        Some("win.open-vault"),
                    ));
                    return;
                };

                let needle = sidebar_filter.text().to_string();
                let mut shown: Vec<&vault::Note> = if needle.trim().is_empty() {
                    index.notes.iter().collect()
                } else {
                    index.filter(&needle)
                };
                // «Editadas hace poco» es un orden de esta misma lista y no
                // una lista aparte: la nota que buscas suele ser la última
                // que tocaste, y duplicarla en otra sección solo alarga la
                // barra lateral (#282). El filtro se respeta: ordenar no es
                // buscar.
                // The list follows the notebook chosen in the tree, so that
                // the sidebar and the library talk about the same notes.
                if let vault::panel::Scope::Notebook(rel) = panel.scope() {
                    shown.retain(|n| vault::tree::is_under(n.notebook(), &rel));
                }
                if settings.vault_sort_recent() {
                    shown.sort_by(|a, b| {
                        b.modified
                            .cmp(&a.modified)
                            .then_with(|| a.rel.to_lowercase().cmp(&b.rel.to_lowercase()))
                    });
                }

                if index.notes.is_empty() {
                    vault_list.append(&fila_suelta(&gettext("No notes in this vault"), None));
                } else if shown.is_empty() {
                    vault_list.append(&fila_suelta(&gettext("No results"), None));
                }
                // Icono y color por carpeta (#282): el vault que se reconoce
                // de un vistazo. Los valores salen de un fichero dentro del
                // propio vault, así que el índice ya los ha filtrado.
                install_folder_colors(index);
                for note in shown {
                    let row = adw::ActionRow::builder()
                        .title(note.display_name())
                        .subtitle(note.folder())
                        .activatable(true)
                        .build();
                    let folder = note.folder();
                    if !folder.is_empty() {
                        let style = index.styles.get(folder);
                        let icon = gtk4::Image::from_icon_name(&style.icon);
                        icon.add_css_class(&folder_css_class(folder));
                        row.add_prefix(&icon);
                    }
                    vault_paths.borrow_mut().push(Some(note.path.clone()));
                    vault_list.append(&row);
                }
            })
        };

        // Relee la carpeta y repinta. Con el modo apagado suelta el índice y
        // no toca el disco, que es la condición con la que entró el modo.
        // Relee la carpeta. Con el modo apagado suelta el índice y no toca el
        // disco, que es la condición con la que entró el modo.
        let rescan_vault: Rc<dyn Fn()> = {
            let settings = settings.clone();
            let vault_index = vault_index.clone();
            let vault_root = vault_root.clone();
            Rc::new(move || {
                let index = if settings.vault_mode() {
                    match vault_root().map(vault::Vault::scan) {
                        Some(Ok(index)) => Some(index),
                        Some(Err(e)) => {
                            eprintln!("scribe: no se pudo leer el vault: {e}");
                            None
                        }
                        None => None,
                    }
                } else {
                    None
                };
                *vault_index.borrow_mut() = index;
            })
        };

        // Repinta los documentos abiertos. Hace falta cuando cambia lo que
        // resuelve un `[[enlace]]`: crear una nota no toca el texto de la
        // nota que enlazaba a ella, pero sí cambia su color (#278).
        let repaint_editors: Rc<dyn Fn()> = {
            let documents = Rc::downgrade(&documents);
            Rc::new(move || {
                if let Some(docs) = documents.upgrade() {
                    for doc in docs.borrow().iter() {
                        doc.editor.refresh();
                    }
                }
            })
        };

        // Seguir un `[[enlace]]`: abre la nota, y si no existe la crea. Ese es
        // el motivo de tener wikilinks: se escribe el enlace primero y la nota
        // después. La nota nueva cambia el índice, así que se reindexa y se
        // repinta antes de abrirla.
        let follow_wikilink: Rc<dyn Fn(&str)> = {
            let vault_index = vault_index.clone();
            let rescan_vault = rescan_vault.clone();
            let paint_vault = paint_vault.clone();
            let repaint_editors = repaint_editors.clone();
            let open_path_at = open_path_at.clone();
            let toast = toast.clone();
            Rc::new(move |target: &str| {
                // El índice se suelta antes de reindexar: `rescan_vault` lo
                // reemplaza y tenerlo prestado aquí sería un panic.
                let resultado = {
                    let guard = vault_index.borrow();
                    let Some(index) = guard.as_ref() else {
                        return;
                    };
                    let existia = index.resolve(target).is_some();
                    index.open_or_create(target).map(|path| (path, existia))
                };
                match resultado {
                    Ok((path, existia)) => {
                        if !existia {
                            rescan_vault();
                            paint_vault();
                            repaint_editors();
                        }
                        open_path_at(&gio::File::for_path(&path), 1, 1);
                    }
                    Err(e) => toast(&format!(
                        "{}: {e}",
                        gettext("The note could not be created")
                    )),
                }
            })
        };

        // Conecta cada documento abierto con el vault, o lo desconecta con el
        // modo apagado. El editor no sabe nada de vaults: recibe cómo se
        // resuelve un destino y qué hacer al seguirlo.
        let apply_vault_links: Rc<dyn Fn()> = {
            let settings = settings.clone();
            let documents = Rc::downgrade(&documents);
            let vault_index = vault_index.clone();
            let follow_wikilink = follow_wikilink.clone();
            // Consulta el índice vivo, así que sigue valiendo después de
            // reindexar y no hay que rearmar el puente por eso.
            let resolves: Rc<dyn Fn(&str) -> bool> = {
                let vault_index = vault_index.clone();
                Rc::new(move |target: &str| {
                    vault_index
                        .borrow()
                        .as_ref()
                        .is_some_and(|index| index.resolve(target).is_some())
                })
            };
            Rc::new(move || {
                let Some(docs) = documents.upgrade() else {
                    return;
                };
                // Sin carpeta legible no hay con qué resolver, así que los
                // enlaces se quedan como texto en vez de salir todos rotos.
                let activo = settings.vault_mode() && vault_index.borrow().is_some();
                for doc in docs.borrow().iter() {
                    let links = activo.then(|| VaultLinks {
                        resolves: resolves.clone(),
                        follow: follow_wikilink.clone(),
                    });
                    doc.editor.set_vault_links(links);
                }
            })
        };

        // Backlinks de la nota activa (#280). Se pinta desde el índice, que
        // es de la última lectura del disco: lo que se acaba de teclear no
        // está ahí todavía, y por eso la sección se refresca al guardar.
        let backlinks_targets: Rc<RefCell<Vec<(PathBuf, u32)>>> = Rc::new(RefCell::new(Vec::new()));
        let paint_backlinks: Rc<dyn Fn()> = {
            let settings = settings.clone();
            let vault_index = vault_index.clone();
            let active_document = active_document.clone();
            let backlinks_section = backlinks_section.clone();
            let backlinks_list = backlinks_list.clone();
            let backlinks_targets = backlinks_targets.clone();
            let panel = panel.clone();
            Rc::new(move || {
                while let Some(child) = backlinks_list.first_child() {
                    backlinks_list.remove(&child);
                }
                backlinks_targets.borrow_mut().clear();
                // The inspector is about the same note as the backlinks, and
                // changes on the same occasions.
                panel.set_active_note(
                    active_document()
                        .and_then(|d| d.fichero())
                        .and_then(|f| f.path())
                        .as_deref(),
                );

                let ocultar = || backlinks_section.set_visible(false);
                if !settings.vault_mode() {
                    ocultar();
                    return;
                }
                let guard = vault_index.borrow();
                let Some(index) = guard.as_ref() else {
                    ocultar();
                    return;
                };
                // Un documento que no es una nota de este vault no tiene
                // backlinks por definición: la sección se calla entera en vez
                // de enseñar un encabezado vacío.
                let Some(nota) = active_document()
                    .and_then(|doc| doc.fichero())
                    .and_then(|file| file.path())
                    .and_then(|path| index.note_at(&path))
                else {
                    ocultar();
                    return;
                };

                backlinks_section.set_visible(true);

                let refs = index.backlinks(&nota.rel);
                if refs.is_empty() {
                    // Que una nota no tenga backlinks es información, no un
                    // error: se dice, en vez de dejar un hueco mudo.
                    let row = adw::ActionRow::builder()
                        .title(gettext("No notes link here"))
                        .build();
                    row.add_css_class("dim-label");
                    backlinks_list.append(&row);
                    return;
                }
                for (origen, link) in refs {
                    let row = adw::ActionRow::builder()
                        .title(origen.display_name())
                        // La línea entera como contexto: ver desde dónde
                        // enlaza evita abrir la nota para averiguarlo.
                        .subtitle(&link.context)
                        .activatable(true)
                        .build();
                    backlinks_targets
                        .borrow_mut()
                        .push((origen.path.clone(), link.line as u32));
                    backlinks_list.append(&row);
                }
            })
        };

        // Una nota acaba de llegar al disco. El índice se pone al día leyendo
        // SOLO ese fichero: reescanear la carpeta entera en cada guardado
        // (y el autoguardado es frecuente) sería recorrer el vault cada pocos
        // segundos. Lo que se repinta depende de lo que haya cambiado, que es
        // la diferencia entre un panel que se actualiza y uno que repinta la
        // barra lateral mientras escribes (#280).
        let note_saved: Rc<dyn Fn(&gio::File)> = {
            let settings = settings.clone();
            let vault_index = vault_index.clone();
            let paint_vault = paint_vault.clone();
            let paint_backlinks = paint_backlinks.clone();
            let repaint_editors = repaint_editors.clone();
            Rc::new(move |file: &gio::File| {
                if !settings.vault_mode() {
                    return;
                }
                let Some(path) = file.path() else {
                    return;
                };
                let (cambio, antes, despues) = {
                    let mut guard = vault_index.borrow_mut();
                    let Some(index) = guard.as_mut() else {
                        return;
                    };
                    let antes = (
                        index.notes.len(),
                        index.note_at(&path).map(|n| n.display_name().to_string()),
                    );
                    let cambio = index.refresh_note(&path);
                    let despues = (
                        index.notes.len(),
                        index.note_at(&path).map(|n| n.display_name().to_string()),
                    );
                    (cambio, antes, despues)
                };
                if !cambio {
                    return;
                }
                // Los backlinks dependen de los enlaces que acaban de
                // guardarse, así que se repintan siempre; son pocas filas.
                paint_backlinks();
                if antes != despues {
                    paint_vault();
                }
                // Que un wikilink resuelva o no solo cambia si aparece o
                // desaparece una nota; editar el cuerpo de otra no mueve
                // ningún color, y repintar los editores en cada guardado se
                // notaría al escribir.
                if antes.0 != despues.0 {
                    repaint_editors();
                }
            })
        };

        // Lo que hay que rehacer cuando aparece o cambia un documento: darle
        // el puente del vault y repintar los backlinks, que son los de la
        // nota activa (#278, #280).
        *conectar_documento.borrow_mut() = Some(Rc::new({
            let apply_vault_links = apply_vault_links.clone();
            let paint_backlinks = paint_backlinks.clone();
            move || {
                apply_vault_links();
                paint_backlinks();
            }
        }));

        // The menu and the actions of the vault follow the mode (#293), and
        // they are built further down. The slot lets a refresh bring them
        // along: the mode can change from the settings without going through
        // the switch, and an order that stays disabled after that is an order
        // that does nothing when pressed.
        let seguir_modo: SeguirModo = Rc::new(RefCell::new(None));
        let refresh_vault: Rc<dyn Fn()> = {
            let rescan_vault = rescan_vault.clone();
            let paint_vault = paint_vault.clone();
            let apply_vault_links = apply_vault_links.clone();
            let paint_backlinks = paint_backlinks.clone();
            let seguir_modo = seguir_modo.clone();
            let settings = settings.clone();
            Rc::new(move || {
                let seguir = seguir_modo.borrow().clone();
                if let Some(seguir) = seguir {
                    seguir(settings.vault_mode());
                }
                rescan_vault();
                paint_vault();
                apply_vault_links();
                paint_backlinks();
            })
        };

        // What the panel asks of the window. The closures hold the window's
        // pieces weakly where the window holds the panel, which is all of
        // them but the toast.
        panel.set_hooks(vault::panel::Hooks {
            open: {
                let open_path_at = open_path_at.clone();
                Rc::new(move |path: &Path| open_path_at(&gio::File::for_path(path), 1, 1))
            },
            rescan: {
                let refresh_vault = Rc::downgrade(&refresh_vault);
                Rc::new(move || {
                    if let Some(refresh_vault) = refresh_vault.upgrade() {
                        refresh_vault();
                    }
                })
            },
            repaint: {
                let paint_vault = Rc::downgrade(&paint_vault);
                Rc::new(move || {
                    if let Some(paint_vault) = paint_vault.upgrade() {
                        paint_vault();
                    }
                })
            },
            switch_to: {
                let settings = settings.clone();
                let refresh_vault = Rc::downgrade(&refresh_vault);
                Rc::new(move |root: &Path| {
                    settings.set_vault_uri(&gio::File::for_path(root).uri());
                    if let Some(refresh_vault) = refresh_vault.upgrade() {
                        refresh_vault();
                    }
                })
            },
            add_vault: {
                let window = window.downgrade();
                Rc::new(move || {
                    if let Some(window) = window.upgrade() {
                        gtk4::prelude::ActionGroupExt::activate_action(&window, "open-vault", None);
                    }
                })
            },
            show_library: {
                let library_button = library_button.downgrade();
                Rc::new(move |show: bool| {
                    if let Some(button) = library_button.upgrade() {
                        button.set_active(show);
                    }
                })
            },
            // A note moved to another notebook while it is open: the tab
            // keeps its text and its undo history and follows the file,
            // which is what "Save As" does with a new name.
            relocate: {
                let documents = Rc::downgrade(&documents);
                let refresh_tabs = Rc::downgrade(&refresh_tabs);
                Rc::new(move |old: &Path, new: &Path| {
                    let Some(docs) = documents.upgrade() else {
                        return;
                    };
                    for doc in docs.borrow().iter() {
                        if doc.fichero().and_then(|f| f.path()).as_deref() == Some(old) {
                            let file = gio::File::for_path(new);
                            doc.editor.set_base_dir(base_dir_de(&file));
                            *doc.current_file.borrow_mut() = Some(file);
                            atar_monitor(doc);
                        }
                    }
                    if let Some(refresh_tabs) = refresh_tabs.upgrade() {
                        refresh_tabs();
                    }
                })
            },
            // A note on its way to the bin: its tab goes first, unless it
            // holds text that is not on disk, and then the note stays.
            release: {
                let documents = Rc::downgrade(&documents);
                let tab_view = tab_view.downgrade();
                Rc::new(move |path: &Path| {
                    let (Some(docs), Some(tab_view)) = (documents.upgrade(), tab_view.upgrade())
                    else {
                        return true;
                    };
                    let abierto = docs
                        .borrow()
                        .iter()
                        .find(|d| d.fichero().and_then(|f| f.path()).as_deref() == Some(path))
                        .cloned();
                    match abierto {
                        None => true,
                        Some(doc) if doc.is_modified.get() => false,
                        Some(doc) => {
                            tab_view.close_page(&doc.page);
                            true
                        }
                    }
                })
            },
            toast: toast.clone(),
        });
        // Scribe Vault opens the vault that was open last time. The list of
        // vaults is where that is written down; the setting only carries it
        // to the code that reads the folder.
        if crate::settings::edicion() == Edicion::Vault {
            if let Some(root) = panel.remembered_root() {
                let uri = gio::File::for_path(&root).uri();
                if settings.vault_uri() != uri.as_str() {
                    settings.set_vault_uri(&uri);
                }
            }
        }
        refresh_vault();

        // Abre texto (stdin) como documento sin título, marcado sin guardar
        // para que «Guardar» abra «Guardar como». Reutiliza la pestaña virgen
        // si es la única, igual que `open_loaded`.
        let open_untitled: Rc<dyn Fn(String)> = {
            let documents = Rc::downgrade(&documents);
            let tab_view = tab_view.clone();
            let create_document = create_document.clone();
            let refresh_tabs = refresh_tabs.clone();
            Rc::new(move |texto: String| {
                let Some(docs) = documents.upgrade() else {
                    return;
                };
                let pristine = {
                    let list = docs.borrow();
                    match list.as_slice() {
                        [d] if d.current_file.borrow().is_none()
                            && !d.is_modified.get()
                            && d.editor.text().is_empty() =>
                        {
                            Some(d.clone())
                        }
                        _ => None,
                    }
                };
                if let Some(doc) = pristine {
                    doc.editor.set_text(&texto);
                    doc.is_modified.set(true);
                    tab_view.set_selected_page(&doc.page);
                } else {
                    let doc = create_document(texto, None);
                    doc.is_modified.set(true);
                }
                refresh_tabs();
            })
        };

        // Abre un snapshot recuperado (issue #23): el texto se abre como
        // documento sin título, vinculado a su ruta original si la tenía,
        // pero MARCADO modificado para forzar una decisión consciente del
        // usuario (guardar o descartar). Reutiliza la pestaña virgen si es
        // la única, igual que `open_untitled`.
        let open_recovered: Rc<dyn Fn(String, Option<gio::File>)> = {
            let documents = Rc::downgrade(&documents);
            let tab_view = tab_view.clone();
            let create_document = create_document.clone();
            let refresh_tabs = refresh_tabs.clone();
            Rc::new(move |texto: String, fichero: Option<gio::File>| {
                let Some(docs) = documents.upgrade() else {
                    return;
                };
                let pristine = {
                    let list = docs.borrow();
                    match list.as_slice() {
                        [d] if d.current_file.borrow().is_none()
                            && !d.is_modified.get()
                            && d.editor.text().is_empty() =>
                        {
                            Some(d.clone())
                        }
                        _ => None,
                    }
                };
                let doc = if let Some(doc) = pristine {
                    doc.editor.set_text(&texto);
                    doc.editor
                        .set_base_dir(fichero.as_ref().and_then(base_dir_de));
                    *doc.display_name.borrow_mut() = match &fichero {
                        Some(f) => nombre_de(f),
                        None => gettext("Untitled"),
                    };
                    *doc.current_file.borrow_mut() = fichero.clone();
                    atar_monitor(&doc);
                    tab_view.set_selected_page(&doc.page);
                    doc
                } else {
                    create_document(texto, fichero.clone())
                };
                doc.is_modified.set(true);
                // Snapshot nuevo YA, no cuando venza el debounce de edición
                // (issue #256). Quien recupera borra a continuación los
                // snapshots del proceso muerto, así que entre la recuperación
                // y la primera escritura no hay copia de nada; y el documento
                // que nace en `create_document` no la tendría nunca, porque
                // ahí el texto se fija antes de cablear `connect_changed` y el
                // handler que programa el snapshot no llega a dispararse.
                doc.escribir_snapshot();
                refresh_tabs();
            })
        };

        let new_document: NewDocument = {
            let create_document = create_document.clone();
            Rc::new(move || {
                create_document(String::new(), None);
            })
        };

        // Remata el cierre de una pestaña pedido con close_page: confirma o
        // aborta, limpia la lista de documentos y aplica D5 (al cerrar la
        // última pestaña se abre una en blanco; la ventana solo se cierra
        // por cierre de ventana).
        let finish_close: FinishCloseFn = {
            let documents = Rc::downgrade(&documents);
            // Debil: este closure lo captura la senal close-page del propio
            // TabView; en fuerte seria un ciclo (R3).
            let tab_view = tab_view.downgrade();
            let create_document = create_document.clone();
            Rc::new(move |page, confirm| {
                let Some(tab_view) = tab_view.upgrade() else {
                    return;
                };
                tab_view.close_page_finish(page, confirm);
                if !confirm {
                    return;
                }
                if let Some(docs) = documents.upgrade() {
                    if let Some(cerrado) = docs.borrow().iter().find(|d| d.page == *page).cloned() {
                        cerrado.cancelar_monitor();
                        // Al cerrar (o descartar) la pestaña se borra su
                        // snapshot de recuperación (issue #23).
                        cerrado.borrar_snapshot();
                    }
                    docs.borrow_mut().retain(|d| d.page != *page);
                }
                if tab_view.n_pages() == 0 {
                    create_document(String::new(), None);
                }
            })
        };

        // ============================== ACCIONES ===============================
        let action_open = gio::SimpleAction::new("open", None);
        let action_save = gio::SimpleAction::new("save", None);
        let action_save_as = gio::SimpleAction::new("save-as", None);
        let action_preferences = gio::SimpleAction::new("preferences", None);
        let action_about = gio::SimpleAction::new("about", None);
        let action_new_document = gio::SimpleAction::new("new-document", None);
        let action_open_recent =
            gio::SimpleAction::new("open-recent", Some(glib::VariantTy::STRING));
        let action_zoom_in = gio::SimpleAction::new("zoom-in", None);
        let action_zoom_out = gio::SimpleAction::new("zoom-out", None);
        let action_zoom_reset = gio::SimpleAction::new("zoom-reset", None);
        let action_bold = gio::SimpleAction::new("bold", None);
        let action_italic = gio::SimpleAction::new("italic", None);
        let action_code = gio::SimpleAction::new("code", None);
        let action_format_tables = gio::SimpleAction::new("format-tables", None);
        let action_close_fences = gio::SimpleAction::new("close-fences", None);
        let action_close_tab = gio::SimpleAction::new("close-tab", None);
        let action_tab_next = gio::SimpleAction::new("tab-next", None);
        let action_tab_prev = gio::SimpleAction::new("tab-prev", None);
        let action_reload = gio::SimpleAction::new("reload", None);
        let action_export_pdf = gio::SimpleAction::new("export-pdf", None);
        let action_preview_pdf = gio::SimpleAction::new("preview-pdf", None);
        let action_find = gio::SimpleAction::new("find", None);
        let action_find_next = gio::SimpleAction::new("find-next", None);
        let action_find_prev = gio::SimpleAction::new("find-prev", None);
        let action_find_replace = gio::SimpleAction::new("toggle-replace", None);
        // Estilos: una sola acción con estado de cadena («system»/«light»/
        // «dark»), para que GTK pinte los tres ítems como excluyentes.
        let action_color_scheme = gio::SimpleAction::new_stateful(
            "color-scheme",
            Some(glib::VariantTy::STRING),
            &settings.color_scheme_nick().to_variant(),
        );

        // Las alternancias son con estado, para que el menú muestre la marca.
        let action_sidebar = gio::SimpleAction::new_stateful(
            "toggle-sidebar",
            None,
            &settings.show_sidebar().to_variant(),
        );
        let action_preview = gio::SimpleAction::new_stateful(
            "toggle-preview",
            None,
            &settings.show_preview().to_variant(),
        );
        // Modo lectura (#269): el panel renderizado solo, con el editor
        // quitado de en medio. Acción propia y no un tercer estado de
        // «toggle-preview»: una alternancia con estado sale marcada en el
        // menú, y una de tres estados ya no puede. No se guarda en los
        // ajustes a propósito: es un modo del momento, no una preferencia, y
        // abrir Scribe sin poder escribir sería desconcertante.
        let action_reading =
            gio::SimpleAction::new_stateful("reading-mode", None, &false.to_variant());
        // La salida por Escape. Nace deshabilitada: fuera del modo lectura la
        // tecla no es nuestra.
        let action_exit_reading = gio::SimpleAction::new("exit-reading", None);
        action_exit_reading.set_enabled(false);
        // Scroll sincronizado (#270). Con estado, como las demás alternancias,
        // para que el menú enseñe la marca.
        let action_sync_scroll = gio::SimpleAction::new_stateful(
            "sync-scroll",
            None,
            &settings.sync_scroll().to_variant(),
        );
        let action_focus = gio::SimpleAction::new_stateful(
            "focus-mode",
            None,
            &settings.focus_mode().to_variant(),
        );
        let action_typewriter = gio::SimpleAction::new_stateful(
            "typewriter-mode",
            None,
            &settings.typewriter_mode().to_variant(),
        );
        // Modo vault (#274): con estado, como las demás alternancias, para
        // que el menú enseñe la marca cuando está encendido.
        let action_vault = gio::SimpleAction::new_stateful(
            "toggle-vault",
            None,
            &settings.vault_mode().to_variant(),
        );
        let action_open_vault = gio::SimpleAction::new("open-vault", None);
        // Scribe has no vault to switch on or to open (#305), and in Scribe
        // Vault it is not something that switches off. A disabled action
        // does not take its key either.
        action_vault.set_enabled(crate::settings::edicion() == Edicion::Suelta);
        action_open_vault.set_enabled(crate::settings::edicion() != Edicion::Scribe);
        // Seguir el `[[wikilink]]` del cursor (#278): el equivalente de
        // teclado del Ctrl+clic, para quien escribe sin soltar las manos.
        let action_follow_link = gio::SimpleAction::new("follow-link", None);
        // Navegación del vault (#282). Hoy y la bandeja escriben en el disco
        // al pulsarlas, como el enlace roto de #278: un botón de nota diaria
        // que no deja nada hasta que te acuerdes de guardar no es una nota
        // diaria. El orden es una alternancia con estado, para que el botón
        // salga hundido y la entrada del menú marcada.
        // Informe de enlaces que no llevan a ninguna parte (#284).
        let action_vault_unresolved = gio::SimpleAction::new("vault-unresolved", None);
        let action_vault_today = gio::SimpleAction::new("vault-today", None);
        let action_vault_inbox = gio::SimpleAction::new("vault-inbox", None);
        let action_vault_sort = gio::SimpleAction::new_stateful(
            "vault-sort-recent",
            None,
            &settings.vault_sort_recent().to_variant(),
        );

        for a in [
            &action_open,
            &action_save,
            &action_save_as,
            &action_preferences,
            &action_about,
            &action_new_document,
            &action_zoom_in,
            &action_zoom_out,
            &action_zoom_reset,
            &action_bold,
            &action_italic,
            &action_code,
            &action_format_tables,
            &action_close_fences,
            &action_close_tab,
            &action_tab_next,
            &action_tab_prev,
            &action_reload,
            &action_export_pdf,
            &action_preview_pdf,
            &action_find,
            &action_find_next,
            &action_find_prev,
            &action_find_replace,
        ] {
            window.add_action(a);
        }
        window.add_action(&action_open_recent);
        window.add_action(&action_color_scheme);
        window.add_action(&action_sidebar);
        window.add_action(&action_preview);
        window.add_action(&action_reading);
        window.add_action(&action_exit_reading);
        window.add_action(&action_sync_scroll);
        window.add_action(&action_focus);
        window.add_action(&action_typewriter);
        window.add_action(&action_vault);
        window.add_action(&action_open_vault);
        window.add_action(&action_vault_unresolved);
        window.add_action(&action_follow_link);
        window.add_action(&action_vault_today);
        window.add_action(&action_vault_inbox);
        window.add_action(&action_vault_sort);

        // Las órdenes del vault entran y salen con el modo (#293). Además de
        // irse del menú se deshabilitan, porque algunas tienen atajo: con el
        // modo apagado un atajo del vault no debe hacer nada, ni siquiera
        // avisar de que no hay vault.
        let aplicar_modo_vault: Rc<dyn Fn(bool)> = {
            let menu_vault = menu_vault.clone();
            let dependientes = [
                action_vault_today.clone(),
                action_vault_inbox.clone(),
                action_vault_unresolved.clone(),
                action_vault_sort.clone(),
            ];
            Rc::new(move |encendido: bool| {
                menu_vault.mostrar_vault(encendido);
                for accion in &dependientes {
                    accion.set_enabled(encendido);
                }
            })
        };
        aplicar_modo_vault(settings.vault_mode());
        *seguir_modo.borrow_mut() = Some(aplicar_modo_vault.clone());

        {
            // Sin vault conectado o sin enlace bajo el cursor no hace nada:
            // el atajo no es de edición, así que callar es mejor que avisar.
            let active_document = active_document.clone();
            action_follow_link.connect_activate(move |_, _| {
                if let Some(doc) = active_document() {
                    if let Some(target) = doc.editor.wikilink_at_cursor() {
                        doc.editor.follow_vault_link(&target);
                    }
                }
            });
        }

        {
            // Hoy y la bandeja (#282). Las dos escriben una nota y la abren,
            // así que comparten el mismo remate: reindexar para que entre en
            // la lista y abrirla por el camino de siempre.
            let abrir_nota_nueva: Rc<dyn Fn(std::io::Result<PathBuf>)> = {
                let refresh_vault = refresh_vault.clone();
                let open_path_at = open_path_at.clone();
                let toast = toast.clone();
                Rc::new(move |hecho: std::io::Result<PathBuf>| match hecho {
                    Ok(path) => {
                        refresh_vault();
                        open_path_at(&gio::File::for_path(&path), 1, 1);
                    }
                    // Escribir puede fallar (permisos, disco lleno): callar
                    // dejaría al usuario esperando una nota que no llegó.
                    // Misma cadena que al seguir un enlace roto (#278): es
                    // el mismo fallo y no hay por qué traducirlo dos veces.
                    Err(e) => toast(&format!(
                        "{}: {e}",
                        gettext("The note could not be created")
                    )),
                })
            };
            // Sin vault no hay dónde crearla, y el botón solo se ve con el
            // modo encendido, así que esto solo salta por el atajo o el menú.
            let sin_vault = {
                let toast = toast.clone();
                move || toast(&gettext("Open a folder as a vault first"))
            };

            {
                let vault_index = vault_index.clone();
                let abrir = abrir_nota_nueva.clone();
                let sin_vault = sin_vault.clone();
                action_vault_today.connect_activate(move |_, _| {
                    // El índice se suelta antes de abrir: `refresh_vault` lo
                    // vuelve a tomar prestado.
                    let hecho = vault_index
                        .borrow()
                        .as_ref()
                        .map(|index| index.open_or_create_daily(&vault::today_stamp()));
                    match hecho {
                        Some(hecho) => abrir(hecho),
                        None => sin_vault(),
                    }
                });
            }
            {
                let vault_index = vault_index.clone();
                let abrir = abrir_nota_nueva.clone();
                let sin_vault = sin_vault.clone();
                action_vault_inbox.connect_activate(move |_, _| {
                    // «Note» no se traduce, como «Inbox» y «Journal»: es un
                    // nombre de fichero, y traducirlo haría que el mismo
                    // vault criase notas distintas según el idioma de quien
                    // lo abre. Si ya existe, el índice le pone un número.
                    let hecho = vault_index
                        .borrow()
                        .as_ref()
                        .map(|index| index.create_in_inbox("Note"));
                    match hecho {
                        Some(hecho) => abrir(hecho),
                        None => sin_vault(),
                    }
                });
            }
            {
                // El informe de enlaces que no llevan a ninguna parte (#284).
                // Se saca del índice que ya hay en memoria, sin releer el
                // disco: lo mantiene al día el guardado de cada nota (#280).
                let vault_index = vault_index.clone();
                let follow_wikilink = follow_wikilink.clone();
                let open_path_at = open_path_at.clone();
                let sin_vault = sin_vault.clone();
                let window_debil = window.downgrade();
                action_vault_unresolved.connect_activate(move |_, _| {
                    let Some(window) = window_debil.upgrade() else {
                        return;
                    };
                    // El informe se copia a datos propios antes de abrir el
                    // diálogo: crear una nota desde él reindexa el vault, y
                    // el diálogo no puede quedarse prestando el índice que se
                    // va a reemplazar.
                    let rotos = {
                        let guard = vault_index.borrow();
                        let Some(index) = guard.as_ref() else {
                            drop(guard);
                            sin_vault();
                            return;
                        };
                        index
                            .unresolved_by_target()
                            .into_iter()
                            .map(|(destino, apariciones)| vault_report::Roto {
                                destino,
                                apariciones: apariciones
                                    .into_iter()
                                    .map(|(nota, enlace)| vault_report::Aparicion {
                                        nota: nota.rel.clone(),
                                        path: nota.path.clone(),
                                        linea: enlace.line,
                                        contexto: enlace.context.clone(),
                                    })
                                    .collect(),
                            })
                            .collect()
                    };
                    let abrir_en_linea: vault_report::AbrirEnLinea = {
                        let open_path_at = open_path_at.clone();
                        Rc::new(move |path: &std::path::Path, linea: u32| {
                            open_path_at(&gio::File::for_path(path), linea, 1);
                        })
                    };
                    vault_report::present(&window, rotos, follow_wikilink.clone(), abrir_en_linea);
                });
            }
        }
        {
            // El orden de la lista, con estado para que el botón salga
            // hundido y la entrada del menú marcada (#282).
            let settings = settings.clone();
            let paint_vault = paint_vault.clone();
            action_vault_sort.connect_activate(move |action, _| {
                let next = !settings.vault_sort_recent();
                settings.set_vault_sort_recent(next);
                action.set_state(&next.to_variant());
                paint_vault();
            });
        }

        // ---- formato: siempre sobre la pestaña activa, resuelta al vuelo ----
        for (action, marker) in [
            (&action_bold, "**"),
            (&action_italic, "*"),
            (&action_code, "`"),
        ] {
            let active_document = active_document.clone();
            action.connect_activate(move |_, _| {
                if let Some(doc) = active_document() {
                    doc.editor.wrap_selection(marker);
                }
            });
        }

        {
            let active_document = active_document.clone();
            let toast = toast.clone();
            action_format_tables.connect_activate(move |_, _| {
                let Some(doc) = active_document() else {
                    return;
                };
                if doc.editor.format_tables() {
                    toast("Tablas alineadas");
                } else {
                    toast("No hay tablas que alinear");
                }
            });
        }
        {
            let active_document = active_document.clone();
            let toast = toast.clone();
            action_close_fences.connect_activate(move |_, _| {
                let Some(doc) = active_document() else {
                    return;
                };
                if doc.editor.close_unclosed_fences() {
                    toast(&gettext("Code fences closed"));
                } else {
                    toast(&gettext("No unclosed fences"));
                }
            });
        }

        // ---- pestañas ----
        {
            let tab_view = tab_view.clone();
            action_close_tab.connect_activate(move |_, _| {
                if let Some(page) = tab_view.selected_page() {
                    // close_page dispara la señal close-page, donde se
                    // confirma o se veta según haya cambios.
                    tab_view.close_page(&page);
                }
            });
        }
        {
            let tab_view = tab_view.clone();
            action_tab_next.connect_activate(move |_, _| {
                tab_view.select_next_page();
            });
        }
        {
            let tab_view = tab_view.clone();
            action_tab_prev.connect_activate(move |_, _| {
                tab_view.select_previous_page();
            });
        }

        // ---- recarga manual (F5) ----
        {
            let manual_reload = manual_reload.clone();
            action_reload.connect_activate(move |_, _| {
                manual_reload();
            });
        }

        // ---- exportar a PDF y previsualizar ----
        let lanzar_pdf: Rc<dyn Fn(bool)> = {
            let active_document = active_document.clone();
            let window = window.downgrade();
            let settings = settings.clone();
            Rc::new(move |previsualizar: bool| {
                let Some(window) = window.upgrade() else {
                    return;
                };
                let Some(doc) = active_document() else {
                    return;
                };
                let config = export_pdf::ExportConfig::desde_settings(&settings);
                let texto = doc.editor.text();
                let titulo = doc.display_name.borrow().clone();
                let oscuro = adw::StyleManager::default().is_dark();
                if previsualizar {
                    export_pdf::previsualizar(&window, &config, &texto, &titulo, oscuro);
                } else {
                    export_pdf::exportar(&window, &config, &texto, &titulo, oscuro);
                }
            })
        };
        {
            let lanzar_pdf = lanzar_pdf.clone();
            action_export_pdf.connect_activate(move |_, _| lanzar_pdf(false));
        }
        {
            let lanzar_pdf = lanzar_pdf.clone();
            action_preview_pdf.connect_activate(move |_, _| lanzar_pdf(true));
        }

        {
            // Débil: la ventana posee sus acciones; una captura fuerte aquí
            // sería un ciclo ventana↔acción.
            let window_clone = window.downgrade();
            let settings = settings.clone();
            let apply_settings = apply_settings.clone();
            action_preferences.connect_activate(move |_, _| {
                let Some(window_clone) = window_clone.upgrade() else {
                    return;
                };
                // Preferencias ya no toca ningún modo de vista (#295), así
                // que aplicar los ajustes es todo lo que hay que hacer al
                // cambiar algo: antes había que devolver a su sitio el estado
                // de las alternancias que vivían en los dos lados.
                preferences::present(&window_clone, &settings, apply_settings.clone());
            });
        }

        // ---- zoom ----
        for (action, delta) in [(&action_zoom_in, 1i32), (&action_zoom_out, -1)] {
            let settings = settings.clone();
            let apply_settings = apply_settings.clone();
            action.connect_activate(move |_, _| {
                settings.set_font_size((settings.font_size() + delta).clamp(9, 40));
                apply_settings();
            });
        }
        {
            let settings = settings.clone();
            let apply_settings = apply_settings.clone();
            action_zoom_reset.connect_activate(move |_, _| {
                settings.set_font_size(16);
                apply_settings();
            });
        }

        // ---- documentos nuevos ----
        {
            let new_document = new_document.clone();
            action_new_document.connect_activate(move |_, _| {
                new_document();
            });
        }
        {
            let load_file = load_file.clone();
            action_open_recent.connect_activate(move |_, param| {
                if let Some(entrada) = param.and_then(|p| p.str()) {
                    // La lista guardaba rutas y ahora guarda URIs:
                    // `for_commandline_arg` entiende las dos, así que los
                    // recientes de antes de #250 siguen abriéndose.
                    load_file(&gio::File::for_commandline_arg(entrada), None);
                }
            });
        }

        // ---- abrir / guardar ----
        {
            // Débil: véase action_preferences.
            let window = window.downgrade();
            let file_manager = file_manager.clone();
            let open_loaded = open_loaded.clone();
            let toast = toast.clone();
            action_open.connect_activate(move |_, _| {
                let Some(window) = window.upgrade() else {
                    return;
                };
                let open_loaded = open_loaded.clone();
                let toast = toast.clone();
                file_manager.open(&window, move |outcome| match outcome {
                    OpenOutcome::Ok((path, content)) => open_loaded(path, content),
                    OpenOutcome::Error(e) => toast(&e),
                    OpenOutcome::Cancelled => {}
                });
            });
        }

        let make_save = |force_dialog: bool| {
            // Débil: véase action_preferences.
            let window = window.downgrade();
            let file_manager = file_manager.clone();
            let active_document = active_document.clone();
            let documents = Rc::downgrade(&documents);
            let tab_view = tab_view.downgrade();
            let settings = settings.clone();
            let refresh_recents = refresh_recents.clone();
            let refresh_tabs = refresh_tabs.clone();
            let toast = toast.clone();
            let note_saved = note_saved.clone();
            move |_: &gio::SimpleAction, _: Option<&glib::Variant>| {
                let Some(window) = window.upgrade() else {
                    return;
                };
                // D10/R7: el documento se resuelve en cada activación.
                let Some(doc) = active_document() else {
                    return;
                };
                let content = doc.editor.text();
                let mut path = if force_dialog { None } else { doc.fichero() };
                // Un documento que presta el portal del Flatpak puede estar
                // exportado de solo lectura: si no se puede escribir, «Guardar»
                // pasa a ser «Guardar como» en vez de fallar con EACCES (#211).
                if let Some(p) = path.as_ref() {
                    if !crate::guardado::documento_escribible(p) {
                        toast(&gettext(
                            "The open file is read-only. Choose where to save a copy.",
                        ));
                        path = None;
                    }
                }
                let settings = settings.clone();
                let refresh_recents = refresh_recents.clone();
                let refresh_tabs = refresh_tabs.clone();
                let toast = toast.clone();
                // Clones del Weak para el callback one-shot (no se puede
                // mover lo capturado por este closure Fn).
                let documents = documents.clone();
                let tab_view = tab_view.clone();
                // El texto que se manda a disco, para reconciliar al terminar
                // (#247): el diálogo y la escritura dejan correr el bucle, y
                // lo que se teclee en medio no va en esta escritura.
                let enviado = content.clone();
                let note_saved = note_saved.clone();
                file_manager.save(
                    &window,
                    path.as_ref(),
                    &content,
                    // Callback one-shot y acotado: puede capturar el
                    // documento en fuerte.
                    move |outcome| match outcome {
                        Outcome::Ok(p) => {
                            // R5 ampliado (revision): «Guardar como» sobre la
                            // ruta de OTRA pestaña abierta crearia dos
                            // buffers para el mismo fichero y el
                            // autoguardado los haria pisarse. Se aborta y se
                            // enfoca la pestaña que ya lo tiene.
                            if let (Some(docs), Some(tv)) =
                                (documents.upgrade(), tab_view.upgrade())
                            {
                                let canon_new = crate::identidad::identidad(&p);
                                let otro = docs
                                    .borrow()
                                    .iter()
                                    .find(|d| {
                                        !Rc::ptr_eq(d, &doc)
                                            && d.current_file.borrow().as_ref().is_some_and(|f| {
                                                crate::identidad::identidad(f) == canon_new
                                            })
                                    })
                                    .cloned();
                                if let Some(otro) = otro {
                                    // Limitacion conocida: FileManager::save
                                    // ya escribio el fichero al llegar aqui
                                    // (el usuario confirmo la sobrescritura
                                    // en el dialogo); lo que se evita es el
                                    // estado persistente de dos buffers para
                                    // un mismo fichero.
                                    tv.set_selected_page(&otro.page);
                                    toast(&gettext("That file is already open in another tab"));
                                    return;
                                }
                            }
                            // Tras «guardar como» el directorio base de las
                            // imágenes puede haber cambiado.
                            doc.editor.set_base_dir(base_dir_de(&p));
                            *doc.current_file.borrow_mut() = Some(p.clone());
                            doc.reconciliar_tras_escribir(&enviado);
                            // El guardado reconcilia buffer y disco; se limpia
                            // el flag y se re-ata el monitor a la ruta nueva
                            // (puede haber cambiado con «guardar como»).
                            doc.external_change.set(false);
                            atar_monitor(&doc);
                            *doc.display_name.borrow_mut() = nombre_de(&p);
                            // Mismo formato que al abrir: URI (#250).
                            settings.push_recent_file(&p.uri());
                            refresh_recents("");
                            // Actualiza título y tooltip (ruta) de la pestaña.
                            refresh_tabs();
                            // Lo que se acaba de escribir es lo que el índice
                            // del vault no sabía: sus enlaces y su título
                            // entran ahora (#280).
                            note_saved(&p);
                            // Issue #132: sin toast tras guardar; el feedback
                            // ya está en la pestaña y el texto era literal
                            // en español.
                        }
                        Outcome::Error(e) => toast(&e),
                        Outcome::Cancelled => {}
                    },
                );
            }
        };
        action_save.connect_activate(make_save(false));
        action_save_as.connect_activate(make_save(true));

        // ---- alternancias con estado ----
        {
            let split_view = split_view.clone();
            let settings = settings.clone();
            action_sidebar.connect_activate(move |action, _| {
                let next = !split_view.shows_sidebar();
                split_view.set_show_sidebar(next);
                action.set_state(&next.to_variant());
                settings.set_show_sidebar(next);
            });
        }
        {
            let paned = paned.clone();
            let preview = preview.clone();
            let preview_visible = preview_visible.clone();
            let active_document = active_document.clone();
            let settings = settings.clone();
            let action_reading = action_reading.clone();
            action_preview.connect_activate(move |action, _| {
                let next = !preview_visible.get();
                preview_visible.set(next);
                if next {
                    // Vista previa compartida: se alimenta de la activa.
                    if let Some(doc) = active_document() {
                        preview.show_new_document(&doc.editor.text());
                    }
                    paned.set_end_child(Some(&preview.widget));
                } else {
                    paned.set_end_child(None::<&gtk4::Widget>);
                    // Cerrar el panel estando en modo lectura dejaría la
                    // ventana vacía: el editor escondido y el panel fuera. Se
                    // sale del modo (#269).
                    if action_reading
                        .state()
                        .and_then(|s| s.get::<bool>())
                        .unwrap_or(false)
                    {
                        action_reading.activate(None);
                    }
                }
                action.set_state(&next.to_variant());
                settings.set_show_preview(next);
            });
        }
        {
            // Modo lectura (#269): leer el documento renderizado sin la mitad
            // de la ventana ocupada por el editor.
            //
            // El editor se esconde en vez de sacarlo del Paned: así vuelve a
            // su sitio con la misma anchura que tenía, sin que la ventana dé
            // un salto al salir.
            let paned = paned.clone();
            let preview = preview.clone();
            let preview_visible = preview_visible.clone();
            let editor_pane = editor_pane.clone();
            let active_document = active_document.clone();
            let action_preview = action_preview.clone();
            let action_focus = action_focus.clone();
            let action_typewriter = action_typewriter.clone();
            let action_exit_reading = action_exit_reading.clone();
            // Si el panel estaba cerrado, el modo lo abre; al salir lo deja
            // como estaba. Pedir «leer» y acabar con la ventana partida sería
            // un efecto secundario que nadie pidió.
            let panel_era_visible = Rc::new(Cell::new(false));
            action_reading.connect_activate(move |action, _| {
                let next = !action
                    .state()
                    .and_then(|s| s.get::<bool>())
                    .unwrap_or(false);
                if next {
                    panel_era_visible.set(preview_visible.get());
                    if !preview_visible.get() {
                        if let Some(doc) = active_document() {
                            preview.show_new_document(&doc.editor.text());
                        }
                        preview_visible.set(true);
                        paned.set_end_child(Some(&preview.widget));
                        action_preview.set_state(&true.to_variant());
                    }
                    editor_pane.set_visible(false);
                } else {
                    editor_pane.set_visible(true);
                    if !panel_era_visible.get() {
                        preview_visible.set(false);
                        paned.set_end_child(None::<&gtk4::Widget>);
                        action_preview.set_state(&false.to_variant());
                    }
                    // Volver a editar es volver al cursor: sin esto el foco
                    // se queda en el panel y la primera tecla no escribe.
                    if let Some(doc) = active_document() {
                        doc.editor.view.grab_focus();
                    }
                }
                // Concentración y máquina de escribir actúan sobre el editor.
                // Con el editor escondido no harían nada, así que se apagan en
                // el menú en vez de alternar algo invisible.
                action_focus.set_enabled(!next);
                action_typewriter.set_enabled(!next);
                action_exit_reading.set_enabled(next);
                action.set_state(&next.to_variant());
            });
        }
        // Aviso de beta del vault (#288). El modo es lo más joven del editor
        // y lo único que lee una carpeta entera por su cuenta, así que lo
        // dice la primera vez que se enciende. Una vez: un aviso que vuelve
        // cada arranque se aprende a cerrar sin leerlo.
        //
        // Se enciende por dos caminos, la orden del menú y elegir carpeta, y
        // los dos pasan por aquí: si solo avisara uno, quien entrara por el
        // otro no se enteraría nunca.
        let avisar_beta: Rc<dyn Fn()> = {
            let settings = settings.clone();
            let window = window.downgrade();
            Rc::new(move || {
                if settings.vault_beta_seen() {
                    return;
                }
                let Some(window) = window.upgrade() else {
                    return;
                };
                // Se marca antes de enseñarlo y no en la respuesta: cerrar el
                // diálogo con Escape o con la cruz también cuenta como visto.
                settings.set_vault_beta_seen(true);
                let dialog = adw::MessageDialog::new(
                    Some(&window),
                    Some(&gettext("The vault is still in beta")),
                    Some(&gettext(
                        "Scribe will read the folder you choose and index its notes to \
                         find links between them. It only reads; nothing is moved or \
                         rewritten unless you ask for it. This part of the editor is \
                         newer than the rest and may still change.",
                    )),
                );
                dialog.add_response("ok", &gettext("_Got It"));
                dialog.set_default_response(Some("ok"));
                dialog.set_close_response("ok");
                dialog.present();
            })
        };

        {
            // Modo vault (#274). Encenderlo abre la barra lateral: el modo se
            // ve ahí, y encenderlo sin que la barra esté abierta no enseñaría
            // nada y parecería que la orden no hace nada. Apagarlo no la
            // cierra, porque la barra tiene sus propias secciones.
            let split_view = split_view.clone();
            let settings = settings.clone();
            let refresh_vault = refresh_vault.clone();
            let action_sidebar = action_sidebar.clone();
            let avisar_beta = avisar_beta.clone();
            let aplicar_modo_vault = aplicar_modo_vault.clone();
            action_vault.connect_activate(move |action, _| {
                let next = !settings.vault_mode();
                settings.set_vault_mode(next);
                action.set_state(&next.to_variant());
                // El menú sigue al modo (#293): encenderlo trae sus órdenes,
                // apagarlo se las lleva.
                aplicar_modo_vault(next);
                if next {
                    avisar_beta();
                    if !split_view.shows_sidebar() {
                        split_view.set_show_sidebar(true);
                        action_sidebar.set_state(&true.to_variant());
                        settings.set_show_sidebar(true);
                    }
                }
                refresh_vault();
            });
        }
        {
            // Elegir carpeta enciende el modo: quien elige un vault quiere
            // verlo, y dejarlo elegido pero apagado no se entendería.
            let window = window.downgrade();
            let file_manager = file_manager.clone();
            let settings = settings.clone();
            let refresh_vault = refresh_vault.clone();
            let action_vault = action_vault.clone();
            let split_view = split_view.clone();
            let action_sidebar = action_sidebar.clone();
            let toast = toast.clone();
            let avisar_beta = avisar_beta.clone();
            let aplicar_modo_vault = aplicar_modo_vault.clone();
            action_open_vault.connect_activate(move |_, _| {
                let Some(window) = window.upgrade() else {
                    return;
                };
                let settings = settings.clone();
                let refresh_vault = refresh_vault.clone();
                let action_vault = action_vault.clone();
                let split_view = split_view.clone();
                let action_sidebar = action_sidebar.clone();
                let toast = toast.clone();
                let avisar_beta = avisar_beta.clone();
                let aplicar_modo_vault = aplicar_modo_vault.clone();
                let actual = {
                    let uri = settings.vault_uri();
                    (!uri.is_empty()).then(|| gio::File::for_uri(&uri))
                };
                file_manager.select_vault(&window, actual.as_ref(), move |outcome| match outcome {
                    Outcome::Ok(folder) => {
                        if folder.path().is_none() {
                            // El índice recorre el disco con `std::fs`: una
                            // carpeta sin ruta local no se puede indexar, y
                            // decirlo es mejor que enseñar un vault vacío.
                            toast(&gettext("A vault has to be a folder on this computer"));
                            return;
                        }
                        settings.set_vault_uri(&folder.uri());
                        let encendiendo = !settings.vault_mode();
                        settings.set_vault_mode(true);
                        action_vault.set_state(&true.to_variant());
                        // Elegir carpeta también enciende el modo, así que
                        // también trae sus órdenes al menú (#293).
                        aplicar_modo_vault(true);
                        // Solo al encender: cambiar de carpeta con el modo ya
                        // en marcha no estrena nada.
                        if encendiendo {
                            avisar_beta();
                        }
                        if !split_view.shows_sidebar() {
                            split_view.set_show_sidebar(true);
                            action_sidebar.set_state(&true.to_variant());
                            settings.set_show_sidebar(true);
                        }
                        refresh_vault();
                    }
                    Outcome::Error(e) => toast(&e),
                    Outcome::Cancelled => {}
                });
            });
        }

        // ---- estilos (issue #36) ----
        {
            // El estado inicial del menú sale del ajuste; a partir de aquí menú
            // y Preferencias se sincronizan solos vía `apply_settings`.
            *action_color_scheme_slot.borrow_mut() = Some(action_color_scheme.clone());
            let settings = settings.clone();
            let apply_settings = apply_settings.clone();
            action_color_scheme.connect_activate(move |action, param| {
                let Some(nick) = param.and_then(|p| p.get::<String>()) else {
                    return;
                };
                action.set_state(&nick.to_variant());
                settings.set_color_scheme_nick(&nick);
                apply_settings();
            });
        }

        // ---- búsqueda (issue #37) ----
        {
            let apply_find = apply_find.clone();
            search_entry.connect_search_changed(move |_| apply_find());
        }
        // ---- opciones y reemplazo (issue #50) ----
        {
            let active_document = active_document.clone();
            let update_find_count = update_find_count.clone();
            case_toggle.connect_toggled(move |t| {
                if let Some(doc) = active_document() {
                    doc.editor.set_search_case_sensitive(t.is_active());
                }
                update_find_count();
            });
        }
        {
            // Al cambiar la regex hay que revalidar el patrón: aplica de nuevo
            // el texto de la entrada (pinta el error si la regex no compila).
            let active_document = active_document.clone();
            let apply_find = apply_find.clone();
            regex_toggle.connect_toggled(move |t| {
                if let Some(doc) = active_document() {
                    doc.editor.set_search_regex(t.is_active());
                }
                apply_find();
            });
        }
        {
            let active_document = active_document.clone();
            let replace_entry = replace_entry.clone();
            let update_find_count = update_find_count.clone();
            replace_button.connect_clicked(move |_| {
                if let Some(doc) = active_document() {
                    doc.editor.replace_current(&replace_entry.text());
                }
                update_find_count();
            });
        }
        {
            let active_document = active_document.clone();
            let replace_entry = replace_entry.clone();
            let toast = toast.clone();
            replace_all_button.connect_clicked(move |_| {
                if let Some(doc) = active_document() {
                    let toast = toast.clone();
                    doc.editor
                        .replace_all_matches(&replace_entry.text(), move |n| {
                            if n > 0 {
                                toast(
                                    &gettext("{n} occurrences replaced")
                                        .replace("{n}", &n.to_string()),
                                );
                            }
                        });
                }
            });
        }
        {
            // Ctrl+H: muestra u oculta la fila de reemplazar.
            let search_bar = search_bar.clone();
            let search_entry = search_entry.clone();
            let replace_box = replace_box.clone();
            let replace_entry = replace_entry.clone();
            action_find_replace.connect_activate(move |_, _| {
                search_bar.set_search_mode(true);
                let visible = !replace_box.is_visible();
                replace_box.set_visible(visible);
                if visible {
                    replace_entry.grab_focus();
                    replace_entry.select_region(0, -1);
                } else {
                    search_entry.grab_focus();
                }
            });
        }
        {
            // El conmutador con icono de la barra activa la misma acción que
            // Ctrl+H, y su estado visual sigue a la visibilidad de la fila,
            // así el botón y el atajo siempre coinciden.
            let replace_box = replace_box.clone();
            let replace_toggle = replace_toggle.clone();
            replace_box
                .bind_property("visible", &replace_toggle, "active")
                .sync_create()
                .build();
            replace_toggle.connect_clicked(move |_| action_find_replace.activate(None));
        }
        {
            // Intros en captura: se adelantan al GtkText interno, que si no
            // emitiría su «activate» (siguiente) también con Mayús pulsado.
            let update_find_count = update_find_count.clone();
            let active_document = active_document.clone();
            let keys = gtk4::EventControllerKey::new();
            keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
            keys.connect_key_pressed(move |_, key, _, state| {
                if key != gtk4::gdk::Key::Return && key != gtk4::gdk::Key::KP_Enter {
                    return glib::Propagation::Proceed;
                }
                if let Some(doc) = active_document() {
                    if state.contains(gtk4::gdk::ModifierType::SHIFT_MASK) {
                        doc.editor.search_previous();
                    } else {
                        doc.editor.search_next();
                    }
                }
                update_find_count();
                glib::Propagation::Stop
            });
            search_entry.add_controller(keys);
        }
        {
            // Escape sale del modo lectura (#269). Esconder el editor esconde
            // el cursor, así que hace falta una salida que no obligue a ir a
            // buscar la entrada del menú con el ratón.
            //
            // Es una acción aparte y no un controlador de teclas porque así
            // se puede apagar: con el modo quitado la acción está
            // deshabilitada y GTK deja pasar la tecla, de modo que Escape
            // sigue siendo de quien lo tenga delante (un popover abierto, un
            // diálogo, la barra de búsqueda) y no se lo queda la ventana.
            let action_reading = action_reading.clone();
            action_exit_reading.connect_activate(move |_, _| {
                if action_reading
                    .state()
                    .and_then(|s| s.get::<bool>())
                    .unwrap_or(false)
                {
                    action_reading.activate(None);
                }
            });
        }
        for (action, forward) in [(&action_find_next, true), (&action_find_prev, false)] {
            let update_find_count = update_find_count.clone();
            let active_document = active_document.clone();
            action.connect_activate(move |_, _| {
                if let Some(doc) = active_document() {
                    if forward {
                        doc.editor.search_next();
                    } else {
                        doc.editor.search_previous();
                    }
                }
                update_find_count();
            });
        }
        {
            let update_find_count = update_find_count.clone();
            let apply_find = apply_find.clone();
            let active_document = active_document.clone();
            search_bar.connect_search_mode_enabled_notify(move |bar| {
                if bar.is_search_mode() {
                    // El patrón de la barra se reaplica al documento que pasa a
                    // estar activo, para no buscar con el texto de otra pestaña.
                    apply_find();
                    if let Some(doc) = active_document() {
                        doc.editor.set_search_highlight(true);
                    }
                } else if let Some(doc) = active_document() {
                    doc.editor.set_search_highlight(false);
                }
                update_find_count();
            });
        }
        {
            let search_bar = search_bar.clone();
            let search_entry = search_entry.clone();
            action_find.connect_activate(move |_, _| {
                search_bar.set_search_mode(true);
                search_entry.select_region(0, -1);
                search_entry.grab_focus();
            });
        }
        {
            let settings = settings.clone();
            action_sync_scroll.connect_activate(move |action, _| {
                let next = !action
                    .state()
                    .and_then(|s| s.get::<bool>())
                    .unwrap_or(false);
                action.set_state(&next.to_variant());
                settings.set_sync_scroll(next);
            });
        }
        for (action, is_focus) in [(&action_focus, true), (&action_typewriter, false)] {
            // Débil: estos modos se aplican a todos los editores.
            let documents = Rc::downgrade(&documents);
            let settings = settings.clone();
            action.connect_activate(move |action, _| {
                let next = !action
                    .state()
                    .and_then(|s| s.get::<bool>())
                    .unwrap_or(false);
                action.set_state(&next.to_variant());
                if is_focus {
                    settings.set_focus_mode(next);
                } else {
                    settings.set_typewriter_mode(next);
                }
                if let Some(docs) = documents.upgrade() {
                    for doc in docs.borrow().iter() {
                        if is_focus {
                            doc.editor.set_focus_mode(next);
                        } else {
                            doc.editor.set_typewriter_mode(next);
                        }
                    }
                }
            });
        }

        // ---- acerca de ----
        {
            // Débil: la ventana posee la acción; en fuerte era un ciclo
            // ventana↔acción y ninguna ScribeWindow llegaba a liberarse.
            let window = window.downgrade();
            action_about.connect_activate(move |_, _| {
                let Some(window) = window.upgrade() else {
                    return;
                };
                adw::AboutWindow::builder()
                    .transient_for(&window)
                    .modal(true)
                    .application_name(match crate::settings::edicion() {
                        Edicion::Vault => "Scribe Vault",
                        _ => "Scribe",
                    })
                    .application_icon("io.github.gnacho.Scribe")
                    .developer_name("gnacho")
                    .version(env!("CARGO_PKG_VERSION"))
                    .website("https://scribe.cloudless.club")
                    .issue_url("https://github.com/gnacho/scribe/issues")
                    .license_type(gtk4::License::Agpl30)
                    .build()
                    .present();
            });
        }

        // ============================== SEÑALES ================================
        // ---- cambio de pestaña: refresca título, TOC y vista previa, y quita
        // el needs_attention de la nueva activa ----
        {
            let documents = Rc::downgrade(&documents);
            let refresh_tabs = refresh_tabs.clone();
            let preview = preview.clone();
            let preview_visible = preview_visible.clone();
            let toc_list = toc_list.clone();
            let toc_lines = toc_lines.clone();
            let search_bar = search_bar.clone();
            let apply_find = apply_find.clone();
            let update_find_count = update_find_count.clone();
            let paint_backlinks = paint_backlinks.clone();
            let library_button = library_button.clone();
            tab_view.connect_selected_page_notify(move |tv| {
                refresh_tabs();
                // A tab that comes to the front is a document to look at:
                // the library steps aside.
                library_button.set_active(false);
                // Los backlinks son los de la nota activa, así que cambian
                // con la pestaña igual que el índice de contenidos. Va antes
                // de las salidas de abajo: al cerrar la última pestaña hay
                // que vaciar la sección, no dejar los de la nota que ya no
                // está (#280).
                paint_backlinks();
                let (Some(docs), Some(page)) = (documents.upgrade(), tv.selected_page()) else {
                    return;
                };
                let Some(doc) = docs.borrow().iter().find(|d| d.page == page).cloned() else {
                    return;
                };
                let text = doc.editor.text();
                if preview_visible.get() {
                    preview.show_new_document(&text);
                }
                rebuild_toc(&toc_list, &toc_lines, &text);
                // Con la barra de búsqueda abierta, el patrón se traslada a la
                // pestaña que pasa a estar activa.
                if search_bar.is_search_mode() {
                    apply_find();
                } else {
                    update_find_count();
                }
            });
        }

        // ---- recarga en vivo al recuperar el foco (issue #20) ----
        {
            // Débiles: la señal vive en la ventana. Al volver el foco se
            // consulta el flag del monitor de cada documento y se decide con
            // la función pura.
            let documents = Rc::downgrade(&documents);
            let maybe_reload = maybe_reload.clone();
            window.connect_is_active_notify(move |win| {
                if !win.is_active() {
                    return;
                }
                let Some(docs) = documents.upgrade() else {
                    return;
                };
                for doc in docs.borrow().iter() {
                    if doc.external_change.get() {
                        maybe_reload(doc);
                    }
                }
            });
        }

        // ---- cierre de pestaña (botón de la TabBar o win.close-tab) ----
        {
            // Débiles: esta señal vive en el TabView, que es de la ventana.
            let documents = Rc::downgrade(&documents);
            let window_weak = window.downgrade();
            let file_manager = file_manager.clone();
            let finish_close = finish_close.clone();
            let toast = toast.clone();
            let note_saved = note_saved.clone();
            tab_view.connect_close_page(move |_, page| {
                // Veto siempre (Stop): el cierre y su limpieza los rematamos
                // nosotros con close_page_finish. Solo se deja pasar el
                // cierre por defecto si el documento ya no está localizable
                // (ventana destruyéndose), pues entonces no hay nada que
                // limpiar.
                let Some(docs) = documents.upgrade() else {
                    // Inalcanzable en la practica: el TabView no emite
                    // close-page durante la destruccion de la ventana. Si
                    // ocurriera, el cierre por defecto dejaria el Document
                    // huerfano en la lista (no hay retain aqui).
                    return glib::Propagation::Proceed;
                };
                let Some(doc) = docs.borrow().iter().find(|d| &d.page == page).cloned() else {
                    return glib::Propagation::Proceed;
                };
                if !requiere_confirmacion_cierre(
                    doc.is_modified.get(),
                    doc.current_file.borrow().is_some(),
                    doc.editor.text().is_empty(),
                ) {
                    finish_close(page, true);
                    return glib::Propagation::Stop;
                }
                if doc.closing.replace(true) {
                    // Ya hay un dialogo de cierre pendiente para esta
                    // pestaña: veto sin abrir otro (el primero remata).
                    return glib::Propagation::Stop;
                }
                let Some(win) = window_weak.upgrade() else {
                    return glib::Propagation::Proceed;
                };

                let name = doc.display_name.borrow().clone();
                let dialog = adw::MessageDialog::new(
                    Some(&win),
                    Some(&gettext("Save changes to “{name}”?").replace("{name}", &name)),
                    Some(&gettext(
                        "If you close without saving, you will lose what you have written.",
                    )),
                );
                dialog.add_response("cancel", &gettext("_Cancel"));
                dialog.add_response("discard", &gettext("_Discard"));
                dialog.add_response("save", &gettext("_Save"));
                dialog.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
                dialog.set_response_appearance("save", adw::ResponseAppearance::Suggested);
                dialog.set_default_response(Some("save"));
                dialog.set_close_response("cancel");

                // El diálogo es one-shot y acotado: capturas en fuerte (R3).
                // Todo lo que el callback mueve debe ser local de esta
                // invocacion: lo capturado por el closure Fn exterior no se
                // puede mover, asi que se clona antes (sombras).
                let page = page.clone();
                let finish_close = finish_close.clone();
                let toast = toast.clone();
                let file_manager = file_manager.clone();
                let note_saved = note_saved.clone();
                dialog.choose(gio::Cancellable::NONE, move |response| {
                    match response.as_str() {
                        "discard" => finish_close(&page, true),
                        "save" => {
                            let path = doc.fichero();
                            match path {
                                Some(p) => {
                                    let texto = doc.editor.text();
                                    let enviado = texto.clone();
                                    let p2 = p.clone();
                                    crate::guardado::escribir_texto_async(
                                        &p,
                                        &texto,
                                        None,
                                        move |escrito| match escrito {
                                            Ok(()) => {
                                                // Si el buffer se movió
                                                // mientras se escribía, en
                                                // disco quedó el texto de
                                                // antes: cerrar la pestaña
                                                // dejaría lo último tecleado
                                                // solo en la copia de
                                                // recuperación (#308).
                                                if !doc.reconciliar_tras_escribir(&enviado) {
                                                    toast(&gettext(
                                                        "The document changed while saving: save again to write the latest text",
                                                    ));
                                                    doc.closing.set(false);
                                                    finish_close(&page, false);
                                                    return;
                                                }
                                                note_saved(&p2);
                                                finish_close(&page, true);
                                            }
                                            // Un guardado fallido aborta el
                                            // cierre: el usuario decide qué
                                            // hacer después.
                                            Err(e) => {
                                                toast(
                                                    &gettext("Could not save: {e}")
                                                        .replace("{e}", &e),
                                                );
                                                // Aborto: liberar la guarda de
                                                // cierre de esta pestaña.
                                                doc.closing.set(false);
                                                finish_close(&page, false);
                                            }
                                        },
                                    );
                                }
                                // Documento sin fichero: «Guardar como»; si
                                // se cancela ahí, la pestaña no se cierra.
                                None => {
                                    let texto = doc.editor.text();
                                    let enviado = texto.clone();
                                    file_manager.save(&win, None, &texto, move |outcome| {
                                        match outcome {
                                            Outcome::Ok(p) => {
                                                doc.editor.set_base_dir(base_dir_de(&p));
                                                *doc.current_file.borrow_mut() = Some(p.clone());
                                                // Igual que arriba: el cierre
                                                // se aborta si el buffer se
                                                // movió durante la escritura
                                                // (#308).
                                                if !doc.reconciliar_tras_escribir(&enviado) {
                                                    toast(&gettext(
                                                        "The document changed while saving: save again to write the latest text",
                                                    ));
                                                    doc.closing.set(false);
                                                    finish_close(&page, false);
                                                    return;
                                                }
                                                note_saved(&p);
                                                finish_close(&page, true);
                                            }
                                            Outcome::Error(e) => {
                                                toast(
                                                    &gettext("Could not save: {e}")
                                                        .replace("{e}", &e.to_string()),
                                                );
                                                doc.closing.set(false);
                                                finish_close(&page, false);
                                            }
                                            Outcome::Cancelled => {
                                                doc.closing.set(false);
                                                finish_close(&page, false);
                                            }
                                        }
                                    });
                                }
                            }
                        }
                        // Cancelar: se aborta el cierre de la pestaña.
                        _ => {
                            doc.closing.set(false);
                            finish_close(&page, false);
                        }
                    }
                });
                glib::Propagation::Stop
            });
        }

        {
            // Un backlink abre la nota que enlaza, en la línea del enlace:
            // llegar al párrafo exacto es la mitad de la utilidad del panel.
            let backlinks_targets = backlinks_targets.clone();
            let open_path_at = open_path_at.clone();
            backlinks_list.connect_row_activated(move |_, row| {
                let destino = backlinks_targets
                    .borrow()
                    .get(row.index() as usize)
                    .cloned();
                if let Some((path, line)) = destino {
                    open_path_at(&gio::File::for_path(&path), line, 1);
                }
            });
        }
        {
            // La nota se abre por el mismo camino que cualquier otro documento
            // (`open_path_at`), así que conserva recuperación, recientes,
            // deduplicación por ruta y marca de modificado.
            let vault_paths = vault_paths.clone();
            let open_path_at = open_path_at.clone();
            vault_list.connect_row_activated(move |_, row| {
                let path = vault_paths
                    .borrow()
                    .get(row.index() as usize)
                    .cloned()
                    .flatten();
                if let Some(path) = path {
                    open_path_at(&gio::File::for_path(&path), 1, 1);
                }
            });
        }
        {
            let toc_lines = toc_lines.clone();
            let active_document = active_document.clone();
            toc_list.connect_row_activated(move |_, row| {
                let line = toc_lines.borrow().get(row.index() as usize).copied();
                if let (Some(line), Some(doc)) = (line, active_document()) {
                    doc.editor.scroll_to_line(line);
                }
            });
        }
        {
            let refresh_recents = refresh_recents.clone();
            let paint_vault = paint_vault.clone();
            sidebar_filter.connect_search_changed(move |entry| {
                refresh_recents(entry.text().as_str());
                // Repintar, no reindexar: el vault lee el filtro de la propia
                // entrada y filtrar no cambia lo que hay en disco.
                paint_vault();
            });
        }

        // ---- autoguardado (D4/R1): UN temporizador de ventana que itera
        // todos los documentos; el elapsed es por documento ----
        {
            let settings = settings.clone();
            // Fuerte a propósito: el temporizador NO es un objeto de la
            // ventana (vive en el main context) y junto con ScribeWindow es
            // el ancla de la lista; termina cuando la ventana muere (alive).
            let documents = documents.clone();
            let refresh_tabs = refresh_tabs.clone();
            let toast = toast.clone();
            let alive = alive.clone();
            let note_saved = note_saved.clone();
            glib::timeout_add_seconds_local(5, move || {
                if !alive.get() {
                    return glib::ControlFlow::Break;
                }
                if !settings.autosave() {
                    return glib::ControlFlow::Continue;
                }
                // R1: clonar el Vec antes de iterar: puede cambiar durante
                // el tick (guardar → toast → señales → alta/baja de
                // documentos).
                let docs = documents.borrow().clone();
                for doc in docs {
                    doc.autosave_elapsed.set(doc.autosave_elapsed.get() + 5);
                    if doc.autosave_elapsed.get() < settings.autosave_interval() {
                        continue;
                    }
                    doc.autosave_elapsed.set(0);
                    if !doc.is_modified.get() {
                        continue;
                    }
                    let Some(file) = doc.fichero() else {
                        continue;
                    };
                    // El autoguardado salta cada pocos minutos sin que
                    // nadie lo pida: bloquear aquí sería congelar la ventana
                    // sola, sin motivo aparente (#250 fase 5).
                    let doc = doc.clone();
                    let refresh_tabs = refresh_tabs.clone();
                    let toast = toast.clone();
                    let note_saved = note_saved.clone();
                    let guardado = file.clone();
                    let texto = doc.editor.text();
                    // El autoguardado es el caso peor de #247: salta solo,
                    // justo mientras se teclea, así que es el más probable
                    // que acabe escribiendo texto ya viejo.
                    let enviado = texto.clone();
                    crate::guardado::escribir_texto_async(&file, &texto, None, move |escrito| {
                        match escrito {
                            Ok(()) => {
                                doc.reconciliar_tras_escribir(&enviado);
                                doc.external_change.set(false);
                                // También quita el «•»/needs_attention de las
                                // pestañas no activas (D4).
                                refresh_tabs();
                                doc.autosave_failed.set(false);
                                // El autoguardado también mueve el disco: el
                                // índice del vault se entera por aquí sin
                                // releer la carpeta entera (#280).
                                note_saved(&guardado);
                            }
                            // Sin este aviso el usuario confía en una copia
                            // automática que no existe.
                            Err(e) => {
                                if !doc.autosave_failed.replace(true) {
                                    toast(&gettext("Could not autosave: {e}").replace("{e}", &e));
                                }
                            }
                        }
                    });
                }
                glib::ControlFlow::Continue
            });
        }

        // ---- cierre de la ventana con N documentos modificados ----
        {
            let settings = settings.clone();
            let documents = Rc::downgrade(&documents);
            let force_close = force_close.clone();
            let alive = alive.clone();
            let file_manager = file_manager.clone();
            let toast = toast.clone();
            window.connect_close_request(move |win| {
                if force_close.get() {
                    alive.set(false);
                    return glib::Propagation::Proceed;
                }
                if closing_window.get() {
                    // Ya hay una cadena de dialogos en curso.
                    return glib::Propagation::Stop;
                }
                let Some(docs) = documents.upgrade() else {
                    alive.set(false);
                    return glib::Propagation::Proceed;
                };
                // En orden de pestaña (ask_save_step saca por el final).
                let modified: Vec<Rc<Document>> = docs
                    .borrow()
                    .iter()
                    .filter(|d| {
                        requiere_confirmacion_cierre(
                            d.is_modified.get(),
                            d.current_file.borrow().is_some(),
                            d.editor.text().is_empty(),
                        )
                    })
                    .cloned()
                    .rev()
                    .collect();
                if modified.is_empty() {
                    persist_geometry(win, &settings);
                    // Cierre con gracia: no quedan docs modificados, así que
                    // se limpian los snapshots de este proceso por si alguno
                    // quedó huérfano (issue #23).
                    recovery::limpiar_de_este_pid(
                        &recovery::dir_recuperacion(),
                        std::process::id(),
                    );
                    alive.set(false);
                    return glib::Propagation::Proceed;
                }

                // Diálogos secuenciales por documento (como GNOME Text
                // Editor): Cancelar aborta todo; al resolverlos todos se
                // persiste la geometría y se cierra de verdad.
                let on_done = {
                    let settings = settings.clone();
                    let force_close = force_close.clone();
                    let alive = alive.clone();
                    Rc::new(move |win: &adw::ApplicationWindow| {
                        persist_geometry(win, &settings);
                        // Cierre con gracia tras resolver todos los docs
                        // modificados: se limpian los snapshots de este
                        // proceso (issue #23).
                        recovery::limpiar_de_este_pid(
                            &recovery::dir_recuperacion(),
                            std::process::id(),
                        );
                        alive.set(false);
                        force_close.set(true);
                        win.close();
                    })
                };
                closing_window.set(true);
                let on_abort = {
                    let closing_window = closing_window.clone();
                    Rc::new(move || closing_window.set(false))
                };
                ask_save_step(
                    win.clone(),
                    Rc::new(RefCell::new(modified)),
                    file_manager.clone(),
                    toast.clone(),
                    on_done,
                    on_abort,
                );
                glib::Propagation::Stop
            });
        }

        // Documento inicial en blanco, como el editor mono-documento de
        // antes y como gnome-text-editor al arrancar sin ficheros.
        create_document(String::new(), None);

        // Scribe Vault opens on the library, the way a notes application
        // does: the first thing to see is what there is, not a blank page.
        if crate::settings::edicion() == Edicion::Vault {
            library_button.set_active(true);
            // And with the sidebar open: in this application it is not an
            // extra of the editor, it is where the vault is.
            split_view.set_show_sidebar(true);
        }

        Self {
            window,
            load_file,
            open_path_at,
            open_untitled,
            open_recovered,
            documents,
            folder_bar,
            folder_chosen,
            tab_view,
            tab_bar,
            vault_index,
            vault_panel: panel,
            library_button,
            refresh_vault,
            backlinks_list,
            backlinks_section,
            vault_list,
            paned,
            preview,
            editor_pane,
        }
    }

    /// Abre un fichero local. El binario abre siempre por `gio::File`; esto
    /// queda como la forma cómoda de abrir desde los smoke tests.
    #[allow(dead_code)]
    pub fn open_path(&self, path: &Path) {
        (self.load_file)(&gio::File::for_path(path), None);
    }

    /// Abre lo que entrega GIO, que no siempre es un fichero local: «Abrir
    /// con» desde el gestor de archivos sobre un disco de red (#250).
    pub fn open_file(&self, file: &gio::File) {
        (self.load_file)(file, None);
    }

    /// Superficie de los smoke tests, como `open_path`.
    #[allow(dead_code)]
    pub fn open_path_at(&self, path: &Path, line: u32, column: u32) {
        (self.open_path_at)(&gio::File::for_path(path), line, column);
    }

    /// Como `open_path_at`, con el fichero ya resuelto por GIO.
    pub fn open_file_at(&self, file: &gio::File, line: u32, column: u32) {
        (self.open_path_at)(file, line, column);
    }

    pub fn open_untitled(&self, text: String) {
        (self.open_untitled)(text);
    }

    pub fn open_recovered(&self, text: String, fichero: Option<gio::File>) {
        (self.open_recovered)(text, fichero);
    }

    pub fn present(&self) {
        self.window.present();
    }

    /// Número de páginas del TabView (smoke tests; el binario no lo usa).
    #[allow(dead_code)]
    pub fn page_count(&self) -> i32 {
        self.tab_view.n_pages()
    }

    /// Notas indexadas del vault, y `None` con el modo apagado, que es la
    /// diferencia que importa: apagado no se lee ninguna carpeta (#274).
    #[allow(dead_code)]
    pub fn vault_note_count(&self) -> Option<usize> {
        self.vault_index.borrow().as_ref().map(|v| v.notes.len())
    }

    /// Repinta la sección del vault tras cambiar los ajustes (smoke tests).
    #[allow(dead_code)]
    pub fn refresh_vault(&self) {
        (self.refresh_vault)();
    }

    /// ¿Los documentos abiertos están conectados al vault? Con el modo
    /// apagado ninguno lo está y un `[[enlace]]` es texto normal (#278).
    #[allow(dead_code)]
    pub fn documents_with_vault_links(&self) -> usize {
        self.documents
            .borrow()
            .iter()
            .filter(|d| d.editor.has_vault_links())
            .count()
    }

    /// Número de documentos vivos en la lista interna (smoke tests).
    #[allow(dead_code)]
    pub fn document_count(&self) -> usize {
        self.documents.borrow().len()
    }

    /// Lo que muestra la sección de backlinks: título y contexto de cada
    /// fila, o `None` si la sección está oculta, que es lo que debe pasar sin
    /// vault o con un documento de fuera (#280).
    #[allow(dead_code)]
    pub fn backlink_rows(&self) -> Option<Vec<(String, String)>> {
        if !self.backlinks_section.is_visible() {
            return None;
        }
        let mut filas = Vec::new();
        let mut child = self.backlinks_list.first_child();
        while let Some(c) = child {
            if let Ok(row) = c.clone().downcast::<adw::ActionRow>() {
                use libadwaita::prelude::PreferencesRowExt;
                filas.push((
                    row.title().to_string(),
                    row.subtitle().unwrap_or_default().to_string(),
                ));
            }
            child = c.next_sibling();
        }
        Some(filas)
    }

    /// Lo que enseña la lista de notas: título y nombre del icono de la
    /// carpeta, en el orden en que están (#282).
    #[allow(dead_code)]
    pub fn vault_rows(&self) -> Vec<(String, Option<String>)> {
        use libadwaita::prelude::PreferencesRowExt;
        let mut filas = Vec::new();
        let mut child = self.vault_list.first_child();
        while let Some(c) = child {
            if let Ok(row) = c.clone().downcast::<adw::ActionRow>() {
                // El icono es el prefijo de la fila; se busca por el árbol
                // porque AdwActionRow no da acceso a lo que le pusiste.
                let mut icono = None;
                buscar_icono(&row.clone().upcast(), &mut icono);
                filas.push((row.title().to_string(), icono));
            }
            child = c.next_sibling();
        }
        filas
    }

    /// Qué nota se está mirando y dónde está el cursor, para comprobar que
    /// un salto aterriza donde dijo que aterrizaría (#284).
    #[allow(dead_code)]
    pub fn active_file_and_cursor(&self) -> Option<(PathBuf, i32)> {
        self.documents
            .borrow()
            .iter()
            .find(|d| self.tab_view.selected_page().as_ref() == Some(&d.page))
            .and_then(|d| {
                d.fichero()
                    .and_then(|f| f.path())
                    .map(|p| (p, d.editor.cursor_position().0))
            })
    }

    /// Qué parte del documento enseña cada lado: la línea de la fuente que
    /// asoma por arriba en el editor y la que asoma por arriba en el panel
    /// (#270). Con el scroll sincronizado las dos tienen que ser la misma.
    #[allow(dead_code)]
    pub fn scroll_probe(&self) -> (u32, u32) {
        let editor = self
            .documents
            .borrow()
            .iter()
            .find(|d| self.tab_view.selected_page().as_ref() == Some(&d.page))
            .map(|d| d.editor.top_line())
            .unwrap_or(0);
        (editor, self.preview.top_source_line())
    }

    /// Los dos ajustes verticales, para que un test pueda desplazar un lado a
    /// mano en vez de depender del código que precisamente está probando
    /// (#270).
    #[allow(dead_code)]
    pub fn scroll_adjustments(&self) -> (Option<gtk4::Adjustment>, gtk4::Adjustment) {
        let editor = self
            .documents
            .borrow()
            .iter()
            .find(|d| self.tab_view.selected_page().as_ref() == Some(&d.page))
            .map(|d| d.editor.widget.vadjustment());
        (editor, self.preview.widget.vadjustment())
    }

    /// Qué enseña la ventana: si el editor está a la vista y si el panel
    /// renderizado está puesto (#269).
    #[allow(dead_code)]
    pub fn reading_layout(&self) -> (bool, bool) {
        (
            self.editor_pane.is_visible(),
            self.paned.end_child().is_some(),
        )
    }

    /// Si una acción de la ventana está habilitada, para comprobar que las
    /// que actúan sobre el editor se apagan cuando el editor no está (#269).
    #[allow(dead_code)]
    pub fn action_enabled(&self, name: &str) -> bool {
        gtk4::prelude::ActionGroupExt::is_action_enabled(&self.window, name)
    }

    /// Si el documento activo tiene cambios sin guardar, que es lo que
    /// decide el «•» de la pestaña y la pregunta al cerrar. Lo mira el test
    /// del pacto entre buffer y disco (#247).
    #[allow(dead_code)]
    pub fn active_is_modified(&self) -> Option<bool> {
        self.documents
            .borrow()
            .iter()
            .find(|d| self.tab_view.selected_page().as_ref() == Some(&d.page))
            .map(|d| d.is_modified.get())
    }

    /// Chooses `folder` for the active document as if it came from the folder
    /// picker (#316). It exists for the tests: the dialog belongs to the system.
    #[allow(dead_code)]
    pub fn choose_folder(&self, folder: &gio::File) {
        let document = self
            .documents
            .borrow()
            .iter()
            .find(|d| self.tab_view.selected_page().as_ref() == Some(&d.page))
            .and_then(|d| d.fichero());
        if let Some(document) = document {
            (self.folder_chosen)(&document, folder);
        }
    }

    /// Drops `value` on the active document, like `Editor::soltar_para_prueba`:
    /// where the copy lands shows which folder the document works with (#316).
    #[allow(dead_code)]
    pub fn drop_on_active(&self, value: &glib::Value) -> bool {
        self.documents
            .borrow()
            .iter()
            .find(|d| self.tab_view.selected_page().as_ref() == Some(&d.page))
            .is_some_and(|d| d.editor.soltar_para_prueba(value, 10.0, 10.0))
    }

    /// What Scribe Vault draws around the editor, for the tests of the
    /// notebooks and of the library.
    #[allow(dead_code)]
    pub fn vault_panel(&self) -> &vault::panel::Panel {
        &self.vault_panel
    }

    /// Whether the library is in the place of the editor.
    #[allow(dead_code)]
    pub fn library_shown(&self) -> bool {
        self.library_button.is_active()
    }

    /// La sección de backlinks, para comprobar en los tests que se pliega y
    /// que el pliegue se recuerda (#280).
    #[allow(dead_code)]
    pub fn backlinks_section_for_tests(&self) -> gtk4::Expander {
        self.backlinks_section.clone()
    }

    /// La lista de backlinks, para que el test pueda activar una fila: un
    /// clic sintético bajo Xvfb, sin gestor de ventanas, solo hace hover.
    #[allow(dead_code)]
    pub fn backlinks_list_for_tests(&self) -> gtk4::ListBox {
        self.backlinks_list.clone()
    }

    /// Buffer del documento activo (smoke tests; el binario no lo usa).
    #[allow(dead_code)]
    pub fn active_buffer(&self) -> Option<gtksourceview5::Buffer> {
        self.documents
            .borrow()
            .iter()
            .find(|d| self.tab_view.selected_page().as_ref() == Some(&d.page))
            .map(|d| d.editor.buffer())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn un_documento_remoto_se_nombra_y_se_ubica_sin_ruta_local() {
        // #250 fase 1: el documento se identifica por su `gio::File`, así que
        // la pestaña tiene que saber nombrarlo aunque no haya ruta local.
        let remoto = gio::File::for_uri("smb://servidor/share/notas/plan.md");
        assert_eq!(remoto.path(), None);
        assert_eq!(nombre_de(&remoto), "plan.md");
        // La carpeta dice en qué servidor vive, que es lo informativo aquí.
        assert_eq!(carpeta_de(&remoto), "smb://servidor/share/notas");
        assert_eq!(ubicacion_de(&remoto), "smb://servidor/share/notas/plan.md");
    }

    #[test]
    fn un_documento_montado_ensena_su_servidor_y_no_el_montaje_interno() {
        // #255: con gvfs montado, `path()` devuelve una ruta bajo
        // /run/user/<uid>/gvfs que no le dice nada a nadie. Lo que decide es
        // `is_native`, no si hay ruta.
        let remoto = gio::File::for_uri("smb://nas/docs/notas/plan.md");
        assert!(!remoto.is_native());
        assert_eq!(carpeta_de(&remoto), "smb://nas/docs/notas");
        assert_eq!(ubicacion_de(&remoto), "smb://nas/docs/notas/plan.md");

        // Un documento en la raíz del recurso compartido. GIO nombra esa
        // raíz con barra final o sin ella según su versión (la de Arch y la
        // de Ubuntu 24.04 no coinciden), y eso aquí da igual: lo que se
        // comprueba es que sea el URI y no el montaje interno.
        let en_la_raiz = gio::File::for_uri("smb://nas/docs/plan.md");
        assert_eq!(
            carpeta_de(&en_la_raiz).trim_end_matches('/'),
            "smb://nas/docs"
        );
    }

    #[test]
    fn un_documento_local_conserva_el_nombre_y_la_carpeta_de_siempre() {
        let local = gio::File::for_path("/tmp/scribe-test/plan.md");
        assert_eq!(nombre_de(&local), "plan.md");
        assert_eq!(carpeta_de(&local), "/tmp/scribe-test");
        assert_eq!(ubicacion_de(&local), "/tmp/scribe-test/plan.md");
    }

    #[test]
    fn barra_de_pestanas_visible_solo_desde_dos() {
        // Con cero o una pestaña la barra se oculta; a partir de dos, aparece.
        assert!(!barra_visible(0));
        assert!(!barra_visible(1));
        assert!(barra_visible(2));
        assert!(barra_visible(3));
    }

    #[test]
    fn layout_con_cierre_a_la_izquierda_invierte_las_pestanas() {
        // Issue #133: «close» antes del colon = botones de ventana a la
        // izquierda = barra invertida; a la derecha del colon o sin «close»,
        // no se invierte.
        assert!(layout_invierte_pestanas("close,minimize,maximize:menu"));
        assert!(layout_invierte_pestanas("close:menu"));
        assert!(!layout_invierte_pestanas("menu:minimize,maximize,close"));
        assert!(!layout_invierte_pestanas("menu:maximize"));
        assert!(!layout_invierte_pestanas(""));
    }

    #[test]
    fn reload_limpio_con_cambios_recarga() {
        // Buffer limpio + fichero cambiado en disco: recarga automática.
        assert_eq!(decidir_recarga(true, true, true), AccionRecarga::Recargar);
    }

    #[test]
    fn reload_sucio_con_cambios_pregunta() {
        // Buffer con cambios + fichero cambiado: preguntar antes de descartar.
        assert_eq!(decidir_recarga(false, true, true), AccionRecarga::Preguntar);
    }

    #[test]
    fn reload_limpio_sin_cambios_no_hace_nada() {
        // Sin cambios externos no hay nada que atender.
        assert_eq!(decidir_recarga(true, false, true), AccionRecarga::Nada);
        assert_eq!(decidir_recarga(false, false, true), AccionRecarga::Nada);
    }

    #[test]
    fn reload_fichero_borrado_mantiene_el_buffer() {
        // Fichero borrado en disco: conservar el buffer y marcar sin guardar,
        // sin importar si el buffer estaba limpio o sucio.
        assert_eq!(
            decidir_recarga(true, true, false),
            AccionRecarga::MantenerSinFichero
        );
        assert_eq!(
            decidir_recarga(false, true, false),
            AccionRecarga::MantenerSinFichero
        );
    }

    #[test]
    fn cierre_borrador_vacio_no_pregunta() {
        // Borrador sin título con el buffer vacío: no hay nada que perder, se
        // cierra directamente aunque el flag de modificado siga activo (issue
        // #101: escribir y borrar todo no debe pedir confirmación).
        assert!(!requiere_confirmacion_cierre(true, false, true));
        assert!(!requiere_confirmacion_cierre(false, false, true));
    }

    #[test]
    fn cierre_borrador_con_texto_pregunta() {
        // Borrador sin título con contenido: perdería texto, confirmar.
        assert!(requiere_confirmacion_cierre(true, false, false));
    }

    #[test]
    fn cierre_fichero_modificado_pregunta() {
        // Documento con fichero: el vaciado del buffer es un cambio real
        // sobre el fichero en disco; confirmar. Limpio: cerrar directo.
        assert!(requiere_confirmacion_cierre(true, true, true));
        assert!(requiere_confirmacion_cierre(true, true, false));
        assert!(!requiere_confirmacion_cierre(false, true, true));
        assert!(!requiere_confirmacion_cierre(false, true, false));
    }

    /// Acciones de un modelo de menú, bajando por las secciones. Mira la
    /// acción y no la etiqueta: el texto depende del idioma, el nombre de la
    /// acción es el que conecta el menú con la ventana.
    fn acciones_del_menu(modelo: &gio::MenuModel) -> Vec<String> {
        let mut acciones = Vec::new();
        for i in 0..modelo.n_items() {
            if let Some(accion) = modelo
                .item_attribute_value(i, gio::MENU_ATTRIBUTE_ACTION, Some(glib::VariantTy::STRING))
                .and_then(|v| v.get::<String>())
            {
                acciones.push(accion);
            }
            if let Some(seccion) = modelo.item_link(i, gio::MENU_LINK_SECTION) {
                acciones.extend(acciones_del_menu(&seccion));
            }
        }
        acciones
    }

    #[test]
    fn el_menu_ofrece_lo_que_se_usa_a_diario() {
        // #303, con el vault encendido está todo lo que la aplicación ofrece.
        let menu = construir_menu_principal();
        menu.mostrar_vault(true);
        let acciones = acciones_del_menu(menu.modelo.upcast_ref());
        for esperada in [
            "win.toggle-sidebar",
            // El modo lectura cambia la ventana entera, no es un matiz de la
            // escritura (#269).
            "win.reading-mode",
            "win.focus-mode",
            "win.preferences",
            "win.show-help-overlay",
            "win.toggle-vault",
            "win.open-vault",
            "win.vault-unresolved",
        ] {
            assert!(
                acciones.iter().any(|a| a == esperada),
                "{esperada} tiene que estar en el menú; hay {acciones:?}"
            );
        }
        for fuera in [
            "win.toggle-preview",
            "win.sync-scroll",
            "win.typewriter-mode",
        ] {
            assert!(
                !acciones.iter().any(|a| a == fuera),
                "{fuera} se usa por atajo, no puede ocupar el menú; hay {acciones:?}"
            );
        }
    }

    #[test]
    fn lo_que_sale_del_menu_conserva_su_tecla() {
        // La condición para sacar algo del menú (#303): si no tiene tecla y
        // no sale en la ventana de atajos, no se ha escondido, se ha perdido.
        // El scroll sincronizado era justo ese caso: entró sin tecla (#270) y
        // el menú era su único acceso.
        let atajos = include_str!("shortcuts.ui");
        for (accion, titulo) in [
            ("win.toggle-preview", "Split View"),
            ("win.sync-scroll", "Sync Scrolling"),
            ("win.typewriter-mode", "Typewriter Mode"),
        ] {
            let teclas = ACELERADORES
                .iter()
                .find(|(a, _)| *a == accion)
                .map(|(_, t)| *t)
                .unwrap_or(&[]);
            assert!(
                !teclas.is_empty(),
                "{accion} ya no está en el menú, así que necesita tecla"
            );
            assert!(
                atajos.contains(&format!(">{titulo}<")),
                "«{titulo}» tiene que salir en la ventana de atajos, que es \
                 donde se buscan las teclas"
            );
        }
    }

    #[test]
    fn ninguna_tecla_sirve_para_dos_ordenes() {
        // Darle tecla al scroll sincronizado (#303) es fácil de hacer mal:
        // las combinaciones con Ctrl+Shift están casi todas cogidas.
        let mut vistas: Vec<(&str, &str)> = Vec::new();
        for (accion, teclas) in ACELERADORES {
            for tecla in *teclas {
                if let Some((otra, _)) = vistas.iter().find(|(_, t)| t == tecla) {
                    // Repetir la misma acción con la misma tecla es ruido,
                    // no un choque: lo dice y no falla.
                    assert_eq!(
                        *otra, *accion,
                        "«{tecla}» la quieren {otra} y {accion} a la vez"
                    );
                }
                vistas.push((accion, tecla));
            }
        }
    }

    #[test]
    fn el_vault_apagado_no_ocupa_el_menu() {
        // #293: el vault es opcional y nace apagado, así que apagado el menú
        // tiene que quedar como si el vault no existiera salvo por las dos
        // órdenes que lo gobiernan. Antes salían siempre sus cuatro órdenes
        // de navegación, y tres de ellas, sin vault, solo servían para avisar
        // de que no hay vault.
        let menu = construir_menu_principal();
        menu.mostrar_vault(false);
        let apagado = acciones_del_menu(menu.modelo.upcast_ref());
        for ausente in [
            "win.vault-today",
            "win.vault-inbox",
            "win.vault-unresolved",
            "win.vault-sort-recent",
        ] {
            assert!(
                !apagado.iter().any(|a| a == ausente),
                "{ausente} no puede estar en el menú con el modo apagado; hay {apagado:?}"
            );
        }
        // La puerta de entrada y el interruptor se quedan: sin ellos no
        // habría por dónde encender el modo.
        for presente in ["win.open-vault", "win.toggle-vault"] {
            assert!(
                apagado.iter().any(|a| a == presente),
                "{presente} tiene que estar siempre; hay {apagado:?}"
            );
        }

        // Encender trae sus órdenes y apagar se las vuelve a llevar, sin
        // dejar duplicados por el camino.
        menu.mostrar_vault(true);
        let encendido = acciones_del_menu(menu.modelo.upcast_ref());
        assert_eq!(
            encendido.iter().filter(|a| *a == "win.vault-today").count(),
            1,
            "las órdenes del vault se duplicaron; hay {encendido:?}"
        );
        menu.mostrar_vault(false);
        assert_eq!(
            acciones_del_menu(menu.modelo.upcast_ref()),
            apagado,
            "apagar el modo tiene que dejar el menú como estaba"
        );
    }
}
