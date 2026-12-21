//! A refresh of the split view keeps the panel on the text the reader is
//! looking at. Before, every pause while typing replaced the whole buffer, so
//! the panel jumped back to the top of the document (see `PreviewPanel::update`
//! and issue #265).
//!
//! Run: xvfb-run -a cargo test --test preview_scroll -- --ignored --test-threads=1

#![allow(dead_code)]

#[path = "../src/linediff.rs"]
mod linediff;
#[path = "../src/markdown_render.rs"]
mod markdown_render;
#[path = "../src/preview.rs"]
mod preview;
#[path = "../src/settings.rs"]
mod settings;
#[path = "../src/tema.rs"]
mod tema;

use gtk4::prelude::*;
use preview::PreviewPanel;
use std::time::{Duration, Instant};

fn pump(ctx: &gtk4::glib::MainContext, ms: u64) {
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(ms) {
        while ctx.iteration(false) {}
        std::thread::sleep(Duration::from_millis(4));
    }
}

/// ¿Compensa este GTK el margen superior al reanclar la vista?
///
/// Quien mantiene la vista sobre su texto cuando el buffer cambia por debajo
/// es `GtkTextView`, con una marca en el primer párrafo visible, y hasta
/// GTK 4.20 ese reanclaje no sumaba el margen superior del widget: la vista
/// se iba exactamente esos píxeles (issue #310). Con GTK viejo este test
/// mediría el fallo del toolkit, no el nuestro, así que se salta diciéndolo.
/// El runner cuenta los saltos y los enseña (#301).
fn gtk_reancla_con_margen() -> bool {
    (gtk4::major_version(), gtk4::minor_version()) >= (4, 20)
}

/// Line (0-based) shown at the top of the panel, and its text.
fn top_line(panel: &PreviewPanel) -> (i32, String) {
    let view = &panel.view;
    let line = view.line_at_y(view.visible_rect().y()).0.line();
    let buffer = view.buffer();
    let start = buffer.iter_at_line(line).expect("line exists");
    let mut end = start;
    end.forward_to_line_end();
    (line, buffer.text(&start, &end, true).to_string())
}

/// A document long enough to scroll, with `tail` appended at the end: a
/// section of prose and a hundred list items, the shape of a plan or a set of
/// notes being read in the panel while it is edited.
fn document(tail: &str) -> String {
    let mut doc = String::from("# Weekly plan\n\nThe plan for the week, in order.\n\n");
    for i in 1..=100 {
        doc.push_str(&format!(
            "- Task **{i}** of the plan, with a sentence of detail after it\n"
        ));
    }
    doc.push_str("\n## Notes\n\n");
    doc.push_str(tail);
    doc
}

#[test]
#[ignore = "requiere display: lo ejecuta make check-gui"]
fn a_refresh_keeps_the_panel_on_its_text() {
    gtk4::init().expect("GTK needs a display; run under xvfb-run");
    if !gtk_reancla_con_margen() {
        println!(
            "SALTADO: GTK {}.{} no suma el margen superior al reanclar la \
             vista; el panel se va 24 px, que es un renglón (#310)",
            gtk4::major_version(),
            gtk4::minor_version()
        );
        return;
    }
    libadwaita::init().expect("libadwaita init");
    let ctx = gtk4::glib::MainContext::default();

    let panel = PreviewPanel::new();
    let window = gtk4::Window::new();
    window.set_default_size(700, 600);
    window.set_child(Some(&panel.widget));
    window.present();
    panel.update(&document("First note.\n"));
    pump(&ctx, 400);

    // The reader scrolls to the middle of the document, as they would with
    // the wheel while the editor holds the keyboard focus.
    let adj = panel.widget.vadjustment();
    adj.set_value(adj.upper() / 2.0);
    pump(&ctx, 200);
    let (line_before, text_before) = top_line(&panel);
    assert!(line_before > 20, "the panel did not scroll: {line_before}");

    // Typing at the end of the document: one more note, below the part being
    // read. The panel has to stay on the same text.
    panel.update(&document("First note.\nA second note, just typed.\n"));
    pump(&ctx, 400);

    let (line_after, text_after) = top_line(&panel);
    assert_eq!(
        text_after, text_before,
        "the panel shows other text: line {line_before} -> {line_after}"
    );

    // And an edit in the middle, above the part being read: the line that was
    // on top keeps its text, even though it moved down inside the buffer.
    let longer = document("First note.\nA second note, just typed.\n").replace(
        "- Task **7** of the plan, with a sentence of detail after it\n",
        "- Task **7** of the plan, with a sentence of detail after it\n- Task **7b**, added\n",
    );
    panel.update(&longer);
    pump(&ctx, 400);
    let (_, text_moved) = top_line(&panel);
    assert_eq!(
        text_moved, text_before,
        "an edit above the view moved the panel off its text"
    );

    // The buffer still holds exactly what the renderer produced: replacing
    // only some lines must not drift from a full replace.
    let buffer = panel.view.buffer();
    let shown = buffer
        .text(&buffer.start_iter(), &buffer.end_iter(), true)
        .to_string();
    let (expected, _, _) = preview::render(&longer);
    assert_eq!(shown, expected, "the panel text drifted from the renderer");

    // Changing tab or opening a file shows another document, and that starts
    // at the top even if the two share their first lines, which a line diff
    // would otherwise leave untouched.
    panel.show_new_document(&document("A different set of notes.\n"));
    pump(&ctx, 400);
    assert_eq!(
        top_line(&panel).0,
        0,
        "another document did not start at the top"
    );

    window.destroy();
}
