//! The beginning of a note as it is read and not as it is written, for the
//! cards of the library: Pango markup, which is what a label draws.
//!
//! A label and not the editor: there is one per note on screen, and the
//! editor brings a buffer, a spelling checker and its images with it.

use gtk4::glib;
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TextMergeStream};

/// What fits in a card, with some to spare: the card cuts what is left over.
const MAX_CHARS: usize = 360;
const MAX_LINES: usize = 10;
/// How much of a note is read to get that.
const MAX_SOURCE: usize = 4096;

const LINK: &str = "<span foreground=\"#3584e4\">";

/// The text after the YAML frontmatter.
pub fn body(text: &str) -> &str {
    let mut lines = text.split_inclusive('\n');
    if lines.next().map(str::trim_end) != Some("---") {
        return text;
    }
    let mut at = text.find('\n').map_or(text.len(), |i| i + 1);
    for line in lines {
        at += line.len();
        if matches!(line.trim_end(), "---" | "...") {
            return &text[at..];
        }
    }
    // It was never closed: a rule, and not a frontmatter.
    text
}

#[derive(Default)]
struct Out {
    text: String,
    /// What closes each element that is open, the last one first to go.
    open: Vec<&'static str>,
    chars: usize,
    lines: usize,
    /// Something has been written in this line.
    inked: bool,
    /// What goes before the text of a list item. It waits for the text
    /// because a task changes the bullet for a box.
    bullet: Option<String>,
}

impl Out {
    fn line(&mut self) {
        if self.inked {
            self.text.push('\n');
            self.lines += 1;
            self.inked = false;
        }
    }

    fn start(&mut self, tag: &str, end: &'static str) {
        // The bullet is outside of what is bold or a link.
        self.put("");
        self.text.push_str(tag);
        self.open.push(end);
    }

    fn end(&mut self) {
        self.text.push_str(self.open.pop().unwrap_or(""));
    }

    fn full(&self) -> bool {
        self.chars >= MAX_CHARS || self.lines >= MAX_LINES
    }

    fn put(&mut self, text: &str) {
        if let Some(bullet) = self.bullet.take() {
            self.text.push_str(&bullet);
            self.inked = true;
        }
        let left = MAX_CHARS.saturating_sub(self.chars);
        let clean: String = text
            .chars()
            .filter(|c| !c.is_control() || *c == '\n')
            .take(left)
            .collect();
        self.chars += clean.chars().count();
        self.lines += clean.matches('\n').count();
        self.inked |= !clean.is_empty();
        self.text.push_str(&glib::markup_escape_text(&clean));
    }

    /// Text with `[[links]]` in it, which Markdown knows nothing about.
    fn put_linked(&mut self, mut text: &str) {
        while let Some(at) = text.find("[[") {
            let Some(len) = text[at..].find("]]") else {
                break;
            };
            let inside = &text[at + 2..at + len];
            self.put(&text[..at]);
            self.start(LINK, "</span>");
            self.put(inside.rsplit('|').next().unwrap_or(inside));
            self.end();
            text = &text[at + len + 2..];
        }
        self.put(text);
    }
}

/// The text after its first line, if that line only says the name of the note
/// again, as a heading or as plain text: the card has the name on top already.
fn after_name<'a>(text: &'a str, name: &str) -> &'a str {
    let text = text.trim_start_matches(['\n', '\r']);
    let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
    let said = first
        .trim()
        .trim_matches(['#', '*', '_', ' ', '\t', ':'])
        .to_lowercase();
    if said.is_empty() || said != name.trim().to_lowercase() {
        return text;
    }
    // A heading may also be a line with a row of signs under it.
    let (under, after) = rest.split_once('\n').unwrap_or((rest, ""));
    let under = under.trim();
    let is_rule = |c: char| under.len() > 1 && under.chars().all(|x| x == c);
    if is_rule('=') || is_rule('-') {
        after
    } else {
        rest
    }
}

/// The first lines of the note called `name`, formatted.
pub fn markup(text: &str, name: &str) -> String {
    let source = after_name(body(text), name);
    let mut cut = source.len().min(MAX_SOURCE);
    while !source.is_char_boundary(cut) {
        cut -= 1;
    }
    let options =
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    let mut out = Out::default();
    // Number of the next item of each list, and nothing for the ones with
    // bullets.
    let mut lists: Vec<Option<u64>> = Vec::new();
    let mut in_code = false;
    let mut cells = 0;

    for event in TextMergeStream::new(Parser::new_ext(&source[..cut], options)) {
        match event {
            Event::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    out.line();
                    let size = match level {
                        HeadingLevel::H1 => "130%",
                        HeadingLevel::H2 => "115%",
                        _ => "100%",
                    };
                    out.start(
                        &format!("<span weight=\"bold\" size=\"{size}\">"),
                        "</span>",
                    );
                }
                Tag::BlockQuote(_) => {
                    out.line();
                    out.start("<span style=\"italic\" alpha=\"70%\">", "</span>");
                }
                Tag::CodeBlock(kind) => {
                    out.line();
                    in_code = true;
                    // The language is not said: it is not part of the note.
                    let _: CodeBlockKind = kind;
                    out.start("<tt>", "</tt>");
                }
                Tag::List(first) => {
                    lists.push(first);
                    out.open.push("");
                }
                Tag::Item => {
                    out.line();
                    let indent = "    ".repeat(lists.len().saturating_sub(1));
                    out.bullet = Some(match lists.last_mut() {
                        Some(Some(n)) => {
                            *n += 1;
                            format!("{indent}{}. ", *n - 1)
                        }
                        _ => format!("{indent}•  "),
                    });
                    out.open.push("");
                }
                Tag::Emphasis => out.start("<i>", "</i>"),
                Tag::Strong => out.start("<b>", "</b>"),
                Tag::Strikethrough => out.start("<s>", "</s>"),
                Tag::Link { .. } => out.start(LINK, "</span>"),
                // What a picture is about; the picture itself does not fit.
                Tag::Image { .. } => out.start("<i>", "</i>"),
                Tag::TableHead => {
                    out.line();
                    cells = 0;
                    out.start("<b>", "</b>");
                }
                Tag::TableRow => {
                    out.line();
                    cells = 0;
                    out.open.push("");
                }
                Tag::TableCell => {
                    if cells > 0 {
                        out.put("  ·  ");
                    }
                    cells += 1;
                    out.open.push("");
                }
                Tag::Paragraph => {
                    if out.bullet.is_none() {
                        out.line();
                    }
                    out.open.push("");
                }
                _ => out.open.push(""),
            },
            Event::End(end) => {
                match end {
                    pulldown_cmark::TagEnd::List(_) => {
                        lists.pop();
                    }
                    pulldown_cmark::TagEnd::CodeBlock => in_code = false,
                    _ => {}
                }
                out.end();
            }
            Event::Text(text) if in_code => out.put(text.trim_end_matches('\n')),
            Event::Text(text) => out.put_linked(&text),
            Event::Code(code) => {
                out.start("<tt>", "</tt>");
                out.put(&code);
                out.end();
            }
            Event::TaskListMarker(done) => {
                let box_ = if done { "☑  " } else { "☐  " };
                if let Some(bullet) = &mut out.bullet {
                    *bullet = bullet.replace("•  ", box_);
                }
            }
            Event::SoftBreak => out.put(" "),
            Event::HardBreak => out.line(),
            Event::Rule => {
                out.line();
                out.text.push_str("<span alpha=\"40%\">────────</span>");
                out.inked = true;
            }
            _ => {}
        }
        if out.full() {
            break;
        }
    }
    let cut_short = out.full();
    while !out.open.is_empty() {
        out.end();
    }
    let mut text = out.text.trim_end().to_string();
    if cut_short {
        text.push('…');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lo que se vería, y de paso que Pango lo acepta.
    fn visible(source: &str) -> String {
        let m = markup(source, "Título");
        let (_, text, _) =
            gtk4::pango::parse_markup(&m, '\0').unwrap_or_else(|e| panic!("{e}: {m}"));
        text.to_string()
    }

    #[test]
    fn se_lee_formateado_y_sin_marcas() {
        let m = markup("# Título\n\nUna **negrita**, _cursiva_ y `código`.\n\n## Parte\n\n- uno\n- [ ] dos\n- [x] tres\n", "Título");
        assert!(m.contains("<b>negrita</b>"), "{m}");
        assert!(m.contains("<i>cursiva</i>"), "{m}");
        assert!(m.contains("<tt>código</tt>"), "{m}");
        assert_eq!(
            visible("# Título\n\nUna **negrita**.\n\n## Parte\n\n- uno\n- [ ] dos\n- [x] tres\n"),
            "Una negrita.\nParte\n•  uno\n☐  dos\n☑  tres"
        );
    }

    #[test]
    fn los_enlaces_entre_notas_se_ven_por_su_nombre() {
        assert_eq!(visible("Ver [[Plan]] y [[a/b|otra]]."), "Ver Plan y otra.");
        assert_eq!(visible("Sin cerrar [[Plan"), "Sin cerrar [[Plan");
    }

    #[test]
    fn listas_numeradas_tablas_y_citas() {
        assert_eq!(visible("3. a\n4. b\n"), "3. a\n4. b");
        assert_eq!(
            visible("| a | b |\n|---|---|\n| 1 | 2 |\n"),
            "a  ·  b\n1  ·  2"
        );
        assert_eq!(visible("> cita\n\nfuera"), "cita\nfuera");
        assert_eq!(visible("- a\n    - b\n"), "•  a\n    •  b");
    }

    #[test]
    fn el_nombre_no_se_repite_y_otro_encabezado_se_queda() {
        assert_eq!(visible("título\n\nHola"), "Hola");
        assert_eq!(visible("\n## Título \nHola"), "Hola");
        assert_eq!(visible("Título\n===\n\nHola"), "Hola");
        assert_eq!(visible("Título"), "");
        assert_eq!(visible("# Otra cosa\n\nHola"), "Otra cosa\nHola");
        assert_eq!(visible("Título y más\n"), "Título y más");
    }

    #[test]
    fn el_frontmatter_no_sale() {
        assert_eq!(visible("---\ntitle: X\n---\n# Título\n\nHola\n"), "Hola");
        assert_eq!(body("---\nsin cerrar\n"), "---\nsin cerrar\n");
    }

    /// Cortar a medias deja elementos abiertos, y una nota puede traer
    /// cualquier cosa: nada de eso puede dar un marcado que Pango rechace.
    #[test]
    fn el_marcado_siempre_es_valido() {
        let largo = format!("**{}**", "palabra ".repeat(200));
        for source in [
            largo.as_str(),
            "a & b < c > d \"e\"",
            "<div>html</div>\n\n<b>x",
            "`<tt>` **[[a&b]]**",
            "con \0 nulo \u{1} y control",
            "> - **a\n>   - b",
            "```\n<x>\n```",
            "![foto](a.png) [e](u)",
            "",
        ] {
            let text = visible(source);
            assert!(text.chars().count() <= MAX_CHARS + 20);
        }
        assert!(visible(&largo).ends_with('…'));
        let eñes = "ñ".repeat(MAX_SOURCE);
        assert!(!visible(&format!("a{eñes}")).is_empty());
    }
}
