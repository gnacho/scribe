//! Documents served by the document portal (#316): without the folder next to
//! them, images can be neither saved nor loaded, and the window offers access
//! to the folder.
//!
//! The tests do not mount the real portal: `ruta_de_portal` only looks at the
//! path (`/run/user/<uid>/doc/...`), so setting that base folder is enough. The
//! `mkdir` of `images/` must never be tried, so it does not matter that the
//! directory does not exist.
//!
//! Each test runs in its own process: GTK can only be initialised from one
//! thread per process, and the test harness gives every test its own thread.
//!
//! Run them through the script, which also keeps them away from your own
//! settings:
//! xvfb-run -a dbus-run-session -- sh scripts/check-gui.sh portal_images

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
#[path = "../src/window.rs"]
mod window;

use gtk4::glib;
use gtk4::prelude::*;
use std::cell::RefCell;
use std::rc::Rc;

/// Bombea el bucle principal hasta que `condicion` se cumple, o hasta agotar
/// `ms`. La escritura de la copia es asíncrona: sin bombear no pasa nada.
fn espera_hasta(ms: u64, condicion: impl Fn() -> bool) -> bool {
    let ctx = glib::MainContext::default();
    let t = std::time::Instant::now();
    while t.elapsed() < std::time::Duration::from_millis(ms) {
        while ctx.iteration(false) {}
        if condicion() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    condicion()
}

/// PNG de 1x1 válido: `bytes_a_png` lo decodifica con gdk-pixbuf.
fn png_minimo() -> Vec<u8> {
    let pixbuf = gtk4::gdk_pixbuf::Pixbuf::new(gtk4::gdk_pixbuf::Colorspace::Rgb, false, 8, 1, 1)
        .expect("pixbuf 1x1");
    pixbuf.fill(0xff0000ff);
    pixbuf
        .save_to_bufferv("png", &[])
        .expect("codificar el PNG de prueba")
        .to_vec()
}

fn valor_de_ficheros(ficheros: &[gtk4::gio::File]) -> glib::Value {
    gtk4::gdk::FileList::from_array(ficheros).to_value()
}

/// Carpeta base con forma de portal: no existe, pero `ruta_de_portal` la
/// reconoce por su ruta, que es lo único que se comprueba aquí.
fn base_portal() -> gtk4::gio::File {
    gtk4::gio::File::for_path("/run/user/1000/doc/1Wbk_g27S0XU8mlT1GDnsA")
}

/// Captura los avisos (toasts) que emita el editor.
fn captura_avisos(ed: &editor::Editor) -> Rc<RefCell<Vec<String>>> {
    let avisos: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    {
        let avisos = avisos.clone();
        ed.connect_toast(move |msg| avisos.borrow_mut().push(msg.to_string()));
    }
    avisos
}

/// Soltar una imagen sobre un documento del portal avisa con el mensaje
/// específico y no intenta escribir (no llega al `mkdir` de `images/`).
#[test]
#[ignore = "requiere display: lo ejecuta make check-gui"]
fn soltar_sobre_un_documento_del_portal_avisa_sin_escribir() {
    let _guardia = markdown_view::tests::gtk_compartido();

    let ed = editor::Editor::new();
    let window = gtk4::Window::new();
    window.set_default_size(700, 500);
    window.set_child(Some(&ed.widget));
    window.present();

    ed.set_base_dir(Some(base_portal()));
    let avisos = captura_avisos(&ed);

    let raiz = std::env::temp_dir().join(format!("scribe-portal-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&raiz);
    std::fs::create_dir_all(&raiz).expect("carpeta de origen");
    let png = png_minimo();
    std::fs::write(raiz.join("una.png"), &png).expect("imagen de origen");

    let valor = valor_de_ficheros(&[gtk4::gio::File::for_path(raiz.join("una.png"))]);
    assert!(
        ed.soltar_para_prueba(&valor, 10.0, 10.0),
        "el soltado se acepta"
    );

    assert!(
        espera_hasta(5000, || !avisos.borrow().is_empty()),
        "tiene que salir el aviso del portal, avisos: {:?}",
        avisos.borrow()
    );
    assert_eq!(avisos.borrow().len(), 1, "un solo aviso");
    assert_eq!(
        avisos.borrow()[0],
        "Images cannot be saved next to a document that was opened without its folder. Save the document somewhere else first."
    );
    assert!(
        ed.text().is_empty(),
        "no se inserta ningún enlace: {}",
        ed.text()
    );
}

/// Saving sets the base folder again, and that does not reopen the bar the user
/// closed.
#[test]
#[ignore = "needs a display: make check-gui runs it"]
fn saving_does_not_reopen_a_closed_bar() {
    let _guard = markdown_view::tests::gtk_compartido();

    let ed = editor::Editor::new();
    ed.set_text("![alt](image.svg)\n");
    ed.set_base_dir(Some(base_portal()));
    assert!(ed.offers_folder(), "the document lacks its folder");

    ed.dismiss_folder_offer();
    ed.set_base_dir(Some(base_portal()));
    assert!(!ed.offers_folder(), "it stays closed");
}

/// The application window, as the binary opens it.
fn open_window(id: &str) -> window::ScribeWindow {
    let app = libadwaita::Application::builder()
        .application_id(id)
        .build();
    app.register(gtk4::gio::Cancellable::NONE)
        .expect("register the test app");
    let win = window::ScribeWindow::new(&app, &Rc::new(settings::AppSettings::new()));
    win.present();
    win
}

fn activate(win: &window::ScribeWindow, action: &str) {
    WidgetExt::activate_action(&win.window, action, None).expect("activate the action");
}

/// The first widget that matches: `w` itself or one inside it.
fn find(w: &gtk4::Widget, matches: &dyn Fn(&gtk4::Widget) -> bool) -> Option<gtk4::Widget> {
    if matches(w) {
        return Some(w.clone());
    }
    let mut child = w.first_child();
    while let Some(c) = child {
        if let Some(found) = find(&c, matches) {
            return Some(found);
        }
        child = c.next_sibling();
    }
    None
}

/// Is there a label with this text?
fn shows_text(w: &gtk4::Widget, text: &str) -> bool {
    find(w, &|w| {
        w.downcast_ref::<gtk4::Label>()
            .is_some_and(|l| l.text() == text)
    })
    .is_some()
}

/// The folder bar shows on the tab of the document that lacks its folder and
/// not on the others, and closing it lasts for the rest of the session.
#[test]
#[ignore = "needs a display: make check-gui runs it"]
fn the_folder_bar_follows_its_document_and_can_be_closed() {
    let _guard = markdown_view::tests::gtk_compartido();
    libadwaita::init().expect("libadwaita init");
    let win = open_window("io.github.gnacho.Scribe.PortalBar");
    assert!(!win.folder_bar.reveals_child(), "no bar without a document");

    let text = "![alt](image.svg)\n";
    win.open_recovered(text.to_string(), Some(base_portal().child("note.md")));
    assert!(
        win.folder_bar.reveals_child(),
        "the document lacks its folder"
    );

    win.open_untitled(text.to_string());
    assert!(!win.folder_bar.reveals_child(), "a draft has no folder");
    activate(&win, "win.tab-prev");
    assert!(
        win.folder_bar.reveals_child(),
        "it returns with its document"
    );

    find(win.folder_bar.upcast_ref(), &|w| {
        w.tooltip_text().as_deref() == Some("Close")
    })
    .and_downcast::<gtk4::Button>()
    .expect("the close button")
    .emit_clicked();
    assert!(!win.folder_bar.reveals_child(), "closed");
    activate(&win, "win.tab-next");
    activate(&win, "win.tab-prev");
    assert!(!win.folder_bar.reveals_child(), "and it does not come back");
}

/// Choosing the document's folder makes the document work with it and remembers
/// it. Choosing another one says so and changes nothing.
///
/// The portal delivers the document alone, in a directory with nothing else.
/// Here that directory holds a link to the document: the same file at another
/// path, without the images next to it.
#[test]
#[ignore = "needs a display: make check-gui runs it"]
fn choosing_the_documents_folder_applies_and_remembers_it() {
    let _guard = markdown_view::tests::gtk_compartido();
    libadwaita::init().expect("libadwaita init");

    let root = std::env::temp_dir().join(format!("scribe-choose-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for sub in ["notes", "alone", "other"] {
        std::fs::create_dir_all(root.join(sub)).expect("create the folder");
    }
    std::fs::write(root.join("notes/plan.md"), "# Plan\n").expect("write the document");
    std::os::unix::fs::symlink(root.join("notes/plan.md"), root.join("alone/plan.md"))
        .expect("create the link");
    std::fs::write(root.join("other/plan.md"), "# Other plan\n").expect("write the other document");
    std::fs::write(root.join("photo.png"), png_minimo()).expect("write the image to drop");

    let win = open_window("io.github.gnacho.Scribe.PortalFolder");
    win.open_path(&root.join("alone/plan.md"));
    assert!(
        espera_hasta(5000, || win
            .active_buffer()
            .is_some_and(|b| b.char_count() > 0)),
        "the document opens"
    );
    let remembered = || settings::AppSettings::new().document_folders();

    win.choose_folder(&gtk4::gio::File::for_path(root.join("other")));
    assert!(
        shows_text(
            win.window.upcast_ref(),
            "That is not this document’s folder."
        ),
        "the window says it is the wrong folder"
    );
    assert!(remembered().is_empty(), "and does not remember it");

    let notes = gtk4::gio::File::for_path(root.join("notes"));
    win.choose_folder(&notes);
    assert_eq!(remembered(), [notes.uri()], "the folder is remembered");

    // The dropped image lands in `images/` of the chosen folder.
    let value = valor_de_ficheros(&[gtk4::gio::File::for_path(root.join("photo.png"))]);
    assert!(win.drop_on_active(&value), "the drop is accepted");
    assert!(
        espera_hasta(5000, || root.join("notes/images/photo.png").exists()),
        "the copy lands next to the real document"
    );

    let _ = std::fs::remove_dir_all(&root);
}
