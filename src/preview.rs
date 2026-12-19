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
}

impl Doc {
    fn push(&mut self, s: &str) {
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

pub(crate) fn render(markdown: &str) -> (String, Vec<(i32, i32, &'static str)>) {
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

    for (event, range) in Parser::new_ext(markdown, opts).into_offset_iter() {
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

    (std::mem::take(&mut d.text), std::mem::take(&mut d.spans))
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

        let scrolled = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .child(&view)
            .build();

        let panel = Self {
            widget: scrolled,
            view,
            buffer,
            tags,
        };
        panel.apply_theme();

        // Los colores de un GtkTextTag son fijos, así que hay que repintarlos
        // cuando el usuario cambia entre claro y oscuro.
        let tags_clone = panel.tags.clone();
        adw::StyleManager::default().connect_dark_notify(move |sm| {
            apply_theme_to(&tags_clone, sm.is_dark());
        });

        panel
    }

    fn apply_theme(&self) {
        apply_theme_to(&self.tags, adw::StyleManager::default().is_dark());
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
        let (text, spans) = render(markdown);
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

fn apply_theme_to(tags: &gtk4::TextTagTable, dark: bool) {
    let set = |name: &str, fg: Option<&str>, bg: Option<&str>| {
        if let Some(tag) = tags.lookup(name) {
            tag.set_foreground(fg);
            tag.set_background(bg);
        }
    };

    if dark {
        set("code", Some("#f6c177"), Some("#3a3a3a"));
        set("codeblock", None, Some("#2c2c2c"));
        set("quote", Some("#b5b5b5"), None);
        set("link", Some("#78aeed"), None);
        set("dim", Some("#9a9a9a"), None);
    } else {
        set("code", Some("#a04000"), Some("#f2f0ef"));
        set("codeblock", None, Some("#f6f5f4"));
        set("quote", Some("#5e5c64"), None);
        set("link", Some("#1c71d8"), None);
        set("dim", Some("#77767b"), None);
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
