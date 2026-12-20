//! Panel de backlinks del modo vault (#280): qué notas enlazan a la que se
//! está editando, con el contexto de la línea, y qué pasa al guardar.
//!
//! Como en las otras fases, lo primero que se prueba es el interruptor: con
//! el modo apagado la sección no existe.
//!
//! Run: dbus-run-session -- xvfb-run -a cargo test --test backlinks \
//!          -- --ignored --test-threads=1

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
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};
use window::ScribeWindow;

fn pump(ctx: &gtk4::glib::MainContext, ms: u64) {
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(ms) {
        while ctx.iteration(false) {}
        std::thread::sleep(Duration::from_millis(4));
    }
}

/// ¿El esquema que GLib va a cargar trae ya las claves del modo vault? Pedir
/// una que no existe no da error: aborta el proceso.
fn schema_has_vault_keys() -> bool {
    gtk4::gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup("io.github.gnacho.Scribe", true))
        .is_some_and(|schema| schema.has_key("vault-mode") && schema.has_key("vault-uri"))
}

fn write(root: &Path, rel: &str, body: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().expect("la nota tiene carpeta")).expect("crear carpeta");
    std::fs::write(path, body).expect("escribir la nota");
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "scribe-backlinks-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after the epoch")
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("crear la carpeta");
    dir
}

/// Un vault donde «notes» recibe un enlace desde una subcarpeta y «index» no
/// recibe ninguno: las dos mitades del panel en el mismo sitio.
fn make_vault() -> PathBuf {
    let root = temp_dir("vault");
    write(&root, "index.md", "# Index\n\nNothing links here yet.\n");
    write(&root, "notes.md", "# Notes\n\nSomething.\n");
    write(
        &root,
        "projects/plan.md",
        "---\ntitle: The plan\n---\n\n# Plan\n\nIt links to [[notes]] from here.\n",
    );
    root
}

#[test]
#[ignore = "requiere display: dbus-run-session -- xvfb-run -a cargo test --test backlinks -- --ignored --test-threads=1"]
fn el_panel_de_backlinks_dice_quien_enlaza_y_se_pone_al_dia_al_guardar() {
    std::env::set_var("GSETTINGS_BACKEND", "memory");

    gtk4::init().expect("GTK necesita un display; ejecuta bajo xvfb-run");
    libadwaita::init().expect("libadwaita init");

    let app = libadwaita::Application::builder()
        .application_id("io.github.gnacho.Scribe.BacklinksTest")
        .build();
    app.register(gtk4::gio::Cancellable::NONE)
        .expect("registrar la app de test; ejecuta bajo dbus-run-session");

    if !schema_has_vault_keys() {
        eprintln!(
            "el esquema GSettings visible no tiene las claves del vault: \
             ejecuta `make check`, que compila el del repo, o exporta \
             GSETTINGS_SCHEMA_DIR. No se prueba."
        );
        return;
    }

    let root = make_vault();
    let settings = Rc::new(AppSettings::new());
    settings.set_vault_mode(false);
    settings.set_vault_uri(&gtk4::gio::File::for_path(&root).uri());
    if settings.vault_uri().is_empty() {
        eprintln!("sin esquema GSettings: los ajustes no se guardan, no se prueba");
        std::fs::remove_dir_all(&root).ok();
        return;
    }

    let win = ScribeWindow::new(&app, &settings);
    win.present();
    let ctx = gtk4::glib::MainContext::default();
    pump(&ctx, 300);

    // ---- apagado: la sección no está ----
    win.open_path(&root.join("notes.md"));
    pump(&ctx, 700);
    assert_eq!(
        win.backlink_rows(),
        None,
        "con el modo apagado la barra lateral es la de siempre: ni encabezado \
         de backlinks ni lista"
    );

    // ---- encendido: quien enlaza, con su línea de contexto ----
    settings.set_vault_mode(true);
    win.refresh_vault();
    pump(&ctx, 700);

    assert_eq!(
        win.backlink_rows(),
        Some(vec![(
            // El título del frontmatter manda sobre el nombre del fichero,
            // igual que en la lista de notas.
            "The plan".to_string(),
            "It links to [[notes]] from here.".to_string()
        )]),
        "la nota enlazada enseña desde dónde la enlazan, con la línea entera \
         como contexto"
    );

    // ---- una nota sin backlinks lo dice, no deja un hueco mudo ----
    win.open_path(&root.join("index.md"));
    pump(&ctx, 700);
    assert_eq!(
        win.backlink_rows(),
        Some(vec![("No notes link here".to_string(), String::new())]),
        "que nadie enlace una nota es información: se dice"
    );

    // ---- un documento de fuera del vault no tiene backlinks que enseñar ----
    let fuera = temp_dir("fuera");
    write(&fuera, "ajena.md", "# Ajena\n\nNo es del vault.\n");
    win.open_path(&fuera.join("ajena.md"));
    pump(&ctx, 700);
    assert_eq!(
        win.backlink_rows(),
        None,
        "un fichero abierto desde fuera del vault no es una nota suya: la \
         sección se calla entera en vez de enseñar un encabezado vacío"
    );

    // ---- guardar pone al día el índice sin reescanear la carpeta ----
    // Se escribe un enlace nuevo en «notes» y se guarda; el panel de «index»
    // tiene que enterarse, que es justo lo que el índice de la última lectura
    // del disco no sabía.
    win.open_path(&root.join("notes.md"));
    pump(&ctx, 700);
    let buffer = win.active_buffer().expect("la nota abierta tiene buffer");
    buffer.insert(&mut buffer.end_iter(), "\nAnd back to [[index]].\n");
    gtk4::prelude::ActionGroupExt::activate_action(&win.window, "save", None);
    pump(&ctx, 1200);

    win.open_path(&root.join("index.md"));
    pump(&ctx, 700);
    assert_eq!(
        win.backlink_rows(),
        Some(vec![(
            // Sin frontmatter, el nombre del fichero: igual que en la lista
            // de notas.
            "notes".to_string(),
            "And back to [[index]].".to_string()
        )]),
        "el enlace escrito y guardado hace un momento ya cuenta: por eso el \
         índice se relee al guardar"
    );

    // ---- la fila lleva a la nota que enlaza, en la línea del enlace ----
    let lista = win.backlinks_list_for_tests();
    let fila = lista.row_at_index(0).expect("hay una fila de backlink");
    lista.emit_by_name::<()>("row-activated", &[&fila]);
    pump(&ctx, 900);

    let activo = win
        .active_buffer()
        .map(|b| b.text(&b.start_iter(), &b.end_iter(), true).to_string())
        .unwrap_or_default();
    assert!(
        activo.contains("# Notes"),
        "pulsar un backlink abre la nota que enlaza; tenía {activo:?}"
    );
    let linea = win
        .active_buffer()
        .map(|b| {
            let inicio = b
                .iter_at_line(b.iter_at_offset(b.cursor_position()).line())
                .expect("la línea del cursor existe");
            let mut fin = inicio;
            fin.forward_to_line_end();
            b.text(&inicio, &fin, true).to_string()
        })
        .unwrap_or_default();
    assert!(
        linea.contains("[[index]]"),
        "y deja el cursor en la línea del enlace, que es la mitad de la \
         utilidad del panel; estaba en {linea:?}"
    );

    // ---- una ventana que nace con el modo encendido ----
    // Es el caso normal: Scribe arrancado con una nota del vault. La primera
    // pestaña nace vacía y se reutiliza al abrir, así que no hay cambio de
    // pestaña que dispare el repintado; sin pedirlo aquí, la sección se
    // quedaba en blanco hasta tocar otra pestaña.
    let otra = ScribeWindow::new(&app, &settings);
    otra.present();
    pump(&ctx, 400);
    otra.open_path(&root.join("notes.md"));
    pump(&ctx, 900);
    assert_eq!(
        otra.backlink_rows(),
        Some(vec![(
            "The plan".to_string(),
            "It links to [[notes]] from here.".to_string()
        )]),
        "abrir una nota en una ventana recién nacida enseña sus backlinks sin \
         tener que cambiar de pestaña"
    );
    otra.window.close();
    pump(&ctx, 200);

    // ---- plegar una sección se recuerda ----
    // Con el vault encendido la barra lateral tiene cuatro secciones, y la
    // fase siguiente trae más: poder quitar de en medio la que no interesa
    // es lo que impide que la que sí interesa acabe fuera de la pantalla.
    let seccion = win.backlinks_section_for_tests();
    assert!(
        seccion.is_expanded(),
        "las secciones nacen abiertas: plegar es una decisión del usuario"
    );
    seccion.set_expanded(false);
    pump(&ctx, 300);
    assert!(
        settings
            .sidebar_collapsed()
            .iter()
            .any(|s| s == "backlinks"),
        "plegar se guarda en los ajustes, no solo en la ventana"
    );

    let tercera = ScribeWindow::new(&app, &settings);
    tercera.present();
    pump(&ctx, 400);
    assert!(
        !tercera.backlinks_section_for_tests().is_expanded(),
        "y una ventana nueva nace con la sección plegada: si no, el pliegue \
         dura lo que la sesión y no sirve de nada"
    );
    tercera.window.close();
    pump(&ctx, 200);
    seccion.set_expanded(true);
    pump(&ctx, 200);
    assert!(
        !settings
            .sidebar_collapsed()
            .iter()
            .any(|s| s == "backlinks"),
        "y desplegar la saca de la lista, sin dejar basura en los ajustes"
    );

    // ---- apagar se lo lleva todo ----
    settings.set_vault_mode(false);
    win.refresh_vault();
    pump(&ctx, 700);
    assert_eq!(
        win.backlink_rows(),
        None,
        "al apagar el modo la sección desaparece, sin dejar rastro de la \
         última nota mirada"
    );

    win.window.close();
    pump(&ctx, 100);
    std::fs::remove_dir_all(&root).ok();
    std::fs::remove_dir_all(&fuera).ok();
}
