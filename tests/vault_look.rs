//! What Scribe Vault looks like around a note: the sheet, the way back, and
//! the icon of each notebook. And that every icon on screen exists.
//!
//! Run: dbus-run-session -- xvfb-run -a cargo test --test vault_look \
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
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};
use vault::look::{self, Look};
use vault::panel::Target;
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
        .is_some_and(|schema| schema.has_key("vault-mode"))
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "scribe-look-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after the epoch")
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("crear la carpeta");
    dir
}

/// El botón con este texto de ayuda, si se ve.
fn boton(raiz: &gtk4::Widget, ayuda: &str) -> Option<gtk4::Button> {
    if let Some(b) = raiz.downcast_ref::<gtk4::Button>() {
        if b.tooltip_text().is_some_and(|t| t == ayuda) && b.is_mapped() {
            return Some(b.clone());
        }
    }
    let mut hijo = raiz.first_child();
    while let Some(c) = hijo {
        if let Some(b) = boton(&c, ayuda) {
            return Some(b);
        }
        hijo = c.next_sibling();
    }
    None
}

fn con_clase(raiz: &gtk4::Widget, clase: &str) -> bool {
    if raiz.has_css_class(clase) && raiz.is_mapped() {
        return true;
    }
    let mut hijo = raiz.first_child();
    while let Some(c) = hijo {
        if con_clase(&c, clase) {
            return true;
        }
        hijo = c.next_sibling();
    }
    false
}

/// Junta los nombres de icono escritos en los botones e imágenes del árbol.
///
/// Un nombre que el tema no tiene no da error ni aviso: GTK dibuja el icono
/// de «falta esto» y la aplicación sigue como si nada, así que solo se ve
/// mirando. `link-symbolic`, que no existe en Adwaita, entró así (#288).
fn iconos(raiz: &gtk4::Widget, out: &mut Vec<String>) {
    if let Some(img) = raiz.downcast_ref::<gtk4::Image>() {
        if let Some(n) = img.icon_name() {
            out.push(n.to_string());
        }
    }
    if let Some(b) = raiz.downcast_ref::<gtk4::Button>() {
        if let Some(n) = b.icon_name() {
            out.push(n.to_string());
        }
    }
    let mut hijo = raiz.first_child();
    while let Some(c) = hijo {
        iconos(&c, out);
        hijo = c.next_sibling();
    }
}

fn find<T: IsA<gtk4::Widget>>(root: &gtk4::Widget, ok: &dyn Fn(&T) -> bool) -> Option<T> {
    if let Some(w) = root.downcast_ref::<T>() {
        if ok(w) {
            return Some(w.clone());
        }
    }
    let mut child = root.first_child();
    while let Some(c) = child {
        if let Some(w) = find(&c, ok) {
            return Some(w);
        }
        child = c.next_sibling();
    }
    None
}

#[test]
#[ignore = "requiere display: dbus-run-session -- xvfb-run -a cargo test --test vault_look -- --ignored --test-threads=1"]
fn la_nota_va_en_su_hoja_se_puede_volver_y_cada_cuaderno_lleva_su_icono() {
    std::env::set_var("GSETTINGS_BACKEND", "memory");

    gtk4::init().expect("GTK necesita un display; ejecuta bajo xvfb-run");
    libadwaita::init().expect("libadwaita init");

    let app = libadwaita::Application::builder()
        .application_id("io.github.gnacho.Scribe.LookTest")
        .build();
    app.register(gtk4::gio::Cancellable::NONE)
        .expect("registrar la app de test; ejecuta bajo dbus-run-session");

    if !schema_has_vault_keys() {
        eprintln!(
            "el esquema GSettings visible no tiene las claves del vault: \
             ejecuta `make check`, que compila el del repo. No se prueba."
        );
        return;
    }

    let root = temp_dir("vault");
    std::fs::create_dir_all(root.join("mis_viajes")).expect("crear el cuaderno");
    let nota = root.join("mis_viajes/una.md");
    std::fs::write(&nota, "# Una\n").expect("escribir la nota");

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

    let raiz: gtk4::Widget = win.window.clone().upcast();

    // ---- sin vault no hay hoja: es el Scribe de siempre ----
    assert!(!con_clase(&raiz, "vault-sheet") && !con_clase(&raiz, "vault-cover"));
    assert!(boton(&raiz, "Back to the Library").is_none());

    // ---- la nota abierta va en su hoja, y Volver lleva a la biblioteca ----
    settings.set_vault_mode(true);
    win.refresh_vault();
    win.open_path(&nota);
    pump(&ctx, 700);
    assert!(con_clase(&raiz, "vault-sheet"), "la nota va en una hoja");
    assert!(
        con_clase(&raiz, "vault-cover"),
        "con la portada del cuaderno"
    );
    assert!(!win.library_shown());
    let volver = boton(&raiz, "Back to the Library").expect("hay un botón de volver");
    volver.emit_clicked();
    pump(&ctx, 400);
    assert!(win.library_shown(), "volver enseña la biblioteca");
    boton(&raiz, "Return to the Open Document")
        .expect("y desde ella se vuelve al documento")
        .emit_clicked();
    pump(&ctx, 400);
    assert!(!win.library_shown());

    // ---- cada cuaderno se dibuja como se elija ----
    let panel = win.vault_panel().clone();
    let cuaderno = Target::Notebook("mis_viajes".to_string());
    let poner = |look: Look| {
        panel.set_look(
            &cuaderno,
            Some(vault::FolderStyle {
                icon: look.store(),
                color: "#9141ac".to_string(),
            }),
        );
        pump(&ctx, 200);
        win.vault_rows()[0].1.clone().unwrap_or_default()
    };
    assert_eq!(poner(Look::Snake), "@snake");

    let dibujo = root.join("dibujo.svg");
    std::fs::write(
        &dibujo,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="900" height="300"><rect width="900" height="900" fill="#c00"/></svg>"##,
    )
    .expect("escribir el dibujo");
    // El SVG depende de un cargador que no está en todos los sistemas.
    if let Ok(propia) = look::import_image(&root, &dibujo) {
        std::fs::remove_file(&dibujo).expect("quitar el original");
        let guardado = poner(propia);
        let fichero = guardado.strip_prefix("@file:").expect("es una imagen");
        assert!(
            look::images_dir(&root).join(fichero).exists(),
            "la imagen se queda en el vault aunque el original se vaya"
        );
        let copia = gtk4::gdk::Texture::from_filename(look::images_dir(&root).join(fichero))
            .expect("la copia se lee");
        assert_eq!(
            (copia.width(), copia.height()),
            (128, 128),
            "un dibujo apaisado se recorta al cuadrado, no queda en una franja"
        );
    }
    assert!(
        look::import_image(&root, &nota).is_err(),
        "una nota no es una imagen"
    );

    panel.set_look(&cuaderno, None);
    pump(&ctx, 200);
    assert_eq!(win.vault_rows()[0].1.as_deref(), Some("folder-symbolic"));

    // El diálogo se abre con lo que hay y abrirlo no cambia nada.
    panel.edit_look(cuaderno.clone());
    pump(&ctx, 500);
    assert_eq!(win.vault_rows()[0].1.as_deref(), Some("folder-symbolic"));

    // ---- the "+" leads to all the icons, and the one chosen is put ----
    let all: gtk4::Widget = win.window.clone().upcast();
    find::<gtk4::Button>(&all, &|b| {
        b.tooltip_text().is_some_and(|t| t == "More Icons\u{2026}") && b.is_mapped()
    })
    .expect("the button for more icons")
    .emit_clicked();
    pump(&ctx, 600);
    let grid = find::<gtk4::GridView>(&all, &|g| g.is_mapped()).expect("the icons");
    assert!(grid.model().expect("a model").n_items() > 2000);
    let entry = find::<gtk4::SearchEntry>(&all, &|e| {
        e.placeholder_text().is_some_and(|t| t == "Search icons")
    })
    .expect("somewhere to search");
    let chip = find::<gtk4::ToggleButton>(&all, &|b| b.label().is_some_and(|t| t == "Finance"))
        .expect("a subject");
    chip.set_active(true);
    assert!(grid.model().expect("a model").n_items() < 40);
    entry.set_text("hucha");
    pump(&ctx, 500);
    assert!(!chip.is_active(), "searching looks everywhere");
    assert_eq!(entry.text(), "hucha");
    grid.emit_by_name::<()>("activate", &[&0u32]);
    pump(&ctx, 600);
    assert_eq!(win.vault_rows()[0].1.as_deref(), Some("@lucide:piggy-bank"));
    assert!(
        std::fs::read_to_string(vault::FolderStyles::path_in(&root))
            .expect("the looks")
            .contains("\t@lucide:piggy-bank\t"),
        "and it is written down"
    );
    panel.set_look(&cuaderno, None);
    pump(&ctx, 200);

    // ---- y los iconos que se ven existen ----
    // También los del diálogo, que sigue abierto.
    settings.set_vault_mode(true);
    win.refresh_vault();
    pump(&ctx, 500);
    let display = gtk4::prelude::WidgetExt::display(&win.window);
    let tema = gtk4::IconTheme::for_display(&display);
    // Los iconos propios van dentro del binario y los registra `main`, que aquí
    // no corre. Sin esto el test solo pasa donde Scribe ya está instalado.
    let propios = gtk4::gio::Resource::from_data(&gtk4::glib::Bytes::from_static(include_bytes!(
        concat!(env!("OUT_DIR"), "/icons.gresource")
    )))
    .expect("leer los iconos empaquetados");
    gtk4::gio::resources_register(&propios);
    tema.add_resource_path("/io/github/gnacho/Scribe/icons");
    let mut nombres = Vec::new();
    iconos(&win.window.clone().upcast(), &mut nombres);
    assert!(
        !nombres.is_empty(),
        "algo habrá que mirar: si no se recoge ningún icono, la comprobación \
         no comprueba nada"
    );
    let faltan: Vec<&String> = nombres.iter().filter(|n| !tema.has_icon(n)).collect();
    assert!(
        faltan.is_empty(),
        "el tema de iconos no tiene estos nombres, y GTK los dibuja como el \
         icono de «falta esto» sin decir nada: {faltan:?}"
    );

    win.window.close();
    pump(&ctx, 200);
    std::fs::remove_dir_all(&root).ok();
}
