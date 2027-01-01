//! Documents served by the document portal (#316): without the folder next to
//! them, images can be neither saved nor loaded, and the window offers access
//! to the folder.
//!
//! The tests do not mount the real portal. Most only need its path: setting
//! `/run/user/<uid>/doc/...` as the base folder is enough, and it does not
//! matter that the directory does not exist, because the `mkdir` of `images/`
//! must never be tried. The tests that need files make a folder that stands for
//! the mount (see `Portal`).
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
#[path = "../src/vault.rs"]
mod vault;
#[path = "../src/vault_report.rs"]
mod vault_report;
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

/// Does `condition` stay true while the main loop runs? Long enough for the
/// editor to go through its text again after a change.
fn stays(condition: impl Fn() -> bool) -> bool {
    !espera_hasta(300, || !condition())
}

/// Reloading and saving decide the offer again, and that does not reopen the
/// bar the user closed.
#[test]
#[ignore = "needs a display: make check-gui runs it"]
fn a_reload_updates_the_offer_and_does_not_reopen_a_closed_bar() {
    let _guard = markdown_view::tests::gtk_compartido();

    let ed = editor::Editor::new();
    ed.set_text("Text\n");
    ed.set_base_dir(Some(base_portal()));
    assert!(stays(|| !ed.offers_folder()), "no image needs the folder");

    ed.reload_text("Text\n\n![alt](image.svg)\n");
    assert!(
        espera_hasta(5000, || ed.offers_folder()),
        "the image needs it"
    );

    ed.dismiss_folder_offer();
    // Saving sets the base folder again.
    ed.set_base_dir(Some(base_portal()));
    assert!(stays(|| !ed.offers_folder()), "it stays closed on saving");
    ed.reload_text("Text\n");
    assert!(stays(|| !ed.offers_folder()), "and without the image");
    ed.reload_text("Text\n\n![alt](image.svg)\n");
    assert!(stays(|| !ed.offers_folder()), "and when it returns");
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

fn close_bar(win: &window::ScribeWindow) {
    find(win.folder_bar.upcast_ref(), &|w| {
        w.tooltip_text().as_deref() == Some("Close")
    })
    .and_downcast::<gtk4::Button>()
    .expect("the close button")
    .emit_clicked();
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
        espera_hasta(5000, || win.folder_bar.reveals_child()),
        "the document lacks its folder"
    );

    win.open_untitled(text.to_string());
    assert!(!win.folder_bar.reveals_child(), "a draft has no folder");
    activate(&win, "win.tab-prev");
    assert!(
        win.folder_bar.reveals_child(),
        "it returns with its document"
    );

    close_bar(&win);
    assert!(!win.folder_bar.reveals_child(), "closed");
    activate(&win, "win.tab-next");
    activate(&win, "win.tab-prev");
    assert!(!win.folder_bar.reveals_child(), "and it does not come back");
}

/// The bar follows the images in the text while the user writes, and a closed
/// bar stays closed.
#[test]
#[ignore = "needs a display: make check-gui runs it"]
fn the_folder_bar_follows_the_images_in_the_text() {
    let _guard = markdown_view::tests::gtk_compartido();
    libadwaita::init().expect("libadwaita init");
    let win = open_window("io.github.gnacho.Scribe.PortalText");
    win.open_recovered("Text\n".to_string(), Some(base_portal().child("note.md")));
    assert!(
        stays(|| !win.folder_bar.reveals_child()),
        "no image needs the folder"
    );

    let buffer = win.active_buffer().expect("the document's buffer");
    let write = |text: &str| buffer.insert(&mut buffer.end_iter(), text);
    write("\n![alt](image.svg)\n");
    assert!(
        espera_hasta(5000, || win.folder_bar.reveals_child()),
        "the new image needs it"
    );
    buffer.delete(
        &mut buffer.iter_at_line(1).expect("the added lines"),
        &mut buffer.end_iter(),
    );
    assert!(
        espera_hasta(5000, || !win.folder_bar.reveals_child()),
        "no image is left"
    );

    write("\n![alt](image.svg)\n");
    assert!(
        espera_hasta(5000, || win.folder_bar.reveals_child()),
        "and one more"
    );
    close_bar(&win);
    assert!(!win.folder_bar.reveals_child(), "closed");
    write("\n![alt](second.svg)\n");
    assert!(
        stays(|| !win.folder_bar.reveals_child()),
        "another image does not reopen it"
    );
}

/// An image that is dropped cannot be stored without the folder. The bar offers
/// the access then too, although the text links no image yet.
#[test]
#[ignore = "needs a display: make check-gui runs it"]
fn dropping_an_image_offers_the_folder() {
    let _guard = markdown_view::tests::gtk_compartido();
    libadwaita::init().expect("libadwaita init");
    let root = std::env::temp_dir().join(format!("scribe-drop-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create the folder");
    std::fs::write(root.join("photo.png"), png_minimo()).expect("write the image to drop");
    let file = valor_de_ficheros(&[gtk4::gio::File::for_path(root.join("photo.png"))]);
    // An image without a file takes the way of a pasted one.
    let texture = gtk4::gdk::Texture::from_filename(root.join("photo.png"))
        .expect("load the image")
        .to_value();

    let win = open_window("io.github.gnacho.Scribe.PortalDrop");
    for (name, value) in [("a.md", &file), ("b.md", &texture)] {
        let document = base_portal().child(name);
        win.open_recovered("Text\n".to_string(), Some(document));
        assert!(
            stays(|| !win.folder_bar.reveals_child()),
            "{name}: no image needs the folder"
        );
        assert!(win.drop_on_active(value), "{name}: the drop is accepted");
        assert!(
            espera_hasta(5000, || win.folder_bar.reveals_child()),
            "{name}: the image needs it"
        );
        // Text without an image does not take the offer back.
        let buffer = win.active_buffer().expect("the document's buffer");
        buffer.insert(&mut buffer.end_iter(), "More text\n");
        assert!(
            stays(|| win.folder_bar.reveals_child()),
            "{name}: writing keeps the offer"
        );

        close_bar(&win);
        assert!(win.drop_on_active(value), "{name}: the drop is accepted");
        assert!(
            stays(|| !win.folder_bar.reveals_child()),
            "{name}: a closed bar stays closed"
        );
    }

    let _ = std::fs::remove_dir_all(&root);
}

/// A folder that stands for the portal's mount, for a portal that gives the
/// real paths. `real` holds the files, and `doc` serves them as the portal
/// does: each document alone in a directory of its own, and an allowed folder
/// under its own name. The attribute is set on the files themselves.
struct Portal {
    root: std::path::PathBuf,
}

impl Portal {
    /// `None`, after saying so, where the attribute cannot be set.
    fn new(name: &str) -> Option<Self> {
        let root = std::env::temp_dir().join(format!("scribe-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let portal = Self { root };
        std::fs::create_dir_all(portal.root.join("doc/folder")).expect("create the mount");
        let notes = portal.root.join("real/notes");
        std::fs::create_dir_all(&notes).expect("create the folder");
        std::env::set_var("SCRIBE_TEST_PORTAL", portal.root.join("doc"));
        if let Err(e) = set_host_path(&notes) {
            println!(
                "SALTADO: no extended attributes in {}: {e}",
                notes.display()
            );
            return None;
        }
        std::os::unix::fs::symlink(&notes, portal.root.join("doc/folder/notes"))
            .expect("serve the folder");
        Some(portal)
    }

    /// Writes a document in the folder and returns the path it is served at.
    fn document(&self, name: &str) -> std::path::PathBuf {
        let real = self.root.join("real/notes").join(name);
        std::fs::write(&real, format!("# {name}\n\n![alt](image.svg)\n"))
            .expect("write the document");
        set_host_path(&real).expect("set the attribute");
        let served = self.root.join("doc").join(format!("id-{name}")).join(name);
        std::fs::create_dir_all(served.parent().unwrap()).expect("create its directory");
        std::fs::hard_link(&real, &served).expect("serve the document");
        served
    }

    /// The document's folder, as the folder picker returns it.
    fn folder(&self) -> gtk4::gio::File {
        gtk4::gio::File::for_path(self.root.join("doc/folder/notes"))
    }
}

impl Drop for Portal {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn set_host_path(path: &std::path::Path) -> Result<(), glib::Error> {
    gtk4::gio::File::for_path(path).set_attribute_string(
        "xattr::document-portal.host-path",
        path.to_str().expect("a temporary path in ASCII"),
        gtk4::gio::FileQueryInfoFlags::NONE,
        gtk4::gio::Cancellable::NONE,
    )
}

/// Opens a document and waits until it is the active one.
fn open_document(win: &window::ScribeWindow, path: &std::path::Path) {
    let text = std::fs::read_to_string(path).expect("read the document");
    win.open_path(path);
    let shown = || {
        win.active_buffer()
            .is_some_and(|b| b.text(&b.start_iter(), &b.end_iter(), true) == text)
    };
    assert!(espera_hasta(5000, shown), "the document opens");
}

/// One grant takes the bar away from every open document of that folder, and a
/// document that is opened again finds the folder that was remembered.
#[test]
#[ignore = "needs a display: make check-gui runs it"]
fn one_grant_applies_to_every_tab_and_to_a_reopened_document() {
    let _guard = markdown_view::tests::gtk_compartido();
    libadwaita::init().expect("libadwaita init");
    let Some(portal) = Portal::new("grant") else {
        return;
    };
    let (plan, todo) = (portal.document("plan.md"), portal.document("todo.md"));
    let win = open_window("io.github.gnacho.Scribe.PortalGrant");
    let shown = || win.folder_bar.reveals_child();

    open_document(&win, &plan);
    assert!(espera_hasta(5000, shown), "the first lacks its folder");
    open_document(&win, &todo);
    assert!(espera_hasta(5000, shown), "and so does the second");

    win.choose_folder(&portal.folder());
    assert!(
        espera_hasta(5000, || !shown()),
        "the bar goes after the choice"
    );
    assert!(stays(|| !shown()), "and does not return");
    activate(&win, "win.tab-prev");
    assert!(stays(|| !shown()), "nor in the other tab");

    // The document is closed and opened again: nothing is asked, and an image
    // lands in the real folder.
    activate(&win, "win.close-tab");
    assert!(
        espera_hasta(5000, || win.document_count() == 1),
        "the tab closes"
    );
    open_document(&win, &plan);
    assert!(stays(|| !shown()), "the folder is remembered");
    std::fs::write(portal.root.join("photo.png"), png_minimo()).expect("write the image to drop");
    let value = valor_de_ficheros(&[gtk4::gio::File::for_path(portal.root.join("photo.png"))]);
    assert!(win.drop_on_active(&value), "the drop is accepted");
    let copy = portal.root.join("real/notes/images/photo.png");
    assert!(
        espera_hasta(5000, || copy.exists()),
        "the copy lands next to the real document"
    );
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
