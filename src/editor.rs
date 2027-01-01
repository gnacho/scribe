use gdk_pixbuf::prelude::PixbufLoaderExt;
use gettextrs::gettext;
use gtk4::pango;
use gtk4::prelude::*;
use gtksourceview5::prelude::*;
use libadwaita as adw;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use crate::guardado;
use crate::linediff::{changed_line_ranges, line_start_offsets, MAX_COPY_BYTES};
use crate::markdown_render::{
    analyze, canvas_layout, ornaments_for, pad_units, rewrite_image_alt, ImageAlign, ImageOptions,
    ImageRef, LinkRef, Ornament, Span, SpanKind, UnclosedFence, CANVAS_ROW_PAD, IMAGE_GAP_HEIGHT,
    MAX_LIVE_BYTES,
};
use crate::markdown_view::{MarkdownView, OrnamentPalette, BLOCK_PADDING};
use crate::settings::{gtk_hides_invisible_safely, FontFamily, MarkupVisibility};
use crate::vault;
use std::path::Path;

type ChangedCallback = Rc<RefCell<Option<Box<dyn Fn(&str)>>>>;
/// Aviso transitorio (toast) que la ventana muestra; lo conecta `window` al
/// crear el editor, igual que `connect_changed`.
type ToastCallback = Rc<RefCell<Option<Box<dyn Fn(&str)>>>>;

const MIN_MARGIN: i32 = 24;
/// Over the text. With a vault the band of the note is there already, and the
/// text goes close to it.
const TOP_MARGIN: i32 = 52;
const TOP_MARGIN_IN_VAULT: i32 = 8;
/// Lado máximo (en píxeles) de una imagen pegada o soltada; si lo supera se
/// reescala manteniendo la proporción antes de guardarla.
const MAX_LADO_IMAGEN: u32 = 2560;

thread_local! {
    /// Provider CSS único de la aplicación (D9): antes cada Editor instalaba
    /// el suyo en el display y nunca lo retiraba, así que con pestañas se
    /// acumulaban tantos providers como documentos. Ahora lo crea main una
    /// sola vez y `set_font` lo recarga (el selector `textview.scribe-editor`
    /// aplica a todos los editores, que comparten la misma fuente).
    static APP_CSS: RefCell<Option<gtk4::CssProvider>> = const { RefCell::new(None) };
}

/// Instala el provider CSS de la aplicación. Lo llama main en el arranque;
/// sin él (tests headless que crean un Editor suelto) `set_font` simplemente
/// no inyecta CSS.
pub fn install_app_css(provider: gtk4::CssProvider) {
    APP_CSS.with(|slot| *slot.borrow_mut() = Some(provider));
}

/// Márgenes extra (izquierdo, derecho) de cada tag de bloque respecto al margen
/// de la columna. El derecho importa en los bloques con caja dibujada: deja el
/// texto por dentro del recuadro en vez de pegado al borde.
const BLOCK_INDENTS: [(&str, i32, i32); 6] = [
    ("quote", 26, 0),
    ("codeblock", 24, 24),
    ("table", 24, 24),
    ("li1", 26, 0),
    ("li2", 52, 0),
    ("li3", 78, 0),
];

#[derive(Clone, Copy)]
struct Decoration {
    markup: MarkupVisibility,
    focus_mode: bool,
    spellcheck: bool,
}

impl Default for Decoration {
    fn default() -> Self {
        Self {
            markup: MarkupVisibility::Focus,
            focus_mode: false,
            spellcheck: true,
        }
    }
}

/// Corrector ortográfico sobre enchant: el diccionario del locale del
/// sistema (hunspell es_ES, en_US, ...). Con `dict` a `None` (sin
/// diccionario instalado) no marca nada y todo valida.
struct Ortografia {
    dict: Option<enchant::Dict>,
}

impl Ortografia {
    /// Resuelve el diccionario con el locale del sistema (LC_MESSAGES o
    /// LANG, sin codificacion ni modificador); si enchant no lo tiene,
    /// prueba ingles y se queda sin.
    fn con_locale_del_sistema() -> Self {
        let mut broker = enchant::Broker::new();
        let mut dict = None;
        let senales = [
            std::env::var("LC_MESSAGES").ok(),
            std::env::var("LANG").ok(),
        ];
        for valor in senales.iter().flatten() {
            let base = valor
                .split('.')
                .next()
                .and_then(|sin_codigo| sin_codigo.split('@').next())
                .unwrap_or_default();
            if base.chars().count() < 2 {
                continue;
            }
            if let Ok(encontrado) = broker.request_dict(base) {
                dict = Some(encontrado);
                break;
            }
        }
        if dict.is_none() {
            dict = broker.request_dict("en_US").ok();
        }
        Self { dict }
    }

    /// Valida una palabra: `true` si el diccionario la conoce (o si no hay
    /// diccionario, en cuyo caso no se marca nada).
    fn valida(&self, palabra: &str) -> bool {
        match &self.dict {
            Some(dict) => dict.check(palabra).unwrap_or(true),
            None => true,
        }
    }

    /// Sugerencias del diccionario para una palabra (las que ofrezca enchant,
    /// acotadas a seis para no desbordar el menu).
    fn sugerencias(&self, palabra: &str) -> Vec<String> {
        match &self.dict {
            Some(dict) => dict.suggest(palabra).into_iter().take(6).collect(),
            None => Vec::new(),
        }
    }

    /// Anade la palabra al diccionario personal (persistente en
    /// `~/.config/enchant`).
    fn anade_al_personal(&self, palabra: &str) {
        if let Some(dict) = &self.dict {
            dict.add(palabra);
        }
    }

    /// Ignora la palabra durante esta sesion.
    fn ignora_sesion(&self, palabra: &str) {
        if let Some(dict) = &self.dict {
            dict.add_to_session(palabra);
        }
    }
}

/// Contexto de una pasada de decoración: todo lo que `decorate` necesita
/// sobre el documento activo. Clonable: los cierres de señales capturan una
/// copia y cada re-decoración la consume.
#[derive(Clone)]
struct DecoracionCtx {
    view: glib::WeakRef<MarkdownView>,
    buffer: glib::WeakRef<gtksourceview5::Buffer>,
    decoration: Rc<Cell<Decoration>>,
    generation: Rc<Cell<u64>>,
    base_dir: Rc<RefCell<Option<gio::File>>>,
    unclosed_fences: Rc<RefCell<Vec<UnclosedFence>>>,
    ortografia: Rc<Ortografia>,
    vault_links: Rc<RefCell<Option<VaultLinks>>>,
    /// Arranque sin salto: el primer ancho valido arma `por_revelar` y la
    /// siguiente pasada de decoracion revela la vista ya compuesta.
    revelada: Rc<Cell<bool>>,
    por_revelar: Rc<Cell<bool>>,
    folder_offer: Rc<FolderOffer>,
}

/// Whether the window offers access to the document's folder (issue #316).
#[derive(Default)]
struct FolderOffer {
    /// The text links images that the access would show. Every decoration pass
    /// sets it from the images it has parsed.
    linked: Cell<bool>,
    /// A pasted or dropped image could not be stored next to the document.
    refused: Cell<bool>,
    /// The user closed the bar.
    dismissed: Cell<bool>,
    on_change: RefCell<Option<Box<dyn Fn()>>>,
}

impl FolderOffer {
    fn is_open(&self) -> bool {
        (self.linked.get() || self.refused.get()) && !self.dismissed.get()
    }

    /// Sets one of the reasons, and tells the window if that changes the offer.
    fn set(&self, reason: &Cell<bool>, value: bool) {
        let before = self.is_open();
        reason.set(value);
        if self.is_open() != before {
            if let Some(cb) = self.on_change.borrow().as_ref() {
                cb();
            }
        }
    }

    /// Another folder: nothing is known about it yet.
    fn reset(&self) {
        self.set(&self.linked, false);
        self.set(&self.refused, false);
        self.dismissed.set(false);
    }
}

/// Puente con el vault, del que el editor no sabe nada: la ventana deja aquí
/// cómo se averigua si un `[[enlace]]` lleva a alguna nota y qué hacer al
/// seguirlo. Con el modo vault apagado no hay puente (`None`) y los
/// wikilinks son texto corriente, sin pintar y sin responder al Ctrl+clic
/// (#278).
pub struct VaultLinks {
    /// ¿Hay una nota detrás de este destino?
    pub resolves: Rc<dyn Fn(&str) -> bool>,
    /// Abrir la nota del enlace, creándola si todavía no existe.
    pub follow: Rc<dyn Fn(&str)>,
    /// Ask for the text and the address of the link the cursor is in.
    pub edit: Rc<dyn Fn()>,
}

pub struct Editor {
    pub widget: gtk4::ScrolledWindow,
    pub view: MarkdownView,
    buffer: gtksourceview5::Buffer,
    tags: gtk4::TextTagTable,
    on_changed: ChangedCallback,
    last_line: Rc<Cell<i32>>,
    decoration: Rc<Cell<Decoration>>,
    column_width: Rc<Cell<i32>>,
    continue_lists: Rc<Cell<bool>>,
    typewriter: Rc<Cell<bool>>,
    /// Directorio del documento abierto, contra el que se resuelven las
    /// rutas relativas de las imágenes. `None` = no resolver (placeholder).
    base_dir: Rc<RefCell<Option<gio::File>>>,
    /// Vallas de código abiertas detectadas en el último `decorate`. La barra
    /// de estado de la ventana las consulta para avisar al usuario.
    unclosed_fences: Rc<RefCell<Vec<UnclosedFence>>>,
    /// Aviso transitorio (toast) que la ventana conecta al crear el editor;
    /// se usa para los avisos de pegado/soltado de imágenes.
    on_toast: ToastCallback,
    folder_offer: Rc<FolderOffer>,
    /// Ajustes de búsqueda del documento (patrón, vuelta al final).
    search_settings: gtksourceview5::SearchSettings,
    /// Contexto de búsqueda del documento, vivo toda la vida del editor: el
    /// índice se mantiene caliente aunque la barra de búsqueda esté cerrada.
    search_context: gtksourceview5::SearchContext,
    /// Contexto de las pasadas de decoración: lo capturan los cierres de
    /// señales por copia y lleva dentro el corrector ortográfico.
    decoracion_ctx: DecoracionCtx,
    /// Menú contextual del corrector ortográfico: sugerencias de la palabra
    /// bajo el clic derecho, ignorar y añadir al diccionario.
    menu_ortografia: gio::Menu,
}

fn build_tags() -> gtk4::TextTagTable {
    let table = gtk4::TextTagTable::new();
    let add = |t: gtk4::TextTag| {
        table.add(&t);
    };

    // El orden fija la prioridad: lo añadido después gana.
    // Bloques → cabeceras → en línea → marcas → atenuado de foco.

    for (name, _, _) in BLOCK_INDENTS {
        let builder = gtk4::TextTag::builder().name(name);
        let tag = match name {
            "quote" => builder.style(pango::Style::Italic).build(),
            // `table` vuelve a monoespaciada: la rejilla visual se apoya en el
            // padding del fuente (véase `format_tables`) y eso exige ancho
            // fijo. El inline (negrita, cursiva, color, código) son otros
            // atributos y siguen aplicando encima sin problema.
            "table" => builder.family("monospace").build(),
            "codeblock" => builder.family("monospace").scale(0.9).build(),
            // Sin sangría francesa: la viñeta se dibuja en el canalón, así que
            // todas las líneas del elemento arrancan en el mismo sitio.
            _ => builder.build(),
        };
        add(tag);
    }

    // La fila de guiones va oculta: se encoge para que el hueco donde se pinta
    // la línea de cabecera no ocupe un renglón entero.
    add(gtk4::TextTag::builder()
        .name("tablerule")
        .scale(0.4)
        .pixels_above_lines(0)
        .pixels_below_lines(0)
        .build());
    // Texto de la fila de cabecera de una tabla: negrita, sin fondo (la caja
    // del bloque ya lo da).
    add(gtk4::TextTag::builder()
        .name("tablehead")
        .weight(700)
        .build());
    add(gtk4::TextTag::builder()
        .name("fence")
        .family("monospace")
        .scale(0.72)
        .build());
    add(gtk4::TextTag::builder()
        .name("html")
        .family("monospace")
        .scale(0.85)
        .build());
    // Hueco bajo la línea de una imagen en bloque: ahí se pinta la textura
    // (o el placeholder) desde MarkdownView.
    add(gtk4::TextTag::builder()
        .name("imagegap")
        .pixels_below_lines(crate::markdown_render::IMAGE_GAP_HEIGHT)
        .build());
    // Y el de una tarjeta de vídeo, más alto porque va en 16:9.
    add(gtk4::TextTag::builder()
        .name("youtubegap")
        .pixels_below_lines(crate::markdown_render::YOUTUBE_GAP_HEIGHT)
        .build());

    // Nota: GtkTextTag:letter-spacing no admite valores negativos, así que el
    // ajuste óptico de las cabeceras se hace solo con escala y peso.
    for (name, scale, weight, above, below) in [
        ("h1", 1.9_f64, 800, 30, 12),
        ("h2", 1.5, 750, 26, 10),
        ("h3", 1.24, 700, 20, 8),
        ("h4", 1.1, 700, 16, 6),
        ("h5", 1.0, 700, 14, 5),
        ("h6", 1.0, 700, 14, 5),
    ] {
        add(gtk4::TextTag::builder()
            .name(name)
            .scale(scale)
            .weight(weight)
            .pixels_above_lines(above)
            .pixels_below_lines(below)
            .build());
    }

    add(gtk4::TextTag::builder().name("bold").weight(700).build());
    add(gtk4::TextTag::builder()
        .name("italic")
        .style(pango::Style::Italic)
        .build());
    add(gtk4::TextTag::builder()
        .name("strike")
        .strikethrough(true)
        .build());
    add(gtk4::TextTag::builder()
        .name("code")
        .family("monospace")
        .scale(0.9)
        .build());
    // Código en línea dentro de una tabla: monoespaciado y a escala 1.0, para
    // que todos los tramos de la fila avancen lo mismo. La rejilla de la
    // tabla se calcula en celdas de carácter y una escala distinta la tuerce.
    add(gtk4::TextTag::builder()
        .name("tablecode")
        .family("monospace")
        .build());
    add(gtk4::TextTag::builder()
        .name("link")
        .underline(pango::Underline::Single)
        .build());
    // Wikilinks del modo vault (#278): el que resuelve se pinta como un
    // enlace; el que no, igual pero en rojo. El subrayado del roto es recto y
    // no ondulado a propósito: el ondulado rojo ya significa «falta de
    // ortografía» en el editor y en el resto del escritorio, y un enlace al
    // que todavía no le has escrito la nota no es una errata. Sin vault no se
    // aplica ninguno de los dos.
    add(gtk4::TextTag::builder()
        .name("wikilink")
        .underline(pango::Underline::Single)
        .build());
    add(gtk4::TextTag::builder()
        .name("wikilink_broken")
        .underline(pango::Underline::Single)
        .underline_rgba(&rgba(0xe01b24, 1.0))
        .foreground_rgba(&rgba(0xe01b24, 1.0))
        .build());
    add(gtk4::TextTag::builder()
        .name("footnote")
        .scale(0.8)
        .rise(4000)
        .build());
    add(gtk4::TextTag::builder()
        .name("footnotedef")
        .scale(0.88)
        .build());
    add(gtk4::TextTag::builder()
        .name("listmarker")
        .weight(700)
        .build());

    // Registrado pero NUNCA aplicado mientras
    // `settings::gtk_hides_invisible_safely()` sea falso: GTK aborta en
    // `gtk_text_iter_set_visible_line_index` cuando el buffer contiene texto
    // invisible (GNOME/gtk#8346; el fix, MR !10228, sigue sin publicarse).
    // Se conserva para reactivar el modo «ocultar» con un GTK sano.
    add(gtk4::TextTag::builder()
        .name("syn_hidden")
        .invisible(true)
        .build());
    add(gtk4::TextTag::builder().name("syn_shown").build());

    // El modo foco atenúa todo salvo el párrafo actual. Va DESPUÉS de todos
    // los tags de estilo para pisar su color, pero ANTES de `syn_shrink`: si
    // no, su foreground opaco haría visibles las marcas encogidas (motas de
    // ~1px) en los párrafos atenuados.
    add(gtk4::TextTag::builder().name("unfocused").build());

    // Encoger en vez de ocultar (mitigación de GNOME/gtk#8346): la marca
    // sustituida sigue en la maquetación con escala cero y totalmente
    // transparente, así que el texto nunca queda excluido del layout y el
    // camino del aborto es inalcanzable por construcción. Una escala residual
    // como 0.05 aún puede ocupar un píxel y desalinear la primera línea de una
    // lista respecto a sus continuaciones (issue #169). El color se fija aquí
    // y no en el tema: debe ser transparente con cualquier paleta.
    add(gtk4::TextTag::builder()
        .name("syn_shrink")
        .scale(0.0)
        .foreground_rgba(&rgba(0x000000, 0.0))
        .build());
    // Filas fuente de un lienzo de tabla pintado: colapsan (igual que las
    // marcas encogidas) y la vista pinta la fila real bajo su hueco.
    // Corrector ortografico (issue #51): subrayado de las palabras que el
    // diccionario no valida, en el rojo de error de GNOME.
    add(gtk4::TextTag::builder()
        .name("ortografia")
        .underline(pango::Underline::Single)
        .underline_rgba(&rgba(0xe01b24, 1.0))
        .build());
    add(gtk4::TextTag::builder()
        .name("tcanvas_src")
        .scale(0.0)
        .foreground_rgba(&rgba(0x000000, 0.0))
        .build());

    table
}

/// GtkSourceView pinta el fondo y el texto base desde su *style scheme*, no
/// desde el tema GTK. La preferencia `source-scheme` deja elegir un scheme
/// instalado; si está vacía (o no resuelve) se cae en Adwaita/classic según
/// el esquema de color.
fn apply_scheme(buffer: &gtksourceview5::Buffer, dark: bool) {
    let manager = gtksourceview5::StyleSchemeManager::default();

    let ajustes = gio::Settings::new(crate::tema::esquema_id());

    // Un tema de texto elegido a mano manda sobre todo lo demás (#297): trae
    // su fondo y su color de texto, y de ahí sale un esquema propio. Antes el
    // esquema venía de otro sitio y un tema oscuro acababa dibujado sobre
    // fondo blanco.
    if ajustes.string("theme") != "auto" {
        let tema = crate::tema::tema_activo(dark);
        if let Some(id) = esquema_del_tema(&tema) {
            if let Some(scheme) = manager.scheme(&id) {
                buffer.set_style_scheme(Some(&scheme));
                return;
            }
        }
    }

    let elegido = ajustes.string("source-scheme").to_string();
    if !elegido.is_empty() {
        if let Some(scheme) = manager.scheme(&elegido) {
            buffer.set_style_scheme(Some(&scheme));
            return;
        }
    }

    let candidates: [&str; 2] = if dark {
        ["Adwaita-dark", "classic-dark"]
    } else {
        ["Adwaita", "classic"]
    };
    for id in candidates {
        if let Some(scheme) = manager.scheme(id) {
            buffer.set_style_scheme(Some(&scheme));
            return;
        }
    }
}

fn rgba(hex: u32, alpha: f32) -> gtk4::gdk::RGBA {
    gtk4::gdk::RGBA::new(
        ((hex >> 16) & 0xff) as f32 / 255.0,
        ((hex >> 8) & 0xff) as f32 / 255.0,
        (hex & 0xff) as f32 / 255.0,
        alpha,
    )
}

/// Identificador del esquema de GtkSourceView que corresponde a un tema,
/// generándolo la primera vez (#297).
///
/// El esquema se escribe una sola vez por tema y ejecución: el fichero no
/// cambia mientras el tema no cambie, y `force_rescan` recorre todas las
/// rutas de búsqueda, así que repetirlo en cada repintado sería caro para
/// nada. Un tema de usuario editado a mano se recoge al reabrir, igual que
/// el resto de sus colores.
fn esquema_del_tema(tema: &crate::tema::Tema) -> Option<String> {
    thread_local! {
        static GENERADOS: std::cell::RefCell<std::collections::HashSet<String>> =
            std::cell::RefCell::new(std::collections::HashSet::new());
    }
    let id = crate::esquema::id_de(tema);
    let ya_estaba = GENERADOS.with(|g| g.borrow().contains(&id));
    if ya_estaba {
        return Some(id);
    }
    let dir = crate::esquema::dir();
    let id = crate::esquema::generar(tema, &dir)?;
    let manager = gtksourceview5::StyleSchemeManager::default();
    let ruta = dir.to_string_lossy().to_string();
    if !manager.search_path().iter().any(|p| p.as_str() == ruta) {
        manager.append_search_path(&ruta);
    }
    manager.force_rescan();
    GENERADOS.with(|g| g.borrow_mut().insert(id.clone()));
    Some(id)
}

fn apply_theme(tags: &gtk4::TextTagTable, view: &MarkdownView, dark: bool) {
    let tema = crate::tema::tema_activo(dark);
    let set = |name: &str, fg: Option<&str>| {
        if let Some(tag) = tags.lookup(name) {
            tag.set_foreground(fg);
        }
    };

    // Las citas y los bloques de código no llevan fondo de párrafo: su caja
    // y su barra se dibujan, que permite esquinas redondeadas y márgenes.
    set("code", Some(&tema.codigo));
    set("tablecode", Some(&tema.codigo));
    set("codeblock", Some(&tema.bloque_codigo));
    set("table", Some(&tema.tabla));
    set("tablehead", Some(&tema.tabla));
    set("fence", Some(&tema.atenuado));
    set("quote", Some(&tema.cita));
    set("link", Some(&tema.acento));
    // El roto lleva su rojo fijo desde `build_tags` y no se toca aquí: es el
    // mismo rojo de error en claro y en oscuro.
    set("wikilink", Some(&tema.acento));
    set("footnote", Some(&tema.acento));
    set("listmarker", Some(&tema.acento));
    set("html", Some(&tema.atenuado));
    set("footnotedef", Some(&tema.atenuado));
    set("syn_shown", Some(&tema.marcas));
    set("unfocused", Some(&tema.desenfocado));
    for nivel in ["h1", "h2", "h3", "h4", "h5", "h6"] {
        set(nivel, Some(&tema.encabezado));
    }
    view.set_palette(OrnamentPalette {
        accent: crate::tema::Tema::rgba(&tema.acento, 1.0),
        muted: crate::tema::Tema::rgba(&tema.borde, 1.0),
        block: crate::tema::Tema::rgba(&tema.bloque, tema.bloque_alfa),
        table: crate::tema::Tema::rgba(&tema.bloque, tema.bloque_alfa * 0.7),
        // GtkSourceView paints the text background from its style scheme.
        background: view
            .buffer()
            .downcast::<gtksourceview5::Buffer>()
            .ok()
            .and_then(|b| b.style_scheme())
            .and_then(|s| s.style("text"))
            .and_then(|st| st.background())
            .and_then(|c| gtk4::gdk::RGBA::parse(c.as_str()).ok())
            .unwrap_or_else(|| crate::tema::Tema::rgba(&tema.fondo, 1.0)),
        quote: crate::tema::Tema::rgba(&tema.barra_cita, 1.0),
        on_accent: crate::tema::Tema::rgba(&tema.sobre_acento, 1.0),
    });
}

/// Aplica el ancho de columna **fuera** del ciclo de validación del
/// `GtkTextView`.
///
/// El aviso `page-size` que dispara el recolocado se emite desde dentro de
/// `gtk_text_view_validate_onscreen` (`set_hadjustment_values`, llamado por
/// `update_adjustments`). Cambiar ahí los márgenes invalida el layout, de modo
/// que el `g_assert (priv->onscreen_validated)` que va justo después encuentra
/// el flag en FALSE y aborta la aplicación (GTK >= 4.22.5, `gtktextview.c:4924`).
/// Por eso el cambio se programa en un idle: cuando corre, la validación ya
/// terminó y su invalidación solo pide otra, que es el camino previsto por GTK.
fn apply_column_margins_deferred(
    view: &MarkdownView,
    tags: &gtk4::TextTagTable,
    ctx: &DecoracionCtx,
    margin: i32,
) {
    // A view that is still hidden goes on with unchanged margins too: a narrow
    // window keeps the initial ones, and the idle is what gets the view revealed.
    if view.left_margin() == margin && ctx.revelada.get() {
        return;
    }
    let view = view.clone();
    let tags = tags.clone();
    let ctx = ctx.clone();
    glib::idle_add_local_once(move || {
        if view.left_margin() == margin && ctx.revelada.get() {
            return;
        }
        view.set_left_margin(margin);
        view.set_right_margin(margin);
        set_column_margins(&tags, margin);
        // Arranque sin salto: el margen recien aplicado es el que usa la
        // decoracion de revelado; armar aqui (despues de aplicar) y pedir
        // una pasada garantiza que lo primero visible ya sale compuesto.
        if !ctx.revelada.get() {
            // Armado del revelado de arranque: la proxima pasada ya corre
            // con este margen aplicado y sale compuesta.
            ctx.por_revelar.set(true);
        }
        schedule_decoration(&ctx, Duration::ZERO);
    });
}

fn set_column_margins(tags: &gtk4::TextTagTable, base: i32) {
    for (name, left, right) in BLOCK_INDENTS {
        if let Some(tag) = tags.lookup(name) {
            tag.set_left_margin(base + left);
            tag.set_right_margin(base + right);
        }
    }
    if let Some(tag) = tags.lookup("fence") {
        tag.set_left_margin(base + 24);
        tag.set_right_margin(base + 24);
    }
}

/// Límites del párrafo (bloque entre líneas en blanco) que contiene `line`.
fn paragraph_bounds(buffer: &gtksourceview5::Buffer, line: i32) -> (i32, i32) {
    let is_blank = |n: i32| -> bool {
        match buffer.iter_at_line(n) {
            Some(start) => {
                let mut end = start;
                if !end.ends_line() {
                    end.forward_to_line_end();
                }
                buffer.text(&start, &end, true).trim().is_empty()
            }
            None => true,
        }
    };
    let mut first = line;
    while first > 0 && !is_blank(first - 1) {
        first -= 1;
    }
    let last_line = buffer.end_iter().line();
    let mut last = line;
    while last < last_line && !is_blank(last + 1) {
        last += 1;
    }
    (first, last)
}

/// Toda la decoracion pasa por aqui.
///
/// Nunca se aplican tags desde dentro de una senal del buffer: GTK no espera
/// que la invisibilidad de su texto cambie mientras esta procesando una
/// edicion, y hacerlo descuadra la maquetacion. El sintoma es un aborto en
/// `gtk_text_iter_set_visible_line_index` («byte index off the end of the
/// line») y, antes de llegar ahi, tags de bloque que se extienden mas alla de
/// su rango. Se difiere siempre al bucle principal.
fn schedule_decoration(ctx: &DecoracionCtx, delay: Duration) {
    let config = ctx.decoration.get();
    let current = ctx.generation.get().wrapping_add(1);
    ctx.generation.set(current);

    let ctx = ctx.clone();
    glib::timeout_add_local_once(delay, move || {
        // Si ha llegado otra peticion mientras esperabamos, esta sobra.
        if ctx.generation.get() != current {
            return;
        }
        let Some(view) = ctx.view.upgrade() else {
            return;
        };
        let Some(buffer) = ctx.buffer.upgrade() else {
            return;
        };
        decorate(&view, &buffer, &ctx, config);
    });
}

/// Resuelve el destino de una imagen contra el directorio del documento.
/// Abre una URL en la aplicación predeterminada del escritorio (el navegador,
/// el cliente de correo...). El `UriLauncher` de GTK respeta el portal de
/// escritorio; si no hay nadie que atienda el esquema, se avisa por la salida
/// de error y no se rompe nada.
/// Puntero sobre una casilla de tarea: mano; en cualquier otro sitio: texto.
/// Reusa el mismo hit-test que el gesto de clic, así que el área sensible es
/// la misma (la caja con su margen).
fn actualizar_cursor(view: &MarkdownView, x: f64, y: f64) {
    let nombre = if view.checkbox_at_position(x, y).is_some() {
        "pointer"
    } else {
        "text"
    };
    view.set_cursor_from_name(Some(nombre));
}

/// Destino del `[[wikilink]]` que hay bajo un punto del widget, si el modo
/// vault está encendido. Las posiciones de `parse_wikilinks` ya vienen en
/// caracteres, igual que las del buffer, así que se comparan tal cual; y el
/// parser ignora el código, así que un `[[enlace]]` dentro de una valla no
/// responde (#278).
fn wikilink_at(
    view: &MarkdownView,
    buffer: &gtksourceview5::Buffer,
    vault_links: &Rc<RefCell<Option<VaultLinks>>>,
    x: f64,
    y: f64,
) -> Option<String> {
    if vault_links.borrow().is_none() {
        return None;
    }
    let offset = view.offset_at_position(x, y)?;
    let text = buffer
        .text(&buffer.start_iter(), &buffer.end_iter(), true)
        .to_string();
    vault::parse_wikilinks(&text)
        .into_iter()
        .find(|link| offset >= link.start && offset < link.end)
        .map(|link| link.target)
}

/// The link there is at this range, or the place for one.
fn link_in(buffer: &gtksourceview5::Buffer, range: (i32, i32)) -> vault::weblink::WebLink {
    let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
    // The same limit as for painting them.
    let links = if text.len() > MAX_LIVE_BYTES {
        Vec::new()
    } else {
        analyze(&text).links
    };
    let links = links.into_iter().map(|l| (l.start..l.end, l.dest));
    vault::weblink::here(&text, range, links)
}

fn selected_range(buffer: &gtksourceview5::Buffer) -> (i32, i32) {
    let at = buffer.cursor_position();
    buffer
        .selection_bounds()
        .map_or((at, at), |(a, b)| (a.offset(), b.offset()))
}

/// What can be done with the link under the pointer, in the context menu. The
/// cursor goes to it, which is where the actions look for it.
fn offer_link(
    view: &MarkdownView,
    buffer: &gtksourceview5::Buffer,
    menu: &gio::Menu,
    (x, y): (f64, f64),
) {
    let Some(at) = view.offset_at_position(x, y).map(|at| at as i32) else {
        return;
    };
    let (from, to) = selected_range(buffer);
    // A selection is what the menu is about, and it is not to be lost.
    let link = if from <= at && at < to {
        link_in(buffer, (from, to))
    } else {
        let link = link_in(buffer, (at, at));
        if link.exists {
            buffer.place_cursor(&buffer.iter_at_offset(at));
        }
        link
    };
    if !link.exists {
        return;
    }
    let items = gio::Menu::new();
    items.append(Some(&gettext("Edit Link…")), Some("link.edit"));
    if link.to_note || crate::markdown_render::is_openable_link(&link.address) {
        items.append(Some(&gettext("Open Link")), Some("link.open"));
    }
    if !link.to_note {
        items.append(Some(&gettext("Copy Address")), Some("link.copy"));
    }
    items.append(Some(&gettext("Remove Link")), Some("link.remove"));
    menu.append_section(None, &items);
}

fn abrir_en_navegador(widget: &impl IsA<gtk4::Widget>, url: &str) {
    let ventana = widget
        .root()
        .and_then(|root| root.downcast::<gtk4::Window>().ok());
    let uri = url.to_string();
    gtk4::UriLauncher::new(url).launch(
        ventana.as_ref(),
        gio::Cancellable::NONE,
        move |resultado| {
            if let Err(error) = resultado {
                eprintln!("no se pudo abrir {uri}: {error}");
            }
        },
    );
}

/// ¿Es este destino un URI con esquema, y no una ruta?
///
/// Vale cualquier esquema, no solo `http`: desde #250 un documento puede
/// vivir en un disco de red, y entonces sus imágenes relativas se resuelven a
/// `smb://…` o `sftp://…`.
pub(crate) fn tiene_esquema(dest: &str) -> bool {
    let Some(corte) = dest.find("://") else {
        return false;
    };
    let esquema = &dest[..corte];
    !esquema.is_empty()
        && esquema.starts_with(|c: char| c.is_ascii_alphabetic())
        && esquema
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// ¿El destino de una imagen es relativo (ni URI con esquema ni ruta absoluta)?
///
/// Es exactamente la condición de la primera rama de `resolve_image_dest`: un
/// destino así se resuelve contra la carpeta del documento. Con un documento
/// servido por el portal no hay carpeta hermana, así que ese destino no se
/// puede cargar ni guardar (issue #316).
pub(crate) fn es_destino_relativo(dest: &str) -> bool {
    !tiene_esquema(dest) && !Path::new(dest).is_absolute()
}

/// Resuelve el destino de una imagen a algo que se pueda cargar.
///
/// Los URI y las rutas absolutas se devuelven tal cual; sin directorio base,
/// la relativa se devuelve sin resolver (el widget pintará el placeholder).
/// `~` no se expande.
///
/// El directorio base es un `gio::File` y no una ruta porque el documento
/// puede no vivir en el disco local (#250). Para uno que sí, se sigue
/// devolviendo una ruta: es lo que espera el cargador de texturas y lo que
/// menos trabajo cuesta leer. Para el resto se devuelve el URI resuelto, que
/// el cargador sabe pedir por GIO.
fn resolve_image_dest(dest: &str, base_dir: &Option<gio::File>) -> String {
    if tiene_esquema(dest) || std::path::Path::new(dest).is_absolute() {
        return dest.to_string();
    }
    match base_dir {
        Some(dir) => clave_de_imagen(&dir.resolve_relative_path(dest)),
        None => dest.to_string(),
    }
}

/// Cómo se nombra un fichero de imagen para el cargador de texturas: ruta si
/// vive en el disco local, URI si no.
///
/// Es la clave con la que la caché de texturas lo guarda, así que invalidar
/// una imagen recién escrita tiene que usar exactamente esto y no una ruta
/// construida por otro camino, o se invalida una entrada que no existe.
fn clave_de_imagen(file: &gio::File) -> String {
    match file.path() {
        Some(p) if file.is_native() => p.to_string_lossy().into_owned(),
        _ => file.uri().to_string(),
    }
}

/// Cap de palabras por pasada de ortografia: un documento gigante no debe
/// pagar miles de busquedas de hunspell en cada tecla (la pasada siguiente
/// cubrira lo que falte si el usuario sigue escribiendo cerca del final).
const ORTOGRAFIA_MAX_PALABRAS: usize = 4000;

/// Es esta pieza parte de una palabra? Letras y apostrofo interior.
fn es_de_palabra(ch: char, previa: Option<char>) -> bool {
    if ch.is_alphabetic() {
        return true;
    }
    // Apostrofo interior (castellano: "del'", frances/ingles: "don't").
    ch == '\'' && previa.is_some_and(|p| p.is_alphabetic())
}

/// Pase de ortografia (issue #51): recorre el texto, marca con el tag
/// «ortografia» las palabras que el diccionario no valida y, si el
/// corrector esta apagado, limpia cualquier marca previa.
fn revisa_ortografia(
    buffer: &gtksourceview5::Buffer,
    ortografia: &Ortografia,
    text: &str,
    byte_to_char: &[i32],
    enabled: bool,
) {
    let start = buffer.start_iter();
    let end = buffer.end_iter();
    let subrayado = match buffer.tag_table().lookup("ortografia") {
        Some(tag) => tag,
        None => return,
    };
    buffer.remove_tag(&subrayado, &start, &end);
    if !enabled {
        return;
    }

    let mut word_start: Option<usize> = None;
    let mut previa: Option<char> = None;
    let mut revisadas = 0usize;

    let mut i = 0usize;
    while i <= text.len() {
        let ch = text[i..].chars().next();
        match ch {
            Some(c) if es_de_palabra(c, previa) => {
                if word_start.is_none() {
                    word_start = Some(i);
                }
                previa = Some(c);
                i += c.len_utf8();
            }
            _ => {
                if let Some(desde) = word_start.take() {
                    let palabra = &text[desde..i];
                    revisadas += 1;
                    if revisadas <= ORTOGRAFIA_MAX_PALABRAS
                        && palabra.chars().count() >= 2
                        && !ortografia.valida(palabra)
                    {
                        let (Some(&from), Some(&to)) =
                            (byte_to_char.get(desde), byte_to_char.get(i.min(text.len())))
                        else {
                            continue;
                        };
                        if from < to {
                            let ini = buffer.iter_at_offset(from);
                            let fin = buffer.iter_at_offset(to);
                            buffer.apply_tag_by_name("ortografia", &ini, &fin);
                        }
                    }
                }
                previa = None;
                if let Some(c) = ch {
                    i += c.len_utf8();
                } else {
                    break;
                }
            }
        }
    }
}

/// Aplica un ancho y/o una alineación al alt de la imagen en bloque que ocupa
/// la línea del cursor. Solo cambia el texto alternativo: el destino, el título
/// y el resto de la línea quedan intactos, así que el fichero sigue siendo
/// Markdown plano y otros visores lo leen igual.
fn aplicar_a_imagen(
    buffer: &gtksourceview5::Buffer,
    view: &MarkdownView,
    width: Option<Option<u32>>,
    align: Option<ImageAlign>,
) {
    let cursor = buffer.iter_at_mark(&buffer.get_insert());
    let line = cursor.line();
    if view.image_at_line(line).is_none() {
        return;
    }
    let Some(mut desde) = buffer.iter_at_line(line) else {
        return;
    };
    let mut hasta = desde;
    if !hasta.ends_line() {
        hasta.forward_to_line_end();
    }
    let texto = buffer.text(&desde, &hasta, true).to_string();
    let Some(nuevo) = rewrite_image_alt(&texto, width, align) else {
        return;
    };
    buffer.begin_user_action();
    buffer.delete(&mut desde, &mut hasta);
    buffer.insert(&mut desde, &nuevo);
    buffer.end_user_action();
    if let Some(inicio) = buffer.iter_at_line(line) {
        buffer.place_cursor(&inicio);
    }
}

/// Palabra (limites de Pango) que contiene el iterador, con su texto. `None`
/// si el iterador no cae sobre una palabra.
fn palabra_bajo_iter(
    buffer: &gtksourceview5::Buffer,
    iter: &gtk4::TextIter,
) -> Option<(gtk4::TextIter, gtk4::TextIter, String)> {
    if !iter.char().is_alphabetic() {
        return None;
    }
    let mut desde = *iter;
    while desde.backward_char() && desde.char().is_alphabetic() {}
    if desde.char().is_alphabetic() {
        desde = *iter;
    } else {
        desde.forward_char();
    }
    let mut hasta = *iter;
    while hasta.char().is_alphabetic() && !hasta.forward_char() {}
    let hasta = if hasta.char().is_alphabetic() {
        hasta
    } else {
        let mut fin = hasta;
        fin.backward_char();
        fin
    };
    let palabra = buffer.text(&desde, &hasta, false).to_string();
    if palabra.is_empty() {
        None
    } else {
        Some((desde, hasta, palabra))
    }
}

fn decorate(
    view: &MarkdownView,
    buffer: &gtksourceview5::Buffer,
    ctx: &DecoracionCtx,
    config: Decoration,
) {
    let base_dir = &ctx.base_dir;
    let unclosed_fences = &ctx.unclosed_fences;
    let ortografia = &ctx.ortografia;
    let start = buffer.start_iter();
    let end = buffer.end_iter();
    // Se retiran SOLO los tags con nombre (los nuestros): el buffer puede
    // llevar tags de otras librerias creados sin nombre (el corrector
    // ortografico marca con uno anonimo) que remove_all_tags borraria sin
    // que nadie los vuelva a aplicar.
    let mut con_nombre: Vec<gtk4::TextTag> = Vec::new();
    buffer.tag_table().foreach(|t| {
        if t.name().is_some() {
            con_nombre.push(t.clone());
        }
    });
    for tag in &con_nombre {
        buffer.remove_tag(tag, &start, &end);
    }

    let line_count = end.line() + 1;
    let text = buffer.text(&start, &end, true).to_string();
    if text.is_empty() || text.len() > MAX_LIVE_BYTES {
        unclosed_fences.borrow_mut().clear();
        // Without decoration no image is painted, so access shows nothing.
        ctx.folder_offer.set(&ctx.folder_offer.linked, false);
        view.set_ornaments(Vec::new(), Vec::new(), line_count);
        if !ctx.revelada.get() && !ctx.por_revelar.get() {
            ctx.revelada.set(true);
            view.set_opacity(1.0);
        }
        return;
    }

    // GtkTextBuffer indexa por caracteres; pulldown-cmark, por bytes.
    let mut byte_to_char = vec![0i32; text.len() + 1];
    let mut char_index = 0i32;
    let mut byte_index = 0usize;
    for ch in text.chars() {
        for slot in byte_to_char.iter_mut().skip(byte_index).take(ch.len_utf8()) {
            *slot = char_index;
        }
        byte_index += ch.len_utf8();
        char_index += 1;
    }

    // Corrector ortografico (issue #51): subraya las palabras que el checker
    // del diccionario no valida. Va aqui, donde byte_to_char ya traduce a
    // offsets del widget. La pasada anterior se borro al inicio.
    revisa_ortografia(
        buffer,
        ortografia,
        text.as_str(),
        &byte_to_char,
        config.spellcheck,
    );
    byte_to_char[text.len()] = char_index;

    let analysis = analyze(&text);
    *unclosed_fences.borrow_mut() = analysis.unclosed_fences.clone();
    let linked = debe_avisar_portal(&base_dir.borrow(), &analysis.images);
    ctx.folder_offer.set(&ctx.folder_offer.linked, linked);
    let cursor_line = buffer.iter_at_offset(buffer.cursor_position()).line();
    // Offset del cursor en caracteres: la visibilidad por elemento (#117)
    // lo compara contra el rango de cada elemento inline.
    let cursor_offset = buffer.cursor_position();
    // Árbol de decisión de visibilidad. La preferencia persistida
    // (`config.markup`) decide el look; la puerta
    // `gtk_hides_invisible_safely()` (GNOME/gtk#8346) solo decide si las
    // marcas sustituidas se encogen (`syn_shrink`, hoy siempre) o se ocultan
    // de verdad (`syn_hidden`, futuro GTK sano):
    //
    // - «Atenuar» (Dim): marcas y sustituidas → `syn_shown`; solo se pintan
    //   los adornos ambientales y aditivos, porque un sustituto taparía su
    //   marca visible.
    // - «Ocultar»/«Al enfocar» sin puerta: marcas → `syn_shown`; sustituidas
    //   → `syn_shrink` (encogidas, no ocultas: véase build_tags); se pintan
    //   todos los adornos. «Al enfocar» equivale a «Ocultar»: ya no hay
    //   revelado por línea (véase preferences.rs).
    // - «Ocultar»/«Al enfocar» con puerta: comportamiento clásico —
    //   `syn_hidden` y todos los adornos.
    let gate = gtk_hides_invisible_safely();
    let dim = config.markup == MarkupVisibility::Dim;

    // En la línea del cursor el fuente se ve crudo: los adornos que sustituyen
    // a una marca (los pipes de una tabla, su fila de guiones) quedan detrás de
    // lo que el usuario está editando. Fuera de las tablas no se revela nada,
    // que es la política que ya tenía la vista.
    let mut starts = vec![0usize];
    for (i, b) in text.bytes().enumerate() {
        if b == b'\n' {
            starts.push(i + 1);
        }
    }
    let linea_desde = starts
        .get(cursor_line as usize)
        .copied()
        .unwrap_or(text.len());
    let linea_hasta = starts
        .get(cursor_line as usize + 1)
        .copied()
        .unwrap_or(text.len());
    // Imagen o tarjeta de vídeo en bloque: ocupan su línea entera. Con el
    // cursor ahí la vista no pinta el adorno, así que la marca tiene que verse
    // cruda y el hueco reservado tiene que colapsar. Si no, la línea queda
    // vacía y el hueco de 144 px se queda sin nada dentro (issue #185).
    let bloque_de_imagen = analysis.ornaments.iter().any(|o| match o {
        Ornament::Image { line, .. } | Ornament::Youtube { line, .. } => {
            *line == cursor_line as usize
        }
        _ => false,
    });
    let en_linea_del_cursor = |span: &Span| span.start >= linea_desde && span.end <= linea_hasta;
    let (cursor_table, cursor_from, cursor_to) = {
        let line = cursor_line as usize;
        let in_table = analysis.ornaments.iter().any(
            |o| matches!(o, Ornament::Table { first, last } if *first <= line && line <= *last),
        );
        if in_table {
            let from = starts.get(line).copied().unwrap_or(text.len());
            let to = starts.get(line + 1).copied().unwrap_or(text.len());
            (true, from, to)
        } else {
            (false, 0, 0)
        }
    };
    let revealed = |span: &Span| -> bool {
        !dim && cursor_table && span.start >= cursor_from && span.end <= cursor_to
    };

    // Revelado de arranque: cuando el ancho real ya aplico sus margenes y
    // esta pasada termina, todo lo visible sale compuesto de una pieza.
    if !ctx.revelada.get() && ctx.por_revelar.get() {
        ctx.revelada.set(true);
        view.set_opacity(1.0);
    }

    // Imágenes en bloque por línea, con el destino ya resuelto: el hueco que
    // reserva `imagegap` depende del tamaño pedido en el alt, y esa altura solo
    // se puede calcular con la textura delante.
    let image_lines: std::collections::HashMap<usize, (String, ImageOptions)> = analysis
        .images
        .iter()
        .map(|img| {
            (
                img.line,
                (
                    resolve_image_dest(&img.dest, &base_dir.borrow()),
                    img.options,
                ),
            )
        })
        .collect();

    for span in &analysis.spans {
        // Los rangos del parser deberían estar siempre dentro del texto, pero
        // un cambio en pulldown-cmark o en analyze no debe convertirse en un
        // panic en producción.
        debug_assert!(span.end <= text.len(), "span fuera de rango: {span:?}");
        let (from, to) = match (byte_to_char.get(span.start), byte_to_char.get(span.end)) {
            (Some(&from), Some(&to)) => (from, to),
            _ => continue,
        };
        if from >= to {
            continue;
        }
        if span.tag == "imagegap" || span.tag == "youtubegap" {
            // El hueco solo tiene sentido mientras el adorno se pinta.
            if bloque_de_imagen && en_linea_del_cursor(span) {
                continue;
            }
        }
        if span.tag == "tablerule" && revealed(span) {
            // La fila de guiones se está editando: sin encoger y sin filete,
            // para que se vea el fuente.
            continue;
        }
        let start_iter = buffer.iter_at_offset(from);
        let end_iter = buffer.iter_at_offset(to);
        // El hueco de una imagen con tamaño pedido se reserva a su medida, con
        // un tag `pixels_below_lines` por alto distinto (cacheado en la vista).
        // Sin tamaño pedido se aplica el tag de siempre.
        let gap_name = if span.tag == "imagegap" {
            let linea = start_iter.line() as usize;
            let px = match image_lines.get(&linea) {
                Some((dest, options)) => view.image_gap(dest, *options),
                None => IMAGE_GAP_HEIGHT,
            };
            (px != IMAGE_GAP_HEIGHT).then(|| view.gap_tag(px))
        } else {
            None
        };
        // Visibilidad por elemento (#117): la marca se revela si el cursor
        // esta dentro del elemento que delimita o tocando cualquiera de sus
        // bordes (`**bo|ld**`, `|**bold**`, `**bold**|`), no si comparten
        // linea. Los rangos vienen en bytes; el cursor, en caracteres.
        let en_elemento = span.elemento.1 > span.elemento.0
            && match (
                byte_to_char.get(span.elemento.0),
                byte_to_char.get(span.elemento.1),
            ) {
                (Some(&e0), Some(&e1)) => cursor_offset >= e0 && cursor_offset <= e1,
                _ => false,
            };
        let name = match span.kind {
            SpanKind::Style => gap_name.as_deref().unwrap_or(span.tag),
            SpanKind::Marker => {
                // Las marcas se muestran dentro del elemento que delimitan (o
                // tocando sus bordes) y se encogen en el resto: la escala
                // minima es el ocultado seguro sin depender de la puerta GTK.
                // El revelado es por ELEMENTO en los tres modos (#117); el
                // revelado por linea queda solo para `Replaced` (cabeceras,
                // listas, citas), la excepcion que pide el live preview.
                if revealed(span) || en_elemento || (bloque_de_imagen && en_linea_del_cursor(span))
                {
                    "syn_shown"
                } else if gate {
                    "syn_hidden"
                } else {
                    "syn_shrink"
                }
            }
            SpanKind::Replaced => {
                // Las marcas sustituidas por un adorno (el `- ` de las listas,
                // el `# ` de los titulos) se muestran en la línea del cursor y
                // se encogen en el resto. Sin la puerta GTK, encoger es el
                // ocultado seguro.
                // El subrayado setext (`Titulo` + `---`) empieza en el salto de
                // línea anterior, así que no queda contenido dentro de su
                // propia línea: se revela también cuando el tramo entra en la
                // línea del cursor, o no habría forma de editarlo (#200).
                let en_cursor = (span.start >= linea_desde && span.end <= linea_hasta)
                    || (span.start < linea_desde && span.end > linea_desde);
                if revealed(span) {
                    "syn_shown"
                } else {
                    match config.markup {
                        MarkupVisibility::Dim => {
                            if en_cursor {
                                "syn_shown"
                            } else {
                                "syn_shrink"
                            }
                        }
                        MarkupVisibility::Focus => {
                            if en_cursor {
                                "syn_shown"
                            } else {
                                "syn_shrink"
                            }
                        }
                        MarkupVisibility::Hidden => {
                            if en_cursor {
                                // La excepción del live preview (#117): los
                                // marcadores que un adorno sustituye (el `# `,
                                // el `- `, el `> `) se dejan ver en la línea
                                // del cursor para poder editarlos.
                                "syn_shown"
                            } else if gate {
                                "syn_hidden"
                            } else {
                                "syn_shrink"
                            }
                        }
                    }
                }
            }
        };
        buffer.apply_tag_by_name(name, &start_iter, &end_iter);
    }

    // Width of the text column for table canvases, in character cells. The
    // view paints the canvases with this same value (`set_canvas_cells`), not
    // with its width at paint time: while the window is resized, the rows it
    // paints keep matching the gaps reserved here until the next pass.
    let advance = view.cell_advance();
    let column_cells = if advance > 0.0 {
        ((view.width() - view.left_margin() - view.right_margin()) as f32 - 2.0 * BLOCK_PADDING)
            .max(0.0)
            / advance
    } else {
        0.0
    };
    // Con la vista aún sin asignar (decorado inicial) el ancho es irreal y el
    // envoltorio daría unas alturas absurdas: se espera al notify de ancho,
    // que pide una re-decoración.
    let column_ready = column_cells >= 16.0;
    // A grid wider than the text column would have its rows wrap across the
    // grid lines. Such a table shows its canvas instead, which scrolls
    // sideways. Same test as `grid_fitting` in the view: the right edge of the
    // grid against the right edge of the text column.
    let table_left = buffer
        .tag_table()
        .lookup("table")
        .map_or(0, |tag| tag.left_margin()) as f32;
    let column_right = (view.width() - view.right_margin()) as f32;
    let mut grid_anchors = Vec::new();
    let mut wide_grids = Vec::new();
    for ornament in &analysis.ornaments {
        if let Ornament::TableGrid { anchor, bounds, .. } = ornament {
            grid_anchors.push(*anchor);
            let right_bound = bounds.last().copied().unwrap_or(0) as f32;
            if column_ready && table_left + right_bound * advance > column_right {
                wide_grids.push(*anchor);
            }
        }
    }

    // Relleno de las celdas de tabla: `letter-spacing` sobre el `|` que
    // precede a cada celda, para que su contenido caiga en la columna que marca
    // la fila de guiones y no en la X que le deja el relleno del fuente. El
    // avance de celda se mide del widget (Pango); GTK no expone el del tag.
    if advance > 0.0 {
        for ornament in &analysis.ornaments {
            let Ornament::TableGrid { pads, anchor, .. } = ornament else {
                continue;
            };
            if wide_grids.contains(anchor) {
                continue;
            }
            for pad in pads {
                // El ancla que abre su línea (el `|` inicial de la celda 0)
                // recibe la mitad del desplazamiento: `pad_units` lo compensa.
                let opens_line =
                    pad.offset == 0 || text.as_bytes().get(pad.offset - 1) == Some(&b'\n');
                let units = pad_units(pad.cells, advance, opens_line);
                if units <= 0 {
                    continue;
                }
                let (Some(&from), Some(&to)) = (
                    byte_to_char.get(pad.offset),
                    byte_to_char.get(pad.offset + 1),
                ) else {
                    continue;
                };
                if from >= to {
                    continue;
                }
                let start_iter = buffer.iter_at_offset(from);
                if start_iter.line() == cursor_line {
                    continue;
                }
                let end_iter = buffer.iter_at_offset(to);
                let name = view.pad_tag(units);
                buffer.apply_tag_by_name(&name, &start_iter, &end_iter);
            }
        }
    }

    // Los adornos se filtran por familia según la preferencia (véase
    // `ornaments_for`): en «Atenuar» solo ambientales y aditivos; en los
    // modos WYSIWYG todos, con las marcas sustituidas encogidas u ocultas.
    let mut ornaments = ornaments_for(&analysis.ornaments, config.markup);
    // Each table keeps one of its two views: the grid while it fits, the
    // canvas otherwise (and for tables that have no grid).
    ornaments.retain(|o| match o {
        Ornament::TableGrid { anchor, .. } => !wide_grids.contains(anchor),
        Ornament::TableCanvas { anchor, .. } => {
            !grid_anchors.contains(anchor) || wide_grids.contains(anchor)
        }
        _ => true,
    });
    view.set_canvas_cells(if column_ready { column_cells } else { 0.0 });
    // Lienzos de tabla (tablas de prosa que no caben en la rejilla): cada
    // fila fuente colapsa y bajo ella se reserva, con `pixels_below_lines`, el
    // alto de la fila que pinta la vista. La fila del cursor se queda cruda,
    // como el revelado de la rejilla. En el modo «Atenuar» el adorno se filtra
    // antes de llegar aquí y el fuente se ve entero.
    {
        if advance > 0.0 {
            let line_height = view.cell_height();
            if column_ready {
                let mut line_starts = vec![0usize];
                for (i, b) in text.bytes().enumerate() {
                    if b == b'\n' {
                        line_starts.push(i + 1);
                    }
                }
                for ornament in &ornaments {
                    let Ornament::TableCanvas {
                        columns,
                        rows,
                        anchor,
                        ..
                    } = ornament
                    else {
                        continue;
                    };
                    let Some(layout) = canvas_layout(columns, rows, column_cells) else {
                        continue;
                    };
                    let colapsa = |linea: usize| {
                        if linea as i32 == cursor_line {
                            return;
                        }
                        let desde = line_starts.get(linea).copied().unwrap_or(text.len());
                        let hasta = line_starts.get(linea + 1).copied().unwrap_or(text.len());
                        let (Some(&from), Some(&to)) =
                            (byte_to_char.get(desde), byte_to_char.get(hasta))
                        else {
                            return;
                        };
                        if from >= to {
                            return;
                        }
                        let start_iter = buffer.iter_at_offset(from);
                        let end_iter = buffer.iter_at_offset(to);
                        buffer.apply_tag_by_name("tcanvas_src", &start_iter, &end_iter);
                    };
                    // La fila delimitadora colapsa sin hueco: su geometría la
                    // pinta el lienzo.
                    colapsa(*anchor);
                    for (ri, row) in rows.iter().enumerate() {
                        colapsa(row.line);
                        if row.line as i32 == cursor_line {
                            continue;
                        }
                        let desde = line_starts.get(row.line).copied().unwrap_or(text.len());
                        let hasta = line_starts.get(row.line + 1).copied().unwrap_or(text.len());
                        let (Some(&from), Some(&to)) =
                            (byte_to_char.get(desde), byte_to_char.get(hasta))
                        else {
                            continue;
                        };
                        if from >= to {
                            continue;
                        }
                        let gap_px = (layout.row_lines[ri] as f32 * line_height
                            + 2.0 * CANVAS_ROW_PAD)
                            .ceil() as i32;
                        let name = view.gap_tag(gap_px);
                        let start_iter = buffer.iter_at_offset(from);
                        let end_iter = buffer.iter_at_offset(to);
                        buffer.apply_tag_by_name(&name, &start_iter, &end_iter);
                    }
                }
            }
        }
    }

    // Los adornos van por número de línea salvo `Break`, que guarda un byte
    // offset: el widget indexa por caracteres, así que lo convertimos.
    for o in &mut ornaments {
        let cap = byte_to_char.len().saturating_sub(1);
        match o {
            Ornament::Break { offset } => {
                let at = (*offset).min(cap);
                *offset = byte_to_char[at] as usize;
            }
            // Las rutas relativas se resuelven contra el directorio del
            // documento: el painter solo trabaja con rutas absolutas (o con
            // URLs, que no carga: pinta el placeholder).
            Ornament::Image {
                dest,
                alt,
                missing_text,
                ..
            } => {
                if no_access_to_image(dest, &base_dir.borrow()) {
                    let label = if alt.is_empty() { &*dest } else { &*alt };
                    *missing_text = Some(
                        gettext("[ No access to this image: {label} ]").replace("{label}", label),
                    );
                }
                *dest = resolve_image_dest(dest, &base_dir.borrow());
            }
            _ => {}
        }
    }
    // Los enlaces vienen en bytes (pulldown-cmark) y el widget indexa por
    // caracteres: se traducen con la misma tabla que los tramos, o los enlaces
    // de un texto con acentos apuntarían a otro sitio.
    let links: Vec<LinkRef> = analysis
        .links
        .iter()
        .filter_map(|link| {
            let (from, to) = (
                byte_to_char.get(link.start).copied()?,
                byte_to_char.get(link.end).copied()?,
            );
            (from < to).then(|| LinkRef {
                start: from as usize,
                end: to as usize,
                dest: link.dest.clone(),
            })
        })
        .collect();
    view.set_ornaments(ornaments, links, line_count);

    // Wikilinks: un tag si el destino existe y otro si no. Los rangos de
    // `parse_wikilinks` ya vienen en caracteres, que es como indexa el
    // widget, y el parser ya se salta el código en línea y los bloques
    // vallados, así que un `[[enlace]]` dentro de un bloque no se pinta ni
    // responde al clic. Con el vault apagado no se entra aquí siquiera.
    if let Some(enlaces) = ctx.vault_links.borrow().as_ref() {
        for link in vault::parse_wikilinks(&text) {
            let (Ok(from), Ok(to)) = (i32::try_from(link.start), i32::try_from(link.end)) else {
                continue;
            };
            let name = if (enlaces.resolves)(&link.target) {
                "wikilink"
            } else {
                "wikilink_broken"
            };
            let start_iter = buffer.iter_at_offset(from);
            let end_iter = buffer.iter_at_offset(to);
            buffer.apply_tag_by_name(name, &start_iter, &end_iter);
        }
    }

    if config.focus_mode {
        apply_focus_shade(buffer, cursor_line);
    }
}

/// Atenúa todo salvo el párrafo del cursor (modo foco). Es barato — solo
/// mueve un tag, sin re-analizar el documento — y por eso puede llamarse en
/// cada cambio de línea del cursor.
fn apply_focus_shade(buffer: &gtksourceview5::Buffer, cursor_line: i32) {
    buffer.remove_tag_by_name("unfocused", &buffer.start_iter(), &buffer.end_iter());
    let (first, last) = paragraph_bounds(buffer, cursor_line);
    if let Some(para_start) = buffer.iter_at_line(first) {
        buffer.apply_tag_by_name("unfocused", &buffer.start_iter(), &para_start);
    }
    let after = buffer
        .iter_at_line(last + 1)
        .unwrap_or_else(|| buffer.end_iter());
    buffer.apply_tag_by_name("unfocused", &after, &buffer.end_iter());
}

/// Datos del elemento de lista que hay en una línea, para continuarlo.
struct Continuacion {
    /// Marcador completo con su sangría, listo para empezar la línea nueva.
    marker: String,
    /// Longitud en caracteres de la sangría más el marcador. Si el cursor
    /// queda antes de esta posición está editando el marcador y no se toca.
    prefix_len: usize,
    /// El elemento no tiene texto, así que Intro cierra la lista.
    empty: bool,
}

/// Marcador que continúa una lista, o `None` si la línea no es un elemento.
fn list_continuation(line: &str) -> Option<Continuacion> {
    let indent: String = line
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect();
    let rest = &line[indent.len()..];
    let first = rest.chars().next()?;

    let (marker, body) = if matches!(first, '-' | '*' | '+') {
        let after = &rest[1..];
        let gap = after.len() - after.trim_start_matches(' ').len();
        if gap == 0 {
            return None;
        }
        (format!("{first}{}", " ".repeat(gap)), &after[gap..])
    } else if first.is_ascii_digit() {
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        let after = &rest[digits.len()..];
        let delim = after.chars().next()?;
        if delim != '.' && delim != ')' {
            return None;
        }
        let after = &after[1..];
        let gap = after.len() - after.trim_start_matches(' ').len();
        if gap == 0 {
            return None;
        }
        let next = digits.parse::<u64>().unwrap_or(1) + 1;
        (format!("{next}{delim}{}", " ".repeat(gap)), &after[gap..])
    } else {
        return None;
    };

    // Casillas de tarea: la siguiente empieza sin marcar.
    let (marker, body) = if let Some(stripped) = body
        .strip_prefix("[ ] ")
        .or_else(|| body.strip_prefix("[x] "))
        .or_else(|| body.strip_prefix("[X] "))
    {
        (format!("{marker}[ ] "), stripped)
    } else {
        (marker, body)
    };

    Some(Continuacion {
        marker: format!("{indent}{marker}"),
        prefix_len: indent.chars().count() + marker.chars().count(),
        empty: body.trim().is_empty(),
    })
}

/// Qué hacer al pulsar Intro dentro de una línea de lista.
enum ContinuarLista {
    /// Empezar una línea nueva con este marcador delante.
    NuevaLinea(String),
    /// El elemento está vacío: borrarlo para cerrar la lista.
    Cerrar,
}

/// Decide qué hacer con Intro si el cursor está en `offset` (caracteres desde
/// el principio de la línea). `None` significa no tocar nada y dejar que el
/// buffer inserte el salto de línea por su cuenta.
fn enter_en_lista(line: &str, offset: usize) -> Option<ContinuarLista> {
    let cont = list_continuation(line)?;
    // Con el cursor dentro de la sangría o del marcador el usuario está
    // editando la lista, no escribiendo su contenido: se deja pasar.
    if offset < cont.prefix_len {
        return None;
    }
    Some(if cont.empty {
        ContinuarLista::Cerrar
    } else {
        ContinuarLista::NuevaLinea(cont.marker)
    })
}

/// Aplica Intro en la línea del cursor cuando es un elemento de lista.
/// Devuelve `false` si la tecla no era suya y el buffer debe hacer lo de
/// siempre.
pub(crate) fn continuar_lista_en_buffer(buffer: &gtksourceview5::Buffer) -> bool {
    if buffer.selection_bounds().is_some() {
        return false;
    }
    let cursor = buffer.iter_at_offset(buffer.cursor_position());
    let Some(line_start) = buffer.iter_at_line(cursor.line()) else {
        return false;
    };
    let Some(mut line_end) = buffer.iter_at_line(cursor.line()) else {
        return false;
    };
    line_end.forward_to_line_end();
    // La línea entera, no solo lo que hay antes del cursor: con el cursor en
    // medio del elemento hay que ver el marcador para repetirlo (issue #186).
    let line = buffer.text(&line_start, &line_end, true).to_string();
    let offset = (cursor.offset() - line_start.offset()).max(0) as usize;
    let Some(accion) = enter_en_lista(&line, offset) else {
        return false;
    };

    buffer.begin_user_action();
    match accion {
        ContinuarLista::Cerrar => {
            let mut from = line_start;
            let mut to = line_end;
            buffer.delete(&mut from, &mut to);
        }
        ContinuarLista::NuevaLinea(marker) => {
            let mut at = buffer.iter_at_offset(buffer.cursor_position());
            buffer.insert(&mut at, &format!("\n{marker}"));
        }
    }
    buffer.end_user_action();
    true
}

/// Indenta la línea del cursor cuando es un elemento de lista, o le quita una
/// sangría (Shift+Tab). Devuelve `false` si la línea no es de lista: entonces
/// la tecla sigue su camino normal y el buffer inserta tabulación o mueve el
/// foco como siempre.
pub(crate) fn sangrar_lista_en_buffer(buffer: &gtksourceview5::Buffer, desindentar: bool) -> bool {
    if buffer.selection_bounds().is_some() {
        return false;
    }
    let numero_linea = buffer.iter_at_offset(buffer.cursor_position()).line();
    // Cada iterador vive dentro de su bloque: GTK avisa si queda alguno vivo
    // cuando el contenido del buffer cambia.
    let (line, columna) = {
        let Some(desde) = buffer.iter_at_line(numero_linea) else {
            return false;
        };
        let Some(mut hasta) = buffer.iter_at_line(numero_linea) else {
            return false;
        };
        hasta.forward_to_line_end();
        let texto = buffer.text(&desde, &hasta, true).to_string();
        let columna = (buffer.cursor_position() - desde.offset()).max(0) as usize;
        (texto, columna)
    };
    let Some(nueva) = linea_sangrada(&line, desindentar) else {
        return false;
    };
    if nueva == line {
        // Ya está al ras: la tecla es de la lista aunque no haya nada que
        // mover, así que no se deja pasar (Shift+Tab no debe cambiar el foco).
        return true;
    }
    let delta = nueva.chars().count() as i64 - line.chars().count() as i64;
    let destino_columna = if delta < 0 {
        columna.saturating_sub(delta.unsigned_abs() as usize)
    } else {
        columna + delta as usize
    };
    buffer.begin_user_action();
    {
        let Some(mut desde) = buffer.iter_at_line(numero_linea) else {
            buffer.end_user_action();
            return false;
        };
        let Some(mut hasta) = buffer.iter_at_line(numero_linea) else {
            buffer.end_user_action();
            return false;
        };
        hasta.forward_to_line_end();
        buffer.delete(&mut desde, &mut hasta);
    }
    {
        let Some(mut at) = buffer.iter_at_line(numero_linea) else {
            buffer.end_user_action();
            return false;
        };
        buffer.insert(&mut at, &nueva);
    }
    let Some(mut destino) = buffer.iter_at_line(numero_linea) else {
        buffer.end_user_action();
        return false;
    };
    destino.forward_chars(destino_columna.min(nueva.chars().count()) as i32);
    buffer.place_cursor(&destino);
    buffer.end_user_action();
    true
}

/// Línea de lista con un nivel más de sangría (cuatro espacios) o con uno
/// menos. `None` si la línea no es un elemento de lista.
fn linea_sangrada(line: &str, desindentar: bool) -> Option<String> {
    list_continuation(line)?;
    if !desindentar {
        return Some(format!("    {line}"));
    }
    if let Some(resto) = line.strip_prefix("    ") {
        return Some(resto.to_string());
    }
    if let Some(resto) = line.strip_prefix('\t') {
        return Some(resto.to_string());
    }
    Some(line.to_string())
}

// --- pegado y soltado de imágenes -------------------------------------------
//
// Las imágenes se guardan en `images/`, junto al documento, y se inserta un
// enlace relativo `![](images/…)`. Las funciones de nombre, ruta y escala son
// puras para poder probarlas en unit tests.

/// Nombre de fichero para la enésima copia de una imagen: `base.png`,
/// `base-2.png`, `base-3.png`… Pura para poder probar la numeración sin tocar
/// ningún disco.
fn nombre_numerado(base: &str, n: u32) -> String {
    if n <= 1 {
        format!("{base}.png")
    } else {
        format!("{base}-{n}.png")
    }
}

/// Cuántos nombres se prueban antes de rendirse y escribir sobre el último.
/// Cada intento es un viaje de ida y vuelta al servidor cuando la carpeta
/// está en la red, así que la cuenta no puede ser infinita como lo era
/// mientras esto se resolvía con `Path::exists`.
const MAX_INTENTOS_NOMBRE: u32 = 50;

/// Fichero disponible para una imagen `base.png` dentro de `carpeta`,
/// añadiendo sufijo `-2`, `-3`… si ya existe.
///
/// Pregunta sin bloquear: la carpeta puede estar en un disco de red, y
/// `Path::exists` ni siquiera la alcanzaría (#261).
fn nombre_disponible_async<F: FnOnce(gio::File) + 'static>(
    carpeta: &gio::File,
    base: &str,
    al_terminar: F,
) {
    probar_nombre(
        carpeta.clone(),
        base.to_string(),
        1,
        Box::new(al_terminar) as Box<dyn FnOnce(gio::File)>,
    );
}

fn probar_nombre(
    carpeta: gio::File,
    base: String,
    n: u32,
    al_terminar: Box<dyn FnOnce(gio::File)>,
) {
    let candidato = carpeta.child(nombre_numerado(&base, n));
    if n >= MAX_INTENTOS_NOMBRE {
        al_terminar(candidato);
        return;
    }
    guardado::existe_async(&candidato.clone(), move |existe| {
        if existe {
            probar_nombre(carpeta, base, n + 1, al_terminar);
        } else {
            al_terminar(candidato);
        }
    });
}

/// Dimensiones de una imagen reescalada para que su lado mayor no supere
/// `max`, manteniendo la proporción. Si ya cabe (o alguna dimensión es cero),
/// se devuelve tal cual.
fn dimensiones_objeto(ancho: u32, alto: u32, max: u32) -> (u32, u32) {
    let lado_largo = ancho.max(alto);
    if lado_largo <= max || ancho == 0 || alto == 0 {
        return (ancho, alto);
    }
    let factor = max as f64 / lado_largo as f64;
    let nuevo_ancho = ((ancho as f64) * factor).round() as u32;
    let nuevo_alto = ((alto as f64) * factor).round() as u32;
    (nuevo_ancho.max(1), nuevo_alto.max(1))
}

/// Decodifica `bytes` con gdk-pixbuf, reescala si el lado mayor supera
/// `MAX_LADO_IMAGEN` y devuelve los bytes PNG resultantes.
fn bytes_a_png(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let cargador = gdk_pixbuf::PixbufLoader::new();
    cargador
        .write(bytes)
        .map_err(|e| format!("no se pudo leer la imagen: {e}"))?;
    cargador
        .close()
        .map_err(|e| format!("no se pudo cerrar la imagen: {e}"))?;
    let pixbuf = cargador
        .pixbuf()
        .ok_or_else(|| "no se pudo decodificar la imagen".to_string())?;
    let (ancho, alto) = (pixbuf.width() as u32, pixbuf.height() as u32);
    let (dest_ancho, dest_alto) = dimensiones_objeto(ancho, alto, MAX_LADO_IMAGEN);
    let pixbuf = if (dest_ancho, dest_alto) != (ancho, alto) {
        pixbuf
            .scale_simple(
                dest_ancho as i32,
                dest_alto as i32,
                gdk_pixbuf::InterpType::Bilinear,
            )
            .ok_or_else(|| "no se pudo reescalar la imagen".to_string())?
    } else {
        pixbuf
    };
    pixbuf
        .save_to_bufferv("png", &[])
        .map_err(|e| format!("no se pudo guardar la imagen: {e}"))
}

/// Tallo `imagen-AAAAMMDD-HHMMSS` con la fecha local actual (sin chrono).
fn tallo_temporal() -> String {
    let ahora = glib::DateTime::now_local().unwrap_or_else(|_| {
        glib::DateTime::now_utc().expect("el reloj del sistema no está disponible")
    });
    format!(
        "imagen-{:04}{:02}{:02}-{:02}{:02}{:02}",
        ahora.year(),
        ahora.month(),
        ahora.day_of_month(),
        ahora.hour(),
        ahora.minute(),
        ahora.second()
    )
}

/// Decide si un fichero es una imagen por su extensión (formato raster que
/// gdk-pixbuf sabe abrir).
fn es_imagen(path: &Path) -> bool {
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) => matches!(
            ext.to_ascii_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "tiff" | "tif" | "ico"
        ),
        None => false,
    }
}

/// true si el portapapeles ofrece una imagen (mime raster o textura Gdk).
fn portapapeles_tiene_imagen(formatos: &gdk4::ContentFormats) -> bool {
    formatos.contains_type(gdk4::Texture::static_type())
        || [
            "image/png",
            "image/jpeg",
            "image/gif",
            "image/webp",
            "image/bmp",
        ]
        .iter()
        .any(|mime| formatos.contain_mime_type(mime))
}

fn emit_toast(on_toast: &ToastCallback, mensaje: &str) {
    if let Some(callback) = on_toast.borrow().as_ref() {
        callback(mensaje);
    }
}

/// Inserta `![](relativa)` en el cursor (o en `objetivo` si se da), con el
/// cursor colocado sobre el texto alternativo, entre `![` y `]`. Es una sola
/// acción de usuario: se deshace de golpe con Ctrl+Z.
///
/// El punto de inserción es una marca y no un `TextIter` porque entre que se
/// suelta la imagen y se escribe su copia puede pasar un rato largo si el
/// destino está en la red (#261): un iterador queda invalidado en cuanto el
/// buffer cambia, y el usuario puede seguir escribiendo mientras tanto. Una
/// marca se mueve con el texto y el enlace cae donde se soltó la imagen.
fn insertar_enlace_imagen(
    buffer: &gtksourceview5::Buffer,
    view: &MarkdownView,
    relativa: &str,
    objetivo: Option<&gtk4::TextMark>,
) {
    if let Some(marca) = objetivo {
        let iter = buffer.iter_at_mark(marca);
        buffer.place_cursor(&iter);
    }
    let (mut inicio, mut fin) = match buffer.selection_bounds() {
        Some(limites) => limites,
        None => {
            let iter = buffer.iter_at_offset(buffer.cursor_position());
            (iter, iter)
        }
    };
    let offset = inicio.offset();
    let enlace = format!("![]({relativa})");
    buffer.begin_user_action();
    buffer.delete(&mut inicio, &mut fin);
    let mut at = buffer.iter_at_offset(offset);
    buffer.insert(&mut at, &enlace);
    buffer.end_user_action();
    let cursor = buffer.iter_at_offset(offset + 2);
    buffer.place_cursor(&cursor);
    view.grab_focus();
}

/// Is this base folder the one of a document that the portal delivered alone?
///
/// A document opened without access to its real folder arrives through the
/// portal in `/run/user/<uid>/doc/<id>/`. That directory holds only the
/// document: `images/` cannot be created there, and the images next to the
/// document cannot be read (issue #316). A folder the user allowed is served
/// below it under its own name, `/run/user/<uid>/doc/<id>/notes`, and is a
/// real folder. Uses `guardado::ruta_de_portal` instead of repeating the
/// condition.
pub(crate) fn base_es_portal(base: &gio::File) -> bool {
    base.path().is_some_and(|p| {
        guardado::ruta_de_portal(&p) && !p.parent().is_some_and(guardado::ruta_de_portal)
    })
}

/// Is this image link the path of a file? A URI and a `data:` link are not.
fn is_file_path(dest: &str) -> bool {
    let is_data = dest
        .get(..5)
        .is_some_and(|start| start.eq_ignore_ascii_case("data:"));
    !tiene_esquema(dest) && !is_data
}

/// Does this image link stay in the document's folder or below it?
///
/// Only a relative path can. `.` and `..` are resolved first, so
/// `images/../a.png` stays and `images/../../b.png` leaves.
fn stays_in_folder(dest: &str, folder: &gio::File) -> bool {
    is_file_path(dest)
        && es_destino_relativo(dest)
        && folder.resolve_relative_path(dest).has_prefix(folder)
}

/// Is at least one of the text's images in the document's folder or below it?
///
/// Used to offer access to the folder of a document from the portal: these are
/// the images that the access makes readable.
fn links_image_in_folder(images: &[ImageRef], folder: &gio::File) -> bool {
    images.iter().any(|img| stays_in_folder(&img.dest, folder))
}

/// Is this an image that access to the document's folder cannot show?
///
/// True for a document from the portal, alone or in an allowed folder, when the
/// link is a full path or leaves the folder and the sandbox has no such file.
fn no_access_to_image(dest: &str, base: &Option<gio::File>) -> bool {
    base.as_ref().is_some_and(|folder| {
        folder.path().is_some_and(|p| guardado::ruta_de_portal(&p))
            && is_file_path(dest)
            && !stays_in_folder(dest, folder)
            && !Path::new(&resolve_image_dest(dest, base)).exists()
    })
}

/// Should the user be told that the images cannot be loaded?
///
/// Both must be true: the portal delivered the document alone, and the text
/// links at least one image in its folder. Without one, access does not help.
fn debe_avisar_portal(base: &Option<gio::File>, images: &[ImageRef]) -> bool {
    base.as_ref()
        .is_some_and(|folder| base_es_portal(folder) && links_image_in_folder(images, folder))
}

/// Guarda `bytes` (reescalados a PNG) en `images/` junto al documento y enlaza
/// el fichero en el cursor (o en `objetivo` si se da). `tallo` es el nombre
/// base sin extensión.
///
/// Todo el camino pasa por GIO y es asíncrono, así que el documento puede
/// vivir donde sea (#261). `al_terminar` recibe si se llegó a insertar el
/// enlace, que es lo que encadena el soltado de varias imágenes de golpe.
#[allow(clippy::too_many_arguments)]
fn guardar_e_insertar_imagen(
    buffer: &gtksourceview5::Buffer,
    view: &MarkdownView,
    base_dir: &Rc<RefCell<Option<gio::File>>>,
    on_toast: &ToastCallback,
    folder_offer: &FolderOffer,
    bytes: &[u8],
    tallo: &str,
    aviso_sin_fichero: &str,
    objetivo: Option<gtk4::TextMark>,
    al_terminar: impl FnOnce(bool) + 'static,
) {
    let base = base_dir.borrow().clone();
    let Some(base) = base else {
        emit_toast(on_toast, aviso_sin_fichero);
        al_terminar(false);
        return;
    };
    // A document from the portal has no folder next to it: the `mkdir` of
    // `images/` there returns EPERM. Say what happens, offer access to the real
    // folder and do not try to write (issue #316).
    if base_es_portal(&base) {
        folder_offer.set(&folder_offer.refused, true);
        emit_toast(
            on_toast,
            &gettext("Images cannot be saved next to a document that was opened without its folder. Save the document somewhere else first."),
        );
        al_terminar(false);
        return;
    }
    let Ok(png) = bytes_a_png(bytes) else {
        emit_toast(on_toast, &gettext("Could not save the image"));
        al_terminar(false);
        return;
    };
    let carpeta = base.child("images");
    let buffer = buffer.clone();
    let view = view.clone();
    let on_toast = on_toast.clone();
    let tallo = tallo.to_string();
    // Crear la carpeta antes de buscar nombre. Que ya exista no es un fallo,
    // y es el caso corriente: solo la primera imagen del documento la crea.
    carpeta.clone().make_directory_async(
        glib::Priority::DEFAULT,
        gio::Cancellable::NONE,
        move |creada| {
            if let Err(e) = creada {
                if e.kind::<gio::IOErrorEnum>() != Some(gio::IOErrorEnum::Exists) {
                    emit_toast(&on_toast, &gettext("Could not save the image"));
                    al_terminar(false);
                    return;
                }
            }
            nombre_disponible_async(&carpeta, &tallo, move |destino| {
                let nombre = destino.basename().unwrap_or_default();
                guardado::escribir_bytes_async(&destino.clone(), png, None, move |escrito| {
                    if escrito.is_err() {
                        emit_toast(&on_toast, &gettext("Could not save the image"));
                        al_terminar(false);
                        return;
                    }
                    // El destino recién escrito puede estar cacheado como
                    // fallo; se olvida para que la siguiente decoración lo
                    // cargue y la imagen aparezca al momento.
                    view.invalidate_texture(&clave_de_imagen(&destino));
                    let relativa = format!("images/{}", nombre.to_string_lossy());
                    insertar_enlace_imagen(&buffer, &view, &relativa, objetivo.as_ref());
                    al_terminar(true);
                });
            });
        },
    );
}

/// Lee el portapapeles como textura y, si trae una imagen, la guarda e
/// inserta. Se llama cuando Ctrl+V encuentra una imagen en el portapapeles.
fn pegar_desde_portapapeles(
    buffer: &gtksourceview5::Buffer,
    view: &MarkdownView,
    base_dir: &Rc<RefCell<Option<gio::File>>>,
    on_toast: &ToastCallback,
    folder_offer: &Rc<FolderOffer>,
) {
    let Some(display) = gdk4::Display::default() else {
        return;
    };
    let buffer = buffer.clone();
    let view = view.clone();
    let base_dir = base_dir.clone();
    let on_toast = on_toast.clone();
    let folder_offer = folder_offer.clone();
    display
        .clipboard()
        .read_texture_async(None::<&gio::Cancellable>, move |resultado| {
            let Ok(Some(textura)) = resultado else {
                return;
            };
            let bytes = textura.save_to_png_bytes();
            guardar_e_insertar_imagen(
                &buffer,
                &view,
                &base_dir,
                &on_toast,
                &folder_offer,
                bytes.as_ref(),
                &tallo_temporal(),
                &gettext("Save the document before pasting images"),
                None,
                |_| {},
            );
        });
}

/// Maneja un arrastre sobre el editor: textura o lista de ficheros. Devuelve
/// `true` si aceptó el soltado.
#[allow(clippy::too_many_arguments)]
fn soltar_sobre_editor(
    view: &MarkdownView,
    buffer: &gtksourceview5::Buffer,
    base_dir: &Rc<RefCell<Option<gio::File>>>,
    on_toast: &ToastCallback,
    folder_offer: &Rc<FolderOffer>,
    value: &glib::Value,
    x: f64,
    y: f64,
) -> bool {
    let base = base_dir.borrow().clone();
    let Some(base) = base else {
        emit_toast(
            on_toast,
            &gettext("Save the document before dropping images"),
        );
        return false;
    };
    // El punto donde se soltó se guarda como marca, no como iterador: la
    // escritura de la copia es asíncrona y un iterador no sobrevive a que el
    // buffer cambie mientras tanto. Gravedad a la derecha para que, soltando
    // varias imágenes, cada enlace caiga detrás del anterior y no dentro de él.
    //
    // Las coordenadas del soltado son del widget y hay que pasarlas a las del
    // buffer: con el documento desplazado no son lo mismo. Si aun así no cae
    // sobre ningún carácter (ventana sin mapear, soltado bajo la última línea)
    // se ancla en el cursor, porque sin marca la segunda imagen se insertaría
    // donde quedó el cursor de la primera, es decir dentro de su enlace.
    let objetivo = {
        let (bx, by) =
            view.window_to_buffer_coords(gtk4::TextWindowType::Widget, x as i32, y as i32);
        let iter = view
            .iter_at_location(bx, by)
            .unwrap_or_else(|| buffer.iter_at_offset(buffer.cursor_position()));
        Some(buffer.create_mark(None, &iter, false))
    };

    // Textura soltada (p. ej. arrastrada desde el navegador): se trata como
    // un pegado, con tallo temporal.
    if let Ok(textura) = value.get::<gdk4::Texture>() {
        let bytes = textura.save_to_png_bytes();
        let buffer_fin = buffer.clone();
        let marca_fin = objetivo.clone();
        guardar_e_insertar_imagen(
            buffer,
            view,
            base_dir,
            on_toast,
            folder_offer,
            bytes.as_ref(),
            &tallo_temporal(),
            &gettext("Save the document before dropping images"),
            objetivo,
            move |_| {
                if let Some(marca) = marca_fin {
                    buffer_fin.delete_mark(&marca);
                }
            },
        );
        // Se acepta el soltado aquí y no cuando termine la escritura: lo que
        // GTK pregunta es si nos hacemos cargo, no si ya está en disco. Un
        // fallo posterior se cuenta con un aviso.
        return true;
    }

    // Ficheros soltados desde el gestor de archivos.
    if let Ok(ficheros) = value.get::<gdk4::FileList>() {
        let imagenes: Vec<gio::File> = ficheros
            .files()
            .into_iter()
            // Por el nombre, no por la ruta: un fichero remoto puede no
            // tenerla y la extensión está igualmente en el basename.
            .filter(|f| f.basename().is_some_and(|n| es_imagen(&n)))
            .collect();
        if imagenes.is_empty() {
            if let Some(marca) = objetivo {
                buffer.delete_mark(&marca);
            }
            return false;
        }
        soltar_ficheros(
            Cadena {
                buffer: buffer.clone(),
                view: view.clone(),
                base_dir: base_dir.clone(),
                on_toast: on_toast.clone(),
                folder_offer: folder_offer.clone(),
                carpeta: base,
                objetivo,
            },
            imagenes,
            0,
        );
        return true;
    }

    if let Some(marca) = objetivo {
        buffer.delete_mark(&marca);
    }
    false
}

/// Lo que hace falta para seguir insertando imágenes soltadas después de que
/// termine la escritura de la anterior. Va en una estructura porque la cadena
/// se pasa a sí misma por los callbacks y una tira de siete argumentos
/// clonados en cada salto no la lee nadie.
struct Cadena {
    buffer: gtksourceview5::Buffer,
    view: MarkdownView,
    base_dir: Rc<RefCell<Option<gio::File>>>,
    on_toast: ToastCallback,
    folder_offer: Rc<FolderOffer>,
    /// Carpeta del documento, para saber si la imagen ya vive dentro.
    carpeta: gio::File,
    objetivo: Option<gtk4::TextMark>,
}

/// Inserta `imagenes[i]` y, cuando acaba, sigue con la siguiente.
///
/// Se encadena en vez de lanzarlas todas a la vez porque cada una termina
/// cuando el servidor quiera: en paralelo, el orden de los enlaces en el
/// documento sería el de las respuestas y no el del soltado.
fn soltar_ficheros(cadena: Cadena, imagenes: Vec<gio::File>, i: usize) {
    let Some(fichero) = imagenes.get(i).cloned() else {
        if let Some(marca) = &cadena.objetivo {
            cadena.buffer.delete_mark(marca);
        }
        return;
    };
    let siguiente = move |cadena: Cadena| soltar_ficheros(cadena, imagenes, i + 1);

    // Ya dentro de la carpeta del documento: se enlaza tal cual, sin copiar
    // ni reescalar (se respeta el fichero del usuario). `relative_path` lo
    // resuelve para cualquier ubicación y devuelve `None` si no es
    // descendiente, así que responde a la vez a "¿está dentro?" y "¿con qué
    // nombre se escribe?".
    if let Some(relativa) = cadena.carpeta.relative_path(&fichero) {
        insertar_enlace_imagen(
            &cadena.buffer,
            &cadena.view,
            &relativa.to_string_lossy(),
            cadena.objetivo.as_ref(),
        );
        siguiente(cadena);
        return;
    }

    // Desde fuera: se copia a images/ con la misma regla de reescalado que el
    // pegado, conservando el nombre original. La lectura también es
    // asíncrona: lo que se suelta puede venir de otro disco de red.
    let tallo = tallo_de_fichero(&fichero);
    guardado::leer_bytes_async(&fichero, move |leido| {
        let Ok(bytes) = leido else {
            siguiente(cadena);
            return;
        };
        let buffer = cadena.buffer.clone();
        let view = cadena.view.clone();
        let base_dir = cadena.base_dir.clone();
        let on_toast = cadena.on_toast.clone();
        let folder_offer = cadena.folder_offer.clone();
        let objetivo = cadena.objetivo.clone();
        guardar_e_insertar_imagen(
            &buffer,
            &view,
            &base_dir,
            &on_toast,
            &folder_offer,
            &bytes,
            &tallo,
            &gettext("Save the document before dropping images"),
            objetivo,
            move |_| siguiente(cadena),
        );
    });
}

/// Nombre sin extensión con el que se guarda la copia de una imagen soltada.
fn tallo_de_fichero(fichero: &gio::File) -> String {
    fichero
        .basename()
        .as_deref()
        .and_then(Path::file_stem)
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "imagen".to_string())
}

/// Salta a la coincidencia siguiente (o anterior) de un contexto: selecciona
/// el rango y lo lleva a la vista. `forward`/`backward` solo devuelven el
/// rango; seleccionarlo es responsabilidad nuestra (si no, la coincidencia no
/// se ve ni cuenta el contador). Función libre para poder reutilizarla desde
/// un idle tras un reemplazo.
fn search_step(
    buffer: &gtksourceview5::Buffer,
    context: &gtksourceview5::SearchContext,
    view: &MarkdownView,
    forward: bool,
) -> bool {
    if context.occurrences_count() <= 0 {
        return false;
    }
    // Con una coincidencia ya seleccionada se sigue desde su borde: si se
    // partiera del cursor, que está dentro de la coincidencia, se volvería a
    // encontrar la misma una y otra vez.
    let anchor = match buffer.selection_bounds() {
        Some((start, end)) => {
            if forward {
                end
            } else {
                start
            }
        }
        None => {
            let mut iter = buffer.iter_at_mark(&buffer.get_insert());
            if forward && !iter.is_end() {
                iter.forward_char();
            }
            iter
        }
    };
    let found = if forward {
        context.forward(&anchor)
    } else {
        context.backward(&anchor)
    };
    let Some((start, end, _wrapped)) = found else {
        return false;
    };
    buffer.select_range(&start, &end);
    let mut start = start;
    view.scroll_to_iter(&mut start, 0.15, true, 0.0, 0.5);
    true
}

impl Editor {
    pub fn new() -> Self {
        let tags = build_tags();
        let buffer = gtksourceview5::Buffer::new(Some(&tags));
        buffer.set_highlight_syntax(false);
        buffer.set_highlight_matching_brackets(false);

        let view = MarkdownView::with_buffer(&buffer);
        view.set_wrap_mode(gtk4::WrapMode::Word);
        view.set_show_line_numbers(false);
        view.set_show_right_margin(false);
        view.set_highlight_current_line(false);
        view.set_indent_width(4);
        view.set_tab_width(4);
        view.set_insert_spaces_instead_of_tabs(true);
        view.set_smart_backspace(true);
        view.set_top_margin(TOP_MARGIN);
        view.set_bottom_margin(280);
        view.set_left_margin(MIN_MARGIN);
        view.set_right_margin(MIN_MARGIN);
        view.add_css_class("scribe-editor");

        let widget = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vexpand(true)
            .hexpand(true)
            .child(&view)
            .build();

        // El CSS lo instala main a nivel de aplicación (véase APP_CSS).

        let dark = adw::StyleManager::default().is_dark();
        apply_scheme(&buffer, dark);
        apply_theme(&tags, &view, dark);
        set_column_margins(&tags, MIN_MARGIN);

        // Búsqueda: contexto propio del documento, con vuelta al final al
        // llegar al extremo. El resaltado se enciende solo mientras la barra
        // de búsqueda está abierta (lo gobierna la ventana).
        let search_settings = gtksourceview5::SearchSettings::new();
        search_settings.set_wrap_around(true);
        search_settings.set_at_word_boundaries(false);
        let search_context = gtksourceview5::SearchContext::new(&buffer, Some(&search_settings));
        search_context.set_highlight(false);

        // Corrector ortografico (issue #51): el diccionario lo resuelve
        // enchant con el locale del sistema; sin diccionario, la revision
        // no marca nada (y la preferencia sigue funcionando).
        let ortografia = Rc::new(Ortografia::con_locale_del_sistema());
        let ortografia_acciones = ortografia.clone();

        // Menu contextual del corrector (issue #62): sugerencias, ignorar y
        // anadir al diccionario, con acciones del grupo spellcheck que vive
        // en la vista. El menu se rellena en cada clic derecho.
        let menu_ortografia = gio::Menu::new();
        view.set_extra_menu(Some(&menu_ortografia));

        // Anti-salto de arranque: la vista arranca invisible y se revela al
        // terminar la primera decoracion que corre con la geometria real ya
        // aplicada (el primer ancho valido llega con el mapeo de la ventana);
        // si nunca llega, una red de seguridad la revela a los dos segundos.
        view.set_opacity(0.0);
        let revelada = Rc::new(Cell::new(false));
        let por_revelar = Rc::new(Cell::new(false));
        {
            let view_reveal = view.clone();
            let revelada_seguridad = revelada.clone();
            glib::timeout_add_local_once(Duration::from_millis(2000), move || {
                if !revelada_seguridad.get() {
                    revelada_seguridad.set(true);
                    view_reveal.set_opacity(1.0);
                }
            });
        }

        let on_changed = Rc::new(RefCell::new(None));
        let last_line = Rc::new(Cell::new(-1));
        let generation = Rc::new(Cell::new(0));
        let decoration = Rc::new(Cell::new(Decoration::default()));
        let column_width = Rc::new(Cell::new(720));
        let continue_lists = Rc::new(Cell::new(true));
        let typewriter = Rc::new(Cell::new(false));
        let base_dir = Rc::new(RefCell::new(None));
        let unclosed_fences = Rc::new(RefCell::new(Vec::new()));
        let on_toast = Rc::new(RefCell::new(None));
        let folder_offer = Rc::new(FolderOffer::default());
        let vault_links: Rc<RefCell<Option<VaultLinks>>> = Rc::new(RefCell::new(None));
        let decoracion_ctx = DecoracionCtx {
            view: view.downgrade(),
            buffer: buffer.downgrade(),
            decoration: decoration.clone(),
            generation: generation.clone(),
            base_dir: base_dir.clone(),
            unclosed_fences: unclosed_fences.clone(),
            ortografia,
            vault_links: vault_links.clone(),
            revelada,
            por_revelar: por_revelar.clone(),
            folder_offer: folder_offer.clone(),
        };

        // Acciones del corrector (issue #62): reemplazar por una sugerencia,
        // ignorar durante la sesion y anadir al diccionario personal.
        let grupo = gio::SimpleActionGroup::new();
        let reemplazar = gio::SimpleAction::new("reemplazar", Some(glib::VariantTy::STRING));
        {
            let buffer = buffer.clone();
            reemplazar.connect_activate(move |_accion, parametro| {
                let Some(sugerencia) = parametro.and_then(|p| p.str()) else {
                    return;
                };
                let insert = buffer.iter_at_mark(&buffer.get_insert());
                let Some((mut desde, mut hasta, _)) = palabra_bajo_iter(&buffer, &insert) else {
                    return;
                };
                buffer.begin_user_action();
                buffer.delete(&mut desde, &mut hasta);
                buffer.insert(&mut desde, sugerencia);
                buffer.end_user_action();
            });
        }
        grupo.add_action(&reemplazar);

        let ignorar = gio::SimpleAction::new("ignorar", Some(glib::VariantTy::STRING));
        {
            let ortografia_acc = ortografia_acciones.clone();
            let ctx_refresco = decoracion_ctx.clone();
            ignorar.connect_activate(move |_accion, parametro| {
                let Some(palabra) = parametro.and_then(|p| p.str()) else {
                    return;
                };
                ortografia_acc.ignora_sesion(palabra);
                schedule_decoration(&ctx_refresco, Duration::ZERO);
            });
        }
        grupo.add_action(&ignorar);

        let anadir = gio::SimpleAction::new("anadir", Some(glib::VariantTy::STRING));
        {
            let ortografia_acc = ortografia_acciones.clone();
            let ctx_refresco = decoracion_ctx.clone();
            anadir.connect_activate(move |_accion, parametro| {
                let Some(palabra) = parametro.and_then(|p| p.str()) else {
                    return;
                };
                ortografia_acc.anade_al_personal(palabra);
                schedule_decoration(&ctx_refresco, Duration::ZERO);
            });
        }
        grupo.add_action(&anadir);
        view.insert_action_group("spellcheck", Some(&grupo));

        // Tamaño y alineación de una imagen en bloque (issue #194): el menú
        // contextual ofrece presets y todo se escribe en el alt, que sigue
        // siendo Markdown plano y otros visores ignoran sin romperse.
        let grupo_imagen = gio::SimpleActionGroup::new();
        let tamano = gio::SimpleAction::new("tamano", Some(glib::VariantTy::UINT32));
        {
            let buffer = buffer.clone();
            let view = view.clone();
            tamano.connect_activate(move |_accion, parametro| {
                let ancho = parametro.and_then(|p| p.get::<u32>()).filter(|w| *w > 0);
                aplicar_a_imagen(&buffer, &view, Some(ancho), None);
            });
        }
        grupo_imagen.add_action(&tamano);

        let alinear = gio::SimpleAction::new("alinear", Some(glib::VariantTy::STRING));
        {
            let buffer = buffer.clone();
            let view = view.clone();
            alinear.connect_activate(move |_accion, parametro| {
                let Some(valor) = parametro.and_then(|p| p.str()) else {
                    return;
                };
                let Some(align) = ImageAlign::from_token(valor) else {
                    return;
                };
                aplicar_a_imagen(&buffer, &view, None, Some(align));
            });
        }
        grupo_imagen.add_action(&alinear);
        view.insert_action_group("imagen", Some(&grupo_imagen));

        // The link the cursor is in (see `offer_link`).
        let of_link = gio::SimpleActionGroup::new();
        for name in ["edit", "open", "copy", "remove"] {
            let action = gio::SimpleAction::new(name, None);
            let (view, buffer) = (view.downgrade(), buffer.downgrade());
            let vault_links = decoracion_ctx.vault_links.clone();
            action.connect_activate(move |_, _| {
                let (Some(view), Some(buffer)) = (view.upgrade(), buffer.upgrade()) else {
                    return;
                };
                let link = link_in(&buffer, selected_range(&buffer));
                if !link.exists {
                    return;
                }
                // Out of the borrow: following a link may open the vault again.
                let hooks = vault_links
                    .borrow()
                    .as_ref()
                    .map(|v| (v.edit.clone(), v.follow.clone()));
                match (name, hooks) {
                    ("edit", Some((edit, _))) => edit(),
                    ("open", Some((_, follow))) if link.to_note => {
                        let note = link.address.split('#').next().unwrap_or("");
                        follow(note.trim());
                    }
                    ("open", _) => abrir_en_navegador(&view, &link.address),
                    ("copy", _) => view.clipboard().set_text(&link.address),
                    ("remove", _) => {
                        vault::format::apply(&buffer, &link.put(&link.text, ""));
                    }
                    _ => {}
                }
            });
            of_link.add_action(&action);
        }
        view.insert_action_group("link", Some(&of_link));

        let editor = Self {
            widget,
            view,
            buffer,
            tags,
            on_changed,
            last_line,
            decoration,
            column_width,
            continue_lists,
            typewriter,
            base_dir,
            unclosed_fences,
            on_toast,
            folder_offer,
            search_settings,
            search_context,
            decoracion_ctx,
            menu_ortografia,
        };
        editor.connect_signals();
        editor
    }

    fn connect_signals(&self) {
        if let Some(hadj) = self.view.hadjustment() {
            let view = self.view.clone();
            let tags = self.tags.clone();
            let column_width = self.column_width.clone();
            let ctx = self.decoracion_ctx.clone();
            hadj.connect_page_size_notify(move |adj| {
                let width = adj.page_size() as i32;
                if width <= 0 {
                    return;
                }
                // Margen lateral acotado: nunca más de 1/8 de la ventana por
                // lado (issue #63). En pantallas anchas la columna crece con
                // la ventana en vez de dejar grandes huecos; en estrechas
                // manda el ancho configurado (minimo 24 px).
                let margin = ((width - column_width.get()) / 2)
                    .max(MIN_MARGIN)
                    .min((width / 8).max(MIN_MARGIN));
                apply_column_margins_deferred(&view, &tags, &ctx, margin);
                // El layout del lienzo de tabla depende del ancho: al
                // cambiarlo hay que re-decorar para recalcular sus huecos.
                schedule_decoration(&ctx, Duration::ZERO);
            });
        }

        // El StyleManager vive toda la aplicación: capturar los widgets en
        // fuerte impediría liberar este editor al cerrar su pestaña.
        // R6 (aceptado): se registra un handler por editor y no se puede
        // desconectar; como todas las capturas son débiles, los handlers de
        // editores cerrados quedan inertes (un no-op por cambio de tema),
        // no hay fuga de widgets.
        let ctx = self.decoracion_ctx.clone();
        let tags = self.tags.downgrade();
        let buffer = self.buffer.downgrade();
        let view = self.view.downgrade();
        adw::StyleManager::default().connect_dark_notify(move |sm| {
            let Some(tags) = tags.upgrade() else {
                return;
            };
            let Some(buffer) = buffer.upgrade() else {
                return;
            };
            let Some(view) = view.upgrade() else {
                return;
            };
            apply_scheme(&buffer, sm.is_dark());
            apply_theme(&tags, &view, sm.is_dark());
            schedule_decoration(&ctx, Duration::ZERO);
        });

        // Las señales del buffer viven tanto como el buffer, y la vista posee
        // el buffer: capturar la vista en débil rompe el ciclo.
        let on_changed = self.on_changed.clone();
        let last_line = self.last_line.clone();
        let ctx = self.decoracion_ctx.clone();
        self.buffer.connect_changed(move |buf| {
            let text = buf.text(&buf.start_iter(), &buf.end_iter(), true);
            if let Some(cb) = on_changed.borrow().as_ref() {
                cb(&text);
            }
            last_line.set(buf.iter_at_offset(buf.cursor_position()).line());
            schedule_decoration(&ctx, Duration::from_millis(45));
        });

        let last_line = self.last_line.clone();
        let decoration = self.decoration.clone();
        let ctx = self.decoracion_ctx.clone();
        let typewriter = self.typewriter.clone();
        let view = self.view.downgrade();
        self.buffer.connect_cursor_position_notify(move |buf| {
            if typewriter.get() {
                if let Some(view) = view.upgrade() {
                    let mark = buf.get_insert();
                    glib::idle_add_local_once(move || {
                        view.scroll_to_mark(&mark, 0.0, true, 0.0, 0.5);
                    });
                }
            }
            let line = buf.iter_at_offset(buf.cursor_position()).line();
            if last_line.get() == line {
                return;
            }
            last_line.set(line);
            // El decorado depende del cursor: las marcas de sintaxis solo se
            // muestran en su línea, el atenuado del modo foco lo sigue y el
            // lienzo de tablas revela su fila. La generación invalida las
            // pasadas que se solapen.
            schedule_decoration(&ctx, Duration::ZERO);
            if decoration.get().focus_mode {
                apply_focus_shade(buf, line);
            }
        });

        // Continuar listas al pulsar Intro e indentarlas con Tab. Fase de
        // captura para adelantarnos al manejador propio del GtkTextView.
        let controller = gtk4::EventControllerKey::new();
        controller.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let buffer = self.buffer.clone();
        let continue_lists = self.continue_lists.clone();
        controller.connect_key_pressed(move |_, key, _, state| {
            if !continue_lists.get()
                || state.intersects(gdk4::ModifierType::CONTROL_MASK | gdk4::ModifierType::ALT_MASK)
            {
                return glib::Propagation::Proceed;
            }
            let shift = state.contains(gdk4::ModifierType::SHIFT_MASK);
            if matches!(key, gdk4::Key::Return | gdk4::Key::KP_Enter) && !shift {
                return if continuar_lista_en_buffer(&buffer) {
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                };
            }
            // Shift+Tab llega como ISO_Left_Tab en X11 y como Tab con el
            // modificador en otros backends: se aceptan las dos formas.
            let tab = matches!(key, gdk4::Key::Tab);
            let desindentar = key == gdk4::Key::ISO_Left_Tab || (tab && shift);
            if !tab && !desindentar {
                return glib::Propagation::Proceed;
            }
            if sangrar_lista_en_buffer(&buffer, desindentar) {
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        self.view.add_controller(controller);

        // Pegar imágenes (Ctrl+V): en fase de captura para adelantarnos al
        // pegado de texto del GtkTextView. Si el portapapeles trae una imagen,
        // se guarda e inserta; si no, se deja pasar el evento y el widget pega
        // el texto como siempre (no se rompe el pegado de texto).
        let paste_buffer = self.buffer.clone();
        let paste_view = self.view.clone();
        let paste_base_dir = self.base_dir.clone();
        let paste_on_toast = self.on_toast.clone();
        let paste_folder_offer = self.folder_offer.clone();
        let paste_controller = gtk4::EventControllerKey::new();
        paste_controller.set_propagation_phase(gtk4::PropagationPhase::Capture);
        paste_controller.connect_key_pressed(move |_, key, _, state| {
            let es_pegar = key == gdk4::Key::v
                && state.intersects(gdk4::ModifierType::CONTROL_MASK)
                && !state.intersects(gdk4::ModifierType::SHIFT_MASK | gdk4::ModifierType::ALT_MASK);
            if !es_pegar {
                return glib::Propagation::Proceed;
            }
            let Some(display) = gdk4::Display::default() else {
                return glib::Propagation::Proceed;
            };
            if !portapapeles_tiene_imagen(&display.clipboard().formats()) {
                return glib::Propagation::Proceed;
            }
            pegar_desde_portapapeles(
                &paste_buffer,
                &paste_view,
                &paste_base_dir,
                &paste_on_toast,
                &paste_folder_offer,
            );
            glib::Propagation::Stop
        });
        self.view.add_controller(paste_controller);

        // Soltar imágenes (arrastrar y soltar): ficheros (GdkFileList) o una
        // textura directa (p. ej. desde el navegador).
        let drop_buffer = self.buffer.clone();
        let drop_view = self.view.clone();
        let drop_base_dir = self.base_dir.clone();
        let drop_on_toast = self.on_toast.clone();
        let drop_folder_offer = self.folder_offer.clone();
        let drop_target =
            gtk4::DropTarget::new(gdk4::FileList::static_type(), gdk4::DragAction::COPY);
        drop_target.set_types(&[gdk4::FileList::static_type(), gdk4::Texture::static_type()]);
        drop_target.connect_drop(move |_target, value, x, y| {
            soltar_sobre_editor(
                &drop_view,
                &drop_buffer,
                &drop_base_dir,
                &drop_on_toast,
                &drop_folder_offer,
                value,
                x,
                y,
            )
        });
        self.view.add_controller(drop_target);

        // Ctrl+clic sobre un enlace lo abre en el navegador; el clic normal
        // sigue siendo del texto (colocar el cursor, seleccionar). Va en fase
        // de captura para ver el evento antes que los controladores propios del
        // GtkTextView, y se rechaza explícitamente (`Denied`) cuando no hay nada
        // que abrir, para no quitarle el clic.
        let click = gtk4::GestureClick::new();
        click.set_button(gdk4::BUTTON_PRIMARY);
        click.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let click_view = self.view.clone();
        let click_view_released = click_view.clone();
        let click_buffer = self.buffer.clone();
        let click_vault = self.decoracion_ctx.vault_links.clone();
        click.connect_pressed(move |gesture, _, x, y| {
            actualizar_cursor(&click_view, x, y);
            // El clic sobre la casilla de una tarea la alterna, sin mover el
            // cursor (el gesto se queda el evento).
            if let Some(line) = click_view.checkbox_at_position(x, y) {
                gesture.set_state(gtk4::EventSequenceState::Claimed);
                click_view.toggle_checkbox(line);
                return;
            }
            // El clic sobre una tarjeta de vídeo la abre; con Ctrl, además,
            // cualquier enlace del texto.
            let ctrl = gesture
                .current_event_state()
                .contains(gdk4::ModifierType::CONTROL_MASK);
            // Los wikilinks se miran antes que los enlaces de Markdown: un
            // `[[enlace]]` no es un enlace para pulldown-cmark, así que no hay
            // solape posible, y seguirlo abre una nota en vez de salir al
            // navegador.
            if ctrl {
                if let Some(target) = wikilink_at(&click_view, &click_buffer, &click_vault, x, y) {
                    gesture.set_state(gtk4::EventSequenceState::Claimed);
                    if let Some(enlaces) = click_vault.borrow().as_ref() {
                        (enlaces.follow)(&target);
                    }
                    return;
                }
            }
            match click_view.dest_under_pointer(x, y, ctrl) {
                Some(url) => {
                    gesture.set_state(gtk4::EventSequenceState::Claimed);
                    abrir_en_navegador(&click_view, &url);
                }
                None => {
                    gesture.set_state(gtk4::EventSequenceState::Denied);
                }
            }
        });
        click.connect_released(move |gesture, _, _x, _y| {
            // Al soltar fuera de una casilla se restaura el cursor de texto.
            if gesture.current_event_state().is_empty() {
                click_view_released.set_cursor_from_name(Some("text"));
            }
        });
        self.view.add_controller(click);

        // Clic derecho sobre una palabra mal escrita: mueve el cursor a esa
        // palabra y rellena el menu extra con sugerencias, ignorar y anadir
        // al diccionario. Sobre una palabra valida, el menu extra queda
        // vacio y sale el popup por defecto del TextView.
        let menu_click = gtk4::GestureClick::new();
        menu_click.set_button(gdk4::BUTTON_SECONDARY);
        menu_click.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let menu_view = self.view.clone();
        let menu_view_click = menu_view.clone();
        let menu_buffer = self.buffer.clone();
        let menu_ortografia = self.decoracion_ctx.ortografia.clone();
        let menu_modelo = self.menu_ortografia.clone();
        let menu_vault = self.decoracion_ctx.vault_links.clone();
        menu_click.connect_pressed(move |_gesture, _n, x, y| {
            menu_modelo.remove_all();
            let (bx, by) = menu_view_click.window_to_buffer_coords(
                gtk4::TextWindowType::Widget,
                x as i32,
                y as i32,
            );
            // Imagen en bloque: tamaño y alineación, sin tocar nada mas que el
            // alt. Se prueba primero el hueco pintado (que no es texto y por
            // eso no da iter) y luego la linea de la imagen.
            let linea_imagen = menu_view_click.image_line_at_position(x, y).or_else(|| {
                menu_view_click
                    .iter_at_position(bx, by)
                    .and_then(|(iter, _)| {
                        menu_view_click
                            .image_at_line(iter.line())
                            .map(|_| iter.line())
                    })
            });
            if let Some(linea) = linea_imagen {
                if let Some(inicio) = menu_buffer.iter_at_line(linea) {
                    menu_buffer.place_cursor(&inicio);
                }
                let tamanos = gio::Menu::new();
                for (etiqueta, px) in [
                    (gettext("Small"), 240u32),
                    (gettext("Medium"), 480),
                    (gettext("Large"), 720),
                ] {
                    let item = gio::MenuItem::new(Some(etiqueta.as_str()), Some("imagen.tamano"));
                    item.set_action_and_target_value(
                        Some("imagen.tamano"),
                        Some(&glib::Variant::from(px)),
                    );
                    tamanos.append_item(&item);
                }
                let original =
                    gio::MenuItem::new(Some(&gettext("Original size")), Some("imagen.tamano"));
                original.set_action_and_target_value(
                    Some("imagen.tamano"),
                    Some(&glib::Variant::from(0u32)),
                );
                tamanos.append_item(&original);
                menu_modelo.append_section(Some(&gettext("Image size")), &tamanos);

                let alineaciones = gio::Menu::new();
                for (etiqueta, valor) in [
                    (gettext("Align left"), "left"),
                    (gettext("Align centre"), "center"),
                    (gettext("Align right"), "right"),
                ] {
                    let item = gio::MenuItem::new(Some(etiqueta.as_str()), Some("imagen.alinear"));
                    item.set_action_and_target_value(
                        Some("imagen.alinear"),
                        Some(&glib::Variant::from(valor)),
                    );
                    alineaciones.append_item(&item);
                }
                menu_modelo.append_section(Some(&gettext("Alignment")), &alineaciones);
                return;
            }
            if menu_vault.borrow().is_some() {
                offer_link(&menu_view_click, &menu_buffer, &menu_modelo, (x, y));
            }
            let Some((iter, _)) = menu_view_click.iter_at_position(bx, by) else {
                return;
            };
            let Some((_desde, _hasta, palabra)) = palabra_bajo_iter(&menu_buffer, &iter) else {
                return;
            };
            if menu_ortografia.valida(&palabra) {
                return;
            }
            let Some((inicio, _fin, _)) = palabra_bajo_iter(&menu_buffer, &iter) else {
                return;
            };
            menu_buffer.place_cursor(&inicio);
            let sugerencias = gio::Menu::new();
            for sugerencia in menu_ortografia.sugerencias(&palabra) {
                let item = gio::MenuItem::new(Some(&sugerencia), Some("spellcheck.reemplazar"));
                item.set_action_and_target_value(
                    Some("spellcheck.reemplazar"),
                    Some(&glib::Variant::from(sugerencia.as_str())),
                );
                sugerencias.append_item(&item);
            }
            menu_modelo.append_section(None, &sugerencias);
            let acciones = gio::Menu::new();
            let ignorar =
                gio::MenuItem::new(Some(&gettext("Ignore word")), Some("spellcheck.ignorar"));
            ignorar.set_action_and_target_value(
                Some("spellcheck.ignorar"),
                Some(&glib::Variant::from(palabra.as_str())),
            );
            acciones.append_item(&ignorar);
            let anadir = gio::MenuItem::new(
                Some(&gettext("Add to dictionary")),
                Some("spellcheck.anadir"),
            );
            anadir.set_action_and_target_value(
                Some("spellcheck.anadir"),
                Some(&glib::Variant::from(palabra.as_str())),
            );
            acciones.append_item(&anadir);
            menu_modelo.append_section(None, &acciones);
        });
        menu_view.add_controller(menu_click);

        // El globo de ayuda con el destino solo sale con Ctrl pulsado, como en
        // el editor de texto de GNOME: sin Ctrl el puntero está escribiendo, no
        // navegando. El estado de Ctrl se sigue con un controlador de teclado, y
        // el globo se recalcula tanto al mover el puntero como al pulsar o
        // soltar Ctrl, para que no haya que menear el ratón para verlo.
        let ctrl = Rc::new(Cell::new(false));
        let ultimo: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let posicion: Rc<Cell<Option<(f64, f64)>>> = Rc::new(Cell::new(None));
        let aplicar_globo = {
            let view = self.view.clone();
            let ctrl = ctrl.clone();
            let ultimo = ultimo.clone();
            move |x: f64, y: f64| {
                let destino = ctrl.get().then(|| view.link_at_position(x, y)).flatten();
                let texto =
                    destino.map(|url| gettext("Ctrl+click to open {url}").replace("{url}", &url));
                let mut ultimo = ultimo.borrow_mut();
                if *ultimo != texto {
                    let mostrar = texto.is_some();
                    view.set_tooltip_text(texto.as_deref());
                    *ultimo = texto;
                    if mostrar {
                        view.trigger_tooltip_query();
                    }
                }
            }
        };

        let teclas_ctrl = gtk4::EventControllerKey::new();
        teclas_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let al_pulsar = aplicar_globo.clone();
        let posicion_pulsar = posicion.clone();
        let ctrl_pulsado = ctrl.clone();
        teclas_ctrl.connect_key_pressed(move |_, key, _, _| {
            if matches!(key, gdk4::Key::Control_L | gdk4::Key::Control_R) {
                ctrl_pulsado.set(true);
                if let Some((x, y)) = posicion_pulsar.get() {
                    al_pulsar(x, y);
                }
            }
            glib::Propagation::Proceed
        });
        let al_soltar = aplicar_globo.clone();
        let posicion_soltar = posicion.clone();
        teclas_ctrl.connect_key_released(move |_, key, _, _| {
            if matches!(key, gdk4::Key::Control_L | gdk4::Key::Control_R) {
                ctrl.set(false);
                if let Some((x, y)) = posicion_soltar.get() {
                    al_soltar(x, y);
                }
            }
        });
        self.view.add_controller(teclas_ctrl);

        // Sideways scroll of a table canvas wider than the text column: a
        // horizontal wheel or touchpad, or Shift with the vertical wheel. Any
        // other scroll goes on to the page.
        let scroll = gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::BOTH_AXES);
        let scroll_view = self.view.clone();
        let posicion_scroll = posicion.clone();
        scroll.connect_scroll(move |controller, dx, dy| {
            let Some((x, y)) = posicion_scroll.get() else {
                return glib::Propagation::Proceed;
            };
            let shift = controller
                .current_event_state()
                .contains(gtk4::gdk::ModifierType::SHIFT_MASK);
            let sideways = if dx != 0.0 && dx.abs() >= dy.abs() {
                dx
            } else if shift {
                dy
            } else {
                return glib::Propagation::Proceed;
            };
            let px = match controller.unit() {
                gtk4::gdk::ScrollUnit::Wheel => sideways * 6.0 * scroll_view.cell_advance() as f64,
                _ => sideways,
            };
            if scroll_view.scroll_table_at(x, y, px) {
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        self.view.add_controller(scroll);

        let motion = gtk4::EventControllerMotion::new();
        let motion_view = self.view.clone();
        motion.connect_motion(move |_, x, y| {
            posicion.set(Some((x, y)));
            aplicar_globo(x, y);
            // Puntero sobre una casilla: cursor de mano (#117).
            actualizar_cursor(&motion_view, x, y);
        });
        self.view.add_controller(motion);
    }

    // --- contenido -------------------------------------------------------

    pub fn set_text(&self, text: &str) {
        self.buffer.set_text(text);
        self.buffer.set_modified(false);
        // Detecta las vallas abiertas ya en el arranque, para que el aviso de
        // la barra de estado aparezca al abrir el documento (decorate es
        // diferido y no puede esperarse para el primer pintado).
        *self.unclosed_fences.borrow_mut() = analyze(text).unclosed_fences;
        let start = self.buffer.start_iter();
        self.buffer.place_cursor(&start);
        self.last_line.set(0);
        // Cargar un documento no está dentro de ninguna señal del buffer (a
        // diferencia de una edición), así que se puede decorar aquí mismo: el
        // tag de cabecera se aplica antes del primer layout y no se ve el
        // salto de tamaño al abrir un fichero con texto encima (#115).
        self.decorar_ahora();
    }

    /// Aplica la decoración en el acto. Solo es seguro cuando no se está
    /// procesando una señal del buffer; para ediciones, `refresh` (diferido).
    fn decorar_ahora(&self) {
        let (Some(view), Some(buffer)) = (
            self.decoracion_ctx.view.upgrade(),
            self.decoracion_ctx.buffer.upgrade(),
        ) else {
            return;
        };
        let config = self.decoracion_ctx.decoration.get();
        decorate(&view, &buffer, &self.decoracion_ctx, config);
    }

    pub fn text(&self) -> String {
        self.buffer
            .text(&self.buffer.start_iter(), &self.buffer.end_iter(), true)
            .to_string()
    }

    /// Buffer subyacente (smoke tests; la app opera vía los métodos del
    /// editor).
    #[allow(dead_code)]
    pub fn buffer(&self) -> gtksourceview5::Buffer {
        self.buffer.clone()
    }

    /// Vista que pinta los adornos y lleva las acciones del menú contextual
    /// (smoke tests).
    #[allow(dead_code)]
    pub fn view(&self) -> &MarkdownView {
        &self.view
    }

    // --- búsqueda ---------------------------------------------------------

    /// Contexto de búsqueda del documento. La ventana se engancha a
    /// `occurrences-count-notify` para llevar el contador «N de M».
    pub fn search_context(&self) -> &gtksourceview5::SearchContext {
        &self.search_context
    }

    /// Fija el patrón de búsqueda. Devuelve el total de coincidencias, que
    /// puede llegar más tarde por señal si el documento es grande.
    pub fn set_search_text(&self, text: &str) -> i32 {
        if self.search_settings.search_text().as_deref() == Some(text) {
            return self.search_context.occurrences_count();
        }
        self.search_settings.set_search_text(Some(text));
        self.search_context.occurrences_count()
    }

    /// Re-fija el patrón (quítalo y ponlo) para forzar que GtkSourceView
    /// recompile y recompute tras un `replace()`, que deja el contexto en un
    /// estado del que `forward` no vuelve por sí solo.
    pub fn refresh_search(&self) {
        let patron = self.search_settings.search_text();
        self.search_settings.set_search_text(None);
        self.search_settings.set_search_text(patron.as_deref());
    }

    /// Enciende o apaga el resaltado de todas las coincidencias.
    pub fn set_search_highlight(&self, on: bool) {
        self.search_context.set_highlight(on);
    }

    /// TEMPORAL (depuracion del corrector): fija el texto sin refrescar la
    /// decoracion.
    #[allow(dead_code)]
    pub fn texto_sin_decorar(&self, text: &str) {
        self.buffer.set_text(text);
    }

    /// Corrector ortográfico: enciende o apaga el subrayado de las palabras
    /// que el diccionario no valida (issue #51). El motor es parte del pase
    /// de decoración: apagarlo simplemente salta la revisión.
    pub fn set_spellcheck(&self, enabled: bool) {
        let mut config = self.decoration.get();
        config.spellcheck = enabled;
        self.decoration.set(config);
        if let Some(tag) = self.buffer.tag_table().lookup("ortografia") {
            tag.set_underline(if enabled {
                pango::Underline::Single
            } else {
                pango::Underline::None
            });
        }
        self.refresh();
    }

    /// Sensibilidad a mayúsculas/minúsculas del patrón (issue #50). Cada
    /// documento conserva su propio ajuste.
    /// Re-aplica esquema y tema semántico al buffer y la vista (issue #25).
    /// Lo llama la ventana al cambiar la preferencia `theme` y el esquema.
    pub fn reaplicar_tema(&self, oscuro: bool) {
        apply_scheme(&self.buffer, oscuro);
        apply_theme(&self.tags, &self.view, oscuro);
        self.refresh();
    }

    pub fn set_search_case_sensitive(&self, on: bool) {
        self.search_settings.set_case_sensitive(on);
    }

    pub fn search_case_sensitive(&self) -> bool {
        self.search_settings.is_case_sensitive()
    }

    /// Trata el patrón como expresión regular (issue #50).
    pub fn set_search_regex(&self, on: bool) {
        self.search_settings.set_regex_enabled(on);
    }

    pub fn search_regex(&self) -> bool {
        self.search_settings.is_regex_enabled()
    }

    /// El patrón actual no compila como expresión regular. GtkSourceView no
    /// expone el error de compilación, así que se valida aparte para pintar
    /// la entrada; glib y gtksourceview usan sintaxis PCRE compatibles.
    pub fn search_pattern_has_error(&self) -> bool {
        if !self.search_settings.is_regex_enabled() {
            return false;
        }
        match self.search_settings.search_text() {
            Some(patron) => {
                !patron.is_empty()
                    && glib::Regex::new(
                        &patron,
                        glib::RegexCompileFlags::DEFAULT,
                        glib::RegexMatchFlags::DEFAULT,
                    )
                    .is_err()
            }
            None => false,
        }
    }

    /// Reemplaza la coincidencia seleccionada, si lo seleccionado es una
    /// coincidencia completa, y salta a la siguiente. Devuelve si hubo
    /// reemplazo.
    pub fn replace_current(&self, replacement: &str) -> bool {
        let Some((mut start, mut end)) = self.buffer.selection_bounds() else {
            return false;
        };
        // occurrence_position es 1-based y -1 cuando el rango no es una
        // coincidencia: así no se pisa texto arbitrario seleccionado a mano.
        if self.search_context.occurrence_position(&start, &end) < 1 {
            return false;
        }
        if self
            .search_context
            .replace(&mut start, &mut end, replacement)
            .is_err()
        {
            return false;
        }
        // El replace deja el contexto en un estado del que `forward` no
        // vuelve por sí solo (ver refresh_search): se re-fija el patrón y el
        // salto a la siguiente se difiere al idle, tras la recomputación.
        self.refresh_search();
        let buffer = self.buffer.clone();
        let context = self.search_context.clone();
        let view = self.view.clone();
        glib::idle_add_local_once(move || {
            search_step(&buffer, &context, &view, true);
        });
        true
    }

    /// Reemplaza todas las coincidencias y avisa en `hecho` con cuántas
    /// fueron. El trabajo se difiere a un idle: tras un cambio del buffer
    /// (o un `replace()`) hay que dejar que GtkSourceView recompute; el patrón
    /// se re-fija para forzar la recuperación de un estado usable, y en el
    /// idle `replace_all` de C ya no tropieza con el assert de la crate.
    pub fn replace_all_matches<F: FnOnce(usize) + 'static>(&self, replacement: &str, hecho: F) {
        self.refresh_search();
        let context = self.search_context.clone();
        let replacement = replacement.to_string();
        glib::idle_add_local_once(move || {
            let n = context.occurrences_count().max(0) as usize;
            let hechas = if n > 0 && context.replace_all(&replacement).is_ok() {
                n
            } else {
                0
            };
            hecho(hechas);
        });
    }

    /// Total de coincidencias y número de la que tiene el cursor (0 si el
    /// cursor no está sobre ninguna).
    pub fn search_state(&self) -> (i32, i32) {
        let total = self.search_context.occurrences_count().max(0);
        let position = self
            .buffer
            .selection_bounds()
            .map(|(start, end)| self.search_context.occurrence_position(&start, &end))
            .unwrap_or(0)
            .max(0);
        (position, total)
    }

    /// Siguiente coincidencia, dando la vuelta al llegar al final.
    pub fn search_next(&self) -> bool {
        self.search_step(true)
    }

    /// Coincidencia anterior, dando la vuelta al llegar al principio.
    pub fn search_previous(&self) -> bool {
        self.search_step(false)
    }

    fn search_step(&self, forward: bool) -> bool {
        search_step(&self.buffer, &self.search_context, &self.view, forward)
    }

    pub fn refresh(&self) {
        schedule_decoration(&self.decoracion_ctx, Duration::ZERO);
    }

    /// Conecta este editor con el vault, o lo desconecta con `None`. Mientras
    /// está desconectado (modo vault apagado) un `[[enlace]]` es texto y nada
    /// más: ni se pinta, ni el Ctrl+clic hace nada especial. Repinta, porque
    /// el cambio se ve en el documento que ya está abierto (#278).
    pub fn set_vault_links(&self, links: Option<VaultLinks>) {
        self.view.set_top_margin(if links.is_some() {
            TOP_MARGIN_IN_VAULT
        } else {
            TOP_MARGIN
        });
        *self.decoracion_ctx.vault_links.borrow_mut() = links;
        self.refresh();
    }

    /// ¿Está este editor conectado al vault?
    pub fn has_vault_links(&self) -> bool {
        self.decoracion_ctx.vault_links.borrow().is_some()
    }

    /// Destino del `[[wikilink]]` donde está el cursor, si lo hay y si el
    /// vault está conectado. Es el equivalente de teclado del Ctrl+clic: con
    /// el ratón se apunta y con el cursor se está dentro.
    pub fn wikilink_at_cursor(&self) -> Option<String> {
        if self.decoracion_ctx.vault_links.borrow().is_none() {
            return None;
        }
        let cursor = self
            .buffer
            .iter_at_mark(&self.buffer.get_insert())
            .offset()
            .max(0) as usize;
        let text = self.text();
        vault::parse_wikilinks(&text)
            .into_iter()
            .find(|link| cursor >= link.start && cursor <= link.end)
            .map(|link| link.target)
    }

    /// The link the cursor is in, or what is selected to make one of it.
    pub fn link_here(&self) -> vault::weblink::WebLink {
        link_in(&self.buffer, selected_range(&self.buffer))
    }

    /// Abre la nota de un `[[wikilink]]`, creándola si todavía no existe. Sin
    /// vault conectado no hace nada.
    pub fn follow_vault_link(&self, target: &str) {
        let follow = self
            .decoracion_ctx
            .vault_links
            .borrow()
            .as_ref()
            .map(|enlaces| enlaces.follow.clone());
        if let Some(follow) = follow {
            follow(target);
        }
    }

    /// Put a picture at the cursor, the way a dropped one is put: linked where
    /// it is if it is next to the note, copied to `images/` if it is not.
    pub fn insert_image_file(&self, file: &gio::File) {
        let Some(carpeta) = self.base_dir.borrow().clone() else {
            emit_toast(
                &self.on_toast,
                &gettext("Save the document before dropping images"),
            );
            return;
        };
        let at = self.buffer.iter_at_offset(self.buffer.cursor_position());
        soltar_ficheros(
            Cadena {
                buffer: self.buffer.clone(),
                view: self.view.clone(),
                base_dir: self.base_dir.clone(),
                on_toast: self.on_toast.clone(),
                folder_offer: self.folder_offer.clone(),
                carpeta,
                objetivo: Some(self.buffer.create_mark(None, &at, false)),
            },
            vec![file.clone()],
            0,
        );
    }

    /// Directorio del documento, contra el que se resuelven las rutas
    /// relativas de las imágenes. `None` = documento sin fichero: no se
    /// resuelven y se pinta el placeholder. Programa una redecoración.
    /// Suelta `value` sobre el editor como si viniera de un arrastre, en la
    /// posición `(x, y)`. Devuelve si se aceptó.
    ///
    /// Existe para los tests: un arrastre de verdad necesita otro proceso que
    /// lo inicie y un gestor de ventanas, y lo que hay que comprobar no es el
    /// gesto sino qué se escribe y dónde (#261).
    ///
    /// La aplicación no lo llama: el arrastre entra por el `DropTarget`.
    #[allow(dead_code)]
    pub fn soltar_para_prueba(&self, value: &glib::Value, x: f64, y: f64) -> bool {
        soltar_sobre_editor(
            &self.view,
            &self.buffer,
            &self.base_dir,
            &self.on_toast,
            &self.folder_offer,
            value,
            x,
            y,
        )
    }

    pub fn set_base_dir(&self, dir: Option<gio::File>) {
        // Saving sets the same folder again, and that must not reopen a bar
        // the user has closed.
        let uri = |d: &Option<gio::File>| d.as_ref().map(|d| d.uri());
        if uri(&self.base_dir.borrow()) != uri(&dir) {
            self.folder_offer.reset();
        }
        *self.base_dir.borrow_mut() = dir;
        self.refresh();
    }

    /// Should the window offer access to the document's folder (issue #316)?
    pub fn offers_folder(&self) -> bool {
        self.folder_offer.is_open()
    }

    /// The user closed the bar: it does not come back for this document.
    pub fn dismiss_folder_offer(&self) {
        self.folder_offer.dismissed.set(true);
    }

    /// Connects the window to changes of the offer: the text gets its first
    /// image or loses its last one, an image cannot be stored, or the base
    /// folder changes.
    pub fn connect_folder_offer_changed<F: Fn() + 'static>(&self, callback: F) {
        *self.folder_offer.on_change.borrow_mut() = Some(Box::new(callback));
    }

    pub fn connect_changed<F: Fn(&str) + 'static>(&self, callback: F) {
        *self.on_changed.borrow_mut() = Some(Box::new(callback));
    }

    /// Conecta el aviso transitorio (toast). Lo llama la ventana al crear el
    /// editor; se usa para avisar cuando falta un fichero al pegar imágenes.
    pub fn connect_toast<F: Fn(&str) + 'static>(&self, callback: F) {
        *self.on_toast.borrow_mut() = Some(Box::new(callback));
    }

    pub fn cursor_position(&self) -> (i32, i32) {
        let iter = self.buffer.iter_at_offset(self.buffer.cursor_position());
        (iter.line() + 1, iter.line_offset() + 1)
    }

    /// Lleva una línea arriba del todo SIN tocar el cursor ni el foco (#270).
    ///
    /// `scroll_to_line` mueve el cursor y se lleva el foco, que es lo que se
    /// quiere al saltar desde el índice; seguir al panel mientras se lee no
    /// puede hacer ninguna de las dos cosas: movería el punto de escritura de
    /// quien no ha tocado el editor.
    pub fn scroll_view_to_line(&self, line: u32) {
        let Some(iter) = self.buffer.iter_at_line(line as i32) else {
            return;
        };
        let (y, _) = self.view.line_yrange(&iter);
        let (_, wy) = self
            .view
            .buffer_to_window_coords(gtk4::TextWindowType::Widget, 0, y);
        let adj = self.widget.vadjustment();
        let techo = (adj.upper() - adj.page_size()).max(adj.lower());
        adj.set_value((adj.value() + wy as f64).clamp(adj.lower(), techo));
    }

    /// Línea de la fuente (desde 0) que asoma por arriba (#270).
    pub fn top_line(&self) -> u32 {
        let rect = self.view.visible_rect();
        let (iter, _) = self.view.line_at_y(rect.y());
        iter.line().max(0) as u32
    }

    pub fn scroll_to_line(&self, line: i32) {
        if let Some(mut iter) = self.buffer.iter_at_line(line) {
            self.buffer.place_cursor(&iter);
            self.view.scroll_to_iter(&mut iter, 0.0, true, 0.0, 0.3);
            self.view.grab_focus();
        }
    }

    /// Coloca el cursor en línea/columna (1-based) y lo lleva a la vista.
    /// Si la posición excede el documento, se clampa al final de la línea o
    /// del buffer. La usa el arranque con `fichero.md:42:7`.
    pub fn place_cursor_at(&self, line: u32, column: u32) {
        let mut iter = self.iter_clamped(
            line.saturating_sub(1) as i32,
            column.saturating_sub(1) as i32,
        );
        self.buffer.place_cursor(&iter);
        self.view.scroll_to_iter(&mut iter, 0.0, true, 0.0, 0.3);
        self.view.grab_focus();
    }

    /// Iter at line/column (0-based), clamped to the end of the line or of
    /// the buffer when the position is past the document.
    fn iter_clamped(&self, line: i32, column: i32) -> gtk4::TextIter {
        let mut iter = match self.buffer.iter_at_line(line) {
            Some(it) => it,
            None => self.buffer.end_iter(),
        };
        let mut line_end = iter;
        if !line_end.ends_line() {
            line_end.forward_to_line_end();
        }
        // Avanza dentro de la línea sin pasarse del final de la misma.
        let disponibles = line_end.line_offset() - iter.line_offset();
        if column < disponibles {
            iter.forward_chars(column);
        } else {
            iter = line_end;
        }
        iter
    }

    /// Replaces the text with the text read again from disk, keeping the
    /// scroll position and the cursor on its text.
    ///
    /// Only the lines that changed are replaced. `set_text` deleted the whole
    /// buffer, which moved every mark to the start: the mark GTK anchors the
    /// view to (the view jumped to the top) and the marks of a selection drag
    /// in progress (the click that gives the window focus and starts the
    /// reload ended up selecting from the start of the document). On lines
    /// that do not change, marks and line heights stay the same, so GTK keeps
    /// the view where it is.
    pub fn reload_text(&self, text: &str) {
        let (line, column) = self.cursor_position();
        let old = self.text();
        // Lines keep their '\n', so joining a slice of them gives the exact
        // text to insert.
        let old_lines: Vec<&str> = old.split_inclusive('\n').collect();
        let new_lines: Vec<&str> = text.split_inclusive('\n').collect();
        let starts = line_start_offsets(&old_lines);
        // Like `set_text`: Ctrl+Z does not undo the reload.
        self.buffer.begin_irreversible_action();
        let mut ranges = changed_line_ranges(&old_lines, &new_lines);
        if ranges.len() * old.len() > MAX_COPY_BYTES {
            let (first, last) = (ranges[0], ranges[ranges.len() - 1]);
            ranges = vec![(first.0, last.1, first.2, last.3)];
        }
        // Index of the old line that holds the cursor. When that line is
        // replaced, the cursor mark moves to the start of the range, so it is
        // put back at its old line and column afterwards.
        let cursor_offset = self.buffer.cursor_position();
        // A text that ends in '\n' has an empty last line after the list; a
        // cursor there is on no line of the list, so no range replaces it.
        let last_line = if old.ends_with('\n') {
            old_lines.len()
        } else {
            old_lines.len().saturating_sub(1)
        };
        let cursor_line = starts
            .partition_point(|&start| start <= cursor_offset)
            .saturating_sub(1)
            .min(last_line);
        // An empty old text has no line to keep: the cursor goes to the start.
        let cursor_replaced = old_lines.is_empty()
            || ranges
                .iter()
                .any(|&(start, end, _, _)| start <= cursor_line && cursor_line < end);
        // Bottom to top, so the offsets of the remaining ranges stay valid.
        for (start, end, new_start, new_end) in ranges.into_iter().rev() {
            let mut from = self.buffer.iter_at_offset(starts[start]);
            let mut to = self.buffer.iter_at_offset(starts[end]);
            self.buffer.delete(&mut from, &mut to);
            self.buffer
                .insert(&mut from, &new_lines[new_start..new_end].concat());
        }
        self.buffer.end_irreversible_action();
        // The buffer now matches the file on disk.
        self.buffer.set_modified(false);
        // Decorate now instead of after the usual delay, so the changed lines
        // are not shown as raw Markdown for a moment.
        self.decorar_ahora();

        // A cursor on a line that did not change has moved with its text
        // and stays there. Leaving it alone also keeps a selection and a click
        // in progress, which placing the cursor would change.
        if cursor_replaced {
            self.buffer
                .place_cursor(&self.iter_clamped(line - 1, column - 1));
        }
    }

    /// Envuelve la selección con un marcador (`**`, `*`, `` ` ``…).
    pub fn wrap_selection(&self, marker: &str) {
        let (mut start, mut end) = match self.buffer.selection_bounds() {
            Some(bounds) => bounds,
            None => {
                let iter = self.buffer.iter_at_offset(self.buffer.cursor_position());
                (iter, iter)
            }
        };
        let selected = self.buffer.text(&start, &end, true).to_string();
        let offset = start.offset();
        self.buffer.begin_user_action();
        self.buffer.delete(&mut start, &mut end);
        let mut at = self.buffer.iter_at_offset(offset);
        self.buffer
            .insert(&mut at, &format!("{marker}{selected}{marker}"));
        self.buffer.end_user_action();
        let cursor = self
            .buffer
            .iter_at_offset(offset + marker.chars().count() as i32);
        self.buffer.place_cursor(&cursor);
        self.view.grab_focus();
    }

    // --- apariencia y comportamiento -------------------------------------

    pub fn set_font(&self, family: FontFamily, size: i32, line_spacing: f64) {
        let size = size.clamp(9, 40);
        APP_CSS.with(|slot| {
            if let Some(css) = slot.borrow().as_ref() {
                css.load_from_string(&format!(
                    "textview.scribe-editor {{ font-family: {}; font-size: {size}px; }}",
                    family.css_stack()
                ));
            }
        });
        let extra = ((size as f64) * (line_spacing - 1.0)).round().max(0.0) as i32;
        self.view.set_pixels_above_lines(extra / 2);
        self.view.set_pixels_below_lines(extra / 2);
        self.view.set_pixels_inside_wrap(extra / 3);
    }

    pub fn set_column_width(&self, width: i32) {
        self.column_width.set(width.clamp(480, 1400));
        if let Some(hadj) = self.view.hadjustment() {
            let available = hadj.page_size() as i32;
            // No width yet: the margins would be wrong, and the view must stay
            // hidden until the first page-size notification.
            if available <= 0 {
                return;
            }
            let margin = ((available - self.column_width.get()) / 2).max(MIN_MARGIN);
            apply_column_margins_deferred(&self.view, &self.tags, &self.decoracion_ctx, margin);
        }
    }

    pub fn set_markup_visibility(&self, visibility: MarkupVisibility) {
        let mut config = self.decoration.get();
        config.markup = visibility;
        self.decoration.set(config);
        self.refresh();
    }

    pub fn set_focus_mode(&self, enabled: bool) {
        let mut config = self.decoration.get();
        config.focus_mode = enabled;
        self.decoration.set(config);
        self.refresh();
    }

    pub fn set_typewriter_mode(&self, enabled: bool) {
        self.typewriter.set(enabled);
        if enabled {
            self.view
                .scroll_to_mark(&self.buffer.get_insert(), 0.0, true, 0.0, 0.5);
        }
    }

    pub fn set_continue_lists(&self, enabled: bool) {
        self.continue_lists.set(enabled);
    }

    /// Realinea todas las tablas del documento en el fuente. Es una sola
    /// accion de usuario, asi que se deshace de golpe con Ctrl+Z.
    pub fn format_tables(&self) -> bool {
        let text = self.text();
        let Some(formatted) = crate::markdown_render::format_tables(&text) else {
            return false;
        };
        let offset = self.buffer.cursor_position();
        self.buffer.begin_user_action();
        let (mut start, mut end) = (self.buffer.start_iter(), self.buffer.end_iter());
        self.buffer.delete(&mut start, &mut end);
        let mut at = self.buffer.start_iter();
        self.buffer.insert(&mut at, &formatted);
        self.buffer.end_user_action();
        let restored = self
            .buffer
            .iter_at_offset(offset.min(self.buffer.end_iter().offset()));
        self.buffer.place_cursor(&restored);
        true
    }

    pub fn set_tab_width(&self, width: i32) {
        let width = width.clamp(2, 8) as u32;
        self.view.set_tab_width(width);
        self.view.set_indent_width(width as i32);
    }

    /// Cierra las vallas de código abiertas donde la heurística lo sugiera
    /// (véase `markdown_render::close_unclosed_fences`). Es una sola acción de
    /// usuario, así que se deshace de golpe con Ctrl+Z, como `format_tables`.
    pub fn close_unclosed_fences(&self) -> bool {
        let text = self.text();
        let Some(fixed) = crate::markdown_render::close_unclosed_fences(&text) else {
            return false;
        };
        let offset = self.buffer.cursor_position();
        self.buffer.begin_user_action();
        let (mut start, mut end) = (self.buffer.start_iter(), self.buffer.end_iter());
        self.buffer.delete(&mut start, &mut end);
        let mut at = self.buffer.start_iter();
        self.buffer.insert(&mut at, &fixed);
        self.buffer.end_user_action();
        let restored = self
            .buffer
            .iter_at_offset(offset.min(self.buffer.end_iter().offset()));
        self.buffer.place_cursor(&restored);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un elemento de lista con texto continúa con el mismo marcador y la
    /// misma sangría.
    #[test]
    fn list_continuation_repite_marcador_y_sangria() {
        let cont = list_continuation("- Anarchy (no world government)").expect("es un elemento");
        assert_eq!(cont.marker, "- ");
        assert_eq!(cont.prefix_len, 2);
        assert!(!cont.empty);

        let cont = list_continuation("    * sangrada").expect("es un elemento");
        assert_eq!(cont.marker, "    * ");
        assert_eq!(cont.prefix_len, 6);
        assert!(!cont.empty);
    }

    /// Las listas numeradas avanzan el número y conservan el delimitador.
    #[test]
    fn list_continuation_numerada_avanza() {
        let cont = list_continuation("3. tercero").expect("es un elemento");
        assert_eq!(cont.marker, "4. ");
        assert_eq!(cont.prefix_len, 3);
        assert!(!cont.empty);

        let cont = list_continuation("9) noveno").expect("es un elemento");
        assert_eq!(cont.marker, "10) ");
        assert!(!cont.empty);
    }

    /// Las casillas de tarea empiezan sin marcar y cuentan en el prefijo.
    #[test]
    fn list_continuation_tarea_sin_marcar() {
        let cont = list_continuation("- [x] hecha").expect("es un elemento");
        assert_eq!(cont.marker, "- [ ] ");
        assert_eq!(cont.prefix_len, 6);
        assert!(!cont.empty);
    }

    /// Un elemento sin texto se marca como vacío para que Intro cierre la lista.
    #[test]
    fn list_continuation_elemento_vacio() {
        assert!(list_continuation("- ").expect("es un elemento").empty);
        assert!(list_continuation("  -   ").expect("es un elemento").empty);
        assert!(list_continuation("- [ ] ").expect("es un elemento").empty);
    }

    /// Lo que no es un elemento de lista no se toca.
    #[test]
    fn list_continuation_ignora_lo_que_no_es_lista() {
        assert!(list_continuation("texto normal").is_none());
        assert!(list_continuation("-sin espacio").is_none());
        assert!(list_continuation("3.sin espacio").is_none());
        assert!(list_continuation("").is_none());
    }

    /// Enter en medio de un elemento repite el marcador: la segunda mitad del
    /// texto sigue siendo parte de la lista (issue #186).
    #[test]
    fn enter_en_medio_de_un_elemento_repite_el_marcador() {
        let linea = "- Anarchy (no world government above sovereign states) produces uncertainty (the intentions of other states cannot be known for sure)";
        let offset = linea
            .find(" produces")
            .expect("el texto de prueba lo tiene");
        assert!(offset > 2, "el cursor va despues del marcador");
        match enter_en_lista(linea, offset) {
            Some(ContinuarLista::NuevaLinea(marker)) => assert_eq!(marker, "- "),
            _ => panic!("Enter en medio deberia continuar la lista"),
        }
    }

    /// Al final de la línea el comportamiento de siempre no cambia.
    #[test]
    fn enter_al_final_del_elemento_repite_el_marcador() {
        let linea = "- primero";
        match enter_en_lista(linea, linea.chars().count()) {
            Some(ContinuarLista::NuevaLinea(marker)) => assert_eq!(marker, "- "),
            _ => panic!("Enter al final deberia continuar la lista"),
        }
    }

    /// Con el cursor dentro de la sangría o del marcador no se toca nada.
    #[test]
    fn enter_dentro_del_marcador_no_hace_nada() {
        assert!(enter_en_lista("- elemento", 0).is_none());
        assert!(enter_en_lista("- elemento", 1).is_none());
        assert!(enter_en_lista("  - elemento", 3).is_none());
    }

    /// Tab añade un nivel de sangría al elemento de lista (issue #210).
    #[test]
    fn tab_indenta_un_elemento_de_lista() {
        assert_eq!(
            linea_sangrada("- algo", false).as_deref(),
            Some("    - algo")
        );
        assert_eq!(
            linea_sangrada("* algo", false).as_deref(),
            Some("    * algo")
        );
        assert_eq!(
            linea_sangrada("1. algo", false).as_deref(),
            Some("    1. algo")
        );
        assert_eq!(
            linea_sangrada("    - algo", false).as_deref(),
            Some("        - algo")
        );
    }

    /// Shift+Tab quita un nivel, sea de cuatro espacios o de un tabulador.
    #[test]
    fn shift_tab_desindenta_un_elemento_de_lista() {
        assert_eq!(
            linea_sangrada("    - algo", true).as_deref(),
            Some("- algo")
        );
        assert_eq!(linea_sangrada("\t- algo", true).as_deref(), Some("- algo"));
        assert_eq!(
            linea_sangrada("        - algo", true).as_deref(),
            Some("    - algo")
        );
        // Sin sangría no hay nada que mover, pero la línea sigue siendo de la
        // lista: la tecla se consume y no cambia el foco.
        assert_eq!(linea_sangrada("- algo", true).as_deref(), Some("- algo"));
    }

    /// Fuera de las listas la tecla no es nuestra: el buffer decide.
    #[test]
    fn tab_no_toca_lo_que_no_es_lista() {
        assert!(linea_sangrada("texto normal", false).is_none());
        assert!(linea_sangrada("texto normal", true).is_none());
        assert!(linea_sangrada("", false).is_none());
        assert!(linea_sangrada("-sin espacio", false).is_none());
    }

    /// Enter en un elemento vacío cierra la lista.
    #[test]
    fn enter_en_elemento_vacio_cierra_la_lista() {
        assert!(matches!(
            enter_en_lista("- ", 2),
            Some(ContinuarLista::Cerrar)
        ));
    }

    /// Fuera de una lista Enter pasa de largo.
    #[test]
    fn enter_fuera_de_una_lista_no_hace_nada() {
        assert!(enter_en_lista("texto normal", 6).is_none());
    }

    /// El nombre de imagen evita colisiones añadiendo `-2`, `-3`… si el
    /// fichero ya existe.
    #[test]
    fn una_imagen_relativa_se_resuelve_contra_la_carpeta_del_documento() {
        // Documento local: se resuelve a una ruta, que es lo que lee el
        // cargador de texturas sin dar un rodeo.
        let local = Some(gio::File::for_path("/home/ana/notas"));
        assert_eq!(
            resolve_image_dest("images/plano.png", &local),
            "/home/ana/notas/images/plano.png"
        );

        // Documento en un disco de red: se resuelve al URI, que el cargador
        // sabe pedir por GIO (#250 fase 6). Antes esto se quedaba sin
        // resolver y la imagen salía como marcador de posición.
        let remoto = Some(gio::File::for_uri("smb://nas/docs/notas"));
        assert_eq!(
            resolve_image_dest("images/plano.png", &remoto),
            "smb://nas/docs/notas/images/plano.png"
        );

        // Lo que ya es absoluto o URI no se toca, y sin carpeta base tampoco.
        assert_eq!(resolve_image_dest("/tmp/x.png", &remoto), "/tmp/x.png");
        assert_eq!(
            resolve_image_dest("https://ejemplo.org/x.png", &remoto),
            "https://ejemplo.org/x.png"
        );
        assert_eq!(resolve_image_dest("x.png", &None), "x.png");
    }

    #[test]
    fn solo_se_toma_por_uri_lo_que_lleva_un_esquema_de_verdad() {
        assert!(tiene_esquema("smb://nas/x.png"));
        assert!(tiene_esquema("https://ejemplo.org/x.png"));
        assert!(tiene_esquema("google-drive://cuenta/x.png"));
        // Rutas normales, aunque lleven dos puntos o parezcan un URI.
        assert!(!tiene_esquema("images/plano.png"));
        assert!(!tiene_esquema("/home/ana/x.png"));
        // Esquema vacío: no es un URI.
        assert!(!tiene_esquema("://nas/x.png"));
        // Un esquema no puede llevar espacios ni empezar por un dígito.
        assert!(!tiene_esquema("captura 10:30://rara.png"));
        assert!(!tiene_esquema("2fotos://x.png"));
    }

    /// Un destino relativo no lleva esquema ni es ruta absoluta: es justo lo que
    /// se resuelve contra la carpeta del documento (issue #316).
    #[test]
    fn un_destino_relativo_no_lleva_esquema_ni_es_absoluto() {
        assert!(es_destino_relativo("images/plano.png"));
        assert!(es_destino_relativo("plano.png"));
        assert!(es_destino_relativo("./plano.png"));
        assert!(!es_destino_relativo("/home/ana/x.png"));
        assert!(!es_destino_relativo("https://ejemplo.org/x.png"));
        assert!(!es_destino_relativo("smb://nas/x.png"));
    }

    /// Access to the folder helps an image in it or below it. It does not help
    /// one that leaves the folder, a full path, a URI or a text without images
    /// (issue #316).
    #[test]
    fn an_image_in_the_folder_is_found_in_the_text() {
        let folder = gio::File::for_path("/run/user/1000/doc/1Wbk_g27S0XU8mlT1GDnsA");
        let found = |text| links_image_in_folder(&analyze(text).images, &folder);

        assert!(found("![alt](imagen.svg)"));
        assert!(found("texto\n![alt](images/foto.png)\n"));
        assert!(found("![alt](images/../a.png)"));
        assert!(!found("![alt](images/../../b.png)"));
        assert!(!found("![alt](/tmp/foto.png)"));
        assert!(!found("![alt](https://ejemplo.org/x.png)"));
        assert!(!found("![alt](DATA:image/png;base64,AAAA)"));
        assert!(!found("solo texto sin imágenes"));
        assert!(!found(""));

        // One image in the folder is enough.
        assert!(found("![alt](../b.png)\n\n![alt](a.png)\n"));
    }

    /// Only an image that access to the folder cannot show says that there is
    /// no access to it (issue #316).
    #[test]
    fn an_image_out_of_reach_is_recognised() {
        let alone = Some(gio::File::for_path(
            "/run/user/1000/doc/1Wbk_g27S0XU8mlT1GDnsA",
        ));
        let allowed = Some(gio::File::for_path(
            "/run/user/1000/doc/1Wbk_g27S0XU8mlT1GDnsA/notes",
        ));
        let local = Some(gio::File::for_path("/home/ana/notas"));

        for base in [&alone, &allowed] {
            assert!(no_access_to_image("../images/b.png", base));
            assert!(no_access_to_image("/home/ana/notas/a.png", base));
            // It waits for the bar, or the allowed folder does not have it.
            assert!(!no_access_to_image("images/a.png", base));
            assert!(!no_access_to_image("https://ejemplo.org/x.png", base));
            assert!(!no_access_to_image("data:image/png;base64,AAAA", base));
        }
        // The sandbox can read this full path.
        let readable = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
        assert!(!no_access_to_image(readable, &allowed));
        // Outside the portal the file is just missing.
        assert!(!no_access_to_image("../images/b.png", &local));
        assert!(!no_access_to_image("../images/b.png", &None));
    }

    /// The folder of a document that the portal delivered alone is recognised
    /// by its path. An allowed folder, a normal one, one from gvfs and a
    /// remote one are not (issue #316).
    #[test]
    fn la_carpeta_base_del_portal_se_detecta() {
        assert!(base_es_portal(&gio::File::for_path(
            "/run/user/1000/doc/1Wbk_g27S0XU8mlT1GDnsA"
        )));
        // A folder the user allowed: it can be read and written.
        assert!(!base_es_portal(&gio::File::for_path(
            "/run/user/1000/doc/1Wbk_g27S0XU8mlT1GDnsA/notes"
        )));
        assert!(!base_es_portal(&gio::File::for_path("/home/ana/notas")));
        assert!(!base_es_portal(&gio::File::for_path(
            "/run/user/1000/gvfs/smb-share:server=nas,share=docs"
        )));
        // Remoto: sin ruta local no puede ser del portal.
        assert!(!base_es_portal(&gio::File::for_uri("smb://nas/docs")));
    }

    /// The bar needs both the portal's folder and a relative image.
    #[test]
    fn el_aviso_del_portal_pide_carpeta_de_portal_e_imagen_relativa() {
        let portal = Some(gio::File::for_path(
            "/run/user/1000/doc/1Wbk_g27S0XU8mlT1GDnsA",
        ));
        let local = Some(gio::File::for_path("/home/ana/notas"));
        let offers = |base, text| debe_avisar_portal(base, &analyze(text).images);

        assert!(offers(&portal, "![alt](imagen.svg)"));
        assert!(!offers(&portal, "![alt](https://x.org/x.png)"));
        assert!(!offers(&portal, "sin imágenes"));
        assert!(!offers(&local, "![alt](imagen.svg)"));
        assert!(!offers(&None, "![alt](imagen.svg)"));
    }

    #[test]
    fn nombre_disponible_imagen_evita_colisiones() {
        let dir = std::env::temp_dir().join(format!("scribe-nombre-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let base = "imagen-20261007-203045";
        let carpeta = gio::File::for_path(&dir);
        let pedir = || {
            let carpeta = carpeta.clone();
            guardado::prueba::esperar(move |listo| nombre_disponible_async(&carpeta, base, listo))
        };

        let primero = pedir();
        assert_eq!(
            primero.basename().as_deref().and_then(|n| n.to_str()),
            Some("imagen-20261007-203045.png")
        );
        std::fs::write(primero.path().unwrap(), b"x").unwrap();

        let segundo = pedir();
        assert_eq!(
            segundo.basename().as_deref().and_then(|n| n.to_str()),
            Some("imagen-20261007-203045-2.png")
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// El reescalado a 2560 mantiene la proporción y no agranda lo pequeño.
    #[test]
    fn dimensiones_objeto_escala_a_2560() {
        assert_eq!(dimensiones_objeto(5120, 2560, 2560), (2560, 1280));
        assert_eq!(dimensiones_objeto(2000, 4000, 2560), (1280, 2560));
        assert_eq!(dimensiones_objeto(2560, 2560, 2560), (2560, 2560));
        assert_eq!(dimensiones_objeto(800, 600, 2560), (800, 600));
    }

    /// El primer intento va sin sufijo y la numeración empieza en el segundo,
    /// que es lo que espera `probar_nombre` al arrancar en 1.
    #[test]
    fn nombre_numerado_empieza_sin_sufijo() {
        assert_eq!(nombre_numerado("foto", 1), "foto.png");
        assert_eq!(nombre_numerado("foto", 2), "foto-2.png");
        assert_eq!(nombre_numerado("foto", 7), "foto-7.png");
    }
}
