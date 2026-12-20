//! El preview sigue el tema de texto (issue #299): su fondo, su texto base y
//! sus colores semánticos salen del tema elegido en la preferencia `theme`,
//! no del tema GTK ni de literales cableados.
//!
//! Run: xvfb-run -a cargo test --test preview_theme -- --ignored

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
use libadwaita as adw;
use preview::PreviewPanel;
use std::time::{Duration, Instant};

fn pump(ctx: &gtk4::glib::MainContext, ms: u64) {
    let t = Instant::now();
    while t.elapsed() < Duration::from_millis(ms) {
        while ctx.iteration(false) {}
        std::thread::sleep(Duration::from_millis(4));
    }
}

/// Fija la preferencia `theme` en `valor` durante el cierre y la restaura al
/// salir. El backend de gsettings es el del proceso, así que se cambia la
/// propiedad sobre el esquema instalado (igual que `tema_sepia_aplica_sus_colores`).
fn con_tema<T>(valor: &str, f: impl FnOnce() -> T) -> T {
    let ajustes = gio::Settings::new("io.github.gnacho.Scribe");
    let previo = ajustes.string("theme").to_string();
    ajustes.set_string("theme", valor).unwrap();
    let salida = f();
    ajustes.set_string("theme", &previo).unwrap();
    salida
}

/// Color RGB (0-255) de la tinta de un tag del preview.
fn color_de(tags: &gtk4::TextTagTable, nombre: &str) -> (u8, u8, u8) {
    let c = tags
        .lookup(nombre)
        .and_then(|t| t.foreground_rgba())
        .expect("color del tag");
    (
        (c.red() * 255.0).round() as u8,
        (c.green() * 255.0).round() as u8,
        (c.blue() * 255.0).round() as u8,
    )
}

/// Píxel (RGBA) del widget `view` en (x, y), usando el renderer de la ventana
/// ya realizada. Igual que `cabecera_fija_tapa_la_fila_cruda_del_cursor`.
fn pixel(view: &gtk4::TextView, win: &gtk4::Window, x: i32, y: i32) -> [u8; 4] {
    let paintable = gtk4::WidgetPaintable::new(Some(view));
    let snapshot = gtk4::Snapshot::new();
    paintable.snapshot(&snapshot, view.width() as f64, view.height() as f64);
    let node = snapshot.to_node().expect("snapshot sin nodo");
    let renderer = win
        .native()
        .expect("sin native")
        .renderer()
        .expect("sin renderer");
    let texture = renderer.render_texture(&node, None);
    let stride = texture.width() as usize * 4;
    let mut data = vec![0u8; stride * texture.height() as usize];
    texture.download(&mut data, stride);
    let off = (y as usize) * stride + (x as usize) * 4;
    [data[off], data[off + 1], data[off + 2], data[off + 3]]
}

/// Con el tema sepia elegido, los tags del preview toman sus colores (los del
/// tema, no literales cableados).
#[ignore = "needs a display: xvfb-run -a cargo test --test preview_theme -- --ignored"]
#[gtk4::test]
fn el_preview_aplica_los_colores_semanticos_del_tema() {
    let panel = con_tema("sepia", PreviewPanel::new);
    let tags = panel.view.buffer().tag_table();

    // Sepia (src/tema.rs): encabezado #3a2f21, acento #8a5a2b, codigo #8a4a1f,
    // cita #6b5b44, bloque_codigo #43392a, atenuado #9c8d74.
    assert_eq!(
        color_de(&tags, "h1"),
        (58, 47, 33),
        "el encabezado toma el encabezado sepia"
    );
    assert_eq!(
        color_de(&tags, "h6"),
        (58, 47, 33),
        "h6 toma el mismo encabezado"
    );
    assert_eq!(
        color_de(&tags, "link"),
        (138, 90, 43),
        "el enlace toma el acento sepia"
    );
    assert_eq!(
        color_de(&tags, "code"),
        (138, 74, 31),
        "el codigo en linea toma el codigo sepia"
    );
    assert_eq!(
        color_de(&tags, "quote"),
        (107, 91, 68),
        "la cita toma la cita sepia"
    );
    assert_eq!(
        color_de(&tags, "codeblock"),
        (67, 57, 42),
        "el bloque toma el bloque_codigo sepia"
    );
    assert_eq!(
        color_de(&tags, "dim"),
        (156, 141, 116),
        "el texto tecnico toma el atenuado sepia"
    );
}

/// Con un tema de texto elegido, el fondo del preview es el del tema, no el
/// blanco del tema GTK. Es exactamente cómo se midió la issue (#299).
#[ignore = "needs a display: xvfb-run -a cargo test --test preview_theme -- --ignored"]
#[gtk4::test]
fn el_fondo_del_preview_es_el_del_tema_no_el_del_gtk() {
    let ctx = gtk4::glib::MainContext::default();

    let panel = con_tema("gruvbox-dark", PreviewPanel::new);
    let window = gtk4::Window::new();
    window.set_default_size(700, 600);
    window.set_child(Some(&panel.widget));
    window.present();
    panel.update("# Titulo\n\nUn poco de texto para que el preview no este vacio.\n");
    pump(&ctx, 800);

    // El margen (5,5) es fondo puro. Gruvbox-dark es #282828 = (40,40,40),
    // opaco; el tema GTK claro pintaba #ffffff antes del arreglo.
    let px = pixel(&panel.view, &window, 5, 5);
    let esperado = 0x28i32;
    assert!(
        (px[0] as i32 - esperado).abs() <= 3
            && (px[1] as i32 - esperado).abs() <= 3
            && (px[2] as i32 - esperado).abs() <= 3,
        "el fondo del preview es #282828, no el blanco del GTK: {px:?}"
    );
    window.destroy();
}

/// En modo `auto` (el valor por defecto) el preview no impone tema: su fondo
/// sigue al tema GTK, como hacía antes de #297/#298.
#[ignore = "needs a display: xvfb-run -a cargo test --test preview_theme -- --ignored"]
#[gtk4::test]
fn en_modo_auto_el_fondo_sigue_al_tema_gtk() {
    let ctx = gtk4::glib::MainContext::default();

    // Fuerza el esquema claro para que el fondo del GTK sea inequívocamente
    // claro, y lo restaura al terminar.
    let sm = adw::StyleManager::default();
    sm.set_color_scheme(adw::ColorScheme::ForceLight);

    let panel = con_tema("auto", PreviewPanel::new);
    let window = gtk4::Window::new();
    window.set_default_size(700, 600);
    window.set_child(Some(&panel.widget));
    window.present();
    panel.update("# Titulo\n\nUn poco de texto.\n");
    pump(&ctx, 800);

    let px = pixel(&panel.view, &window, 5, 5);
    assert!(
        px[0] > 0xd0 && px[1] > 0xd0 && px[2] > 0xd0,
        "en modo auto el fondo del preview sigue al tema GTK (claro), no a un tema de texto: {px:?}"
    );

    window.destroy();
    sm.set_color_scheme(adw::ColorScheme::Default);
}
