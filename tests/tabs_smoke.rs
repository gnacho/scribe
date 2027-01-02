//! Smoke test headless del modelo de pestañas (AdwTabView): crea una ventana
//! bajo xvfb y ejercita el ciclo de vida completo - apertura vía acciones,
//! deduplicación por ruta canónica, cierre sin cambios, refresco del título
//! al cambiar de pestaña, punto «• » al modificar, guardado, y la regla D5
//! (al cerrar la última pestaña queda una en blanco).
//!
//! 🔥 UNO POR EJECUCIÓN: cada test de este fichero llama a `gtk4::init()`, que
//! solo puede correr una vez por proceso, así que lanzarlos juntos cuelga el
//! binario. Van siempre con filtro:
//!
//!   dbus-run-session -- xvfb-run -a cargo test --test tabs_smoke <filtro> \
//!       -- --ignored --test-threads=1
//!
//! `dbus-run-session` tampoco es opcional: heredando el bus de la sesión del
//! escritorio, `app.register` puede quedarse esperando hasta expirar
//! (g-io-error-quark 24) y el test muere antes de abrir la ventana.

// Los módulos de la app se incluyen vía #[path] y el harness solo ejercita
// parte de su API: el resto aparece como código muerto aunque la app sí lo
// use (mismo criterio que tests/crash_stress.rs).
#![allow(dead_code)]

#[path = "../src/tema.rs"]
mod tema;

#[path = "../src/editor.rs"]
mod editor;
#[path = "../src/esquema.rs"]
mod esquema;
#[path = "../src/export_css.rs"]
mod export_css;
#[path = "../src/export_pdf.rs"]
mod export_pdf;
#[path = "../src/export_themes.rs"]
mod export_themes;
#[path = "../src/file_manager.rs"]
mod file_manager;
#[path = "../src/guardado.rs"]
mod guardado;
#[path = "../src/identidad.rs"]
mod identidad;
#[path = "../src/linediff.rs"]
mod linediff;
#[path = "../src/markdown_render.rs"]
mod markdown_render;
#[path = "../src/markdown_view.rs"]
mod markdown_view;
#[path = "../src/preferences.rs"]
mod preferences;
#[path = "../src/preview.rs"]
mod preview;
#[path = "../src/recovery.rs"]
mod recovery;
#[path = "../src/settings.rs"]
mod settings;
#[path = "../src/vault.rs"]
mod vault;
#[path = "../src/vault_report.rs"]
mod vault_report;
#[path = "../src/window.rs"]
mod window;

use gtk4::prelude::*;
use settings::AppSettings;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};
use window::ScribeWindow;

/// Bombea el main context durante `ms` milisegundos: drena los debounces de
/// decoración y los refrescos diferidos de título/TOC/preview.
fn pump(ctx: &gtk4::glib::MainContext, ms: u64) {
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(ms) {
        while ctx.iteration(false) {}
        std::thread::sleep(Duration::from_millis(4));
    }
}

/// Bombea el bucle hasta que `cond` se cumple, como mucho `ms` milisegundos.
///
/// Abrir un documento es asíncrono desde #250 fase 5, así que esperar un rato
/// fijo y dar por hecho que ha terminado es una moneda al aire: con la máquina
/// ocupada, la lectura llega tarde y el test cuenta pestañas de menos (#301).
/// Esto espera a la condición y solo se rinde al final.
fn esperar_a(ctx: &gtk4::glib::MainContext, ms: u64, cond: impl Fn() -> bool) -> bool {
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(ms) {
        while ctx.iteration(false) {}
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(4));
    }
    cond()
}

/// Renderiza la ventana a PNG (misma técnica que tests/render_shot.rs) para
/// tener prueba visual de la barra de pestañas.
fn shot(win: &gtk4::Window, path: &std::path::Path) {
    let w = win.width() as f64;
    let h = win.height() as f64;
    let paintable = gtk4::WidgetPaintable::new(Some(win));
    let snapshot = gtk4::Snapshot::new();
    paintable.snapshot(&snapshot, w, h);
    let node = snapshot.to_node().expect("snapshot sin nodo raíz");
    let renderer = win
        .native()
        .expect("sin native")
        .renderer()
        .expect("sin renderer");
    let texture = renderer.render_texture(&node, None);
    texture.save_to_png(path).expect("guardar png");
}

/// Desambigua `activate_action`: en una ventana conviven ActionGroupExt y
/// WidgetExt; queremos el de Widget (acciones `win.*`).
fn act(
    win: &libadwaita::ApplicationWindow,
    name: &str,
    param: Option<&gtk4::glib::Variant>,
) -> Result<(), gtk4::glib::BoolError> {
    gtk4::prelude::WidgetExt::activate_action(win, name, param)
}
#[test]
#[ignore = "requiere display: lo ejecuta make check-gui"]
fn ciclo_de_vida_de_pestanas() {
    gtk4::init().expect("GTK necesita un display; ejecuta bajo xvfb-run");
    libadwaita::init().expect("libadwaita init");

    // Sin GSETTINGS_SCHEMA_DIR el esquema no se encuentra y AppSettings
    // trabaja con los valores por defecto: el test no toca el dconf real.
    let app = libadwaita::Application::builder()
        .application_id("io.github.gnacho.Scribe.TabsSmoke")
        .build();
    app.register(gtk4::gio::Cancellable::NONE)
        .expect("registrar la app de test");

    let settings = Rc::new(AppSettings::new());
    let win = ScribeWindow::new(&app, &settings);
    win.present();

    let ctx = gtk4::glib::MainContext::default();
    pump(&ctx, 300);

    // La ventana arranca con una pestaña en blanco.
    assert_eq!(win.page_count(), 1, "la ventana arranca con una en blanco");
    assert_eq!(win.document_count(), 1);

    // Tres documentos de muestra en el directorio temporal.
    let dir = std::env::temp_dir().join("scribe-tabs-smoke");
    std::fs::create_dir_all(&dir).expect("crear dir temporal");
    let paths: Vec<PathBuf> = ["alfa.md", "beta.md", "gamma.md"]
        .iter()
        .map(|n| dir.join(n))
        .collect();
    for (i, p) in paths.iter().enumerate() {
        std::fs::write(p, format!("# Doc {i}\n\ncontenido de prueba {i}\n"))
            .expect("escribir doc de prueba");
    }

    // Abrir los tres vía la acción win.open-recent (la misma vía que el menú
    // de recientes; no necesita diálogo). La primera apertura reutiliza la
    // pestaña virgen, así que quedan exactamente 3.
    for (i, p) in paths.iter().enumerate() {
        let target = p.to_string_lossy().to_string().to_variant();
        act(&win.window, "win.open-recent", Some(&target)).expect("activar win.open-recent");
        // Se espera a que el documento esté dentro en vez de contar con que
        // 150 ms bastan: la lectura es asíncrona y la máquina puede estar
        // ocupada. No basta con contar pestañas, porque la primera apertura
        // reutiliza la virgen y el número no cambia; lo que distingue a una
        // pestaña cargada de la virgen es que su buffer tiene texto.
        let esperadas = i + 1;
        esperar_a(&ctx, 5000, || {
            win.page_count() as usize == esperadas
                && win.active_buffer().is_some_and(|b| b.char_count() > 0)
        });
    }
    assert_eq!(win.page_count(), 3, "tres documentos, tres pestañas");
    assert_eq!(win.document_count(), 3);

    // Prueba visual: la barra de pestañas con los tres documentos.
    let shots_dir = std::path::Path::new("/mnt/agents/work/shots");
    if shots_dir.is_dir() {
        shot(
            &win.window.clone().upcast(),
            &shots_dir.join("pestanas.png"),
        );
    }

    // D6/R5: reabrir un path ya abierto no crea pestaña; selecciona la
    // existente (el título de la ventana pasa a ser el suyo).
    win.open_path(&paths[0]);
    pump(&ctx, 150);
    assert_eq!(win.page_count(), 3, "dedupe por ruta canónica");
    assert_eq!(win.document_count(), 3);
    let title = win
        .window
        .title()
        .map(|t| t.to_string())
        .unwrap_or_default();
    assert!(title.contains("alfa.md"), "título inesperado: {title}");

    // Cerrar la pestaña activa sin cambios: no hay diálogo.
    act(&win.window, "win.close-tab", None).expect("activar win.close-tab");
    pump(&ctx, 150);
    assert_eq!(win.page_count(), 2, "cerrar sin cambios cierra");
    assert_eq!(win.document_count(), 2);
    // Tras cerrar alfa queda seleccionada su vecina (beta).
    let title = win
        .window
        .title()
        .map(|t| t.to_string())
        .unwrap_or_default();
    assert!(title.contains("beta.md"), "título inesperado: {title}");

    // Modificar la activa marca el título con «• »…
    act(&win.window, "win.bold", None).expect("activar win.bold");
    pump(&ctx, 150);
    let title = win
        .window
        .title()
        .map(|t| t.to_string())
        .unwrap_or_default();
    assert!(
        title.starts_with('•'),
        "el título debe marcarse al modificar: {title}"
    );
    // …y win.save (tiene fichero, sin diálogo) lo quita.
    act(&win.window, "win.save", None).expect("activar win.save");
    pump(&ctx, 150);
    let title = win
        .window
        .title()
        .map(|t| t.to_string())
        .unwrap_or_default();
    assert!(
        !title.starts_with('•'),
        "el título debe limpiarse al guardar: {title}"
    );

    // Cambiar de pestaña refresca el título de la ventana.
    act(&win.window, "win.tab-next", None).expect("activar win.tab-next");
    pump(&ctx, 150);
    let title = win
        .window
        .title()
        .map(|t| t.to_string())
        .unwrap_or_default();
    assert!(title.contains("gamma.md"), "título inesperado: {title}");
    act(&win.window, "win.tab-prev", None).expect("activar win.tab-prev");
    pump(&ctx, 150);
    let title = win
        .window
        .title()
        .map(|t| t.to_string())
        .unwrap_or_default();
    assert!(title.contains("beta.md"), "título inesperado: {title}");

    // D5: al cerrar todas queda una pestaña en blanco; la ventana no se
    // cierra.
    act(&win.window, "win.close-tab", None).expect("cerrar beta");
    pump(&ctx, 150);
    act(&win.window, "win.close-tab", None).expect("cerrar gamma");
    pump(&ctx, 150);
    assert_eq!(win.page_count(), 1, "D5: queda una pestaña en blanco");
    assert_eq!(win.document_count(), 1);
    let title = win
        .window
        .title()
        .map(|t| t.to_string())
        .unwrap_or_default();
    // El titulo del borrador pasa por gettext desde el issue #14: se compara
    // con el mismo msgid que usa la ventana, para no depender de que el
    // catalogo este instalado (aqui no lo esta: el dominio y el idioma solo los
    // fija main).
    assert!(
        title.contains(gettextrs::gettext("Untitled").as_str()),
        "la pestaña nueva es un borrador: {title}"
    );

    // Los documentos cerrados sin cambios no dejaron diálogos colgados.
    assert_eq!(win.page_count(), win.document_count() as i32);

    // Cierre de ventana sin modificados: prospera sin diálogos.
    win.window.close();
    pump(&ctx, 100);

    std::fs::remove_dir_all(&dir).ok();
}

/// Issue #101: un borrador sin título cuyo buffer está vacío se cierra sin
/// el diálogo «Guardar/Descartar/Cancelar», aunque el flag de modificado
/// siga activo (escribir y borrar todo). Con un diálogo pendiente la
/// pestaña seguiría abierta, así que page_count discrimina el resultado.
#[test]
#[ignore = "requiere display: lo ejecuta make check-gui"]
fn cierre_borrador_vacio_sin_dialogo() {
    gtk4::init().expect("GTK necesita un display; ejecuta bajo xvfb-run");
    libadwaita::init().expect("libadwaita init");

    let app = libadwaita::Application::builder()
        .application_id("app.scribe.Scribe.UntitledCloseSmoke")
        .build();
    app.register(gtk4::gio::Cancellable::NONE)
        .expect("registrar la app de test");

    let settings = Rc::new(AppSettings::new());
    let win = ScribeWindow::new(&app, &settings);
    win.present();

    let ctx = gtk4::glib::MainContext::default();
    pump(&ctx, 300);

    // Un documento con fichero (la primera apertura reutiliza la pestaña
    // virgen del arranque) y un borrador sin título: dos pestañas.
    let dir = std::env::temp_dir().join("scribe-untitled-close-smoke");
    std::fs::create_dir_all(&dir).expect("crear dir temporal");
    let path = dir.join("alfa.md");
    std::fs::write(&path, "# Alfa\n\ncontenido de prueba\n").expect("escribir doc de prueba");
    win.open_path(&path);
    pump(&ctx, 150);
    assert_eq!(
        win.page_count(),
        1,
        "la apertura reutiliza la pestaña virgen"
    );

    act(&win.window, "win.new-document", None).expect("activar win.new-document");
    pump(&ctx, 150);
    assert_eq!(win.page_count(), 2, "borrador nuevo en segunda pestaña");

    // Escribir en el borrador activo…
    let buffer = win.active_buffer().expect("buffer del borrador activo");
    assert_eq!(buffer.char_count(), 0, "el borrador nuevo está vacío");
    let mut iter = buffer.end_iter();
    buffer.insert(&mut iter, "escrito y borrado\n");
    pump(&ctx, 150);
    let title = win
        .window
        .title()
        .map(|t| t.to_string())
        .unwrap_or_default();
    assert!(
        title.starts_with('•'),
        "escribir marca el título con «• »: {title}"
    );

    // …y borrarlo todo: el buffer queda vacío pero el documento sigue
    // marcado como modificado (el flag no se reevalúa al borrar).
    let mut start = buffer.start_iter();
    let mut end = buffer.end_iter();
    buffer.delete(&mut start, &mut end);
    pump(&ctx, 150);
    assert_eq!(buffer.char_count(), 0, "el buffer quedó vacío");

    // Cerrar el borrador: al estar vacío no hay nada que perder y cierra
    // directamente; si apareciera el diálogo la pestaña seguiría abierta.
    act(&win.window, "win.close-tab", None).expect("cerrar el borrador");
    pump(&ctx, 150);
    assert_eq!(
        win.page_count(),
        1,
        "el borrador vacío cierra sin diálogo (issue #101)"
    );
    assert_eq!(win.document_count(), 1);
    let title = win
        .window
        .title()
        .map(|t| t.to_string())
        .unwrap_or_default();
    assert!(
        title.contains("alfa.md"),
        "queda el documento con fichero: {title}"
    );

    win.window.close();
    pump(&ctx, 100);

    std::fs::remove_dir_all(&dir).ok();
}

/// Busca el primer AdwSplitButton del árbol de widgets (el «Abrir» de la
/// cabecera) sin asumir la estructura interna de la ToolbarView.
fn busca_split_button(w: &gtk4::Widget) -> Option<libadwaita::SplitButton> {
    if let Ok(split) = w.clone().downcast::<libadwaita::SplitButton>() {
        return Some(split);
    }
    let mut child = w.first_child();
    while let Some(c) = child {
        if let Some(found) = busca_split_button(&c) {
            return Some(found);
        }
        child = c.next_sibling();
    }
    None
}

/// Primera `GtkLabel` del árbol de `w` con texto.
fn busca_etiqueta(w: &gtk4::Widget) -> Option<String> {
    if let Ok(label) = w.clone().downcast::<gtk4::Label>() {
        let texto = label.label().to_string();
        if !texto.is_empty() {
            return Some(texto);
        }
    }
    let mut child = w.first_child();
    while let Some(c) = child {
        if let Some(found) = busca_etiqueta(&c) {
            return Some(found);
        }
        child = c.next_sibling();
    }
    None
}

/// El desplegable del botón «Abrir» nunca se abre en blanco (issue #110), ni
/// con una fila de menú muerta cuando no hay recientes (issue #131): con cero
/// recientes lleva un `GtkPopover` con una etiqueta, y con recientes un
/// `GtkPopoverMenu` con sus entradas. `refresh_recents` intercambia los dos.
///
/// El test anterior a #131 pedía `menu_model()` en los dos casos y fallaba
/// desde entonces sin que nadie lo viera, por ser `#[ignore]` (issue #267).
#[test]
#[ignore = "requiere display: lo ejecuta make check-gui"]
fn menu_recientes_nunca_vacio() {
    // Los ajustes de este test no pueden tocar el dconf de quien lo ejecuta:
    // escribe en recent-files, que es una lista que el usuario ve.
    std::env::set_var("GSETTINGS_BACKEND", "memory");

    gtk4::init().expect("GTK necesita un display; ejecuta bajo xvfb-run");
    libadwaita::init().expect("libadwaita init");

    let app = libadwaita::Application::builder()
        .application_id("io.github.gnacho.Scribe.RecentSmoke")
        .build();
    app.register(gtk4::gio::Cancellable::NONE)
        .expect("registrar la app de test; ejecuta bajo dbus-run-session");

    let settings = Rc::new(AppSettings::new());
    let ctx = gtk4::glib::MainContext::default();

    // ---- sin recientes ----
    settings.clear_recent_files();
    let win = ScribeWindow::new(&app, &settings);
    win.present();
    pump(&ctx, 300);

    let split = busca_split_button(&win.window.clone().upcast())
        .expect("el SplitButton «Abrir» existe en la cabecera");
    let popover = split
        .popover()
        .expect("el SplitButton siempre tiene desplegable (issue #110)");
    assert!(
        popover.clone().downcast::<gtk4::PopoverMenu>().is_err(),
        "sin recientes el desplegable es la etiqueta, no un menú (issue #131)"
    );
    assert!(
        busca_etiqueta(&popover.clone().upcast()).is_some_and(|t| !t.trim().is_empty()),
        "el desplegable sin recientes tiene que explicar que no hay nada"
    );
    win.window.close();
    pump(&ctx, 100);

    // ---- con recientes ----
    // Un fichero de verdad: un reciente que ya no está en disco se enseña
    // como «Not found» y no entra en el menú.
    let dir = std::env::temp_dir().join("scribe-recent-smoke");
    std::fs::create_dir_all(&dir).expect("crear el directorio del test");
    let doc = dir.join("reciente.md");
    std::fs::write(&doc, "# Reciente\n").expect("escribir el documento");
    settings.push_recent_file(&gtk4::gio::File::for_path(&doc).uri());
    if settings.recent_files().is_empty() {
        // Sin el esquema GSettings instalado, AppSettings trabaja con los
        // valores por defecto y no guarda nada: este medio test no se puede
        // montar, y decirlo es mejor que dar por bueno lo que no se probó.
        eprintln!("sin esquema GSettings: no se prueba el caso con recientes");
        return;
    }
    let win = ScribeWindow::new(&app, &settings);
    win.present();
    pump(&ctx, 300);

    let split = busca_split_button(&win.window.clone().upcast())
        .expect("el SplitButton «Abrir» existe en la cabecera");
    // Por el popover y no por `split.menu_model()`: la ventana le pone un
    // `GtkPopoverMenu` ya construido con `set_popover`, así que la propiedad
    // `menu-model` del AdwSplitButton se queda vacía. Pedirla era lo que
    // hacía fallar este test (#267).
    let menu = split
        .popover()
        .and_then(|p| p.downcast::<gtk4::PopoverMenu>().ok())
        .and_then(|p| p.menu_model())
        .expect("con recientes el desplegable es un menú");
    assert!(
        menu.n_items() >= 1,
        "el menú de recientes no puede quedar vacío habiendo recientes"
    );
    std::fs::remove_dir_all(&dir).ok();

    win.window.close();
    pump(&ctx, 100);
}

/// A change on disk to a document without unsaved edits is reloaded at
/// once, without the window losing and getting back the focus.
#[test]
#[ignore = "requiere display: lo ejecuta make check-gui"]
fn recarga_sin_cambio_de_foco() {
    gtk4::init().expect("GTK needs a display; run under xvfb-run");
    libadwaita::init().expect("libadwaita init");
    let app = libadwaita::Application::builder()
        .application_id("io.github.gnacho.Scribe.ReloadSmoke")
        .build();
    app.register(gtk4::gio::Cancellable::NONE)
        .expect("register the test app");
    let settings = Rc::new(AppSettings::new());
    let win = ScribeWindow::new(&app, &settings);
    win.present();
    let ctx = gtk4::glib::MainContext::default();
    pump(&ctx, 300);

    let dir = std::env::temp_dir().join("scribe-reload-smoke");
    std::fs::create_dir_all(&dir).expect("create temporary dir");
    let path = dir.join("plan.md");
    std::fs::write(&path, "# Plan\n\nbefore\n").expect("write doc");
    win.open_path(&path);
    pump(&ctx, 300);

    std::fs::write(&path, "# Plan\n\nafter\n").expect("change doc on disk");
    pump(&ctx, 1000);

    let buffer = win.active_buffer().expect("active document");
    let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
    assert_eq!(
        text.as_str(),
        "# Plan\n\nafter\n",
        "the change on disk was not reloaded"
    );

    win.window.close();
    pump(&ctx, 100);
}
