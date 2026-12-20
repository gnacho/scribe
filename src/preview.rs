use gtk4::pango;
use gtk4::prelude::*;
use libadwaita as adw;
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use crate::linediff::{changed_line_ranges, line_start_offsets, MAX_COPY_BYTES};
use crate::markdown_render::subrayado_de_un_caracter;

/// Panel de previsualización.
///
/// Renderiza el Markdown sobre un GtkTextView usando GtkTextTags.
/// (Antes se metía HTML en un GtkLabel::set_markup, que espera markup Pango:
/// pango_parse_markup fallaba con "Unknown tag 'style'" y el panel salía vacío.)
pub struct PreviewPanel {
    pub widget: gtk4::ScrolledWindow,
    /// Visible to the crate so a test can ask which line is on screen.
    pub(crate) view: gtk4::TextView,
    buffer: gtk4::TextBuffer,
    tags: gtk4::TextTagTable,
    /// De qué línea de la fuente salió cada línea de lo que se ve (#270). Se
    /// rehace en cada `update`, que es cuando el texto cambia.
    line_map: std::cell::RefCell<Vec<u32>>,
}

fn heading_tag(level: HeadingLevel) -> &'static str {
    match level {
        HeadingLevel::H1 => "h1",
        HeadingLevel::H2 => "h2",
        HeadingLevel::H3 => "h3",
        HeadingLevel::H4 => "h4",
        HeadingLevel::H5 => "h5",
        HeadingLevel::H6 => "h6",
    }
}

fn list_tag(depth: usize) -> &'static str {
    match depth {
        0 | 1 => "list1",
        2 => "list2",
        _ => "list3",
    }
}

#[derive(Default)]
struct Doc {
    text: String,
    chars: i32,
    spans: Vec<(i32, i32, &'static str)>,
    open: Vec<(&'static str, i32)>,
    list_stack: Vec<Option<u64>>,
    in_code_block: bool,
    suppress_gap: bool,
    /// Por cada línea del texto renderizado, la línea de la fuente de la que
    /// salió, contando desde 0 (#270). Las dos caras no comparten número de
    /// líneas: el renderizado se come las líneas en blanco, convierte el
    /// subrayado de una cabecera en parte de ella y se traga los marcadores
    /// de lista, así que seguir el scroll por proporción se desviaría en
    /// cuanto el documento tuviera estructura.
    line_map: Vec<u32>,
    /// Qué líneas del mapa ya las fijó texto de verdad. Un salto de línea
    /// cierra la línea anterior y abre la siguiente, pero lo hace con el
    /// evento que iba acabando: la línea nueva no sabe aún de dónde viene, y
    /// se queda esperando al primer texto que la llene.
    line_claimed: Vec<bool>,
    /// Línea de la fuente del evento que se está procesando.
    src_line: u32,
}

impl Doc {
    fn push(&mut self, s: &str) {
        // La primera línea del renderizado nace con el primer texto que
        // entra; a partir de ahí, cada salto abre una línea más. Cada línea
        // se queda con la línea de la fuente del PRIMER texto que la llena, y
        // no con la del salto que la abrió: ese salto suele venir del bloque
        // que termina, no del que empieza.
        if self.line_map.is_empty() {
            self.line_map.push(self.src_line);
            self.line_claimed.push(false);
        }
        for (i, parte) in s.split('\n').enumerate() {
            if i > 0 {
                // Dentro de un bloque de código el texto va literal: cada
                // salto que se escribe es un salto que también está en la
                // fuente, así que la correspondencia es de una a una. Sin
                // esto, un bloque largo entero apuntaría a su primera línea y
                // el panel no se movería mientras se recorre por dentro.
                if self.in_code_block {
                    self.src_line += 1;
                }
                self.line_map.push(self.src_line);
                self.line_claimed.push(false);
            }
            if parte.is_empty() {
                continue;
            }
            let ultima = self.line_map.len() - 1;
            if !self.line_claimed[ultima] {
                self.line_map[ultima] = self.src_line;
                self.line_claimed[ultima] = true;
            }
        }
        self.text.push_str(s);
        self.chars += s.chars().count() as i32;
    }

    fn open_tag(&mut self, name: &'static str) {
        self.open.push((name, self.chars));
    }

    fn close_tag(&mut self, name: &'static str) {
        if let Some(pos) = self.open.iter().rposition(|(n, _)| *n == name) {
            let (n, start) = self.open.remove(pos);
            if start < self.chars {
                self.spans.push((start, self.chars, n));
            }
        }
    }

    fn block_gap(&mut self) {
        if self.suppress_gap {
            self.suppress_gap = false;
            return;
        }
        if !self.text.is_empty() && !self.text.ends_with('\n') {
            self.push("\n");
        }
    }
}

/// Lo que sale de renderizar: el texto, los tramos con su etiqueta, y de qué
/// línea de la fuente salió cada línea del texto (#270).
pub(crate) type Rendered = (String, Vec<(i32, i32, &'static str)>, Vec<u32>);

/// Offsets de byte donde empieza cada línea, para poder traducir el rango
/// que da pulldown a un número de línea sin recorrer la fuente cada vez.
fn line_byte_starts(markdown: &str) -> Vec<usize> {
    let mut starts = vec![0];
    starts.extend(markdown.match_indices('\n').map(|(i, _)| i + 1));
    starts
}

/// Línea (desde 0) en la que cae un offset de byte.
fn line_at_byte(starts: &[usize], offset: usize) -> u32 {
    match starts.binary_search(&offset) {
        Ok(i) => i as u32,
        // `binary_search` devuelve dónde habría que insertarlo, así que la
        // línea que lo contiene es la anterior.
        Err(i) => i.saturating_sub(1) as u32,
    }
}

/// Renderiza el Markdown y, de paso, dice de qué línea de la fuente salió
/// cada línea del resultado (#270).
pub(crate) fn render(markdown: &str) -> Rendered {
    // Un BOM inicial no es espacio para pulldown: sin quitarlo, el primer
    // bloque sale como párrafo también en la vista previa (#208).
    let markdown = markdown.strip_prefix('\u{feff}').unwrap_or(markdown);

    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_TASKLISTS);
    opts.insert(Options::ENABLE_FOOTNOTES);

    let mut d = Doc::default();
    // Subrayado de un carácter degradado a texto: el panel enseña lo mismo que
    // el editor, que no lo toma por cabecera (#200).
    let mut degradada: Option<char> = None;

    let line_starts = line_byte_starts(markdown);
    for (event, range) in Parser::new_ext(markdown, opts).into_offset_iter() {
        // Se fija antes del match para que la separación entre bloques cuente
        // ya como parte del bloque que empieza, no como cola del anterior.
        d.src_line = line_at_byte(&line_starts, range.start);
        match event {
            Event::Start(tag) => match tag {
                Tag::Paragraph => d.block_gap(),
                Tag::Heading { level, .. } => {
                    d.block_gap();
                    degradada = subrayado_de_un_caracter(markdown, range.start, range.end);
                    // Sin subrayado no hay adorno que pintar: el párrafo sale
                    // con el texto por defecto.
                    if degradada.is_none() {
                        d.open_tag(heading_tag(level));
                    }
                }
                Tag::BlockQuote(_) => {
                    d.block_gap();
                    d.open_tag("quote");
                }
                Tag::CodeBlock(kind) => {
                    d.block_gap();
                    if let CodeBlockKind::Fenced(lang) = &kind {
                        if !lang.is_empty() {
                            d.open_tag("dim");
                            d.push(&format!("{}\n", lang));
                            d.close_tag("dim");
                        }
                    }
                    d.open_tag("codeblock");
                    d.in_code_block = true;
                }
                Tag::List(start) => {
                    d.block_gap();
                    d.list_stack.push(start);
                }
                Tag::Item => {
                    d.block_gap();
                    let depth = d.list_stack.len();
                    d.open_tag(list_tag(depth));
                    let marker = match d.list_stack.last_mut() {
                        Some(Some(n)) => {
                            let m = format!("{}. ", n);
                            *n += 1;
                            m
                        }
                        _ => "• ".to_string(),
                    };
                    d.open_tag("dim");
                    d.push(&marker);
                    d.close_tag("dim");
                    d.suppress_gap = true;
                }
                Tag::Emphasis => d.open_tag("italic"),
                Tag::Strong => d.open_tag("bold"),
                Tag::Strikethrough => d.open_tag("strike"),
                Tag::Link { .. } => d.open_tag("link"),
                Tag::Image { .. } => {
                    d.open_tag("dim");
                    d.push("[imagen: ");
                }
                Tag::Table(_) => d.block_gap(),
                Tag::TableHead => d.open_tag("bold"),
                _ => {}
            },

            Event::End(tag) => match tag {
                TagEnd::Paragraph => d.push("\n"),
                TagEnd::Heading(level) => {
                    match degradada.take() {
                        Some(c) => {
                            // El párrafo de arriba y el subrayado en su propia
                            // línea, tal cual se escribió.
                            d.push("\n");
                            d.block_gap();
                            d.push(&c.to_string());
                            d.push("\n");
                        }
                        None => {
                            d.close_tag(heading_tag(level));
                            d.push("\n");
                        }
                    }
                }
                TagEnd::BlockQuote(_) => {
                    d.close_tag("quote");
                    d.push("\n");
                }
                TagEnd::CodeBlock => {
                    d.in_code_block = false;
                    d.close_tag("codeblock");
                    if !d.text.ends_with('\n') {
                        d.push("\n");
                    }
                }
                TagEnd::List(_) => {
                    d.list_stack.pop();
                }
                TagEnd::Item => {
                    let depth = d.list_stack.len();
                    d.close_tag(list_tag(depth));
                    if !d.text.ends_with('\n') {
                        d.push("\n");
                    }
                    d.suppress_gap = true;
                }
                TagEnd::Emphasis => d.close_tag("italic"),
                TagEnd::Strong => d.close_tag("bold"),
                TagEnd::Strikethrough => d.close_tag("strike"),
                TagEnd::Link => d.close_tag("link"),
                TagEnd::Image => {
                    d.push("]");
                    d.close_tag("dim");
                }
                TagEnd::TableHead => {
                    d.close_tag("bold");
                    d.push("\n");
                }
                TagEnd::TableRow => d.push("\n"),
                TagEnd::TableCell => d.push("\t"),
                _ => {}
            },

            Event::Text(t) => d.push(&t),
            Event::Code(t) => {
                d.open_tag("code");
                d.push(&t);
                d.close_tag("code");
            }
            Event::InlineMath(t) | Event::DisplayMath(t) => {
                d.open_tag("code");
                d.push(&t);
                d.close_tag("code");
            }
            Event::SoftBreak => {
                if d.in_code_block {
                    d.push("\n");
                } else {
                    d.push(" ");
                }
            }
            Event::HardBreak => d.push("\n"),
            Event::Rule => {
                d.block_gap();
                d.open_tag("dim");
                d.push("────────────────────");
                d.close_tag("dim");
                d.push("\n");
            }
            Event::TaskListMarker(done) => {
                d.push(if done { "☑ " } else { "☐ " });
            }
            Event::FootnoteReference(name) => {
                d.open_tag("dim");
                d.push(&format!("[{}]", name));
                d.close_tag("dim");
            }
            // El HTML embebido se ignora a propósito: no hay motor HTML aquí.
            Event::Html(_) | Event::InlineHtml(_) => {}
        }
    }

    // Cierra lo que se haya quedado abierto por Markdown malformado.
    while let Some((n, start)) = d.open.pop() {
        if start < d.chars {
            d.spans.push((start, d.chars, n));
        }
    }

    // Un documento vacío sigue teniendo una línea, y quien consulte el mapa
    // no tiene por qué comprobar si está vacío antes de preguntar.
    if d.line_map.is_empty() {
        d.line_map.push(0);
    }
    (
        std::mem::take(&mut d.text),
        std::mem::take(&mut d.spans),
        std::mem::take(&mut d.line_map),
    )
}

impl PreviewPanel {
    pub fn new() -> Self {
        let tags = gtk4::TextTagTable::new();

        let add = |t: gtk4::TextTag| {
            tags.add(&t);
        };

        for (name, scale, above, below) in [
            ("h1", 1.9_f64, 20, 8),
            ("h2", 1.5, 18, 6),
            ("h3", 1.25, 16, 5),
            ("h4", 1.1, 14, 4),
            ("h5", 1.0, 12, 4),
            ("h6", 1.0, 12, 4),
        ] {
            add(gtk4::TextTag::builder()
                .name(name)
                .scale(scale)
                .weight(if name == "h1" { 800 } else { 700 })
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
            .scale(0.92)
            .build());
        add(gtk4::TextTag::builder()
            .name("codeblock")
            .family("monospace")
            .scale(0.92)
            .left_margin(36)
            .pixels_above_lines(6)
            .pixels_below_lines(6)
            .build());
        add(gtk4::TextTag::builder()
            .name("quote")
            .style(pango::Style::Italic)
            .left_margin(36)
            .build());
        add(gtk4::TextTag::builder()
            .name("link")
            .underline(pango::Underline::Single)
            .build());
        add(gtk4::TextTag::builder().name("dim").build());
        add(gtk4::TextTag::builder()
            .name("list1")
            .left_margin(28)
            .indent(-14)
            .build());
        add(gtk4::TextTag::builder()
            .name("list2")
            .left_margin(56)
            .indent(-14)
            .build());
        add(gtk4::TextTag::builder()
            .name("list3")
            .left_margin(84)
            .indent(-14)
            .build());

        let buffer = gtk4::TextBuffer::new(Some(&tags));

        let view = gtk4::TextView::builder()
            .buffer(&buffer)
            .editable(false)
            .cursor_visible(false)
            .wrap_mode(gtk4::WrapMode::WordChar)
            .left_margin(28)
            .right_margin(28)
            .top_margin(24)
            .bottom_margin(24)
            .pixels_above_lines(6)
            .pixels_inside_wrap(2)
            .build();
        // Clase para el CSS del fondo: el editor usa `scribe-editor`, el
        // preview la suya para no compartir selector ni provider.
        view.add_css_class("scribe-preview");

        let scrolled = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .child(&view)
            .build();

        let panel = Self {
            widget: scrolled,
            view,
            buffer,
            tags,
            line_map: std::cell::RefCell::new(vec![0]),
        };
        panel.apply_theme();

        // Los colores de un GtkTextTag son fijos, así que hay que repintarlos
        // cuando el usuario cambia entre claro y oscuro (y con ellos el fondo,
        // que sigue el mismo esquema).
        let tags_clone = panel.tags.clone();
        adw::StyleManager::default().connect_dark_notify(move |sm| {
            aplicar_tema(&tags_clone, sm.is_dark());
        });

        panel
    }

    /// Reaplica el tema semántico y el fondo del widget. Lo llama la ventana
    /// al cambiar la preferencia `theme`, igual que `Editor::reaplicar_tema`.
    pub fn apply_theme(&self) {
        aplicar_tema(&self.tags, adw::StyleManager::default().is_dark());
    }

    /// Shows `markdown` rendered, keeping the panel where the reader left it.
    ///
    /// The editor asks for this on every pause while typing. A `set_text` here
    /// deleted the whole buffer, which moved every mark to the start,
    /// including the one GTK anchors the view to: the panel jumped back to the
    /// top of the document on each keystroke, so past the first screenful it
    /// was unusable while editing (#265). Replacing only the lines that
    /// changed leaves the marks and the line heights of the rest alone, and
    /// GTK keeps the view on its text. It is also less work: an edit inside
    /// one paragraph now rewrites that paragraph instead of the whole
    /// document.
    pub fn update(&self, markdown: &str) {
        let (text, spans, line_map) = render(markdown);
        *self.line_map.borrow_mut() = line_map;
        self.replace_changed_lines(&text);
        // The tag offsets come from the new text as a whole, so the old tags
        // go first. Tags are not marks: removing and applying them does not
        // move the view.
        self.buffer
            .remove_all_tags(&self.buffer.start_iter(), &self.buffer.end_iter());
        for (start, end, name) in spans {
            let s = self.buffer.iter_at_offset(start);
            let e = self.buffer.iter_at_offset(end);
            self.buffer.apply_tag_by_name(name, &s, &e);
        }
    }

    /// Rendered line that shows source line `src`, for following the editor
    /// (#270).
    ///
    /// The two sides do not share a line count, so this is a lookup in the
    /// map built while rendering, not a ratio. When the source line produced
    /// nothing visible, which is what a blank line or a setext underline
    /// does, the answer is the first rendered line that came from further
    /// down: scrolling to the next thing you can see beats refusing to move.
    pub fn rendered_line_for(&self, src: u32) -> i32 {
        let map = self.line_map.borrow();
        match map.iter().position(|&l| l >= src) {
            Some(i) => i as i32,
            // Past the end of the map: the end of the document.
            None => map.len().saturating_sub(1) as i32,
        }
    }

    /// Source line that rendered line `line` came from, for the other
    /// direction (#270).
    pub fn source_line_for(&self, line: i32) -> u32 {
        let map = self.line_map.borrow();
        if map.is_empty() {
            return 0;
        }
        let i = (line.max(0) as usize).min(map.len() - 1);
        map[i]
    }

    /// Puts the line that shows source line `src` at the top (#270).
    ///
    /// Sets the adjustment directly instead of calling `scroll_to_iter`: that
    /// one can defer to an idle handler, and a scroll that lands later lands
    /// after the latch that stops the two sides from pushing each other has
    /// already been dropped.
    pub fn scroll_to_source_line(&self, src: u32) {
        let line = self.rendered_line_for(src);
        let Some(iter) = self.buffer.iter_at_line(line) else {
            return;
        };
        let (y, _) = self.view.line_yrange(&iter);
        // Where that line sits right now, measured from the top of the
        // widget: adding it to the current value brings it to the top, and it
        // is the one sum that does not have to know about margins.
        let (_, wy) = self
            .view
            .buffer_to_window_coords(gtk4::TextWindowType::Widget, 0, y);
        let adj = self.widget.vadjustment();
        let techo = (adj.upper() - adj.page_size()).max(adj.lower());
        adj.set_value((adj.value() + wy as f64).clamp(adj.lower(), techo));
    }

    /// Source line of whatever is showing at the top (#270).
    pub fn top_source_line(&self) -> u32 {
        let rect = self.view.visible_rect();
        let (iter, _) = self.view.line_at_y(rect.y());
        self.source_line_for(iter.line())
    }

    /// Shows another document from its beginning.
    ///
    /// `update` keeps the view where it is, which is what a refresh while
    /// typing needs and the wrong thing when the panel starts showing a
    /// different document: opening a file or changing tab has to land at the
    /// top, as a whole-buffer replace used to do by accident.
    pub fn show_new_document(&self, markdown: &str) {
        self.update(markdown);
        // 0 is inside the range whatever the new height turns out to be, so
        // this needs no validated layout.
        self.widget.vadjustment().set_value(0.0);
    }

    /// Leaves `text` in the buffer, touching only the lines that differ from
    /// what is already there.
    fn replace_changed_lines(&self, text: &str) {
        let old = self
            .buffer
            .text(&self.buffer.start_iter(), &self.buffer.end_iter(), true)
            .to_string();
        if old == text {
            return;
        }
        // Lines keep their '\n', so joining a slice of them gives the exact
        // text to insert.
        let old_lines: Vec<&str> = old.split_inclusive('\n').collect();
        let new_lines: Vec<&str> = text.split_inclusive('\n').collect();
        let starts = line_start_offsets(&old_lines);
        let mut ranges = changed_line_ranges(&old_lines, &new_lines);
        if ranges.len() * old.len() > MAX_COPY_BYTES {
            let (first, last) = (ranges[0], ranges[ranges.len() - 1]);
            ranges = vec![(first.0, last.1, first.2, last.3)];
        }
        // Bottom to top, so the offsets of the remaining ranges stay valid.
        for (start, end, new_start, new_end) in ranges.into_iter().rev() {
            let mut from = self.buffer.iter_at_offset(starts[start]);
            let mut to = self.buffer.iter_at_offset(starts[end]);
            self.buffer.delete(&mut from, &mut to);
            self.buffer
                .insert(&mut from, &new_lines[new_start..new_end].concat());
        }
    }

    pub fn set_font_size(&self, size: i32) {
        // Escala relativa al tamaño base del tema.
        self.view
            .set_pixels_above_lines((size as f32 * 0.4).round() as i32);
    }
}

thread_local! {
    /// Provider CSS único del preview: pinta su fondo y su texto base con el
    /// tema. Uno por panel se iría acumulando en el display, el mismo error
    /// que ya se arregló con el CSS del editor (D9); como aquel, se registra
    /// una vez y se recarga entero cuando cambia el tema.
    static PREVIEW_CSS: std::cell::RefCell<Option<gtk4::CssProvider>> =
        const { std::cell::RefCell::new(None) };
}

/// Recarga la hoja del preview con `css`. El provider se crea e instala en el
/// display la primera vez que se usa.
fn cargar_css_preview(css: &str) {
    PREVIEW_CSS.with(|slot| {
        let mut slot = slot.borrow_mut();
        let provider = slot.get_or_insert_with(|| {
            let provider = gtk4::CssProvider::new();
            if let Some(display) = gtk4::gdk::Display::default() {
                gtk4::style_context_add_provider_for_display(
                    &display,
                    &provider,
                    gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
                );
            }
            provider
        });
        provider.load_from_string(css);
    });
}

/// Resuelve el tema activo y lo aplica a los tags y al fondo del widget.
fn aplicar_tema(tags: &gtk4::TextTagTable, dark: bool) {
    let tema = crate::tema::tema_activo(dark);
    apply_theme_to(tags, &tema);

    // El fondo y el texto base los pinta el CSS, no los tags. En modo `auto`
    // no se impone nada (igual que `apply_scheme` del editor en #297/#298):
    // manda el tema GTK, y así editor y preview no discrepan por el otro lado.
    let ajustes = gio::Settings::new("io.github.gnacho.Scribe");
    let css = if ajustes.string("theme") != "auto" {
        format!(
            "textview.scribe-preview {{ background-color: {}; color: {}; }}",
            tema.fondo, tema.primer_plano
        )
    } else {
        String::new()
    };
    cargar_css_preview(&css);
}

/// Mapea los campos del tema a los tags del preview. El editor hace lo mismo
/// en `Editor::apply_theme`; aquí solo están los tags que el preview emite.
fn apply_theme_to(tags: &gtk4::TextTagTable, tema: &crate::tema::Tema) {
    let set = |name: &str, fg: Option<&str>| {
        if let Some(tag) = tags.lookup(name) {
            tag.set_foreground(fg);
        }
    };

    for nivel in ["h1", "h2", "h3", "h4", "h5", "h6"] {
        set(nivel, Some(&tema.encabezado));
    }
    set("link", Some(&tema.acento));
    set("quote", Some(&tema.cita));
    set("dim", Some(&tema.atenuado));
    set("code", Some(&tema.codigo));
    set("codeblock", Some(&tema.bloque_codigo));

    // Relleno suave del código en línea y de los bloques, con la alfa del
    // tema (el editor lo dibuja como adorno; aquí va como fondo del tag).
    let relleno = crate::tema::Tema::rgba(&tema.bloque, tema.bloque_alfa);
    if let Some(tag) = tags.lookup("code") {
        tag.set_background_rgba(Some(&relleno));
    }
    if let Some(tag) = tags.lookup("codeblock") {
        tag.set_background_rgba(Some(&relleno));
    }
}

#[cfg(test)]
mod tests {
    use super::render;

    fn etiquetas(texto: &str) -> Vec<&'static str> {
        render(texto).1.into_iter().map(|(_, _, tag)| tag).collect()
    }

    // #200: un `-` o un `=` suelto debajo de un párrafo no es una cabecera, y
    // el panel tiene que enseñar lo mismo que el editor.
    #[test]
    fn un_subrayado_de_un_caracter_no_se_pinta_como_cabecera() {
        for texto in ["Frase\n-\n", "Frase\n- \n", "Frase\n=\n"] {
            let tags = etiquetas(texto);
            assert!(
                !tags.iter().any(|t| t.starts_with('h')),
                "{texto:?} sin cabecera, tags: {tags:?}"
            );
        }
        assert_eq!(render("Frase\n-\n").0, "Frase\n-\n");
        assert_eq!(render("Frase\n=\n").0, "Frase\n=\n");
    }

    #[test]
    fn un_subrayado_largo_sigue_siendo_cabecera() {
        let tags = etiquetas("Frase\n---\n");
        assert!(tags.contains(&"h2"), "tags: {tags:?}");
        let tags = etiquetas("Frase\n===\n");
        assert!(tags.contains(&"h1"), "tags: {tags:?}");
    }

    // #208: el BOM inicial no debe dejar la primera cabecera como párrafo.
    #[test]
    fn una_cabecera_tras_el_bom_sigue_siendo_cabecera() {
        let tags = etiquetas("\u{feff}# Título\n");
        assert!(tags.contains(&"h1"), "tags: {tags:?}");
        // Y el BOM no se cuela en el texto pintado.
        assert_eq!(render("\u{feff}# Título\n").0, "Título\n");
    }
}

#[cfg(test)]
mod tests_line_map {
    use super::render;

    /// `(línea renderizada, texto de esa línea, línea de la fuente)`, que es
    /// lo que hace falta leer para juzgar el mapa de un vistazo.
    fn mapa(fuente: &str) -> Vec<(usize, String, u32)> {
        let (texto, _, mapa) = render(fuente);
        texto
            .split('\n')
            .enumerate()
            .map(|(i, linea)| (i, linea.to_string(), mapa.get(i).copied().unwrap_or(0)))
            .collect()
    }

    // #270: las dos caras no comparten número de líneas, que es justo lo que
    // impide sincronizar el scroll por proporción.
    #[test]
    fn el_mapa_senala_la_linea_de_la_fuente_de_cada_linea_renderizada() {
        // Las líneas en blanco de la fuente no salen en el renderizado, así
        // que el tercer párrafo está en la línea 4 de la fuente y en la 2 de
        // lo que se ve.
        let fuente = "Uno\n\nDos\n\nTres\n";
        let m = mapa(fuente);
        assert_eq!(m[0].1, "Uno");
        assert_eq!(m[0].2, 0);
        assert_eq!(m[1].1, "Dos");
        assert_eq!(m[1].2, 2, "«Dos» está en la línea 2 de la fuente");
        assert_eq!(m[2].1, "Tres");
        assert_eq!(m[2].2, 4, "y «Tres» en la 4: el desfase ya es de dos");
    }

    #[test]
    fn una_cabecera_con_subrayado_apunta_a_donde_empieza_la_cabecera() {
        // El subrayado desaparece al renderizar: las dos líneas de la fuente
        // se vuelven una sola, y la que queda es la de arriba.
        let (_, _, m) = render("Titulo\n======\n\nCuerpo\n");
        assert_eq!(m[0], 0, "el título sale de su primera línea");
        assert_eq!(
            m[1], 3,
            "y la línea siguiente de lo que se ve ya es el cuerpo, tres \
             líneas más abajo en la fuente"
        );
    }

    #[test]
    fn una_lista_mantiene_una_linea_por_punto() {
        // Los marcadores se los come el renderizado, pero el número de líneas
        // no cambia: aquí el mapa es la identidad y sirve de control.
        let (_, _, m) = render("- uno\n- dos\n- tres\n");
        assert_eq!(&m[..3], &[0, 1, 2]);
    }

    #[test]
    fn un_bloque_de_codigo_conserva_sus_lineas_descontando_las_vallas() {
        let (_, _, m) = render("Antes\n\n```\nuna\ndos\n```\n\nDespues\n");
        // La valla de apertura no se ve, así que la primera línea del bloque
        // que se ve es «una», que en la fuente está en la 3.
        assert!(
            m.contains(&3) && m.contains(&4),
            "las dos líneas del código apuntan a sus líneas de la fuente; \
             mapa: {m:?}"
        );
        assert!(
            m.iter().any(|&l| l >= 7),
            "y lo que va después de la valla apunta más abajo; mapa: {m:?}"
        );
    }

    #[test]
    fn el_mapa_cubre_todas_las_lineas_del_texto_y_nunca_retrocede() {
        // Dos invariantes de los que depende la búsqueda del panel: hay una
        // entrada por línea, y están ordenadas. Si el mapa retrocediera,
        // seguir el scroll daría saltos hacia atrás.
        let fuente = "# T\n\nParrafo con *algo*.\n\n- a\n- b\n\n> cita\n\n| x | y |\n|---|---|\n| 1 | 2 |\n\nFin\n";
        let (texto, _, m) = render(fuente);
        assert_eq!(
            m.len(),
            texto.split('\n').count(),
            "una entrada por línea del renderizado"
        );
        assert!(
            m.windows(2).all(|w| w[0] <= w[1]),
            "el mapa no retrocede: {m:?}"
        );
        assert!(
            m.iter().all(|&l| (l as usize) < fuente.split('\n').count()),
            "ninguna entrada apunta fuera de la fuente: {m:?}"
        );
    }

    #[test]
    fn un_documento_vacio_tiene_mapa_de_una_linea() {
        // Quien consulte el mapa no tiene por qué comprobar antes si está
        // vacío.
        let (_, _, m) = render("");
        assert_eq!(m, vec![0]);
    }
}
