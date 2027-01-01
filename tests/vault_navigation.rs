//! Navegación del vault (#282): la nota de hoy, la captura en la bandeja, el
//! orden de la lista y los estilos de carpeta.
//!
//! Como en las fases anteriores, lo primero es el interruptor: con el modo
//! apagado ninguna de estas órdenes escribe nada en el disco.
//!
//! Run: dbus-run-session -- xvfb-run -a cargo test --test vault_navigation \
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

/// ¿El esquema que GLib va a cargar trae ya las claves del vault? Pedir una
/// que no existe no da error: aborta el proceso.
fn schema_has_vault_keys() -> bool {
    gtk4::gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup("io.github.gnacho.Scribe", true))
        .is_some_and(|schema| {
            schema.has_key("vault-mode")
                && schema.has_key("vault-uri")
                && schema.has_key("vault-sort")
        })
}

fn write(root: &Path, rel: &str, body: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().expect("la nota tiene carpeta")).expect("crear carpeta");
    std::fs::write(path, body).expect("escribir la nota");
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "scribe-navigation-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after the epoch")
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("crear la carpeta");
    dir
}

/// Dos notas en la raíz y una en una subcarpeta, que es lo mínimo para ver un
/// orden y un estilo de carpeta.
fn make_vault() -> PathBuf {
    let root = temp_dir("vault");
    write(&root, "apple.md", "# Apple\n\nLa primera por nombre.\n");
    write(&root, "zebra.md", "# Zebra\n\nLa última por nombre.\n");
    write(&root, "projects/plan.md", "# Plan\n\nEn una carpeta.\n");
    root
}

fn activar(win: &ScribeWindow, accion: &str) {
    gtk4::prelude::ActionGroupExt::activate_action(&win.window, accion, None);
}

#[test]
#[ignore = "requiere display: dbus-run-session -- xvfb-run -a cargo test --test vault_navigation -- --ignored --test-threads=1"]
fn la_navegacion_del_vault_crea_la_nota_de_hoy_ordena_la_lista_y_pinta_las_carpetas() {
    std::env::set_var("GSETTINGS_BACKEND", "memory");

    gtk4::init().expect("GTK necesita un display; ejecuta bajo xvfb-run");
    libadwaita::init().expect("libadwaita init");

    let app = libadwaita::Application::builder()
        .application_id("io.github.gnacho.Scribe.NavigationTest")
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
    settings.set_vault_sort_recent(false);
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

    // ---- apagado: las órdenes no escriben nada ----
    // Es la condición con la que entró el modo: apagado, Scribe no toca la
    // carpeta. Una orden que crea ficheros sin vault los crearía a ciegas.
    activar(&win, "vault-today");
    activar(&win, "vault-inbox");
    pump(&ctx, 700);
    assert!(
        !root.join(vault::DAILY).exists() && !root.join(vault::INBOX).exists(),
        "con el modo apagado no hay vault donde crear nada: ni Journal ni Inbox"
    );

    // ---- encendido: la nota de hoy se crea y se abre ----
    settings.set_vault_mode(true);
    win.refresh_vault();
    pump(&ctx, 700);

    let stamp = vault::today_stamp();
    let diaria = root.join(vault::DAILY).join(format!("{stamp}.md"));
    activar(&win, "vault-today");
    pump(&ctx, 900);
    assert!(
        diaria.exists(),
        "«Nota de hoy» escribe la nota: un botón que no deja nada hasta que te \
         acuerdes de guardar no es una nota diaria"
    );
    let texto = win
        .active_buffer()
        .map(|b| b.text(&b.start_iter(), &b.end_iter(), true).to_string())
        .unwrap_or_default();
    assert!(
        texto.contains(&format!("# {stamp}")),
        "y la deja abierta con la fecha por encabezado; tenía {texto:?}"
    );
    assert!(
        win.vault_rows().iter().any(|(t, _)| t == &stamp),
        "la nota recién creada entra en la lista sin tener que reabrir nada"
    );

    // Pulsar otra vez abre la de hoy, no crea una segunda.
    activar(&win, "vault-today");
    pump(&ctx, 900);
    assert!(
        !root
            .join(vault::DAILY)
            .join(format!("{stamp} 2.md"))
            .exists(),
        "la nota de hoy es una sola: volver a pedirla la abre, no la duplica"
    );

    // ---- la bandeja sí acepta varias ----
    // Aquí el nombre no identifica nada, así que la segunda captura del día no
    // puede pisar la primera.
    activar(&win, "vault-inbox");
    pump(&ctx, 900);
    assert!(
        root.join(vault::INBOX).join("Note.md").exists(),
        "«Nueva en Inbox» crea la captura en Inbox/"
    );
    activar(&win, "vault-inbox");
    pump(&ctx, 900);
    assert!(
        root.join(vault::INBOX).join("Note 2.md").exists(),
        "y la siguiente captura no pisa la anterior: lleva número"
    );

    // ---- el orden de la lista ----
    let por_nombre: Vec<String> = win.vault_rows().into_iter().map(|(t, _)| t).collect();
    assert_eq!(
        por_nombre.first().map(String::as_str),
        Some("apple"),
        "por defecto la lista va por ruta, así que arriba está la nota de la \
         raíz que empieza por «a»; tenía {por_nombre:?}"
    );

    activar(&win, "vault-sort-recent");
    pump(&ctx, 700);
    assert!(
        settings.vault_sort_recent(),
        "la alternancia guarda el orden"
    );
    let reciente: Vec<String> = win.vault_rows().into_iter().map(|(t, _)| t).collect();
    assert_eq!(
        reciente.first().map(String::as_str),
        Some("Note 2"),
        "con el orden por última edición arriba va lo último que se tocó, que \
         es la captura de hace un instante; tenía {reciente:?}"
    );
    assert_eq!(
        reciente.len(),
        por_nombre.len(),
        "ordenar no es filtrar: están las mismas notas"
    );
    activar(&win, "vault-sort-recent");
    pump(&ctx, 700);

    // ---- estilos de carpeta ----
    // El fichero lo escribe otra aplicación con el vault en la mano, así que
    // también se prueba qué pasa con un valor que no vale.
    write(
        &root,
        ".scribe-vault/folders.tsv",
        "# carpeta\ticono\tcolor\nprojects\tfolder-documents-symbolic\t#3584e4\nInbox\t../../fuera\t#fff\n",
    );
    win.refresh_vault();
    pump(&ctx, 900);
    let filas = win.vault_rows();
    let plan = filas
        .iter()
        .find(|(t, _)| t == "plan")
        .expect("la nota de la subcarpeta está en la lista");
    assert_eq!(
        plan.1.as_deref(),
        Some("folder-documents-symbolic"),
        "la nota de una carpeta con estilo lleva su icono: el vault que se \
         reconoce de un vistazo"
    );
    let captura = filas
        .iter()
        .find(|(t, _)| t == "Note")
        .expect("la captura está en la lista");
    assert_eq!(
        captura.1.as_deref(),
        Some("folder-symbolic"),
        "un icono con una ruta dentro no se usa: cae al de por defecto en vez \
         de dejar que un fichero del vault elija qué se dibuja"
    );
    let suelta = filas
        .iter()
        .find(|(t, _)| t == "apple")
        .expect("la nota de la raíz está en la lista");
    assert_eq!(
        suelta.1, None,
        "una nota de la raíz no está en ninguna carpeta: no lleva icono"
    );

    // ---- apagar se lo lleva todo ----
    settings.set_vault_mode(false);
    win.refresh_vault();
    pump(&ctx, 700);
    assert!(
        win.vault_rows().is_empty(),
        "con el modo apagado la lista del vault no existe"
    );

    win.window.close();
    pump(&ctx, 200);
    std::fs::remove_dir_all(&root).ok();
}
