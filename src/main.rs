use gettextrs::gettext;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::RefCell;
use std::ffi::OsStr;
use std::io::{IsTerminal, Read};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

mod arranque;
mod editor;
mod esquema;
mod export_css;
mod export_pdf;
mod export_themes;
mod file_manager;
mod guardado;
mod identidad;
mod linediff;
mod markdown_render;
mod markdown_view;
mod preferences;
mod presentacion;
mod preview;
mod recovery;
mod settings;
mod tema;
mod vault;
mod vault_report;
mod window;

use settings::AppSettings;
use window::ScribeWindow;

const APP_ID: &str = "io.github.gnacho.Scribe";
const GETTEXT_DOMAIN: &str = "scribe";

/// Iconos de la app empaquetados como recurso (issue #111); se registran al
/// arrancar para que los simbolicos propios se resuelvan aunque el binario
/// se ejecute sin datos instalados en ningun tema de iconos.
const ICONOS_GRESOURCE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/icons.gresource"));

/// Locale dir relative to the binary: <prefix>/bin/scribe -> <prefix>/share/locale.
/// Works for /usr, /usr/local, ~/.local and Flatpak (/app) installs alike.
fn init_gettext() {
    use gettextrs::{
        bind_textdomain_codeset, bindtextdomain, setlocale, textdomain, LocaleCategory,
    };
    // SAFETY: gettext-rs marks setlocale unsafe because locale is global
    // state; main() runs before any thread spawns, so this is safe.
    unsafe { setlocale(LocaleCategory::LcAll, "") };
    let locale_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("../share/locale")))
        .unwrap_or_else(|| std::path::PathBuf::from("/usr/local/share/locale"));
    let _ = bindtextdomain(GETTEXT_DOMAIN, locale_dir);
    let _ = textdomain(GETTEXT_DOMAIN);
    let _ = bind_textdomain_codeset(GETTEXT_DOMAIN, "UTF-8");
}

// Registro de ventanas vivas: ScribeWindow es la ancla fuerte de sus
// documentos (los closures de la ventana los capturan en Weak), así que hay
// que retenerla mientras su ventana GTK exista. Las ventanas cerradas se
// podan al destruirse (connect_destroy en build_window) y, por redundancia,
// al consultar el registro.
thread_local! {
    static WINDOWS: RefCell<Vec<Rc<ScribeWindow>>> = const { RefCell::new(Vec::new()) };
}

/// Poda el registro de ventanas sin bloquear si el `RefCell` ya está prestado
/// (issues #141 y #166). Soltar el último `Rc` de una ventana dispara su
/// `destroy`, y ese handler vuelve a pedir el registro: dentro de un
/// `borrow_mut` el reintento paniquea con `RefCell already borrowed`, y un
/// panic que atraviesa FFI aborta el proceso (SIGABRT al cerrar la ventana).
/// Si el préstamo está ocupado la poda se deja para la siguiente consulta.
fn podar_registro(mantener: impl Fn(&Rc<ScribeWindow>) -> bool) {
    let _ = WINDOWS.try_with(|list| {
        if let Ok(mut lista) = list.try_borrow_mut() {
            lista.retain(|w| mantener(w));
        }
    });
}

/// Guarda de «recuperación ya ofrecida»: el diálogo de snapshots pendientes
/// se muestra una sola vez por proceso, en la primera ventana construida
/// (aunque luego se abran más ventanas).
static RECUPERACION_OFRECIDA: AtomicBool = AtomicBool::new(false);

fn main() -> glib::ExitCode {
    init_gettext();
    gio::resources_register(
        &gio::Resource::from_data(&glib::Bytes::from_static(ICONOS_GRESOURCE))
            .expect("el recurso de iconos empaquetado es valido"),
    );
    let app = adw::Application::builder()
        .application_id(APP_ID)
        // HANDLES_OPEN para `scribe fichero.md` y «Abrir con»; HANDLES_COMMAND_LINE
        // para leer los argumentos en crudo y poder separar `ruta:línea:columna`.
        .flags(gio::ApplicationFlags::HANDLES_OPEN | gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();

    app.connect_startup(|app| {
        // CSS a nivel de aplicación (D9): antes cada Editor instalaba su
        // propio provider en el display y nunca lo retiraba; ahora hay uno
        // solo, registrado una vez, que Editor::set_font recarga.
        let css = gtk4::CssProvider::new();
        if let Some(display) = gdk4::Display::default() {
            gtk4::style_context_add_provider_for_display(
                &display,
                &css,
                gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
        editor::install_app_css(css);

        // Las acciones app.* deben existir: si no, las entradas del menú
        // salen grises y los aceleradores no hacen nada.
        let quit = gio::SimpleAction::new("quit", None);
        let weak = app.downgrade();
        quit.connect_activate(move |_, _| {
            if let Some(app) = weak.upgrade() {
                app.quit();
            }
        });
        app.add_action(&quit);

        let new_window = gio::SimpleAction::new("new-window", None);
        let weak = app.downgrade();
        new_window.connect_activate(move |_, _| {
            if let Some(app) = weak.upgrade() {
                build_window(&app).present();
            }
        });
        app.add_action(&new_window);

        for (action, accels) in [
            ("win.new-document", &["<Ctrl>n"][..]),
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
            // El vault (#274) va en Ctrl+Shift+V: en otras aplicaciones esa
            // combinación pega sin formato, pero aquí el texto pegado ya es
            // texto plano y no hay nada que quitarle, así que el hueco está
            // libre y queda al lado de las demás alternancias de vista.
            ("win.toggle-vault", &["<Ctrl><Shift>v"]),
            // Seguir el wikilink del cursor (#278). Ctrl+Intro estaba libre y
            // en el editor no compite con nada: Intro a secas sigue siendo
            // párrafo nuevo.
            ("win.follow-link", &["<Ctrl>Return", "<Ctrl>KP_Enter"]),
            // Navegación del vault (#282). Ctrl+Shift+D por «daily» y
            // Ctrl+Shift+I por «inbox»: las dos estaban libres y no compiten
            // con nada del editor.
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
            // La salida del modo lectura. El acelerador es global, pero la
            // acción solo está habilitada mientras se lee, y una acción
            // deshabilitada no consume la tecla: fuera del modo, Escape
            // sigue siendo de los popovers y de la barra de búsqueda.
            ("win.exit-reading", &["Escape"]),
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
        ] {
            app.set_accels_for_action(action, accels);
        }
    });

    app.connect_activate(|app| {
        build_window(app).present();
    });

    app.connect_open(|app, files, _hint| {
        // Los ficheros se abren como pestañas en la ventana activa; si no
        // hay ninguna, se crea una.
        let win = active_or_new_window(app);
        for file in files {
            // GIO puede entregar un fichero sin ruta local (un disco de red
            // montado por gvfs). Antes se descartaba en silencio y la ventana
            // se abría vacía sin decir nada (#250).
            win.open_file(file);
        }
        win.present();
    });

    app.connect_command_line(|app, cmdline| {
        // El primer argumento es el nombre del programa; las opciones
        // (empiezan por '-') se ignoran. El resto son ficheros, cada uno
        // resuelto a (ruta, posición de cursor opcional).
        let mut aperturas: Vec<(gio::File, Option<(u32, u32)>)> = Vec::new();
        for arg in cmdline.arguments().iter().skip(1) {
            if arg.to_string_lossy().starts_with('-') {
                continue;
            }
            aperturas.push(resolver_argumento(arg));
        }

        match arranque::accion_arranque(!aperturas.is_empty(), std::io::stdin().is_terminal()) {
            arranque::AccionArranque::LeerStdin => {
                // stdin redirigido (p. ej. `git diff | scribe`): abrir el
                // texto como documento sin título, marcado sin guardar.
                // Con stdin VACÍO (los lanzamientos de escritorio dejan stdin
                // en /dev/null) la ventana es blanca: abrir un borrador vacío
                // lo marcaba modificado de nacimiento y rompía la
                // reutilización de la pestaña «Sin título» (issue #135).
                let mut texto = String::new();
                let _ = std::io::stdin().read_to_string(&mut texto);
                let win = active_or_new_window(app);
                if !texto.is_empty() {
                    win.open_untitled(texto);
                }
                win.present();
            }
            arranque::AccionArranque::AbrirFicheros => {
                let win = active_or_new_window(app);
                for (fichero, posicion) in aperturas {
                    match posicion {
                        Some((linea, columna)) => win.open_file_at(&fichero, linea, columna),
                        None => win.open_file(&fichero),
                    }
                }
                win.present();
            }
            arranque::AccionArranque::VentanaVacia => {
                active_or_new_window(app).present();
            }
        }
        0
    });

    let code = app.run();
    // Al terminar el bucle se sueltan las ventanas ANTES de que el proceso
    // entre en los dtors del thread_local WINDOWS (issue #141), y se sueltan
    // FUERA del préstamo (issue #166): soltar el último Rc destruye la ventana
    // y su `destroy` vuelve a pedir el registro. Con `clear()` el drop ocurría
    // dentro del `borrow_mut` y el reintento abortaba el proceso al cerrar.
    let ventanas: Vec<Rc<ScribeWindow>> = WINDOWS
        .try_with(|list| std::mem::take(&mut *list.borrow_mut()))
        .unwrap_or_default();
    drop(ventanas);
    code
}

fn build_window(app: &adw::Application) -> Rc<ScribeWindow> {
    // Los iconos propios viven tambien en un GResource (issue #111): se añade
    // su prefijo al tema del display una sola vez por proceso.
    static ICONOS_EN_TEMA: AtomicBool = AtomicBool::new(false);
    if !ICONOS_EN_TEMA.swap(true, Ordering::SeqCst) {
        if let Some(display) = gdk4::Display::default() {
            gtk4::IconTheme::for_display(&display)
                .add_resource_path("/io/github/gnacho/Scribe/icons");
        }
    }
    let settings = Rc::new(AppSettings::new());
    let win = Rc::new(ScribeWindow::new(app, &settings));
    WINDOWS.with(|list| list.borrow_mut().push(win.clone()));
    // Poda estructural (revision): al destruirse la ventana GTK sale del
    // registro. Antes solo se podaba al consultarlo (connect_open) y la
    // memoria de las ventanas cerradas se acumulaba toda la sesion. El
    // handler no captura nada: usar `dead` evita un autociclo.
    win.window.connect_destroy(|dead| {
        // El proceso puede estar destruyendo ya el thread_local WINDOWS
        // (issue #141) o recorriéndolo mientras se suelta el Rc de esta
        // ventana (issue #166): la poda es no bloqueante y, si el registro no
        // está disponible, no hay nada que podar.
        podar_registro(|w| {
            w.window.upcast_ref::<gtk4::Window>() != dead.upcast_ref::<gtk4::Window>()
        });
    });
    // Oferta de recuperación de snapshots pendientes (issue #23), una sola
    // vez por arranque.
    ofrecer_recuperacion(&win);
    win
}

/// Ofrece recuperar los snapshots pendientes al arrancar (issue #23): si
/// quedan documentos sin guardar de una ejecución anterior que murió, se
/// muestra un diálogo con tres acciones: recuperar todo, descartar todo o
/// decidir más tarde.
fn ofrecer_recuperacion(win: &Rc<ScribeWindow>) {
    if RECUPERACION_OFRECIDA.swap(true, Ordering::SeqCst) {
        return;
    }
    let dir = recovery::dir_recuperacion();
    let snapshots = recovery::listar_snapshots(&dir);
    if snapshots.is_empty() {
        return;
    }
    let titulos: Vec<String> = snapshots.iter().map(|s| s.titulo.clone()).collect();
    let cuerpo = titulos.join("\n");
    // El diálogo espera a que la ventana esté en pantalla (#291). Esto corre
    // dentro de `build_window`, o sea ANTES del `present()` de quien la ha
    // construido: presentarlo aquí mismo lo dejaba debajo de la ventana,
    // modal e invisible, con la aplicación bloqueada y sin decir por qué.
    let win = win.clone();
    presentacion::al_estar_en_pantalla(&win.window.clone(), move || {
        mostrar_oferta(&win, dir, snapshots, cuerpo);
    });
}

/// El diálogo de la oferta de recuperación, ya con la ventana en pantalla.
fn mostrar_oferta(
    win: &Rc<ScribeWindow>,
    dir: std::path::PathBuf,
    snapshots: Vec<recovery::Snapshot>,
    cuerpo: String,
) {
    let dialog = adw::MessageDialog::new(
        Some(&win.window),
        Some(&gettext("Recover unsaved documents?")),
        Some(&cuerpo),
    );
    dialog.add_response("recover", &gettext("_Recover All"));
    dialog.add_response("discard", &gettext("_Discard All"));
    dialog.add_response("later", &gettext("Decide Later"));
    dialog.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
    dialog.set_response_appearance("recover", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("recover"));
    dialog.set_close_response("later");
    let win = win.clone();
    dialog.choose(gio::Cancellable::NONE, move |response| {
        match response.as_str() {
            "recover" => {
                for s in &snapshots {
                    // La ubicación del snapshot es un URI, o una ruta
                    // absoluta si lo escribió una versión anterior a #250:
                    // `for_commandline_arg` resuelve las dos.
                    win.open_recovered(
                        s.texto.clone(),
                        s.ubicacion.as_deref().map(gio::File::for_commandline_arg),
                    );
                }
                for s in &snapshots {
                    let _ = recovery::borrar_snapshot(&dir, &s.nombre);
                }
            }
            "discard" => {
                for s in &snapshots {
                    let _ = recovery::borrar_snapshot(&dir, &s.nombre);
                }
            }
            // "later" (o cierre del diálogo): no se tocan los snapshots; se
            // ofrecerán de nuevo en el próximo arranque.
            _ => {}
        }
    });
}

/// La ventana activa de Scribe, o una nueva si no hay ninguna. Poda del
/// registro las ventanas que la aplicación ya ha olvidado (cerradas).
fn active_or_new_window(app: &adw::Application) -> Rc<ScribeWindow> {
    // Poda sin retener el préstamo: `Vec::retain` suelta los Rc descartados y
    // uno de ellos puede ser el último de su ventana (issues #141 y #166).
    let open = app.windows();
    podar_registro(|w| open.contains(w.window.upcast_ref::<gtk4::Window>()));
    let found = WINDOWS.with(|list| {
        let lista = list.borrow();
        app.active_window().and_then(|active| {
            lista
                .iter()
                .find(|w| w.window.upcast_ref::<gtk4::Window>() == &active)
                .cloned()
        })
    });
    found.unwrap_or_else(|| build_window(app))
}

/// Resuelve un argumento de la línea de órdenes a (fichero, posición
/// opcional).
///
/// `for_commandline_arg` acepta tanto una ruta, relativa o absoluta, como un
/// URI (`smb://servidor/share/nota.md`), así que Scribe abre lo mismo que
/// cualquier otra aplicación GNOME (#250). Si el sufijo `:N:N` es numérico
/// pero el fichero no existe, el argumento entero se trata como un nombre
/// normal: no se inventan ficheros.
fn resolver_argumento(arg: &OsStr) -> (gio::File, Option<(u32, u32)>) {
    let texto = arg.to_string_lossy();
    if let Ok((ruta, Some((linea, columna)))) = arranque::parsear_argumento(&texto) {
        let fichero = gio::File::for_commandline_arg(&ruta);
        // La comprobación solo se hace en local. Preguntar por un documento
        // remoto aquí bloquearía el arranque mientras contesta el servidor, y
        // esto corre antes de que haya ventana (#250 fase 5). Para esos se
        // acepta la posición: un nombre remoto acabado en «:N:N» es más raro
        // que querer saltar a una línea.
        let aceptar = match fichero.path() {
            Some(p) => p.exists(),
            None => true,
        };
        if aceptar {
            return (fichero, Some((linea, columna)));
        }
    }
    (gio::File::for_commandline_arg(arg), None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn la_ubicacion_de_un_snapshot_se_resuelve_en_los_dos_formatos() {
        // #250 fase 4: el snapshot de recuperación anota un URI, pero los
        // escritos por versiones anteriores llevan una ruta absoluta. Los dos
        // se resuelven con la misma llamada, que es lo que permite actualizar
        // sin perder una recuperación pendiente.
        let antiguo = gio::File::for_commandline_arg("/home/ana/notas/plan.md");
        assert_eq!(
            antiguo.path().as_deref(),
            Some(Path::new("/home/ana/notas/plan.md"))
        );

        let nuevo = gio::File::for_commandline_arg("file:///home/ana/notas/plan.md");
        assert_eq!(nuevo.path(), antiguo.path());

        // Y el caso que motivó la fase: un documento que no es local conserva
        // su sitio en vez de recuperarse como borrador.
        let remoto = gio::File::for_commandline_arg("smb://nas/docs/plan.md");
        assert_eq!(remoto.uri(), "smb://nas/docs/plan.md");
        assert_eq!(remoto.path(), None);
    }

    #[test]
    fn un_argumento_puede_ser_una_ruta_o_un_uri() {
        use std::ffi::OsString;
        // #250: la línea de órdenes acepta lo mismo que cualquier otra
        // aplicación GNOME. Un URI no tiene ruta local y aun así se resuelve.
        let (fichero, posicion) = resolver_argumento(&OsString::from("smb://host/share/nota.md"));
        assert_eq!(fichero.uri(), "smb://host/share/nota.md");
        assert_eq!(fichero.path(), None);
        assert_eq!(posicion, None);

        // Una ruta absoluta sigue funcionando igual que siempre.
        let (fichero, _) = resolver_argumento(&OsString::from("/tmp/nota.md"));
        assert_eq!(fichero.path().as_deref(), Some(Path::new("/tmp/nota.md")));

        // El sufijo :N:N sobre un fichero que no existe no inventa ficheros:
        // el argumento entero es el nombre.
        let (fichero, posicion) = resolver_argumento(&OsString::from("/tmp/no-existe.md:42:7"));
        assert_eq!(posicion, None);
        assert_eq!(
            fichero.path().as_deref(),
            Some(Path::new("/tmp/no-existe.md:42:7"))
        );
    }

    /// Regresión de los issues #141 y #166: el `destroy` de una ventana
    /// vuelve a pedir el registro mientras el apagado lo está vaciando. Si la
    /// poda usa `borrow_mut()` a secas, el reintento paniquea dentro del
    /// handler y, como el panic atraviesa FFI, el proceso muere con SIGABRT
    /// (la notificación de crash de ABRT al cerrar). La reproducción real
    /// necesita un gestor de ventanas, así que aquí se cubre el invariante
    /// que rompía: podar con el `RefCell` ya prestado no debe paniquear.
    #[test]
    fn la_poda_no_paniquea_con_el_registro_prestado() {
        WINDOWS.with(|list| {
            let _prestamo = list.borrow_mut();
            podar_registro(|_| false);
        });
    }
}
