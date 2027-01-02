//! Regresión de #232: la casilla de tarea se centra verticalmente sobre la
//! primera línea de texto, igual que la viñeta. Antes usaba la geometría del
//! marcador `- [ ]` encogido (`syn_shrink`, escala 0), cuyo `iter_location`
//! devuelve altura cero y la casilla quedaba centrada sobre la línea de base.
//!
//! Ejecutar: xvfb-run -a cargo test --test checkbox_alignment -- --ignored --test-threads=1

#![allow(dead_code)]

#[path = "../src/tema.rs"]
mod tema;

#[path = "../src/editor.rs"]
mod editor;
#[path = "../src/esquema.rs"]
mod esquema;
#[path = "../src/guardado.rs"]
mod guardado;
#[path = "../src/linediff.rs"]
mod linediff;
#[path = "../src/markdown_render.rs"]
mod markdown_render;
#[path = "../src/markdown_view.rs"]
mod markdown_view;
#[path = "../src/settings.rs"]
mod settings;
#[path = "../src/vault.rs"]
mod vault;

use editor::Editor;
use gtk4::prelude::*;
use settings::FontFamily;
use std::time::{Duration, Instant};

const DOCUMENTO: &str = "- [ ] Tarea sin marcar\n- [x] Tarea marcada\n- [ ] Tarea suficientemente larga para envolver dentro de una ventana estrecha y comprobar que la casilla sigue centrada en la primera línea.\n  - [ ] Tarea anidada en el segundo nivel\n\nfuera de la lista\n";

fn pump(ctx: &gtk4::glib::MainContext, ms: u64) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(ms) {
        while ctx.iteration(false) {}
        std::thread::sleep(Duration::from_millis(4));
    }
}

fn editor_con_texto(text: &str, width: i32, size: i32) -> (gtk4::Window, Editor) {
    let css = gtk4::CssProvider::new();
    let display = gtk4::gdk::Display::default().expect("display bajo Xvfb");
    gtk4::style_context_add_provider_for_display(
        &display,
        &css,
        gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    editor::install_app_css(css);

    let ed = Editor::new();
    ed.set_font(FontFamily::Sans, size, 1.7);
    let window = gtk4::Window::new();
    window.set_default_size(width, 500);
    window.set_child(Some(&ed.widget));
    window.present();
    ed.set_text(text);
    // El cursor fuera de las tareas: en su línea las marcas se pintan en crudo
    // y no se aplica el `syn_shrink`, así que no ejercitaría el bug.
    let last_line = text.lines().count().saturating_sub(1) as u32;
    ed.place_cursor_at(last_line + 1, 1);
    pump(&gtk4::glib::MainContext::default(), 700);
    (window, ed)
}

fn primer_rectangulo_visible(
    view: &markdown_view::MarkdownView,
    buffer: &impl IsA<gtk4::TextBuffer>,
    line: i32,
) -> gtk4::gdk::Rectangle {
    let hidden = buffer.tag_table().lookup("syn_shrink");
    let mut iter = buffer.iter_at_line(line).expect("inicio del elemento");
    let range = view.line_yrange(&iter);
    loop {
        let visible = match hidden.as_ref() {
            Some(tag) => !iter.has_tag(tag),
            None => true,
        };
        let rect = view.iter_location(&iter);
        if visible && rect.height() > 0 {
            return rect;
        }
        assert!(
            iter.forward_char(),
            "la línea {line} no tiene texto visible"
        );
        assert_eq!(
            view.line_yrange(&iter),
            range,
            "no hay glifo visible en la línea {line}"
        );
    }
}

#[test]
#[ignore = "requiere display: lo ejecuta make check-gui"]
fn la_casilla_se_centra_en_la_primera_linea_de_texto() {
    let _guardia = markdown_view::tests::gtk_compartido();
    for size in [9, 16, 20, 24, 32, 40] {
        let (window, ed) = editor_con_texto(DOCUMENTO, 420, size);
        let view = &ed.view;
        let buffer = ed.buffer();

        for line in 0..4 {
            let body_rect = primer_rectangulo_visible(view, &buffer, line);
            let expected = body_rect.y() as f32 + body_rect.height() as f32 / 2.0;
            let (casilla_x, casilla_y) = view
                .checkbox_center_for_test(line)
                .expect("la casilla tiene geometría");
            assert!(
                (casilla_y - expected).abs() <= 1.0,
                "fuente {size}, línea {line}: centro de casilla {casilla_y}, centro del texto {expected}, cuerpo={body_rect:?}"
            );
            // Horizontal: la casilla cuelga a la misma X que la viñeta, del
            // margen del párrafo (mismo anclaje que el primer glifo visible).
            assert_eq!(
                casilla_x + 25.0,
                body_rect.x() as f32,
                "fuente {size}, línea {line}: la casilla no cuelga del margen del párrafo"
            );
        }

        window.destroy();
    }
}
