//! A reload from disk (outside change or F5) keeps the cursor, the view and a
//! click in progress on their text. Before, the view always jumped to the
//! start of the document, and a click in progress selected from the start
//! (see `Editor::reload_text`).
//!
//! Run: xvfb-run -a cargo test --test reload_scroll -- --ignored --test-threads=1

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
use std::time::{Duration, Instant};

fn pump(ctx: &gtk4::glib::MainContext, ms: u64) {
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(ms) {
        while ctx.iteration(false) {}
        std::thread::sleep(Duration::from_millis(4));
    }
}

/// Line (0-based) visible at the top of the view.
fn top_line(ed: &Editor) -> i32 {
    ed.view.line_at_y(ed.view.visible_rect().y()).0.line()
}

/// Text of buffer line `line` (0-based).
fn line_text(ed: &Editor, line: i32) -> String {
    let buffer = ed.buffer();
    let start = buffer.iter_at_line(line).expect("line exists");
    let mut end = start;
    end.forward_to_line_end();
    buffer.text(&start, &end, true).to_string()
}

/// The lone '\r' ends a line for GTK but not for a split on '\n', so a
/// reload that counts lines the wrong way replaces the wrong lines.
fn document(change: &str) -> String {
    let mut doc = format!("# Plan\n\nold\rline end\n{change}\n\n");
    for i in 1..=300 {
        doc.push_str(&format!("- [ ] Task **{i}** of the weekly plan\n"));
    }
    doc
}

#[test]
#[ignore = "requiere display: lo ejecuta make check-gui"]
fn reload_keeps_cursor_and_scroll() {
    gtk4::init().expect("GTK needs a display; run under xvfb-run");
    // Hasta GTK 4.20, reanclar la vista tras cambiar el buffer no sumaba el
    // margen superior del widget, que en el editor son 52 px: tres renglones
    // de desfase que no vienen de nuestro código (issue #310).
    if (gtk4::major_version(), gtk4::minor_version()) < (4, 20) {
        println!(
            "SALTADO: GTK {}.{} no suma el margen superior al reanclar la \
             vista; el editor se va 52 px, que son tres renglones (#310)",
            gtk4::major_version(),
            gtk4::minor_version()
        );
        return;
    }
    libadwaita::init().expect("libadwaita init");
    let ctx = gtk4::glib::MainContext::default();

    let ed = Editor::new();
    let window = gtk4::Window::new();
    window.set_default_size(700, 600);
    window.set_child(Some(&ed.widget));
    window.present();
    ed.set_text(&document("Before the change."));
    pump(&ctx, 400);

    // Cursor near the end, and the view scrolled with the wheel to the
    // middle, away from the cursor.
    ed.place_cursor_at(290, 8);
    pump(&ctx, 200);
    let adj = ed.widget.vadjustment();
    adj.set_value(adj.upper() / 2.0);
    pump(&ctx, 200);
    let top_before = top_line(&ed);
    let top_text_before = line_text(&ed, top_before);
    assert!(top_before > 50, "the view did not scroll: {top_before}");

    // The click that gives the window focus (and starts the reload) leaves
    // the start point of its selection drag as a mark in the buffer: it has
    // to stay where it was.
    let drag_start = ed
        .buffer()
        .create_mark(None, &ed.buffer().iter_at_line(200).unwrap(), true);

    // Outside changes above and below the view, like those of another
    // program: one line replaced by two above, one line removed and one
    // added below. The text above the cursor, the view and the click is
    // now one line longer, so all three move down one line with their text.
    let new_text = document("After the change.\nOne more line.")
        .replace("- [ ] Task **299** of the weekly plan\n", "")
        .replace("Task **300**", "Task **300** done\n- [ ] Task **301**");
    ed.reload_text(&new_text);
    pump(&ctx, 600);

    assert_eq!(ed.text(), new_text, "the buffer does not hold the new text");
    assert_eq!(ed.cursor_position(), (291, 8), "the cursor left its text");
    assert_eq!(top_line(&ed), top_before + 1, "the view left its text");
    assert_eq!(
        line_text(&ed, top_before + 1),
        top_text_before,
        "the view shows other text"
    );
    assert_eq!(
        ed.buffer().iter_at_mark(&drag_start).line(),
        201,
        "the start point of a selection drag left its text"
    );

    // When the cursor's own line is replaced, the cursor goes back to its
    // old line and column, clamped to the new, shorter line.
    let shorter = new_text.replace("- [ ] Task **284** of the weekly plan", "- [x]");
    ed.reload_text(&shorter);
    pump(&ctx, 200);
    assert_eq!(ed.text(), shorter, "the buffer does not hold the new text");
    assert_eq!(ed.cursor_position(), (291, 6), "the cursor left its line");

    window.destroy();
}
