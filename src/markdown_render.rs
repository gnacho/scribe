//! Analiza Markdown y decide cómo debe *verse* mientras se edita.
//!
//! Devuelve dos cosas y ninguna toca GTK, así que todo esto se prueba sin
//! display y se puede reutilizar fuera de Scribe:
//!
//! - **Tramos** ([`Span`]): rangos en bytes con el nombre del `GtkTextTag` que
//!   les corresponde. Los tramos de tipo [`SpanKind::Marker`] son las marcas del
//!   Markdown (`**`, `#`, backticks, la URL de un enlace); su visibilidad la
//!   decide el editor según la preferencia del usuario y la salud del GTK del
//!   sistema (véase `settings::gtk_hides_invisible_safely`).
//! - **Adornos** ([`Ornament`]): elementos que no se pueden expresar con un tag
//!   porque hay que *dibujarlos* — viñetas, casillas, reglas, la barra de las
//!   citas y la caja de los bloques de código. Van referidos a número de línea
//!   para que el widget solo tenga que preguntar por su geometría.
//!
//! Las marcas que un adorno sustituye se marcan como [`SpanKind::Replaced`]:
//! no deben revelarse nunca al pasar el cursor, porque hacerlo movería el
//! texto de sitio en cada línea. Con la mitigación de GNOME/gtk#8346 activa
//! no se ocultan: en los modos WYSIWYG se encogen (tag `syn_shrink`) y en
//! «Atenuar» se atenúan como cualquier otra marca.

use crate::settings::MarkupVisibility;
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, LinkType, Options, Parser, Tag, TagEnd};
use std::borrow::Cow;

/// Por encima de este tamaño se deja de decorar en vivo, para no bloquear la UI.
pub const MAX_LIVE_BYTES: usize = 400_000;

/// Alto (px) del hueco que el tag `imagegap` reserva bajo la línea de una
/// imagen en bloque; ahí el widget pinta la textura. Única fuente: lo usan el
/// tag (editor.rs) y el pintado (markdown_view.rs).
pub const IMAGE_GAP_HEIGHT: i32 = 150;

/// Alto (px) del hueco que el tag `youtubegap` reserva bajo la línea de una
/// tarjeta de YouTube. Más alto que el de las imágenes porque la tarjeta va en
/// 16:9 (la miniatura de YouTube lo es).
pub const YOUTUBE_GAP_HEIGHT: i32 = 260;

/// Tope duro (px) del alto de una imagen con tamaño pedido: por encima se
/// recorta la escala para no romper el desplazamiento del documento. El tope
/// por defecto, sin tamaño pedido, sigue siendo el del hueco (144 px).
pub const IMAGE_MAX_REQUESTED_HEIGHT: f32 = 900.0;

/// Alineación horizontal de una imagen en bloque dentro de la columna.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImageAlign {
    Left,
    #[default]
    Center,
    Right,
}

impl ImageAlign {
    pub fn as_str(self) -> &'static str {
        match self {
            ImageAlign::Left => "left",
            ImageAlign::Center => "center",
            ImageAlign::Right => "right",
        }
    }

    /// La alineación escrita en el alt (`left`, `center`, `right`).
    pub fn from_token(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "left" => Some(ImageAlign::Left),
            "center" | "centre" => Some(ImageAlign::Center),
            "right" => Some(ImageAlign::Right),
            _ => None,
        }
    }
}

/// Tamaño y alineación pedidos en el texto alternativo de una imagen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ImageOptions {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub align: ImageAlign,
}

impl ImageOptions {
    pub fn is_default(self) -> bool {
        self.width.is_none() && self.height.is_none() && self.align == ImageAlign::default()
    }
}

/// Separa del texto alternativo las opciones escritas al final, tras una barra
/// vertical: `foto|480`, `foto|480x320` y `foto|center`, hasta dos partes y en
/// cualquier orden. Es la forma que usa Obsidian, así que otros visores o bien
/// la entienden o bien enseñan la imagen a su tamaño natural sin romperse.
///
/// Devuelve el alt visible (sin las opciones) y las opciones. Un `|` que no
/// cierre con un número o una alineación se queda en el alt.
pub fn parse_alt_options(alt: &str) -> (String, ImageOptions) {
    let mut out = ImageOptions::default();
    let mut rest = alt;
    for _ in 0..2 {
        let (head, part) = match rest.rsplit_once('|') {
            Some(pair) => pair,
            None => break,
        };
        let token = part.trim();
        if out.width.is_none() {
            if let Some((w, h)) = parse_size_token(token) {
                out.width = Some(w);
                out.height = h;
                rest = head;
                continue;
            }
        }
        if out.align == ImageAlign::default() {
            if let Some(align) = ImageAlign::from_token(token) {
                out.align = align;
                rest = head;
                continue;
            }
        }
        break;
    }
    (rest.trim_end().to_string(), out)
}

/// `480` o `480x320` (también `480 x 320`). Cero se descarta: no es un ancho.
fn parse_size_token(token: &str) -> Option<(u32, Option<u32>)> {
    let (w, h) = match token.split_once(['x', 'X']) {
        Some((w, h)) => (w.trim(), Some(h.trim())),
        None => (token, None),
    };
    if w.is_empty() || !w.chars().all(|c| c.is_ascii_digit()) || w.len() > 5 {
        return None;
    }
    let width: u32 = w.parse().ok()?;
    if width == 0 {
        return None;
    }
    let height = match h {
        Some(h) => {
            if h.is_empty() || !h.chars().all(|c| c.is_ascii_digit()) || h.len() > 5 {
                return None;
            }
            let value: u32 = h.parse().ok()?;
            (value > 0).then_some(value)
        }
        None => None,
    };
    Some((width, height))
}

/// Escribe las opciones en el texto alternativo. `None` en un campo lo deja
/// como está, así que `with_alt_options(alt, None, None)` conserva las
/// actuales y sirve para recomponer.
pub fn with_alt_options(
    alt: &str,
    width: Option<Option<u32>>,
    align: Option<ImageAlign>,
) -> String {
    let (base, mut current) = parse_alt_options(alt);
    if let Some(width) = width {
        current.width = width.filter(|w| *w > 0);
        if current.width.is_none() {
            current.height = None;
        }
    }
    if let Some(align) = align {
        current.align = align;
    }
    let mut out = base;
    if let Some(w) = current.width {
        out.push('|');
        out.push_str(&w.to_string());
        if let Some(h) = current.height {
            out.push('x');
            out.push_str(&h.to_string());
        }
    }
    if current.align != ImageAlign::default() {
        out.push('|');
        out.push_str(current.align.as_str());
    }
    out
}

/// Reescribe el alt de la imagen en bloque que ocupa una línea entera,
/// conservando el destino y el título tal cual. Devuelve la línea nueva, o
/// `None` si la línea no es una imagen en bloque.
pub fn rewrite_image_alt(
    line: &str,
    width: Option<Option<u32>>,
    align: Option<ImageAlign>,
) -> Option<String> {
    let body = line.trim_end();
    let src = body.trim_start();
    let indent = &body[..body.len() - src.len()];
    if !src.starts_with("![") {
        return None;
    }
    let close = src.find(']')?;
    let rest = &src[close..];
    if !rest.starts_with("](") {
        return None;
    }
    let alt = &src[2..close];
    let nuevo = with_alt_options(alt, width, align);
    Some(format!("{indent}![{nuevo}{rest}"))
}

/// Relleno vertical interior de una fila pintada del lienzo de tabla, en
/// píxeles. El editor lo suma al alto del hueco de cada fila colapsada.
pub const CANVAS_ROW_PAD: f32 = 6.0;
/// Relleno horizontal interior de una celda pintada del lienzo, en píxeles.
pub const CANVAS_CELL_PAD: f32 = 7.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpanKind {
    /// Estilo permanente: negrita, cabecera, color…
    Style,
    /// Marca de Markdown. Su visibilidad la decide el usuario (y, de momento,
    /// la mitigación de GNOME/gtk#8346: véase `settings::gtk_hides_invisible_safely`).
    Marker,
    /// Marca sustituida por un adorno dibujado. No se revela con el cursor;
    /// se encoge, se oculta o se atenúa según la preferencia del usuario y
    /// `settings::gtk_hides_invisible_safely` (véase `decorate` en editor.rs).
    Replaced,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub tag: &'static str,
    pub kind: SpanKind,
    /// Rango del elemento inline que la marca delimita (`**` de una negrita:
    /// de la apertura al cierre, bytes). Lo rellena `mark_delims`; en el resto
    /// de spans vale (0, 0). La visibilidad por elemento (#117) compara el
    /// cursor contra este rango, no contra la línea.
    pub elemento: (usize, usize),
}

impl Span {
    /// Parte de la superficie pública del módulo: la usa quien reutilice el
    /// analizador sin replicar la distinción entre marca y sustitución.
    #[allow(dead_code)]
    pub fn is_syntax(&self) -> bool {
        matches!(self.kind, SpanKind::Marker | SpanKind::Replaced)
    }
}

/// Relleno de una celda de tabla: avance extra que hay que añadir tras el
/// carácter ancla (el `|` que precede a la celda) para que su contenido caiga
/// en la columna canónica que marca la fila delimitadora.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TablePad {
    /// Byte del carácter ancla. El editor lo convierte a offset de carácter y
    /// aplica ahí el avance extra con `letter-spacing`.
    pub offset: usize,
    /// Avance extra, en celdas de carácter. Nunca negativo (si el contenido no
    /// cabe en su columna, se deja desbordar en vez de encogerlo).
    pub cells: f32,
}

/// Unidades Pango (1024 = 1 px) de `letter-spacing` que desplazan `cells`
/// celdas de `advance` píxeles.
///
/// GTK solo aplica **la mitad** del desplazamiento pedido cuando el tag cae en
/// el primer carácter de su línea, así que el relleno cuya ancla abre la fila
/// (el `|` inicial de la celda 0) se compensa doblando las unidades. El resto
/// de anclas desplazan lo pedido. Regla medida con `letter-spacing` de 10 px
/// sobre Monoespaciada: el texto siguiente avanza 5 px con el ancla en el
/// primer carácter y 10 px con el ancla en cualquier otra posición, con
/// independencia de la escala y del color del tag (fijada en
/// `el_relleno_del_ancla_que_abre_la_fila_se_dobla`).
pub fn pad_units(cells: f32, advance: f32, opens_line: bool) -> i32 {
    let factor = if opens_line { 2.0 } else { 1.0 };
    (cells as f64 * advance as f64 * factor * 1024.0).round() as i32
}

/// Elemento que hay que pintar a mano. Las líneas son lógicas y empiezan en 0.
///
/// No es `Copy`: algunos adornos llevan texto (la ruta de una imagen).
#[derive(Debug, Clone, PartialEq)]
pub enum Ornament {
    /// Viñeta de lista sin ordenar. `depth` empieza en 1.
    Bullet { line: usize, depth: usize },
    /// Casilla de tarea.
    Checkbox { line: usize, checked: bool },
    /// Regla horizontal (`---`), en una línea que queda vacía a propósito.
    Rule { line: usize },
    /// Barra vertical de cita, de `first` a `last` inclusive.
    Quote { first: usize, last: usize },
    /// Caja de fondo de un bloque de código, de `first` a `last` inclusive.
    CodeBlock { first: usize, last: usize },
    /// Caja de fondo de una tabla, de `first` a `last` inclusive.
    Table { first: usize, last: usize },
    /// Línea que separa la cabecera de una tabla del resto. Ocupa el hueco
    /// que deja la fila de guiones del fuente, que se encoge.
    TableRule { line: usize },
    /// Salto de línea dentro de una celda de tabla, producido por `<br>`.
    /// `offset` es el byte donde iba el `<br>` (ya encogido); el widget dibuja
    /// en su sitio un glifo de retorno. Fuera de tablas no se genera: ahí el
    /// `<br>` se deja con su tag `html` como hasta ahora.
    Break { offset: usize },
    /// Rejilla de una tabla: las fronteras verticales salen de la fila
    /// delimitadora del fuente, no de la posición de los `|` de cada fila
    /// (que depende del relleno). El widget dibuja una línea continua en cada
    /// frontera y el editor recoloca el contenido de las celdas con `pads`
    /// para que caiga en su columna.
    ///
    /// No se emite cuando ninguna fila de contenido cabe en la geometría del
    /// delimitador (celdas de prosa con `|---|` triviales): la tabla no es
    /// dibujable como rejilla y queda como bloque fluido.
    TableGrid {
        /// Primera y última línea lógica de la tabla.
        first: usize,
        last: usize,
        /// Línea de la fila delimitadora: origen de la geometría en X (sus
        /// offsets son las posiciones canónicas de las columnas).
        anchor: usize,
        /// Fronteras verticales, en celdas de carácter desde el inicio de la
        /// fila delimitadora.
        bounds: Vec<usize>,
        /// Rellenos de celda, en orden de lectura.
        pads: Vec<TablePad>,
    },
    /// Tabla cuyas celdas no caben en la geometría del delimitador (prosa
    /// larga con `|---|` triviales): en vez de la rejilla alineada al fuente
    /// se pinta como lienzo, con una fila fuente colapsada por fila pintada y
    /// el texto de cada celda envuelto dentro de su columna. La primera fila
    /// es la cabecera (negrita y filete). La geometría en celdas la calcula
    /// `canvas_layout` en el editor y en la vista con las mismas entradas.
    ///
    /// A table with a `TableGrid` gets one too, with the same `anchor`: the
    /// editor keeps the grid while it fits the text column and the canvas when
    /// it does not.
    TableCanvas {
        /// Primera y última línea lógica de la tabla.
        first: usize,
        last: usize,
        /// Línea de la fila delimitadora: también colapsa (su geometría la
        /// pinta el lienzo).
        anchor: usize,
        /// Por columna: alineación y peso (ancho del delimitador, en celdas).
        columns: Vec<(Align, usize)>,
        /// Filas de contenido, con la línea fuente de cada una.
        rows: Vec<CanvasRow>,
    },
    /// Filete fino bajo un título H1/H2, estilo GitHub. Aditivo: no sustituye
    /// ninguna marca.
    HeadingRule { line: usize },
    /// Imagen local que es el único contenido de su línea: se pinta en el
    /// hueco que reserva el span `imagegap` bajo esa línea. Aditiva: la marca
    /// `![alt](src)` sigue visible y editable en todos los modos.
    Image {
        line: usize,
        dest: String,
        /// Texto alternativo sin las opciones de tamaño y alineación.
        alt: String,
        /// Tamaño y alineación pedidos en el alt (`![foto|480|right](x)`).
        options: ImageOptions,
        /// What to draw instead of `[ imagen: … ]` when the image does not
        /// load. The editor sets it when it resolves `dest`.
        missing_text: Option<String>,
    },
    /// Referencia a un vídeo de YouTube que es el único contenido de su línea
    /// (enlace de markdown, URL suelta o `<iframe>`): se pinta como tarjeta con
    /// la miniatura del vídeo en el hueco que reserva el span `youtubegap`.
    /// Aditiva: el enlace sigue visible y editable en todos los modos.
    Youtube {
        line: usize,
        /// URL del vídeo tal y como aparece en el documento (así se conserva,
        /// por ejemplo, el minuto de inicio). Si el documento solo traía la
        /// miniatura, es la URL canónica del vídeo.
        url: String,
        /// Id del vídeo (11 caracteres).
        id: String,
    },
}

/// Familia de un adorno, según cómo convive con el texto del buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrnamentFamily {
    /// Se pinta siempre: convive con el texto sin taparlo (cajas, barras).
    Ambient,
    /// Sustituye a una marca del fuente (`- `, `[ ]`, `---`, pipes…). Solo se
    /// pinta cuando la marca está oculta o encogida; si la marca se ve, el
    /// adorno la duplicaría.
    Substitute,
    /// No sustituye nada (filete de título, imagen): se pinta en todos los
    /// modos sin riesgo de duplicar.
    Additive,
}

impl Ornament {
    /// Familia a la que pertenece el adorno; decide en qué modos se pinta.
    pub fn family(&self) -> OrnamentFamily {
        match self {
            Ornament::CodeBlock { .. } | Ornament::Table { .. } | Ornament::Quote { .. } => {
                OrnamentFamily::Ambient
            }
            Ornament::Bullet { .. }
            | Ornament::Checkbox { .. }
            | Ornament::Rule { .. }
            | Ornament::TableRule { .. }
            | Ornament::Break { .. }
            | Ornament::TableGrid { .. } => OrnamentFamily::Substitute,
            Ornament::TableCanvas { .. } => OrnamentFamily::Substitute,
            Ornament::HeadingRule { .. } | Ornament::Image { .. } | Ornament::Youtube { .. } => {
                OrnamentFamily::Additive
            }
        }
    }
}

/// Devuelve los adornos a pintar según la visibilidad elegida por el usuario.
/// `Dim` = vista cruda atenuada: solo ambientales y aditivos. `Hidden`/`Focus`
/// = WYSIWYG (hoy con marcas encogidas, no ocultas, por GNOME/gtk#8346): todos.
pub fn ornaments_for(ornaments: &[Ornament], vis: MarkupVisibility) -> Vec<Ornament> {
    ornaments
        .iter()
        .filter(|o| match o.family() {
            OrnamentFamily::Ambient | OrnamentFamily::Additive => true,
            OrnamentFamily::Substitute => vis != MarkupVisibility::Dim,
        })
        .cloned()
        .collect()
}

/// Imagen detectada en el fuente. Los offsets son en bytes; `line` es la
/// línea lógica (empieza en 0) que la contiene.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageRef {
    pub line: usize,
    pub start: usize,
    pub end: usize,
    pub dest: String,
    /// Texto alternativo sin las opciones de tamaño y alineación.
    pub alt: String,
    /// Tamaño y alineación pedidos en el alt.
    pub options: ImageOptions,
}

/// Valla de código (``` o ~~~) que abre un bloque y nunca se cierra.
/// CommonMark trata todo lo que sigue como un único bloque de código, así que
/// el autor no ve sus secciones. `line` es 1-based (para mostrar al usuario);
/// `offset` es el byte donde empieza la valla de apertura.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnclosedFence {
    pub line: usize,
    pub offset: usize,
}

/// Enlace detectado en el fuente. `start`/`end` son offsets en bytes y cubren
/// el constructo entero tal y como aparece en el texto (`[texto](destino)`
/// incluidos los corchetes, o la URL y sus ángulos en un autolink). `dest` es
/// el destino ya resuelto por pulldown-cmark.
#[derive(Debug, Clone, PartialEq)]
pub struct LinkRef {
    pub start: usize,
    pub end: usize,
    pub dest: String,
}

/// Enlace de [`Analysis::links`] cuyo rango contiene `offset`.
pub fn link_at(links: &[LinkRef], offset: usize) -> Option<&LinkRef> {
    links.iter().find(|l| offset >= l.start && offset < l.end)
}

/// ¿Es un destino que la app puede abrir en el navegador? Solo http(s) y
/// mailto: un documento no debe poder lanzar `file:`, `javascript:` ni nada con
/// espacios o caracteres de control.
pub fn is_openable_link(dest: &str) -> bool {
    let dest = dest.trim();
    if dest.is_empty() || dest.chars().any(|c| c.is_control() || c == ' ') {
        return false;
    }
    let lower = dest.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")
}

/// Id de vídeo de YouTube si `url` apunta a un vídeo o a su miniatura: enlaces
/// `youtu.be/ID`, `youtube.com/watch?v=ID`, `/embed/ID`, `/shorts/ID`, `/live/ID`
/// y las miniaturas de `i.ytimg.com` e `img.youtube.com`. En otro caso, `None`.
pub fn youtube_video_id(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let (host, tail) = match rest.find(['/', '?', '#']) {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let host = host
        .strip_prefix("www.")
        .unwrap_or(host)
        .to_ascii_lowercase();
    let path = tail.split(['?', '#']).next().unwrap_or("");
    let query = tail
        .split_once('?')
        .map(|(_, q)| q.split('#').next().unwrap_or(""))
        .unwrap_or("");
    let id = match host.as_str() {
        "youtu.be" => path.trim_start_matches('/').split('/').next().unwrap_or(""),
        "youtube.com" | "m.youtube.com" | "music.youtube.com" | "youtube-nocookie.com" => {
            let mut segmentos = path.trim_start_matches('/').split('/');
            match segmentos.next().unwrap_or("") {
                "watch" => query_param(query, "v").unwrap_or(""),
                "embed" | "shorts" | "v" | "live" => segmentos.next().unwrap_or(""),
                _ => "",
            }
        }
        "i.ytimg.com" | "img.youtube.com" => {
            let mut segmentos = path.trim_start_matches('/').split('/');
            match (
                segmentos.next().unwrap_or(""),
                segmentos.next().unwrap_or(""),
            ) {
                ("vi", id) => id,
                _ => "",
            }
        }
        _ => "",
    };
    if is_video_id(id) {
        Some(id.to_string())
    } else {
        None
    }
}

/// Un id de vídeo de YouTube son 11 caracteres de `[A-Za-z0-9_-]`. La
/// validación descarta además los marcadores de plantilla de la documentación
/// de ejemplo (`YOUTUBE_VIDEO_ID_HERE`), que no son vídeos reales.
fn is_video_id(id: &str) -> bool {
    id.len() == 11
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Valor de un parámetro de query (`v=ID` en `watch?v=ID&t=30`).
fn query_param<'a>(query: &'a str, name: &str) -> Option<&'a str> {
    query.split('&').find_map(|par| {
        let (clave, valor) = par.split_once('=')?;
        (clave == name).then_some(valor)
    })
}

/// URL de la miniatura de un vídeo (calidad media, ya en 16:9).
pub fn youtube_thumbnail(id: &str) -> String {
    format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")
}

/// URL canónica de un vídeo, para cuando el documento solo traía la miniatura.
pub fn youtube_watch_url(id: &str) -> String {
    format!("https://www.youtube.com/watch?v={id}")
}

/// Id de vídeo del `src` de un `<iframe>` de YouTube. `None` si el fragmento no
/// es un iframe o no apunta a YouTube.
fn iframe_video_id(html: &str) -> Option<String> {
    let trimmed = html.trim_start();
    if !trimmed.to_ascii_lowercase().starts_with("<iframe") {
        return None;
    }
    trimmed.split_ascii_whitespace().find_map(|token| {
        let (clave, valor) = token.split_once('=')?;
        if !clave.eq_ignore_ascii_case("src") {
            return None;
        }
        youtube_video_id(valor.trim_matches(['"', '\'', '>']))
    })
}

/// ¿La línea que contiene `start..end` está ocupada solo por ese rango (aparte
/// de espacios)?
fn alone_in_line(text: &str, start: usize, end: usize) -> bool {
    let line_start = text[..start].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let line_end = text[end..]
        .find('\n')
        .map(|i| end + i)
        .unwrap_or(text.len());
    text[line_start..start].trim().is_empty() && text[end..line_end].trim().is_empty()
}

/// Tramo de estilo del hueco que un adorno reserva bajo su línea: cubre la
/// línea entera, porque es el tag el que añade el alto.
fn gap_span(text: &str, start: usize, tag: &'static str) -> Span {
    let line_start = text[..start].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let line_end = text[start..]
        .find('\n')
        .map(|i| start + i)
        .unwrap_or(text.len());
    style(line_start, trim_nl(text, line_end), tag)
}

/// Fichero de la caché en disco de una imagen remota: `sha256` de la URL.
pub fn remote_image_cache_name(url: &str) -> String {
    let hash = glib::compute_checksum_for_string(glib::ChecksumType::Sha256, url)
        .map(|h| h.to_string())
        .unwrap_or_else(|| url.to_string());
    format!("{hash}.img")
}

#[derive(Debug, Default)]
pub struct Analysis {
    pub spans: Vec<Span>,
    pub ornaments: Vec<Ornament>,
    /// Imágenes en bloque del documento. El pintado las recibe vía
    /// `Ornament::Image`; este listado es superficie pública para consumidores
    /// que quieran los metadatos sin reinterpretar ornamentos.
    #[allow(dead_code)]
    pub images: Vec<ImageRef>,
    /// Vallas de código que abren y nunca cierran. La barra de estado y la
    /// acción `win.close-fences` se apoyan en esto para avisar y ofrecer
    /// recuperación.
    pub unclosed_fences: Vec<UnclosedFence>,
    /// Enlaces del documento, con su destino resuelto. El editor los usa para
    /// abrir el destino con Ctrl+clic y para el globo de ayuda del puntero.
    pub links: Vec<LinkRef>,
}

fn style(start: usize, end: usize, tag: &'static str) -> Span {
    Span {
        start,
        end,
        tag,
        kind: SpanKind::Style,
        elemento: (0, 0),
    }
}

fn marker(start: usize, end: usize) -> Span {
    Span {
        start,
        end,
        tag: "syntax",
        kind: SpanKind::Marker,
        elemento: (0, 0),
    }
}

fn replaced(start: usize, end: usize) -> Span {
    Span {
        start,
        end,
        tag: "syntax",
        kind: SpanKind::Replaced,
        elemento: (0, 0),
    }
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
        0 | 1 => "li1",
        2 => "li2",
        _ => "li3",
    }
}

/// Índice de comienzos de línea, para traducir desplazamientos a números de línea.
struct LineIndex {
    starts: Vec<usize>,
}

impl LineIndex {
    fn new(text: &str) -> Self {
        let mut starts = vec![0];
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                starts.push(i + 1);
            }
        }
        Self { starts }
    }

    fn line_of(&self, offset: usize) -> usize {
        match self.starts.binary_search(&offset) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        }
    }

    /// Offset del final de una línea: el `\n` que la cierra o el final del
    /// texto.
    fn end_of_line(&self, text: &str, line: usize) -> usize {
        self.starts
            .get(line + 1)
            .map(|start| start - 1)
            .unwrap_or(text.len())
    }
}

fn trim_nl(text: &str, mut end: usize) -> usize {
    while end > 0 && matches!(text.as_bytes()[end - 1], b'\n' | b'\r') {
        end -= 1;
    }
    end
}

/// Marca los delimitadores de un elemento en línea (`**`, `_`, `~~`, backticks).
fn mark_delims(out: &mut Vec<Span>, start: usize, end: usize, len: usize, inside_table: bool) {
    if len == 0 || end < start + len * 2 {
        return;
    }
    // Dentro de una tabla los delimitadores (`**`, `_`, backticks) se marcan
    // como Replaced: el modo `focus` solo los trata distinto en la línea del
    // cursor, así que fuera de ella aparecerían los asteriscos literalmente
    // encima del texto en negrita. Su visibilidad no depende del cursor.
    let mk = if inside_table { replaced } else { marker };
    let mut abre = mk(start, start + len);
    let mut cierra = mk(end - len, end);
    // Ambas marcas delimitan el mismo elemento: el rango completo es el que la
    // visibilidad por elemento (#117) compara con el cursor.
    abre.elemento = (start, end);
    cierra.elemento = (start, end);
    out.push(abre);
    out.push(cierra);
}

fn line_ranges(text: &str, start: usize, end: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut cursor = start;
    while cursor < end {
        let stop = match text[cursor..end].find('\n') {
            Some(i) => cursor + i,
            None => end,
        };
        out.push((cursor, stop));
        cursor = stop + 1;
    }
    out
}

/// ¿La cabecera que abarca `start..end` lleva un subrayado setext de un solo
/// carácter? Un `-` o un `=` suelto debajo de un párrafo es casi siempre una
/// lista o una regla que se está escribiendo, no el subrayado de una cabecera
/// (#200). Devuelve el carácter, o `None` en las cabeceras con almohadillas y
/// en los subrayados de dos o más caracteres.
pub(crate) fn subrayado_de_un_caracter(text: &str, start: usize, end: usize) -> Option<char> {
    let end = trim_nl(text, end);
    let &(ls, le) = line_ranges(text, start, end).last()?;
    if ls <= start {
        return None;
    }
    match text[ls..le].trim() {
        "-" => Some('-'),
        "=" => Some('='),
        _ => None,
    }
}

/// Segmentos de texto (offsets relativos a la fila, ya sin espacios a los
/// lados) de cada celda. Los pipes — incluidos los exteriores — quedan fuera;
/// los escapados (`\|`) no cortan.
fn cell_text_ranges(row: &str) -> Vec<(usize, usize)> {
    let bytes = row.as_bytes();
    let mut cuts: Vec<usize> = Vec::new();
    for (i, b) in bytes.iter().enumerate() {
        if *b == b'|' && (i == 0 || bytes[i - 1] != b'\\') {
            cuts.push(i);
        }
    }
    cuts.push(row.len());
    let mut out = Vec::new();
    let mut prev = 0;
    for cut in cuts {
        let seg = &row[prev..cut];
        let trimmed = seg.trim();
        if !trimmed.is_empty() {
            let lead = seg.len() - seg.trim_start().len();
            out.push((prev + lead, prev + lead + trimmed.len()));
        }
        prev = cut + 1;
    }
    out
}

/// ¿Es la fila de guiones que separa la cabecera de una tabla?
fn is_delimiter_row(line: &str) -> bool {
    let trimmed = line.trim();
    !trimmed.is_empty()
        && trimmed.contains('-')
        && trimmed
            .bytes()
            .all(|b| matches!(b, b'|' | b'-' | b':' | b' '))
}

/// Peso, en celdas de carácter, de un tramo según su tag. La tabla va en
/// monoespaciada (tag `table`), así que todo conserva el ancho salvo el código
/// en línea, que el editor pinta con escala 0.9 (tag `code`); dentro de una
/// tabla el parser usa `tablecode` (escala 1) para que la rejilla no dependa
/// de la escala de los tags. Las marcas encogidas (pipes, markup) pesan
/// `SHRUNK_CELLS` (véase `syn_shrink` en editor.rs).
const SHRUNK_CELLS: f32 = 0.05;

/// Partes el texto de una celda en tramos con estilo para pintarlo:
/// `**negrita**` deja tramos en negrita; `*cursiva*`, `` `código` `` y
/// `~~tachado~~` dejan su texto sin marca (de momento sin estilo propio);
/// `[texto](url)` e `![alt](url)` dejan su texto; `<br>` es un espacio.
/// Lo que no se reconoce se deja tal cual: mejor una marca suelta que perder
/// texto. Los espacios viven al final de cada tramo: el envoltorio (`wrap_
/// segments`) recompone la separación entre palabras al repartir líneas.
pub fn parse_cell_segments(texto: &str) -> Vec<Run> {
    let mut tramos: Vec<Run> = vec![Run::plain("")];
    let mut rest = texto;
    while !rest.is_empty() {
        let car = rest.chars().next().unwrap();
        let avance = car.len_utf8();
        let mut consumido = false;
        if rest.starts_with("**") {
            if let Some(fin) = rest[2..].find("**") {
                let palabras: Vec<&str> = rest[2..2 + fin].split_whitespace().collect();
                if !palabras.is_empty() {
                    let sep = if tramos.last().is_some_and(|t| !t.text.is_empty()) {
                        " "
                    } else {
                        ""
                    };
                    tramos.push(Run {
                        text: format!("{sep}{}", palabras.join(" ")),
                        bold: true,
                    });
                }
                rest = &rest[2 + fin + 2..];
                consumido = true;
                // El texto suelto posterior no hereda la negrita: se abre un
                // tramo plano (si queda vacio, el retain final lo suelta).
                tramos.push(Run::plain(""));
            }
        } else if rest.starts_with("~~") || rest.starts_with('*') || rest.starts_with('`') {
            let marca = if rest.starts_with("~~") { 2 } else { 1 };
            if let Some(fin) = rest[marca..].find(&rest[..marca]) {
                empuja_texto(&mut tramos, &rest[marca..marca + fin]);
                rest = &rest[marca + fin + marca..];
                consumido = true;
            }
        } else if rest.starts_with("![") || rest.starts_with('[') {
            let abre = if rest.starts_with("![") { 2 } else { 1 };
            if let Some(cierre) = rest[abre..].find(']').map(|p| p + abre) {
                empuja_texto(&mut tramos, &rest[abre..cierre]);
                let mut resto = &rest[cierre + 1..];
                if resto.starts_with('(') {
                    if let Some(fin) = resto.find(')') {
                        resto = &resto[fin + 1..];
                    }
                }
                rest = resto;
                consumido = true;
            }
        } else if rest.starts_with("<br") {
            empuja_espacio(&mut tramos);
            rest = &rest[rest.find('>').map(|g| g + 1).unwrap_or(3)..];
            consumido = true;
        }
        if !consumido {
            if car.is_whitespace() {
                empuja_espacio(&mut tramos);
            } else {
                tramos.last_mut().unwrap().text.push(car);
            }
            rest = &rest[avance..];
        }
    }
    tramos.retain(|t| !t.text.is_empty());
    tramos
}

/// Añade un espacio al final del último tramo. El envoltorio parte por
/// palabras, así que los espacios dobles no llegan a verse.
fn empuja_espacio(tramos: &mut [Run]) {
    let ultimo = tramos.last_mut().unwrap();
    // El envoltorio parte por palabras (los espacios dobles no se ven), pero
    // se colapsan aqui mismo para que el texto plano de los tests y de la
    // vista no arrastre ristras de espacios del fuente.
    if !ultimo.text.ends_with(' ') {
        ultimo.text.push(' ');
    }
}

/// Añade texto al final del último tramo, separado con un espacio si pinta
/// algo.
fn empuja_texto(tramos: &mut [Run], texto: &str) {
    let palabras: Vec<&str> = texto.split_whitespace().collect();
    if palabras.is_empty() {
        return;
    }
    let ultimo = tramos.last_mut().unwrap();
    let sep = if ultimo.text.is_empty() || ultimo.text.ends_with(' ') {
        ""
    } else {
        " "
    };
    ultimo.text.push_str(sep);
    ultimo.text.push_str(&palabras.join(" "));
}

/// Layout de un lienzo de tabla:/// Layout de un lienzo de tabla: anchos de columna en celdas (los pesos del
/// delimitador y el contenido normalizados al ancho disponible), y por fila
/// las celdas envueltas en líneas de tramos junto con su número de líneas.
/// Pura: el editor la usa para los huecos de las filas colapsadas y la vista
/// para pintar, con las mismas entradas, así ambas coinciden al carácter.
#[derive(Debug, Clone, PartialEq)]
pub struct CanvasLayout {
    /// Ancho de cada columna, en celdas.
    pub col_widths: Vec<f32>,
    /// Por fila: por celda: líneas, cada una partida en tramos con estilo.
    pub cells: Vec<Vec<Vec<Vec<Run>>>>,
    /// Por fila: líneas que ocupa (el máximo entre sus celdas).
    pub row_lines: Vec<usize>,
}

/// Envuelve los tramos de una celda en líneas de como mucho `ancho` celdas,
/// sin partir palabras. Una palabra más larga que el ancho se corta: mejor
/// cortar que desbordar la columna.
pub fn wrap_segments(tramos: &[Run], ancho: usize) -> Vec<Vec<Run>> {
    let ancho = ancho.max(1);
    // Palabras con estilo: (texto, negrita).
    let mut palabras: Vec<(String, bool)> = Vec::new();
    for tramo in tramos {
        for palabra in tramo.text.split_whitespace() {
            palabras.push((palabra.to_string(), tramo.bold));
        }
    }
    let mut lineas: Vec<Vec<Run>> = Vec::new();
    let mut actual: Vec<Run> = Vec::new();
    let mut usadas = 0usize;
    for (palabra, bold) in palabras {
        let largo = palabra.chars().count();
        if largo > ancho {
            // Palabra imposible: cerrar la linea actual y partirla dura.
            if !actual.is_empty() {
                lineas.push(std::mem::take(&mut actual));
                usadas = 0;
            }
            let mut texto = palabra;
            while texto.chars().count() > ancho {
                let corte = texto
                    .chars()
                    .take(ancho)
                    .map(|c| c.len_utf8())
                    .sum::<usize>();
                actual.push(Run {
                    text: texto[..corte].to_string(),
                    bold,
                });
                lineas.push(std::mem::take(&mut actual));
                texto = texto[corte..].to_string();
            }
            if !texto.is_empty() {
                actual.push(Run { text: texto, bold });
                usadas = ancho + 1; // fuerza salto antes de la siguiente palabra
            }
            continue;
        }
        if usadas > 0 && usadas + 1 + largo > ancho {
            lineas.push(std::mem::take(&mut actual));
            usadas = 0;
        }
        let sep = if usadas > 0 { " " } else { "" };
        let largo_run = sep.chars().count() + largo;
        match actual.last_mut() {
            Some(ultimo) if ultimo.bold == bold => {
                ultimo.text.push_str(sep);
                ultimo.text.push_str(&palabra);
            }
            _ => {
                actual.push(Run {
                    text: format!("{sep}{palabra}"),
                    bold,
                });
            }
        }
        usadas += largo_run;
    }
    if !actual.is_empty() {
        lineas.push(actual);
    }
    lineas
}

/// Calcula el layout de un lienzo. Devuelve `None` si no hay filas.
///
/// No column is narrower than its floor (its longest word plus the cell
/// padding). When the floors alone are wider than `column_cells`, the canvas is
/// wider than the text column and the view scrolls it sideways; the layout does
/// not depend on the width in any other way, so a table never falls back to
/// the source text because the window is narrow.
pub fn canvas_layout(
    columns: &[(Align, usize)],
    rows: &[CanvasRow],
    column_cells: f32,
) -> Option<CanvasLayout> {
    if rows.is_empty() || columns.is_empty() {
        return None;
    }
    // Pesos: el mayor entre el ancho del delimitador y el largo de la celda
    // más larga de la columna (con tope, para que una celda gigante no se coma
    // la tabla). Se normalizan al ancho disponible en celdas.
    let mut pesos: Vec<f32> = columns.iter().map(|(_, w)| (*w).max(3) as f32).collect();
    for row in rows {
        for (i, celda) in row.cells.iter().enumerate() {
            if let Some(p) = pesos.get_mut(i) {
                let largo = celda.iter().map(|t| t.text.chars().count()).sum::<usize>() as f32;
                *p = p.max(largo.min(48.0));
            }
        }
    }
    let total: f32 = pesos.iter().sum();
    // Suelo por columna: su palabra más larga más el padding de celda (2 ×
    // CANVAS_CELL_PAD ≈ 4 celdas), para que ninguna palabra se parta por
    // estrecha que quede la columna tras normalizar.
    let mut suelos = vec![6.0f32; columns.len()];
    for row in rows {
        for (i, celda) in row.cells.iter().enumerate() {
            if let Some(s) = suelos.get_mut(i) {
                let palabra = celda
                    .iter()
                    .flat_map(|t| t.text.split_whitespace())
                    .map(|w| w.chars().count())
                    .max()
                    .unwrap_or(0) as f32;
                *s = (*s).max(palabra + 4.0);
            }
        }
    }
    let mut col_widths: Vec<f32> = pesos
        .iter()
        .zip(&suelos)
        .map(|(w, suelo)| (w / total * column_cells).max(*suelo))
        .collect();
    // Raising columns to their floor can make the sum wider than the text
    // column. The excess is taken from the width each column has above its
    // floor, in proportion. When the floors alone do not fit, every column
    // keeps its floor and the canvas is wider than the text column.
    let suma: f32 = col_widths.iter().sum();
    if suma > column_cells {
        let suma_suelos: f32 = suelos.iter().sum();
        let holgura = suma - suma_suelos;
        let k = if holgura > 0.0 {
            ((column_cells - suma_suelos) / holgura).max(0.0)
        } else {
            0.0
        };
        for (w, suelo) in col_widths.iter_mut().zip(&suelos) {
            *w = suelo + (*w - suelo) * k;
        }
    }
    let mut cells = Vec::with_capacity(rows.len());
    let mut row_lines = Vec::with_capacity(rows.len());
    for row in rows {
        let mut fila = Vec::with_capacity(row.cells.len());
        let mut alto = 1usize;
        for (i, celda) in row.cells.iter().take(columns.len()).enumerate() {
            // El texto no debe llegar al borde de su celda: al envolver se
            // descuenta el mismo padding que el pintado reserva por lado
            // (CANVAS_CELL_PAD, ~0.8 celdas), o la ultima letra pisa la
            // linea vertical vecina.
            let ancho = (col_widths[i] - 1.6).max(2.0) as usize;
            let lineas = wrap_segments(celda, ancho);
            alto = alto.max(lineas.len());
            fila.push(lineas);
        }
        cells.push(fila);
        row_lines.push(alto);
    }
    Some(CanvasLayout {
        col_widths,
        cells,
        row_lines,
    })
}

/// Geometría de una columna, en celdas de carácter desde el inicio de la fila
/// delimitadora./// Geometría de una columna, en celdas de carácter desde el inicio de la fila
/// delimitadora.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ColumnGeom {
    /// Posición del contenido de la columna en la fila delimitadora (el primer
    /// guion de su celda). El contenido de cualquier fila se coloca ahí.
    start: usize,
    /// Ancho de la columna: longitud del relleno de guiones, que es lo que
    /// fija el ancho de la columna.
    width: usize,
    align: Align,
}

/// Tramo de texto de una celda pintada, con su estilo. El texto ya viene sin
/// marcas; `bold` marca los tramos que iban entre `**`.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub text: String,
    pub bold: bool,
}

impl Run {
    pub fn plain(texto: &str) -> Self {
        Self {
            text: texto.to_string(),
            bold: false,
        }
    }
}

/// Fila de un lienzo de tabla pintado: la línea fuente que la origina y las
/// celdas de cada una, partidas en tramos con estilo (marcas inline ya
/// aplicadas, espacios colapsados).
#[derive(Debug, Clone, PartialEq)]
pub struct CanvasRow {
    pub line: usize,
    pub header: bool,
    pub cells: Vec<Vec<Run>>,
}

/// Celda de una fila de tabla, con el ancla de su relleno.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RowCell {
    /// Índice de columna (0 = primera).
    column: usize,
    /// Byte del `|` que precede a la celda dentro de su fila, si lo hay. Las
    /// filas sin `|` inicial no tienen ancla (no se pueden rellenar).
    anchor: Option<usize>,
    /// Contenido de la celda, ya recortado, en bytes dentro de la fila.
    start: usize,
    end: usize,
}

/// Pipes no escapados de una fila, en bytes.
fn row_pipes(row: &str) -> Vec<usize> {
    let bytes = row.as_bytes();
    (0..bytes.len())
        .filter(|&i| bytes[i] == b'|' && (i == 0 || bytes[i - 1] != b'\\'))
        .collect()
}

/// Celdas con contenido de una fila, con su índice de columna y el `|` que las
/// precede. Los pipes exteriores son opcionales: una fila sin `|` inicial deja
/// la primera celda sin ancla.
fn row_cells(row: &str) -> Vec<RowCell> {
    let pipes = row_pipes(row);
    let lead = row.trim_start().starts_with('|');
    let mut cuts: Vec<usize> = pipes.clone();
    cuts.push(row.len());
    let mut out = Vec::new();
    let mut prev = 0usize;
    for (k, &cut) in cuts.iter().enumerate() {
        // El segmento k es el que va del pipe k-1 al pipe k; k pipes lo
        // preceden. Con `|` inicial, el primer pipe es el borde, no un
        // separador, así que la columna va una menos.
        let column = k.saturating_sub(usize::from(lead));
        let segment = &row[prev..cut];
        let trimmed = segment.trim();
        if !trimmed.is_empty() {
            let lead_ws = segment.len() - segment.trim_start().len();
            out.push(RowCell {
                column,
                anchor: (k > 0).then(|| pipes[k - 1]),
                start: prev + lead_ws,
                end: prev + lead_ws + trimmed.len(),
            });
        }
        prev = cut + 1;
    }
    out
}

/// Posiciones, en celdas de carácter, de cada char de un rango del documento.
/// Los tramos encogidos (pipes, markup) casi no ocupan ancho: contarlos como
/// celdas completas falsearía la rejilla.
struct RowMetrics {
    /// `(byte del char, celdas consumidas antes de él)`, en orden.
    starts: Vec<(usize, f32)>,
    /// Total de celdas de la fila.
    total: f32,
}

impl RowMetrics {
    fn new(text: &str, start: usize, end: usize, shrunk: &[(usize, usize)]) -> Self {
        let mut starts = Vec::new();
        let mut pos = 0.0f32;
        let mut i = start;
        while i < end {
            let Some(ch) = text[i..end].chars().next() else {
                break;
            };
            starts.push((i, pos));
            pos += if is_shrunk(i, shrunk) {
                SHRUNK_CELLS
            } else {
                1.0
            };
            i += ch.len_utf8();
        }
        Self { starts, total: pos }
    }

    /// Celdas consumidas antes del byte `at` (o al final de la fila).
    fn pos(&self, at: usize) -> f32 {
        match self.starts.binary_search_by_key(&at, |&(byte, _)| byte) {
            Ok(i) => self.starts[i].1,
            Err(i) => self.starts.get(i).map(|&(_, p)| p).unwrap_or(self.total),
        }
    }
}

/// ¿Cae este byte dentro de algún rango encogido? `ranges` va ordenado y sin
/// solapes.
fn is_shrunk(byte: usize, ranges: &[(usize, usize)]) -> bool {
    let i = ranges.partition_point(|&(start, _)| start <= byte);
    i > 0 && byte < ranges[i - 1].1
}

/// Rangos (en bytes) de los tramos que el render encoge, ordenados.
fn shrunk_ranges(spans: &[Span]) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = spans
        .iter()
        .filter(|s| s.kind == SpanKind::Replaced)
        .map(|s| (s.start, s.end))
        .collect();
    out.sort_unstable();
    out
}

/// Tabla cuya rejilla está pendiente del relleno de celdas: el peso del markup
/// (que se encoge y casi no ocupa ancho) solo se conoce al terminar el
/// recorrido de eventos.
struct PendingTable {
    /// Índice de su `Ornament::TableGrid` en `ornaments`.
    grid: usize,
    plan: TablePlan,
}

/// Plan de la rejilla de una tabla: la geometría que se deriva de la fila
/// delimitadora más las celdas de cada fila, a la espera de conocer los tramos
/// encogidos para calcular los rellenos (véase `TablePlan::pads`).
struct TablePlan {
    /// Fronteras verticales, en celdas desde el inicio de la fila
    /// delimitadora.
    bounds: Vec<usize>,
    /// Línea lógica de la fila delimitadora.
    anchor: usize,
    /// Columna por columna: posición del contenido y alineación.
    columns: Vec<ColumnGeom>,
    /// `(byte de inicio, byte de fin, celdas)` de cada fila de contenido.
    rows: Vec<(usize, usize, Vec<RowCell>)>,
}

fn table_plan(text: &str, rows: &[(usize, usize)], lines: &LineIndex) -> Option<TablePlan> {
    let (dls, dle) = rows
        .iter()
        .copied()
        .find(|&(ls, le)| is_delimiter_row(&text[ls..le]))?;
    let drow = &text[dls..dle];
    // La fila delimitadora solo lleva `-`, `:`, `|` y espacios: es ASCII, así
    // que sus offsets de byte son también celdas de carácter.
    let columns: Vec<ColumnGeom> = cell_text_ranges(drow)
        .into_iter()
        .map(|(s, e)| ColumnGeom {
            start: s,
            width: e - s,
            align: alignment_of(&drow[s..e]),
        })
        .collect();
    let mut bounds = row_pipes(drow);
    if !drow.trim_start().starts_with('|') {
        bounds.insert(0, 0);
    }
    if !drow.trim_end().ends_with('|') {
        bounds.push(drow.chars().count());
    }
    let rows = rows
        .iter()
        .filter(|&&(ls, _)| ls != dls)
        .map(|&(ls, le)| {
            let cells = row_cells(&text[ls..le]);
            (ls, le, cells)
        })
        .filter(|(_, _, cells)| !cells.is_empty())
        .collect();
    Some(TablePlan {
        bounds,
        anchor: lines.line_of(dls),
        columns,
        rows,
    })
}

impl TablePlan {
    /// Rellenos que colocan el contenido de cada celda en su columna canónica,
    /// y si la rejilla es inviable.
    ///
    /// El recorrido es de izquierda a derecha y acumula lo ya rellenado, así
    /// que un desbordamiento (contenido más ancho que su columna) desplaza a
    /// las columnas siguientes en vez de encoger nada. Las filas sin `|`
    /// inicial no tienen ancla y se dejan como están.
    ///
    /// La rejilla es inviable cuando ALGUNA fila de contenido no cabe en la
    /// geometría de la fila de guiones: esa fila se renderiza más ancha que la
    /// tabla y, si además supera el ancho visible de la vista, envuelve y su
    /// continuación cae fuera de su columna, destrozando la rejilla (#124,
    /// «tables are borked»). El lienzo pintado (celdas con texto envuelto por
    /// columna) es el render pensado para tablas de prosa, así que cualquier
    /// desborde manda la tabla entera al lienzo.
    fn pads(&self, text: &str, shrunk: &[(usize, usize)]) -> (Vec<TablePad>, bool) {
        let mut out = Vec::new();
        let mut alguna_fila_no_cabe = false;
        for (row_start, row_end, cells) in &self.rows {
            let metrics = RowMetrics::new(text, *row_start, *row_end, shrunk);
            // Las celdas vienen con offsets relativos a su fila; `RowMetrics`
            // trabaja en bytes absolutos del documento.
            let pos = |at: usize| metrics.pos(row_start + at);
            let mut shift = 0.0f32;
            let mut fila_cabe = true;
            for cell in cells {
                let Some(column) = self.columns.get(cell.column) else {
                    // Más celdas que columnas: el contenido sobra fuera de la
                    // última frontera de la rejilla.
                    fila_cabe = false;
                    continue;
                };
                let Some(anchor) = cell.anchor else {
                    // Fila sin `|` inicial: la celda no se puede recolocar,
                    // pero tampoco desborda la rejilla por existir.
                    continue;
                };
                let width = pos(cell.end) - pos(cell.start);
                let slack = column.width as f32 - width;
                if slack < -0.5 {
                    fila_cabe = false;
                }
                let target = column.start as f32
                    + match column.align {
                        Align::Right => slack.max(0.0),
                        Align::Center => (slack / 2.0).max(0.0),
                        Align::None | Align::Left => 0.0,
                    };
                let pad = (target - (pos(cell.start) + shift)).max(0.0);
                shift += pad;
                if pad > 0.02 {
                    out.push(TablePad {
                        offset: row_start + anchor,
                        cells: pad,
                    });
                }
            }
            if !fila_cabe {
                alguna_fila_no_cabe = true;
            }
        }
        (out, alguna_fila_no_cabe)
    }

    /// Lienzo pintado de esta tabla: columnas (alineación y peso) y filas con
    /// el texto plano de cada celda, ancladas a su línea lógica. La primera
    /// fila de contenido es la cabecera. Devuelve `None` si no hay filas.
    fn canvas(&self, text: &str, lines: &LineIndex) -> Option<Ornament> {
        let rows: Vec<CanvasRow> = self
            .rows
            .iter()
            .enumerate()
            .map(|(i, (row_start, _, cells))| {
                // `row_cells` skips empty cells, so each cell goes to its own
                // column: an empty cell stays an empty column and the cells
                // after it do not move one column left. Cells past the last
                // column are dropped (#176).
                let mut row = vec![Vec::new(); self.columns.len()];
                for cell in cells {
                    if let Some(slot) = row.get_mut(cell.column) {
                        *slot = parse_cell_segments(
                            &text[row_start + cell.start..row_start + cell.end],
                        );
                    }
                }
                CanvasRow {
                    line: lines.line_of(*row_start),
                    header: i == 0,
                    cells: row,
                }
            })
            .collect();
        let (first, last) = (rows.first()?.line, rows.last()?.line);
        Some(Ornament::TableCanvas {
            first,
            last,
            anchor: self.anchor,
            columns: self.columns.iter().map(|c| (c.align, c.width)).collect(),
            rows,
        })
    }
}

/// Longitud de la marca `>` (con su espacio) al principio de una línea de cita.
fn quote_marker_len(line: &str) -> usize {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() && i < 3 && bytes[i] == b' ' {
        i += 1;
    }
    if i >= bytes.len() || bytes[i] != b'>' {
        return 0;
    }
    i += 1;
    if i < bytes.len() && bytes[i] == b' ' {
        i += 1;
    }
    i
}

/// Marcador de un elemento de lista: longitud y si la lista es sin ordenar.
fn item_marker(rest: &str) -> Option<(usize, bool)> {
    let bytes = rest.as_bytes();
    let first = *bytes.first()?;
    let mut i;
    let unordered = matches!(first, b'-' | b'*' | b'+');
    if unordered {
        i = 1;
    } else {
        i = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
        if i == 0 || i >= bytes.len() || !matches!(bytes[i], b'.' | b')') {
            return None;
        }
        i += 1;
    }
    let spaces = bytes[i..].iter().take_while(|b| **b == b' ').count();
    if spaces == 0 {
        return None;
    }
    Some((i + spaces, unordered))
}

/// Sustituye por espacios los tabuladores que van detras de una valla de codigo.
///
/// El spec de CommonMark dice que la valla de cierre «puede ir seguida solo de
/// espacios o tabuladores, que se ignoran», pero pulldown-cmark no cierra el
/// bloque si lo que sigue es un tabulador: se traga el resto del documento como
/// codigo. Se sanea solo en las lineas de valla y, como espacio y tabulador
/// ocupan un byte cada uno, todos los desplazamientos siguen siendo validos
/// sobre el texto original.
fn normalize_fences(text: &str) -> Cow<'_, str> {
    if !text.contains('\t') {
        return Cow::Borrowed(text);
    }

    let mut out: Option<Vec<u8>> = None;
    let bytes = text.as_bytes();
    let mut line_start = 0usize;

    while line_start <= bytes.len() {
        let line_end = match text[line_start..].find('\n') {
            Some(i) => line_start + i,
            None => bytes.len(),
        };
        let line = &text[line_start..line_end];

        // Hasta tres espacios de sangria, luego la valla.
        let indent = line.len() - line.trim_start_matches(' ').len();
        if indent <= 3 {
            let rest = &line[indent..];
            let marker = rest.as_bytes().first().copied();
            if matches!(marker, Some(b'`') | Some(b'~')) {
                let fence = rest.bytes().take_while(|b| Some(*b) == marker).count();
                let tail_start = line_start + indent + fence;
                if fence >= 3 && text[tail_start..line_end].contains('\t') {
                    let buffer = out.get_or_insert_with(|| bytes.to_vec());
                    for byte in &mut buffer[tail_start..line_end] {
                        if *byte == b'\t' {
                            *byte = b' ';
                        }
                    }
                }
            }
        }

        if line_end == bytes.len() {
            break;
        }
        line_start = line_end + 1;
    }

    match out {
        // Solo se han cambiado tabuladores por espacios, ambos ASCII.
        Some(buffer) => Cow::Owned(String::from_utf8(buffer).expect("solo ASCII sustituido")),
        None => Cow::Borrowed(text),
    }
}

/// ¿Es `line` una valla de cierre válida para una apertura de `open_ch` con
/// `open_len` caracteres? CommonMark exige: mismo carácter, al menos la misma
/// longitud, y tras la valla solo espacios. Se ignoran la indentación (hasta
/// tres espacios) y los marcadores de contenedor (`>` de las citas, con su
/// espacio), que pulldown-cmark consume antes de mirar la valla.
fn line_is_closing_fence(line: &str, open_ch: u8, open_len: usize) -> bool {
    let mut rest = line;
    loop {
        let t = rest.trim_start_matches([' ', '\t']);
        if let Some(after) = t.strip_prefix('>') {
            rest = after.trim_start_matches([' ', '\t']);
        } else {
            rest = t;
            break;
        }
    }
    let trimmed = rest.trim_end_matches([' ', '\t', '\r']);
    let n = trimmed.bytes().take_while(|&b| b == open_ch).count();
    n >= open_len && trimmed[n..].is_empty()
}

/// ¿El bloque fenced [start, end) de pulldown-cmark quedó cerrado con su valla
/// de cierre?
///
/// Un fence sin cerrar produce un CodeBlock que se traga el resto del
/// documento sin ninguna línea de cierre válida. Como pulldown-cmark cierra el
/// bloque en la PRIMERA valla válida que encuentra, si el rango contiene una
/// línea de cierre válida el bloque está cerrado; si no la contiene (llega a
/// EOF), la valla quedó abierta. Se ignora la línea de apertura.
fn fenced_block_is_closed(text: &str, start: usize, end: usize) -> bool {
    let bytes = text.as_bytes();
    let Some(&open_ch) = bytes.get(start) else {
        return true;
    };
    if open_ch != b'`' && open_ch != b'~' {
        return true;
    }
    let open_len = bytes[start..].iter().take_while(|&&b| b == open_ch).count();

    // Salta la línea de apertura.
    let Some(i) = text[start..end].find('\n') else {
        return false;
    };
    let mut pos = start + i + 1;
    while pos < end {
        let line_end = match text[pos..end].find('\n') {
            Some(i) => pos + i,
            None => end,
        };
        if line_is_closing_fence(&text[pos..line_end], open_ch, open_len) {
            return true;
        }
        pos = line_end + 1;
    }
    false
}

/// ¿Es `line` una cabecera ATX válida (`#`, `##`… seguida de espacio o fin)?
/// `#pragma` u otras líneas que solo empiezan por `#` no lo son.
fn is_atx_heading(line: &str) -> bool {
    let l = line.trim_end_matches([' ', '\t', '\r']);
    let hashes = l.bytes().take_while(|&b| b == b'#').count();
    if hashes == 0 || hashes > 6 {
        return false;
    }
    l[hashes..].is_empty() || l.as_bytes().get(hashes) == Some(&b' ')
}

fn is_rule_line(line: &str) -> bool {
    let l = line.trim_end_matches([' ', '\t', '\r']);
    if l.len() < 3 {
        return false;
    }
    l.bytes().all(|b| matches!(b, b'-' | b'*' | b'_'))
}

/// Punto donde cerrar una valla abierta, según la mejor heurística documentada.
///
/// Un fence sin cerrar se traga el resto del documento, así que el cierre no
/// puede adivinarse con certeza. Se cierra justo antes de la primera línea
/// que claramente empieza una sección nueva, en orden de preferencia:
///
/// 1. Cabecera ATX (`#`) u horizontal rule (`---`): el marcador estructural
///    más común con el que un autor separa secciones. Recupera el documento
///    «sección a sección», que es lo que busca el usuario.
/// 2. La siguiente valla de apertura (``` o ~~~): el autor empezó otro bloque,
///    así que el anterior debía estar cerrado.
/// 3. Si no hay nada más, el final del documento (EOF).
///
/// Devuelve el offset en bytes donde insertar la valla de cierre.
fn best_fence_close(text: &str, open_start: usize) -> usize {
    let mut pos = open_start + 1;
    while pos < text.len() {
        let line_end = match text[pos..].find('\n') {
            Some(i) => pos + i,
            None => text.len(),
        };
        let line = &text[pos..line_end];
        let indent = line.len() - line.trim_start_matches(' ').len();
        if indent <= 3 {
            let rest = &line[indent..];
            let trimmed = rest.trim_end_matches([' ', '\t', '\r']);
            let first = trimmed.as_bytes().first().copied();
            // 1. Cabecera ATX o regla horizontal.
            if is_atx_heading(trimmed) || is_rule_line(trimmed) {
                return pos;
            }
            // 2. Apertura de otra valla.
            if matches!(first, Some(b'`') | Some(b'~')) {
                let n = trimmed.bytes().take_while(|&b| Some(b) == first).count();
                if n >= 3 {
                    return pos;
                }
            }
        }
        if line_end == text.len() {
            break;
        }
        pos = line_end + 1;
    }
    text.len()
}

/// Cierra todas las vallas abiertas del documento aplicando la heurística de
/// [`best_fence_close`] a cada una. Devuelve `Some(nuevo texto)` si algo cambió
/// y `None` si no había vallas abiertas (misma forma que `format_tables`).
pub fn close_unclosed_fences(text: &str) -> Option<String> {
    let mut out = text.to_string();
    let mut changed = false;
    // Cerrar la primera valla puede dejar a la vista otra que estaba tapada
    // por ella (caso del informe del usuario: dos vallas sin cerrar). Se
    // itera hasta que no quede ninguna, con tope de seguridad.
    for _ in 0..16 {
        let unclosed = collect_unclosed_fences(&out);
        if unclosed.is_empty() {
            break;
        }
        changed = true;
        // De abajo a arriba para no invalidar los offsets mientras insertamos.
        let mut fences: Vec<(usize, u8, usize)> = unclosed
            .iter()
            .filter_map(|f| {
                let ch = out.as_bytes().get(f.offset).copied()?;
                let len = out.as_bytes()[f.offset..]
                    .iter()
                    .take_while(|&&b| b == ch)
                    .count();
                Some((f.offset, ch, len))
            })
            .collect();
        fences.sort_unstable_by_key(|f| std::cmp::Reverse(f.0));
        for (offset, open_ch, open_len) in fences {
            let at = best_fence_close(&out, offset);
            let fence: String = std::iter::repeat_n(open_ch as char, open_len).collect();
            let with_nl = if out.ends_with('\n') || at == out.len() {
                format!("{fence}\n")
            } else {
                format!("\n{fence}\n")
            };
            out.insert_str(at, &with_nl);
        }
    }
    if changed {
        Some(out)
    } else {
        None
    }
}

/// Recolecta las vallas abiertas parseando igual que `analyze` pero sin
/// construir spans ni adornos. Se usa desde `close_unclosed_fences` (una
/// pasada extra barata) y desde los tests.
fn collect_unclosed_fences(text: &str) -> Vec<UnclosedFence> {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_TASKLISTS);
    opts.insert(Options::ENABLE_FOOTNOTES);

    let (texto, desplazamiento) = sin_bom(text);
    let normalized = normalize_fences(texto);
    let text: &str = &normalized;
    let lines = LineIndex::new(text);
    let mut out = Vec::new();
    for (event, range) in Parser::new_ext(text, opts).into_offset_iter() {
        if let Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(_))) = event {
            if !fenced_block_is_closed(text, range.start, range.end) {
                out.push(UnclosedFence {
                    line: lines.line_of(range.start) + 1,
                    offset: range.start + desplazamiento,
                });
            }
        }
    }
    out
}

pub fn analyze(text: &str) -> Analysis {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_TASKLISTS);
    opts.insert(Options::ENABLE_FOOTNOTES);

    // El BOM que algunos editores escriben al principio (U+FEFF) no es espacio
    // para pulldown-cmark: pegado a `#`, `-` o `|` convierte el primer bloque
    // en un párrafo (issue #208). Se analiza el texto sin él y los offsets
    // vuelven al texto original con el desplazamiento. El buffer y el fichero
    // no se tocan: el BOM sigue en su sitio y se guarda byte a byte.
    let (texto, desplazamiento) = sin_bom(text);

    let normalized = normalize_fences(texto);
    let text: &str = &normalized;

    let lines = LineIndex::new(text);
    let mut spans: Vec<Span> = Vec::new();
    let mut ornaments: Vec<Ornament> = Vec::new();
    let mut images: Vec<ImageRef> = Vec::new();
    let mut links: Vec<LinkRef> = Vec::new();
    let mut unclosed_fences: Vec<UnclosedFence> = Vec::new();
    let mut list_depth = 0usize;
    let mut table_depth = 0usize;
    let mut pending_tables: Vec<PendingTable> = Vec::new();

    for (event, range) in Parser::new_ext(text, opts).into_offset_iter() {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                let end = trim_nl(text, range.end);
                if end <= range.start {
                    continue;
                }
                // Un subrayado de un solo carácter (`Frase` + `-` o `=`) no es
                // una cabecera: es una lista o una regla que se está
                // escribiendo. Se deja el párrafo y el carácter a la vista, sin
                // estilo de cabecera, sin filete y sin marca sustituida.
                if subrayado_de_un_caracter(text, range.start, end).is_some() {
                    continue;
                }
                spans.push(style(range.start, end, heading_tag(level)));
                // Filete fino bajo los títulos H1/H2, estilo GitHub.
                if matches!(level, HeadingLevel::H1 | HeadingLevel::H2) {
                    ornaments.push(Ornament::HeadingRule {
                        line: lines.line_of(range.start),
                    });
                }
                let src = &text[range.start..end];
                let hashes = src.bytes().take_while(|b| *b == b'#').count();
                if hashes > 0 {
                    let gap = src[hashes..].bytes().take_while(|b| *b == b' ').count();
                    // Las almohadillas (y el espacio que las sigue) son marca
                    // sustituida: en WYSIWYG se encogen y el título queda
                    // limpio; en «Atenuar» siguen visibles, atenuadas.
                    spans.push(replaced(range.start, range.start + hashes + gap));
                } else {
                    // Cabecera setext: se oculta el subrayado `===` / `---` con
                    // su salto de línea, para no dejar un renglón en blanco.
                    if let Some(&(ls, le)) = line_ranges(text, range.start, end).last() {
                        let underline = text[ls..le].trim();
                        let is_rule = !underline.is_empty()
                            && (underline.bytes().all(|b| b == b'=')
                                || underline.bytes().all(|b| b == b'-'));
                        if is_rule && ls > range.start {
                            spans.push(replaced(ls - 1, le));
                        }
                    }
                }
            }

            Event::Start(Tag::Strong) => {
                spans.push(style(range.start, range.end, "bold"));
                mark_delims(&mut spans, range.start, range.end, 2, table_depth > 0);
            }
            Event::Start(Tag::Emphasis) => {
                spans.push(style(range.start, range.end, "italic"));
                mark_delims(&mut spans, range.start, range.end, 1, table_depth > 0);
            }
            Event::Start(Tag::Strikethrough) => {
                spans.push(style(range.start, range.end, "strike"));
                mark_delims(&mut spans, range.start, range.end, 2, table_depth > 0);
            }

            Event::Code(_) => {
                // Dentro de una tabla el código va con `tablecode` (mismo
                // tamaño que el resto de la fila): la rejilla se calcula en
                // celdas de carácter y un cambio de escala movería las
                // columnas.
                let tag = if table_depth > 0 { "tablecode" } else { "code" };
                spans.push(style(range.start, range.end, tag));
                let ticks = text[range.start..range.end]
                    .bytes()
                    .take_while(|b| *b == b'`')
                    .count();
                mark_delims(&mut spans, range.start, range.end, ticks, table_depth > 0);
            }

            Event::Start(Tag::Link {
                link_type,
                dest_url,
                ..
            }) => {
                spans.push(style(range.start, range.end, "link"));
                let dest = dest_url.to_string();
                links.push(LinkRef {
                    start: range.start,
                    end: range.end,
                    dest: dest.clone(),
                });
                let src = &text[range.start..range.end];
                // Enlace a un vídeo de YouTube que ocupa su línea entero: se
                // pinta como tarjeta bajo ella. En el texto con más contenido
                // alrededor no se genera nada: la tarjeta taparía el párrafo.
                if let Some(id) = youtube_video_id(&dest) {
                    if alone_in_line(text, range.start, range.end) {
                        let line = lines.line_of(range.start);
                        ornaments.push(Ornament::Youtube {
                            line,
                            url: dest.clone(),
                            id,
                        });
                        spans.push(gap_span(text, range.start, "youtubegap"));
                    }
                }
                match link_type {
                    LinkType::Autolink | LinkType::Email => {
                        if src.starts_with('<') && src.ends_with('>') && src.len() > 2 {
                            spans.push(marker(range.start, range.start + 1));
                            spans.push(marker(range.end - 1, range.end));
                        }
                    }
                    _ => {
                        if src.starts_with('[') {
                            if let Some(idx) = src.rfind("](") {
                                spans.push(marker(range.start, range.start + 1));
                                spans.push(marker(range.start + idx, range.end));
                            }
                        }
                    }
                }
            }
            Event::Start(Tag::Image { dest_url, .. }) => {
                spans.push(style(range.start, range.end, "link"));
                let src = &text[range.start..range.end];
                if src.starts_with("![") {
                    if let Some(idx) = src.rfind("](") {
                        spans.push(marker(range.start, range.start + 2));
                        spans.push(marker(range.start + idx, range.end));
                    }
                    // v1: solo imágenes en bloque — las que son el único
                    // contenido de su línea (salvo espacios). Con texto
                    // alrededor no se genera nada nuevo. La marca `![alt](src)`
                    // sigue visible y editable en todos los modos (la imagen
                    // pintada es aditiva, no sustituye).
                    let sola = alone_in_line(text, range.start, range.end);
                    if sola {
                        let raw_alt = src.find(']').map(|i| &src[2..i]).unwrap_or_default();
                        let (alt, options) = parse_alt_options(raw_alt);
                        // Las opciones son sintaxis, no contenido: se marcan
                        // y se encogen como los corchetes, y se revelan en la
                        // línea del cursor.
                        if !options.is_default() {
                            let fin_alt = range.start + 2 + raw_alt.len();
                            let desde = range.start + 2 + alt.len();
                            if desde < fin_alt {
                                spans.push(marker(desde, fin_alt));
                            }
                        }
                        // pulldown-cmark ya ha resuelto las reference-style.
                        let dest = dest_url.to_string();
                        let line = lines.line_of(range.start);
                        images.push(ImageRef {
                            line,
                            start: range.start,
                            end: range.end,
                            dest: dest.clone(),
                            alt: alt.clone(),
                            options,
                        });
                        // Una miniatura de YouTube en bloque no es una imagen
                        // cualquiera: es la tarjeta del vídeo.
                        match youtube_video_id(&dest) {
                            Some(id) => ornaments.push(Ornament::Youtube {
                                line,
                                url: youtube_watch_url(&id),
                                id,
                            }),
                            None => ornaments.push(Ornament::Image {
                                line,
                                dest,
                                alt,
                                options,
                                missing_text: None,
                            }),
                        }
                        // Reserva bajo la línea el hueco donde se pinta.
                        spans.push(gap_span(text, range.start, "imagegap"));
                    }
                }
            }

            Event::Start(Tag::BlockQuote(_)) => {
                let end = trim_nl(text, range.end);
                spans.push(style(range.start, end, "quote"));
                // Los `>` se ocultan siempre: la cita se marca con una barra
                // dibujada, y revelarlos desplazaría el texto al pasar el cursor.
                for (ls, le) in line_ranges(text, range.start, end) {
                    let n = quote_marker_len(&text[ls..le]);
                    if n > 0 {
                        spans.push(replaced(ls, ls + n));
                    }
                }
                ornaments.push(Ornament::Quote {
                    first: lines.line_of(range.start),
                    last: lines.line_of(end.saturating_sub(1).max(range.start)),
                });
            }

            Event::Start(Tag::List(_)) => list_depth += 1,
            Event::End(TagEnd::List(_)) => list_depth = list_depth.saturating_sub(1),
            Event::End(TagEnd::Table) => table_depth = table_depth.saturating_sub(1),
            Event::Start(Tag::Item) => {
                // En las listas anidadas pulldown empieza el rango en el
                // marcador, no en la línea. Si el tag no cubre el principio del
                // párrafo, GTK aplica el margen del nivel de arriba y la viñeta
                // se queda alineada con la lista padre.
                let line_start = text[..range.start].rfind('\n').map(|i| i + 1).unwrap_or(0);
                spans.push(style(
                    line_start,
                    trim_nl(text, range.end),
                    list_tag(list_depth),
                ));
                let src = &text[range.start..range.end];
                let lead = src.len() - src.trim_start_matches([' ', '\t']).len();
                if let Some((mlen, unordered)) = item_marker(&src[lead..]) {
                    let marker_start = range.start + lead;
                    let marker_end = marker_start + mlen;
                    if unordered {
                        // La viñeta se dibuja, así que sobran el guion y toda la
                        // sangría literal: el desplazamiento lo da el margen del
                        // tag y dejarla la sumaría dos veces.
                        spans.push(replaced(line_start, marker_end));
                        ornaments.push(Ornament::Bullet {
                            line: lines.line_of(marker_start),
                            depth: list_depth.max(1),
                        });
                    } else {
                        // En las ordenadas el número lleva información: se deja.
                        if line_start < marker_start {
                            spans.push(replaced(line_start, marker_start));
                        }
                        spans.push(style(marker_start, marker_end, "listmarker"));
                    }
                }
            }

            Event::TaskListMarker(checked) => {
                // El rango de pulldown cubre `[x]` pero no el espacio que sigue;
                // sin él quedaría una sangría suelta delante del texto.
                let mut end = range.end;
                while text.as_bytes().get(end) == Some(&b' ') {
                    end += 1;
                }
                spans.push(replaced(range.start, end));
                ornaments.push(Ornament::Checkbox {
                    line: lines.line_of(range.start),
                    checked,
                });
            }

            Event::Start(Tag::CodeBlock(kind)) => {
                // En un bloque indentado pulldown empieza el rango en el
                // primer carácter que no es espacio, así que la sangría de esa
                // línea se quedaba fuera del estilo y las siguientes no: las
                // líneas aparecían a distinta columna (#229). Se extiende el
                // rango al principio de la línea, como en los elementos de
                // lista.
                let start = match kind {
                    CodeBlockKind::Indented => lines.starts[lines.line_of(range.start)],
                    CodeBlockKind::Fenced(_) => range.start,
                };
                let end = trim_nl(text, range.end);
                spans.push(style(start, end, "codeblock"));
                let first = lines.line_of(range.start);
                let last = lines.line_of(end.saturating_sub(1).max(range.start));
                ornaments.push(Ornament::CodeBlock { first, last });

                if matches!(kind, CodeBlockKind::Fenced(_))
                    && !fenced_block_is_closed(text, range.start, range.end)
                {
                    // La valla abre y nunca cierra: el resto del documento se
                    // renderiza como un único bloque de código. Se avisa en la
                    // barra de estado y se ofrece cerrarla con una acción.
                    unclosed_fences.push(UnclosedFence {
                        line: lines.line_of(range.start) + 1,
                        offset: range.start,
                    });
                }

                if matches!(kind, CodeBlockKind::Fenced(_)) {
                    let block_lines = line_ranges(text, range.start, end);
                    // Valla de apertura: se ocultan las comillas y se deja el
                    // nombre del lenguaje como etiqueta pequeña.
                    if let Some(&(ls, le)) = block_lines.first() {
                        let line = &text[ls..le];
                        let fence = line
                            .bytes()
                            .take_while(|b| matches!(b, b'`' | b'~'))
                            .count();
                        if fence >= 3 {
                            spans.push(replaced(ls, ls + fence));
                            spans.push(style(ls + fence, le, "fence"));
                        }
                    }
                    // Valla de cierre: la línea entera se oculta y el hueco que
                    // deja sirve de margen inferior dentro de la caja.
                    if block_lines.len() > 1 {
                        if let Some(&(ls, le)) = block_lines.last() {
                            let line = text[ls..le].trim_start();
                            if line.starts_with("```") || line.starts_with("~~~") {
                                spans.push(replaced(ls, le));
                            }
                        }
                    }
                }
            }

            Event::Start(Tag::Table(_)) => {
                // La tabla va en monoespaciada (tag `table`, véase editor.rs):
                // el inline (strong, em, código) fluye dentro de las celdas y
                // la rejilla se calcula en celdas de carácter. La geometría de
                // las columnas sale de la fila delimitadora (anchos y
                // alineación) y el contenido de cada celda se recoloca con
                // `pads`, para no depender del relleno del fuente.
                table_depth += 1;
                let end = trim_nl(text, range.end);
                spans.push(style(range.start, end, "table"));
                let first = lines.line_of(range.start);
                let last = lines.line_of(end.saturating_sub(1).max(range.start));
                ornaments.push(Ornament::Table { first, last });

                let rows = line_ranges(text, range.start, end);
                // La primera línea del rango es la fila de cabecera.
                let header_start = rows.first().map(|&(ls, _)| ls);
                // Los pipes y el resto del markup son marcas sustituidas: en
                // WYSIWYG se encogen y su sitio lo ocupa el adorno (rejilla).
                for &(ls, le) in &rows {
                    if is_delimiter_row(&text[ls..le]) {
                        spans.push(replaced(ls, le));
                        spans.push(style(ls, le, "tablerule"));
                        ornaments.push(Ornament::TableRule {
                            line: lines.line_of(ls),
                        });
                        continue;
                    }
                    let row = &text[ls..le];
                    let bytes = row.as_bytes();
                    for (i, b) in bytes.iter().enumerate() {
                        if *b == b'|' && (i == 0 || bytes[i - 1] != b'\\') {
                            spans.push(replaced(ls + i, ls + i + 1));
                        }
                        // La `\` que escapa un pipe dentro de una celda es
                        // marca, no contenido: se encoge para que la celda
                        // muestre `|` a secas.
                        if *b == b'\\' && bytes.get(i + 1) == Some(&b'|') {
                            spans.push(replaced(ls + i, ls + i + 1));
                        }
                    }
                    // Cabecera: el texto de las celdas en negrita (span
                    // `tablehead`); los pipes quedan fuera.
                    if Some(ls) == header_start {
                        for (s, e) in cell_text_ranges(row) {
                            spans.push(style(ls + s, ls + e, "tablehead"));
                        }
                    }
                }

                if let Some(plan) = table_plan(text, &rows, &lines) {
                    let grid = ornaments.len();
                    ornaments.push(Ornament::TableGrid {
                        first,
                        last,
                        anchor: plan.anchor,
                        bounds: plan.bounds.clone(),
                        pads: Vec::new(),
                    });
                    pending_tables.push(PendingTable { grid, plan });
                }
            }

            Event::Html(_) | Event::InlineHtml(_) => {
                // Dentro de una tabla, `<br>` (la única forma estándar de meter
                // un salto en una celda) se oculta y se sustituye por un glifo
                // de retorno pintado por `MarkdownView`. Fuera de tablas lo
                // dejamos como cualquier otro HTML inline.
                if table_depth > 0 && is_br(&text[range.start..range.end]) {
                    spans.push(replaced(range.start, range.end));
                    ornaments.push(Ornament::Break {
                        offset: range.start,
                    });
                } else {
                    spans.push(style(range.start, trim_nl(text, range.end), "html"));
                    // `<iframe src="…/embed/ID">`: lo que hay dentro es una
                    // tarjeta de vídeo, no HTML suelto.
                    if let Some(id) = iframe_video_id(&text[range.start..range.end]) {
                        let line = lines.line_of(range.start);
                        ornaments.push(Ornament::Youtube {
                            line,
                            url: youtube_watch_url(&id),
                            id,
                        });
                        spans.push(gap_span(text, range.start, "youtubegap"));
                    }
                }
            }
            Event::FootnoteReference(_) => {
                // Queda solo el número, en volado: `[^` y `]` sobran.
                spans.push(style(range.start, range.end, "footnote"));
                let src = &text[range.start..range.end];
                if src.starts_with("[^") && src.ends_with(']') && src.len() > 3 {
                    spans.push(marker(range.start, range.start + 2));
                    spans.push(marker(range.end - 1, range.end));
                }
            }
            Event::Start(Tag::FootnoteDefinition(_)) => {
                spans.push(style(range.start, trim_nl(text, range.end), "footnotedef"))
            }
            Event::HardBreak => spans.push(marker(range.start, trim_nl(text, range.end))),

            Event::Rule => {
                // La línea queda vacía y la regla se pinta encima del hueco.
                let end = trim_nl(text, range.end);
                spans.push(replaced(range.start, end));
                ornaments.push(Ornament::Rule {
                    line: lines.line_of(range.start),
                });
            }

            _ => {}
        }
    }

    // Relleno de las celdas de tabla: se calcula aquí, y no al abrir la tabla,
    // porque los tramos que se encogen (pipes, markup) solo se conocen cuando
    // ha terminado el recorrido de eventos.
    let shrunk = shrunk_ranges(&spans);
    let mut rejillas_inviables = Vec::new();
    for pending in pending_tables {
        let (pads, inviable) = pending.plan.pads(text, &shrunk);
        if inviable {
            // Ninguna fila cabe en la geometría del delimitador: la rejilla
            // sería un abanico de líneas sobre el texto. En su lugar la tabla
            // se pinta como lienzo (celdas con texto envuelto por columna).
            rejillas_inviables.push(pending.grid);
            if let Some(canvas) = pending.plan.canvas(text, &lines) {
                ornaments.push(canvas);
            }
        } else {
            if let Some(Ornament::TableGrid { pads: slot, .. }) = ornaments.get_mut(pending.grid) {
                *slot = pads;
            }
            // A grid table also gets its canvas: when the grid is wider than
            // the text column, its rows would wrap across the grid lines, so
            // the editor shows the canvas instead (see `decorate`). The two
            // share the `anchor` line.
            if let Some(canvas) = pending.plan.canvas(text, &lines) {
                ornaments.push(canvas);
            }
        }
    }
    for &i in rejillas_inviables.iter().rev() {
        ornaments.remove(i);
    }

    // Un elemento de tarea genera viñeta y casilla; la casilla manda.
    let checkbox_lines: Vec<usize> = ornaments
        .iter()
        .filter_map(|o| match o {
            Ornament::Checkbox { line, .. } => Some(*line),
            _ => None,
        })
        .collect();
    ornaments.retain(|o| match o {
        Ornament::Bullet { line, .. } => !checkbox_lines.contains(line),
        _ => true,
    });

    // Tarjetas de YouTube. Además del enlace y del iframe que ya reconoce el
    // parser, una línea que solo contenga una URL de YouTube suelta también es
    // una tarjeta: sin `ENABLE_GFM` pulldown no crea enlace a partir de una URL
    // desnuda, así que hay que mirarlo aparte.
    let mut tarjetas: Vec<usize> = ornaments
        .iter()
        .filter_map(|o| match o {
            Ornament::Youtube { line, .. } => Some(*line),
            _ => None,
        })
        .collect();
    tarjetas.sort_unstable();
    tarjetas.dedup();
    for line in 0..lines.starts.len() {
        if tarjetas.contains(&line) {
            continue;
        }
        let raw = text[lines.starts[line]..lines.end_of_line(text, line)].trim();
        let raw = raw
            .strip_prefix('<')
            .and_then(|s| s.strip_suffix('>'))
            .unwrap_or(raw);
        let Some(id) = youtube_video_id(raw) else {
            continue;
        };
        tarjetas.push(line);
        ornaments.push(Ornament::Youtube {
            line,
            url: youtube_watch_url(&id),
            id,
        });
        spans.push(gap_span(text, lines.starts[line], "youtubegap"));
    }

    // Una línea lleva una sola tarjeta (un enlace con miniatura dentro genera
    // dos detecciones: la del enlace y la de la imagen) y, si la lleva, no
    // pinta además la imagen en bloque: la tarjeta ya la representa.
    if !tarjetas.is_empty() {
        let mut vistas: Vec<usize> = Vec::new();
        ornaments.retain(|o| match o {
            Ornament::Youtube { line, .. } => {
                if vistas.contains(line) {
                    false
                } else {
                    vistas.push(*line);
                    true
                }
            }
            Ornament::Image { line, .. } => !tarjetas.contains(line),
            _ => true,
        });
        spans.retain(|s| !(s.tag == "imagegap" && tarjetas.contains(&lines.line_of(s.start))));
    }

    let mut analysis = Analysis {
        spans,
        ornaments,
        images,
        unclosed_fences,
        links,
    };
    desplazar_offsets(&mut analysis, desplazamiento);
    analysis
}

/// Separa un BOM inicial del texto que se analiza.
///
/// Devuelve el texto sin él y su longitud en bytes, que es lo que hay que
/// sumar a cada offset para volver a hablar en coordenadas del buffer.
fn sin_bom(text: &str) -> (&str, usize) {
    match text.strip_prefix('\u{feff}') {
        Some(resto) => (resto, '\u{feff}'.len_utf8()),
        None => (text, 0),
    }
}

/// Devuelve los offsets de un análisis al texto original cuando se analizó sin
/// un BOM inicial. Los adornos se indexan por línea, y el BOM no añade líneas:
/// solo hay que mover los que guardan bytes (marcas de salto en tablas y
/// relleno de celdas).
fn desplazar_offsets(analysis: &mut Analysis, desplazamiento: usize) {
    if desplazamiento == 0 {
        return;
    }
    for span in &mut analysis.spans {
        span.start += desplazamiento;
        span.end += desplazamiento;
    }
    for imagen in &mut analysis.images {
        imagen.start += desplazamiento;
        imagen.end += desplazamiento;
    }
    for enlace in &mut analysis.links {
        enlace.start += desplazamiento;
        enlace.end += desplazamiento;
    }
    for valla in &mut analysis.unclosed_fences {
        valla.offset += desplazamiento;
    }
    for adorno in &mut analysis.ornaments {
        match adorno {
            Ornament::Break { offset } => *offset += desplazamiento,
            Ornament::TableGrid { pads, .. } => {
                for pad in pads {
                    pad.offset += desplazamiento;
                }
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Alineado de tablas
// ---------------------------------------------------------------------------

/// ¿Es este fragmento un `<br>` de HTML? Acepta `<br>`, `<br/>`, `<br />` y
/// cualquier combinación de mayúsculas/minúsculas. No acepta atributos
/// (`<br class="x">`) porque no aparecen en markdown a mano.
pub fn is_br(content: &str) -> bool {
    let lower = content.to_ascii_lowercase();
    let Some(inner) = lower.strip_prefix('<').and_then(|s| s.strip_suffix('>')) else {
        return false;
    };
    let inner = inner.trim_matches(|c: char| c == '/' || c.is_whitespace());
    inner == "br"
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    None,
    Left,
    Center,
    Right,
}

/// Parte una fila en celdas respetando los pipes escapados (`\|`).
fn split_row(row: &str) -> Vec<String> {
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut escaped = false;
    for ch in row.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
        } else if ch == '\\' {
            current.push(ch);
            escaped = true;
        } else if ch == '|' {
            cells.push(current.trim().to_string());
            current = String::new();
        } else {
            current.push(ch);
        }
    }
    cells.push(current.trim().to_string());

    // Los pipes exteriores son opcionales: si están, dejan una celda vacía a
    // cada lado que no representa ninguna columna.
    if row.trim_start().starts_with('|') && !cells.is_empty() {
        cells.remove(0);
    }
    if row.trim_end().ends_with('|') && !cells.is_empty() {
        cells.pop();
    }
    cells
}

fn alignment_of(cell: &str) -> Align {
    let c = cell.trim();
    match (c.starts_with(':'), c.ends_with(':')) {
        (true, true) => Align::Center,
        (true, false) => Align::Left,
        (false, true) => Align::Right,
        _ => Align::None,
    }
}

fn pad(cell: &str, width: usize, align: Align) -> String {
    let len = cell.chars().count();
    let missing = width.saturating_sub(len);
    match align {
        Align::Right => format!("{}{cell}", " ".repeat(missing)),
        Align::Center => {
            let left = missing / 2;
            format!("{}{cell}{}", " ".repeat(left), " ".repeat(missing - left))
        }
        _ => format!("{cell}{}", " ".repeat(missing)),
    }
}

/// Rangos de línea (primera, última inclusive) que pulldown-cmark reconoce
/// como tablas. Acotar con el parser evita absorber líneas ajenas que solo
/// contienen un `|` (una cabecera, una regla con pipes…) después de la tabla.
fn table_line_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    let lines = LineIndex::new(text);
    let mut out = Vec::new();
    for (event, range) in Parser::new_ext(text, opts).into_offset_iter() {
        if let Event::Start(Tag::Table(_)) = event {
            let first = lines.line_of(range.start);
            let last = lines.line_of(trim_nl(text, range.end).saturating_sub(1).max(range.start));
            out.push((first, last));
        }
    }
    out
}

fn delimiter_cell(width: usize, align: Align) -> String {
    let w = width.max(3);
    match align {
        Align::None => "-".repeat(w),
        Align::Left => format!(":{}", "-".repeat(w - 1)),
        Align::Right => format!("{}:", "-".repeat(w - 1)),
        Align::Center => format!(":{}:", "-".repeat(w - 2)),
    }
}

/// Reformatea todas las tablas del documento para que sus columnas queden
/// alineadas en el fuente. Devuelve `None` si no hay nada que cambiar.
///
/// Las tablas dentro de un bloque de código se dejan intactas: en el fuente son
/// texto de ejemplo, no tablas.
pub fn format_tables(text: &str) -> Option<String> {
    let lines: Vec<&str> = text.split('\n').collect();
    let tables = table_line_ranges(text);
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut i = 0;
    let mut in_fence = false;
    let mut changed = false;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            out.push(line.to_string());
            i += 1;
            continue;
        }

        let starts_table = !in_fence
            && line.contains('|')
            && i + 1 < lines.len()
            && is_delimiter_row(lines[i + 1])
            && split_row(lines[i + 1]).len() == split_row(line).len();

        if !starts_table {
            out.push(line.to_string());
            i += 1;
            continue;
        }

        // El cuerpo lo acota el parser: solo las líneas que forman la tabla
        // de verdad. Antes se absorbía cualquier línea posterior con un `|`,
        // aunque fuera una cabecera o un párrafo ajeno a la tabla.
        let Some(&(_, last)) = tables.iter().find(|(first, _)| *first == i) else {
            // La heurística local vio una tabla que el parser no reconoce:
            // no se toca nada.
            out.push(line.to_string());
            i += 1;
            continue;
        };
        let end = last + 1;

        let header = split_row(lines[i]);
        let aligns: Vec<Align> = split_row(lines[i + 1])
            .iter()
            .map(|c| alignment_of(c))
            .collect();
        let body: Vec<Vec<String>> = lines[i + 2..end].iter().map(|l| split_row(l)).collect();

        // Nunca se suelta una celda: las columnas cubren la cabecera Y la
        // fila más ancha del cuerpo (las celdas sobrantes antes se perdían).
        let columns = header
            .len()
            .max(body.iter().map(|row| row.len()).max().unwrap_or(0));
        let mut widths = vec![3usize; columns];
        for (width, cell) in widths.iter_mut().zip(header.iter()) {
            *width = (*width).max(cell.chars().count());
        }
        for row in &body {
            for (width, cell) in widths.iter_mut().zip(row.iter()) {
                *width = (*width).max(cell.chars().count());
            }
        }

        let render = |cells: &[String]| -> String {
            let mut s = String::from("|");
            for (c, width) in widths.iter().enumerate() {
                let cell = cells.get(c).map(|s| s.as_str()).unwrap_or("");
                let align = aligns.get(c).copied().unwrap_or(Align::None);
                s.push(' ');
                s.push_str(&pad(cell, *width, align));
                s.push_str(" |");
            }
            s
        };

        let mut table = vec![render(&header)];
        let mut delim = String::from("|");
        for (c, width) in widths.iter().enumerate() {
            delim.push(' ');
            delim.push_str(&delimiter_cell(
                *width,
                aligns.get(c).copied().unwrap_or(Align::None),
            ));
            delim.push_str(" |");
        }
        table.push(delim);
        table.extend(body.iter().map(|row| render(row)));

        // Conserva el EOL original de cada línea: en un documento CRLF las
        // líneas rehechas deben seguir llevando su "\r" (out se une con
        // "\n"), si no el fichero acaba con finales de línea mezclados.
        let table: Vec<String> = table
            .into_iter()
            .enumerate()
            .map(|(k, l)| {
                if lines[i + k].ends_with('\r') {
                    format!("{l}\r")
                } else {
                    l
                }
            })
            .collect();

        if table != lines[i..end] {
            changed = true;
        }
        out.extend(table);
        i = end;
    }

    changed.then(|| out.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spans(text: &str) -> Vec<Span> {
        analyze(text).spans
    }

    fn find<'a>(spans: &'a [Span], tag: &str) -> Vec<&'a Span> {
        spans.iter().filter(|s| s.tag == tag).collect()
    }

    /// Tramos de sintaxis (marca o sustitución) ordenados por posición:
    /// (inicio, fin, clase). Son los rangos cuya visibilidad decide el editor;
    /// los tests asertan sobre ellos, no sobre una visibilidad simulada.
    fn syntax(text: &str) -> Vec<(usize, usize, SpanKind)> {
        let mut v: Vec<_> = spans(text)
            .iter()
            .filter(|s| s.is_syntax())
            .map(|s| (s.start, s.end, s.kind))
            .collect();
        v.sort_by_key(|s| (s.0, s.1));
        v
    }

    #[test]
    fn cabecera_marca_las_almohadillas() {
        let text = "## Título\n";
        assert_eq!(find(&spans(text), "h2").len(), 1);
        // Las almohadillas (con el espacio) son marca sustituida: en WYSIWYG
        // se encogen y el título queda limpio; en «Atenuar» se atenúan.
        assert_eq!(syntax(text), vec![(0, 3, SpanKind::Replaced)]);
    }

    #[test]
    fn h1_y_h2_piden_filete_bajo_el_titulo_y_h3_no() {
        let a = analyze("# Uno\n\n## Dos\n\n### Tres\n");
        let reglas: Vec<usize> = a
            .ornaments
            .iter()
            .filter_map(|o| match o {
                Ornament::HeadingRule { line } => Some(*line),
                _ => None,
            })
            .collect();
        assert_eq!(reglas, vec![0, 2]);
        // La cabecera setext (H1) también lo pide.
        let setext = analyze("Título\n======\n");
        assert!(setext
            .ornaments
            .contains(&Ornament::HeadingRule { line: 0 }));
    }

    #[test]
    fn cabecera_setext_marca_el_subrayado() {
        let text = "Título\n======\n";
        assert_eq!(find(&spans(text), "h1").len(), 1);
        // El subrayado y el salto que lo precede quedan como marca sustituida
        // (ojo: «í» ocupa dos bytes, el subrayado empieza en el byte 8).
        assert_eq!(syntax(text), vec![(7, 14, SpanKind::Replaced)]);
    }

    /// #200: un `-` suelto debajo de un párrafo se está escribiendo (una lista
    /// o una regla), no es el subrayado de una cabecera.
    #[test]
    fn un_guion_suelto_no_convierte_el_parrafo_en_cabecera() {
        for text in ["Frase\n-\n", "Frase\n- \n", "Frase\n-"] {
            assert!(find(&spans(text), "h1").is_empty(), "{text:?} no es h1");
            assert!(find(&spans(text), "h2").is_empty(), "{text:?} no es h2");
            assert!(
                analyze(text).ornaments.is_empty(),
                "{text:?} no pide filete de cabecera"
            );
            // El guion queda como texto llano: ninguna marca lo esconde.
            assert!(syntax(text).is_empty(), "{text:?} deja ver el guion");
        }
    }

    /// #200: lo mismo con el subrayado de nivel 1, que es el que salía como H1.
    #[test]
    fn un_igual_suelto_no_convierte_el_parrafo_en_cabecera() {
        for text in ["Frase\n=\n", "Frase\n= \n"] {
            assert!(find(&spans(text), "h1").is_empty(), "{text:?} no es h1");
            assert!(
                analyze(text).ornaments.is_empty(),
                "{text:?} no pide filete de cabecera"
            );
            assert!(syntax(text).is_empty(), "{text:?} deja ver el subrayado");
        }
    }

    /// El subrayado de dos o más caracteres sigue siendo setext: es la forma
    /// normal de escribir la cabecera sin almohadillas.
    #[test]
    fn un_subrayado_largo_sigue_siendo_cabecera() {
        let text = "Frase\n--\n";
        assert_eq!(find(&spans(text), "h2").len(), 1);
        assert!(analyze(text)
            .ornaments
            .contains(&Ornament::HeadingRule { line: 0 }));
        assert_eq!(syntax(text), vec![(5, 8, SpanKind::Replaced)]);
    }

    /// Un `-` tras línea en blanco es un elemento de lista vacío, no un
    /// subrayado, y la regla nueva no debe tocarlo.
    #[test]
    fn un_guion_tras_linea_en_blanco_sigue_siendo_item_vacio() {
        assert_eq!(find(&spans("Frase\n\n-\n"), "li1").len(), 1);
    }

    #[test]
    fn negrita_y_cursiva() {
        assert_eq!(find(&spans("un **texto**\n"), "bold").len(), 1);
        assert_eq!(
            syntax("un **texto** y *otro*\n"),
            vec![
                (3, 5, SpanKind::Marker),
                (10, 12, SpanKind::Marker),
                (15, 16, SpanKind::Marker),
                (20, 21, SpanKind::Marker),
            ]
        );
    }

    #[test]
    fn los_marcadores_llevan_el_rango_de_su_elemento() {
        // Visibilidad por elemento (#117): cada marca conoce el rango completo
        // del elemento que delimita, y las dos marcas de un mismo elemento
        // comparten rango. Las de estilo (no marcas) no llevan rango.
        let spans = spans("un **texto** y *otro*\n");
        let elementos: Vec<(usize, usize, (usize, usize))> = spans
            .iter()
            .filter(|s| s.kind == SpanKind::Marker)
            .map(|s| (s.start, s.end, s.elemento))
            .collect();
        assert_eq!(
            elementos,
            vec![
                (3, 5, (3, 12)),
                (10, 12, (3, 12)),
                (15, 16, (15, 21)),
                (20, 21, (15, 21)),
            ]
        );
        let bold = find(&spans, "bold")[0];
        assert_eq!(bold.elemento, (0, 0), "los spans de estilo no llevan rango");
    }

    #[test]
    fn elemento_anidado_lleva_su_propio_rango_y_el_del_padre() {
        // `**a *b* c**`: las marcas de la cursiva anidada apuntan a la
        // cursiva; las de la negrita, a la negrita entera. Con el cursor dentro
        // de la cursiva se revelan ambas (sus rangos contienen al cursor).
        let spans = spans("**a *b* c**\n");
        let elementos: Vec<(usize, usize, (usize, usize))> = spans
            .iter()
            .filter(|s| s.kind == SpanKind::Marker)
            .map(|s| (s.start, s.end, s.elemento))
            .collect();
        assert_eq!(
            elementos,
            vec![
                (0, 2, (0, 11)),
                (9, 11, (0, 11)),
                (4, 5, (4, 7)),
                (6, 7, (4, 7)),
            ]
        );
    }

    #[test]
    fn el_codigo_inline_lleva_el_rango_con_los_backticks() {
        let spans = spans("esto es ``a ` b`` fin");
        let elementos: Vec<(usize, usize, (usize, usize))> = spans
            .iter()
            .filter(|s| s.kind == SpanKind::Marker)
            .map(|s| (s.start, s.end, s.elemento))
            .collect();
        assert_eq!(elementos, vec![(8, 10, (8, 17)), (15, 17, (8, 17))]);
    }

    #[test]
    fn codigo_en_linea_con_varios_backticks() {
        assert_eq!(
            syntax("esto es ``a ` b`` fin"),
            vec![(8, 10, SpanKind::Marker), (15, 17, SpanKind::Marker)]
        );
    }

    #[test]
    fn enlace_marca_la_url() {
        assert_eq!(
            syntax("ver [la web](https://ej.com) ya"),
            vec![(4, 5, SpanKind::Marker), (11, 28, SpanKind::Marker)]
        );
    }

    #[test]
    fn enlace_automatico_marca_los_angulos() {
        assert_eq!(
            syntax("ver <https://ej.com> ya"),
            vec![(4, 5, SpanKind::Marker), (19, 20, SpanKind::Marker)]
        );
    }

    #[test]
    fn imagen_marca_las_marcas() {
        assert_eq!(
            syntax("![gato](/tmp/g.png)"),
            vec![(0, 2, SpanKind::Marker), (6, 19, SpanKind::Marker)]
        );
    }

    #[test]
    fn cita_marca_el_mayor_que_y_pide_barra() {
        let a = analyze("> una cita\n> y otra\n");
        assert_eq!(
            syntax("> una cita\n> y otra\n"),
            vec![(0, 2, SpanKind::Replaced), (11, 13, SpanKind::Replaced)]
        );
        assert_eq!(a.ornaments, vec![Ornament::Quote { first: 0, last: 1 }]);
    }

    #[test]
    fn lista_sin_ordenar_cambia_el_guion_por_una_vineta() {
        let a = analyze("- uno\n- dos\n");
        assert_eq!(
            syntax("- uno\n- dos\n"),
            vec![(0, 2, SpanKind::Replaced), (6, 8, SpanKind::Replaced)]
        );
        assert_eq!(
            a.ornaments,
            vec![
                Ornament::Bullet { line: 0, depth: 1 },
                Ornament::Bullet { line: 1, depth: 1 },
            ]
        );
    }

    #[test]
    fn la_sangria_literal_de_una_lista_anidada_es_sustituida() {
        // La sangría la pone el margen del tag; el texto no debe llevarla dos veces.
        assert_eq!(
            syntax("- uno\n    - dos\n"),
            vec![(0, 2, SpanKind::Replaced), (6, 12, SpanKind::Replaced)]
        );
    }

    #[test]
    fn lista_ordenada_conserva_el_numero() {
        let a = analyze("1. uno\n2. dos\n");
        assert!(syntax("1. uno\n2. dos\n").is_empty());
        assert_eq!(find(&a.spans, "listmarker").len(), 2);
        assert!(a.ornaments.is_empty());
    }

    #[test]
    fn lista_anidada_usa_mas_sangria_y_otra_vineta() {
        let a = analyze("- uno\n    - dos\n");
        assert_eq!(find(&a.spans, "li2").len(), 1);
        assert!(a
            .ornaments
            .contains(&Ornament::Bullet { line: 1, depth: 2 }));
    }

    #[test]
    fn tareas_producen_casillas() {
        let a = analyze("- [x] hecho\n- [ ] pendiente\n");
        // Viñeta y casilla de cada elemento, sustituidas por adornos.
        assert_eq!(
            syntax("- [x] hecho\n- [ ] pendiente\n"),
            vec![
                (0, 2, SpanKind::Replaced),
                (2, 6, SpanKind::Replaced),
                (12, 14, SpanKind::Replaced),
                (14, 18, SpanKind::Replaced),
            ]
        );
        assert!(a.ornaments.contains(&Ornament::Checkbox {
            line: 0,
            checked: true
        }));
        assert!(a.ornaments.contains(&Ornament::Checkbox {
            line: 1,
            checked: false
        }));
    }

    #[test]
    fn una_tarea_no_lleva_ademas_vineta() {
        let a = analyze("- [x] hecho\n");
        assert!(!a
            .ornaments
            .iter()
            .any(|o| matches!(o, Ornament::Bullet { .. })));
    }

    #[test]
    fn bloque_de_codigo_pide_caja_y_marca_las_vallas() {
        let text = "```rust\nfn main() {}\n```\n";
        let a = analyze(text);
        assert_eq!(find(&a.spans, "codeblock").len(), 1);
        assert!(a
            .ornaments
            .contains(&Ornament::CodeBlock { first: 0, last: 2 }));
        // Se sustituyen las comillas de apertura (el nombre del lenguaje queda
        // como etiqueta) y la línea entera de la valla de cierre.
        assert_eq!(
            syntax(text),
            vec![(0, 3, SpanKind::Replaced), (21, 24, SpanKind::Replaced)]
        );
        assert_eq!(find(&a.spans, "fence").len(), 1);
    }

    #[test]
    fn el_bloque_indentado_incluye_la_sangria_de_la_primera_linea() {
        // pulldown recorta la sangría de la primera línea del rango del
        // bloque, pero las siguientes conservan la suya: sin extenderlo, las
        // líneas se pintan a distinta columna (#229).
        let text = "    * esta debería alinearse\n    * con esta\n";
        let a = analyze(text);
        let bloque = a
            .spans
            .iter()
            .find(|s| s.tag == "codeblock")
            .expect("falta el span del bloque");
        assert_eq!(bloque.start, 0);
        assert_eq!(bloque.end, text.trim_end_matches('\n').len());
        assert!(a
            .ornaments
            .contains(&Ornament::CodeBlock { first: 0, last: 1 }));
    }

    #[test]
    fn el_markdown_dentro_de_codigo_no_se_decora() {
        assert!(find(&spans("```\nesto **no** es negrita\n```\n"), "bold").is_empty());
    }

    #[test]
    fn la_regla_sustituye_la_linea_para_dibujarla() {
        let a = analyze("uno\n\n---\n\ndos\n");
        assert!(a.ornaments.contains(&Ornament::Rule { line: 2 }));
        assert_eq!(
            syntax("uno\n\n---\n\ndos\n"),
            vec![(5, 8, SpanKind::Replaced)]
        );
    }

    #[test]
    fn las_notas_al_pie_marcan_los_corchetes() {
        let text = "Texto[^1].\n\n[^1]: La nota.\n";
        assert_eq!(
            syntax(text),
            vec![(5, 7, SpanKind::Marker), (8, 9, SpanKind::Marker)]
        );
        assert_eq!(find(&spans(text), "footnotedef").len(), 1);
    }

    #[test]
    fn tabla_tiene_tramo_de_bloque() {
        let a = analyze("| a | b |\n|---|---|\n| 1 | 2 |\n");
        assert_eq!(find(&a.spans, "table").len(), 1);
    }

    #[test]
    fn los_tramos_caen_en_fronteras_de_caracter() {
        let text = "# Ñandú **café** y `añejo`\n- ítem\n> cita\n";
        for s in spans(text) {
            assert!(text.is_char_boundary(s.start), "{s:?}");
            assert!(text.is_char_boundary(s.end), "{s:?}");
        }
    }

    #[test]
    fn los_adornos_apuntan_a_lineas_existentes() {
        let text = "# T\n\n- uno\n- [x] dos\n\n> cita\n\n```\nx\n```\n\n---\n";
        let total = text.lines().count();
        for o in analyze(text).ornaments {
            let max = match o {
                Ornament::Bullet { line, .. }
                | Ornament::Checkbox { line, .. }
                | Ornament::Rule { line }
                | Ornament::TableRule { line }
                | Ornament::HeadingRule { line }
                | Ornament::Image { line, .. }
                | Ornament::Youtube { line, .. } => line,
                Ornament::Quote { last, .. }
                | Ornament::CodeBlock { last, .. }
                | Ornament::Table { last, .. }
                | Ornament::TableGrid { last, .. }
                | Ornament::TableCanvas { last, .. } => last,
                // Break va por offset, no por línea: se comprueba aparte en
                // su test propio.
                Ornament::Break { .. } => continue,
            };
            assert!(max < total, "{o:?} fuera de rango ({total} líneas)");
        }
    }

    #[test]
    fn la_fila_de_guiones_se_sustituye_y_pide_una_linea() {
        let text = "| a | b |\n|---|---|\n| 1 | 2 |\n";
        let a = analyze(text);
        assert!(a.ornaments.contains(&Ornament::TableRule { line: 1 }));
        assert!(a.ornaments.contains(&Ornament::Table { first: 0, last: 2 }));
        // Los pipes también son marcas sustituidas (se encogen en WYSIWYG).
        assert_eq!(
            syntax(text),
            vec![
                (0, 1, SpanKind::Replaced),
                (4, 5, SpanKind::Replaced),
                (8, 9, SpanKind::Replaced),
                (10, 19, SpanKind::Replaced),
                (20, 21, SpanKind::Replaced),
                (24, 25, SpanKind::Replaced),
                (28, 29, SpanKind::Replaced),
            ]
        );
    }

    #[test]
    fn los_pipes_de_tabla_son_marcas_sustituidas() {
        // Tres por fila de contenido, dos filas: se encogen en WYSIWYG y el
        // widget dibuja un separador vertical en su sitio.
        let a = analyze("| a | b |\n|---|---|\n| 1 | 2 |\n");
        let pipes = a
            .spans
            .iter()
            .filter(|s| s.kind == SpanKind::Replaced && s.end == s.start + 1)
            .count();
        assert_eq!(pipes, 6);
    }

    #[test]
    fn la_cabecera_de_tabla_lleva_tablehead_sobre_el_texto_de_las_celdas() {
        let text = "| a | b |\n|---|---|\n| 1 | 2 |\n";
        let a = analyze(text);
        let heads = find(&a.spans, "tablehead");
        assert_eq!(heads.len(), 2);
        assert_eq!(&text[heads[0].start..heads[0].end], "a");
        assert_eq!(&text[heads[1].start..heads[1].end], "b");
        // Solo la cabecera: el cuerpo no lleva tablehead.
        assert!(heads.iter().all(|s| s.end <= 9));
    }

    #[test]
    fn is_br_reconoce_las_variantes_comunes() {
        for ok in ["<br>", "<br/>", "<br />", "<BR>", "<Br/>", "<BR />"] {
            assert!(is_br(ok), "{ok:?} debería contar como <br>");
        }
        for ko in ["<br class=\"x\">", "<b>", "<brown>", "br", ""] {
            assert!(!is_br(ko), "{ko:?} NO debería contar como <br>");
        }
    }

    #[test]
    fn br_dentro_de_tabla_se_sustituye_y_genera_adorno() {
        let text = "| a | b |\n|---|---|\n| x<br>y | z |\n";
        let a = analyze(text);
        // El `<br>` debe quedar como marca sustituida (Replaced), no como html.
        let brs = a
            .spans
            .iter()
            .filter(|s| s.kind == SpanKind::Replaced && text[s.start..s.end].contains("br"))
            .count();
        assert_eq!(brs, 1, "debe haber exactamente un <br> sustituido");
        assert!(a
            .ornaments
            .iter()
            .any(|o| matches!(o, Ornament::Break { .. })));
        // Y nada con tag `html` dentro de la tabla.
        assert_eq!(find(&a.spans, "html").len(), 0);
    }

    #[test]
    fn br_fuera_de_tabla_queda_como_html() {
        let text = "línea uno<br>línea dos\n";
        let a = analyze(text);
        assert_eq!(find(&a.spans, "html").len(), 1);
        assert!(!a
            .ornaments
            .iter()
            .any(|o| matches!(o, Ornament::Break { .. })));
    }

    #[test]
    fn inline_dentro_de_celda_genera_tramos_propios() {
        // El cambio clave de esta iteración: el interior de las celdas ya no
        // va solo en el span `table`; el inline (strong, code) genera sus
        // propios tramos, que el editor aplicará encima.
        let text = "| a | b |\n|---|---|\n| **x** | `y` |\n";
        let a = analyze(text);
        assert!(!find(&a.spans, "bold").is_empty(), "bold dentro de celda");
        assert!(
            !find(&a.spans, "tablecode").is_empty(),
            "código dentro de celda"
        );
    }

    #[test]
    fn los_delimitadores_inline_de_tabla_son_siempre_sustituidos() {
        // En las tablas los delimitadores (`**`, `*`, backticks) se marcan como
        // Replaced, no como Marker: las marcas normales se ven siempre en este
        // GTK y, sobre el texto en negrita, descuadrarían la celda. Como
        // sustituidos se encogen (manda la rejilla) y solo se revelan en la
        // línea del cursor, que es donde el usuario edita el fuente.
        let text = "| **a** | `b` |\n|---|---|\n| *c* | d |\n";
        let a = analyze(text);
        assert!(
            !a.spans.iter().any(|s| s.kind == SpanKind::Marker),
            "ninguna marca `Marker` debe quedar dentro de la tabla: {a:?}"
        );
        // Los pipes, los dos delimitadores de `**a**`, los dos de `` `b` ``,
        // la fila de guiones y los dos de `*c*`, por orden de posición.
        assert_eq!(
            syntax(text),
            vec![
                (0, 1, SpanKind::Replaced),
                (2, 4, SpanKind::Replaced),
                (5, 7, SpanKind::Replaced),
                (8, 9, SpanKind::Replaced),
                (10, 11, SpanKind::Replaced),
                (12, 13, SpanKind::Replaced),
                (14, 15, SpanKind::Replaced),
                (16, 25, SpanKind::Replaced),
                (26, 27, SpanKind::Replaced),
                (28, 29, SpanKind::Replaced),
                (30, 31, SpanKind::Replaced),
                (32, 33, SpanKind::Replaced),
                (36, 37, SpanKind::Replaced),
            ]
        );
    }

    /// Rejilla de la primera tabla del documento, tal como la ve el pintor:
    /// `(primera línea, última línea, línea delimitadora, fronteras, rellenos)`.
    fn grid(text: &str) -> (usize, usize, usize, Vec<usize>, Vec<TablePad>) {
        analyze(text)
            .ornaments
            .into_iter()
            .find_map(|o| match o {
                Ornament::TableGrid {
                    first,
                    last,
                    anchor,
                    bounds,
                    pads,
                } => Some((first, last, anchor, bounds, pads)),
                _ => None,
            })
            .expect("la tabla no generó rejilla")
    }

    /// Posición final (en celdas de carácter) del byte `at` de una fila, tras
    /// aplicar los rellenos: simula el avance del render (una celda por
    /// carácter salvo los encogidos) y suma cada relleno en su ancla. Es la
    /// comprobación independiente de que el contenido cae en su columna.
    fn reubicado(text: &str, row_start: usize, at: usize, pads: &[TablePad]) -> f32 {
        let shrunk = shrunk_ranges(&spans(text));
        let mut pos = 0.0f32;
        for (i, _) in text[row_start..at].char_indices() {
            let byte = row_start + i;
            pos += if is_shrunk(byte, &shrunk) {
                SHRUNK_CELLS
            } else {
                1.0
            };
            if let Some(pad) = pads.iter().find(|p| p.offset == byte) {
                pos += pad.cells;
            }
        }
        pos
    }

    #[test]
    fn la_rejilla_sale_de_la_fila_de_guiones() {
        // Una sola rejilla por tabla (no una línea por pipe) y sus fronteras
        // son los pipes de la fila delimitadora, no los de cada fila.
        let text = "| a | b |\n|---|---|\n| 1 | 2 |\n";
        let (first, last, anchor, bounds, _) = grid(text);
        assert_eq!((first, last, anchor), (0, 2, 1));
        assert_eq!(bounds, vec![0, 4, 8]);
        let grids = analyze(text)
            .ornaments
            .iter()
            .filter(|o| matches!(o, Ornament::TableGrid { .. }))
            .count();
        assert_eq!(grids, 1, "una rejilla por tabla");
    }

    #[test]
    fn el_contenido_cae_en_la_columna_que_marca_la_fila_de_guiones() {
        // Tabla rellenada en el fuente: el primer relleno compensa el ancho
        // que el pipe encogido deja de ocupar y la columna alineada a la
        // derecha corre su contenido hasta el borde de la columna.
        let text = "| Command    | Precio |\n| ---------- | -----: |\n| git status |    $12 |\n";
        let (_, _, _, bounds, pads) = grid(text);
        assert_eq!(bounds, vec![0, 13, 22]);
        let body = text.len() - "| git status |    $12 |".len() - 1;
        // Primera columna: `Command` y `git status` (10 celdas) empiezan bajo
        // el primer guion de la fila delimitadora.
        assert!((reubicado(text, 0, 2, &pads) - 2.0).abs() < 0.01);
        assert!((reubicado(text, body, body + 2, &pads) - 2.0).abs() < 0.01);
        // Columna derecha: `Precio` (6) y `$12` (3) acaban en el borde derecho
        // de la columna (celda 21).
        assert!((reubicado(text, 0, 15, &pads) + 6.0 - 21.0).abs() < 0.01);
        assert!((reubicado(text, body, body + 18, &pads) + 3.0 - 21.0).abs() < 0.01);
    }

    #[test]
    fn la_rejilla_no_depende_del_relleno_del_fuente() {
        // La misma tabla sin rellenar: la geometría es idéntica (sale de la
        // fila de guiones) y el contenido acaba en la misma columna aunque su
        // celda tenga otro ancho.
        let text = "| C | P |\n| ---------- | -----: |\n| x | 1 |\n";
        let (_, _, _, bounds, pads) = grid(text);
        assert_eq!(bounds, vec![0, 13, 22]);
        let body = text.len() - "| x | 1 |".len() - 1;
        assert!((reubicado(text, 0, 2, &pads) - 2.0).abs() < 0.01);
        assert!((reubicado(text, body, body + 2, &pads) - 2.0).abs() < 0.01);
        assert!((reubicado(text, 0, 6, &pads) + 1.0 - 21.0).abs() < 0.01);
        assert!((reubicado(text, body, body + 6, &pads) + 1.0 - 21.0).abs() < 0.01);
    }

    #[test]
    fn la_alineacion_de_la_fila_de_guiones_situa_el_contenido() {
        // Columnas de 6 guiones con contenido de una celda: izquierda al
        // principio, centrada en medio, derecha al final. Es la alineación
        // aplicada por el render, no por los espacios del fuente.
        let text = "| a | b | c |\n| :----- | :----: | -----: |\n| x | y | z |\n";
        let (_, _, _, bounds, pads) = grid(text);
        assert_eq!(bounds, vec![0, 9, 18, 27]);
        let body = text.len() - "| x | y | z |".len() - 1;
        let sitio = |at: usize| reubicado(text, body, at, &pads);
        assert!((sitio(body + 2) - 2.0).abs() < 0.01, "{:?}", pads);
        assert!((sitio(body + 6) - 13.5).abs() < 0.01, "{:?}", pads);
        assert!((sitio(body + 10) - 25.0).abs() < 0.01, "{:?}", pads);
    }

    #[test]
    fn tabla_con_todo_el_contenido_mas_ancha_que_la_geometria_no_genera_rejilla() {
        // Delimitadores triviales (`|---|`) con celdas de prosa larga: ninguna
        // fila cabe en la geometría, así que no hay rejilla que pintar (sería
        // un abanico de líneas sobre el texto). La tabla sigue siendo bloque
        // (caja y filete de cabecera) y las celdas de la cabecera siguen en
        // negrita.
        let text = "| Informe | Archivo |\n|---|---|\n\
                    | **Nutri** (Test de Nutrición 24Genetics) | G000952966_Nutri.pdf |\n";
        let ornaments = analyze(text).ornaments;
        assert!(
            ornaments
                .iter()
                .all(|o| !matches!(o, Ornament::TableGrid { .. })),
            "la rejilla inviable no se emite: {ornaments:?}"
        );
        assert!(ornaments
            .iter()
            .any(|o| matches!(o, Ornament::Table { .. })));
        assert!(ornaments
            .iter()
            .any(|o| matches!(o, Ornament::TableRule { .. })));
    }

    #[test]
    fn tabla_inviable_emite_lienzo_con_el_texto_plano_de_las_celdas() {
        // La tabla inviable del test anterior ahora se pinta como lienzo: se
        // emite el adorno con las filas, la cabecera marcada y las marcas
        // inline de las celdas ya quitadas.
        let text = "| Informe | Archivo |\n|---|---|\n\
                    | **Nutri** (Test) | G000952966_Nutri.pdf |\n";
        let ornaments = analyze(text).ornaments;
        let Some(Ornament::TableCanvas { columns, rows, .. }) = ornaments
            .iter()
            .find(|o| matches!(o, Ornament::TableCanvas { .. }))
        else {
            panic!("la tabla inviable debería tener lienzo: {ornaments:?}");
        };
        assert_eq!(columns.len(), 2, "dos columnas");
        assert_eq!(rows.len(), 2, "cabecera y una fila de contenido");
        assert!(rows[0].header, "la primera fila es la cabecera");
        let texto = |celda: &[Run]| {
            celda
                .iter()
                .map(|t| t.text.as_str())
                .collect::<Vec<_>>()
                .join("")
        };
        assert_eq!(texto(&rows[0].cells[0]), "Informe");
        assert_eq!(texto(&rows[0].cells[1]), "Archivo");
        assert!(!rows[1].header);
        assert_eq!(texto(&rows[1].cells[0]), "Nutri (Test)", "marca ** quitada");
        // Y la negrita del fuente se conserva como estilo del tramo.
        assert!(
            rows[1].cells[0].iter().any(|t| t.bold && t.text == "Nutri"),
            "el tramo **Nutri** pinta en negrita"
        );
        assert_eq!(texto(&rows[1].cells[1]), "G000952966_Nutri.pdf");
    }

    #[test]
    fn lienzo_ignora_las_celdas_que_sobran_de_una_fila() {
        // Una fila con más celdas que columnas (la delimitadora define 4 y la
        // fila trae 5) manda la tabla al lienzo, y el lienzo no puede emitir
        // una fila con más celdas que columnas: al pintar se indexaría
        // `col_widths[4]` y reventaría con "index out of bounds" (#176).
        let text = "| a | b | c | d |\n|---|---|---|---|\n| 1 | 2 | 3 | 4 | 5 |\n";
        let ornaments = analyze(text).ornaments;
        let Some(Ornament::TableCanvas { columns, rows, .. }) = ornaments
            .iter()
            .find(|o| matches!(o, Ornament::TableCanvas { .. }))
        else {
            panic!("la tabla con celdas de sobra debería tener lienzo: {ornaments:?}");
        };
        let layout = canvas_layout(columns, rows, 40.0).expect("layout");
        assert_eq!(layout.col_widths.len(), columns.len());
        for fila in &layout.cells {
            assert!(
                fila.len() <= layout.col_widths.len(),
                "ninguna fila puede tener más celdas que columnas: {fila:?}"
            );
        }
    }

    #[test]
    fn lienzo_deja_la_celda_vacia_en_su_columna() {
        // The second row has an empty third cell. The cells after it stay in
        // their own columns instead of moving one column left.
        let text = "| a | b | c | d |\n|---|---|---|---|\n\
                    | 1 | a long cell of prose | | 4 |\n";
        let ornaments = analyze(text).ornaments;
        let Some(Ornament::TableCanvas { rows, .. }) = ornaments
            .iter()
            .find(|o| matches!(o, Ornament::TableCanvas { .. }))
        else {
            panic!("the table should have a canvas: {ornaments:?}");
        };
        let texto = |celda: &[Run]| celda.iter().map(|t| t.text.as_str()).collect::<String>();
        let fila: Vec<String> = rows[1].cells.iter().map(|c| texto(c)).collect();
        assert_eq!(fila, ["1", "a long cell of prose", "", "4"]);
    }

    #[test]
    fn parse_marcas_deja_el_texto_y_marca_la_negrita() {
        let plano = |tramos: &[Run]| {
            tramos
                .iter()
                .map(|t| t.text.as_str())
                .collect::<Vec<_>>()
                .join("")
        };
        let tramos = parse_cell_segments("**Dieta** y *peso* con `código` y ~~nada~~");
        assert_eq!(plano(&tramos), "Dieta y peso con código y nada");
        assert!(
            tramos.iter().any(|t| t.bold && t.text == "Dieta"),
            "**Dieta** es tramo en negrita"
        );
        assert!(
            tramos.iter().all(|t| t.text != "peso" || !t.bold),
            "*peso* se pinta sin negrita (de momento sin cursiva)"
        );
        let tramos = parse_cell_segments("[enlace](https://ejemplo.com) e ![alt](img.png)");
        assert_eq!(plano(&tramos), "enlace e alt");
        let tramos = parse_cell_segments("texto <br> con   muchos   espacios");
        let texto = plano(&tramos);
        eprintln!("DEBUG plano: {texto:?}");
        assert_eq!(texto, "texto con muchos espacios");
    }

    #[test]
    fn lienzo_normaliza_pesos_y_envuelve_por_palabras() {
        use super::{canvas_layout, wrap_segments, Align, CanvasRow, Run};
        let columns = vec![(Align::Left, 3), (Align::Right, 6)];
        let rows = vec![
            CanvasRow {
                line: 0,
                header: true,
                cells: vec![vec![Run::plain("Día")], vec![Run::plain("Tarea")]],
            },
            CanvasRow {
                line: 1,
                header: false,
                cells: vec![
                    vec![Run::plain("Lunes")],
                    vec![Run::plain("redactar el informe completo")],
                ],
            },
        ];
        // Pesos por contenido: col0 = 5 (delimitador 3, celdas 3 y 5); col1 =
        // 28 (su celda más larga). Los suelos (palabra más larga + padding)
        // son 9 y 12.
        //
        // Over 30 cells the weights give 4.55 and 25.45; col0 rises to its
        // floor (9) and the excess (4.45) comes out of col1's room above its
        // floor: 9 and 21, exactly 30.
        let layout = canvas_layout(&columns, &rows, 30.0).expect("layout");
        assert!(
            (layout.col_widths[0] - 9.0).abs() < 0.01 && (layout.col_widths[1] - 21.0).abs() < 0.01,
            "{:?}",
            layout.col_widths
        );
        // Over 20 cells the floors alone (21) do not fit: both columns keep
        // their floor and the canvas is one cell wider than the text column,
        // which the view scrolls sideways.
        let layout = canvas_layout(&columns, &rows, 20.0).expect("layout");
        assert_eq!(layout.col_widths, vec![9.0, 12.0]);
        // La celda larga (26 letras + espacios) envuelve en tres líneas con
        // 12 celdas de columna.
        assert_eq!(layout.row_lines, vec![1, 3]);
        assert_eq!(layout.cells[1][1].len(), 3);
        // A very narrow column still gives a layout, never `None`.
        assert!(canvas_layout(&columns, &rows, 4.0).is_some());
        // Envoltura simple: no parte palabras.
        let lineas = wrap_segments(&[Run::plain("aa bb cc")], 5);
        let texto = |l: &[Run]| {
            l.iter()
                .map(|t| t.text.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        };
        assert_eq!(texto(&lineas[0]), "aa bb");
        assert_eq!(texto(&lineas[1]), "cc");
        // Palabra imposible: la parte sin desbordar.
        let lineas = wrap_segments(&[Run::plain("abcdefgh")], 3);
        let texto = |l: &[Vec<Run>]| {
            l.iter()
                .map(|l2| l2.iter().map(|t| t.text.as_str()).collect::<String>())
                .collect::<Vec<_>>()
                .join("|")
        };
        assert_eq!(texto(&lineas), "abc|def|gh");
        assert_eq!(lineas.len(), 3);
        // La negrita sobrevive a la envoltura.
        let lineas = wrap_segments(
            &[Run {
                text: "aa bb".into(),
                bold: true,
            }],
            3,
        );
        assert!(lineas[0].iter().all(|t| t.bold));
    }

    #[test]
    fn tabla_con_una_fila_que_desborda_pasa_a_lienzo() {
        // Una sola fila desbordada rompe la rejilla igual que una tabla entera
        // inviable: la fila se renderiza más ancha que la tabla y, si supera el
        // ancho visible, envuelve y su continuación cae fuera de su columna
        // (#124, «tables are borked»). El desborde de una fila manda la tabla
        // al lienzo pintado, que envuelve el texto dentro de su columna.
        let text = "| a | b |\n|---|---|\n| 1 | 2 |\n| desbordaaaaa | 2 |\n";
        let ornaments = analyze(text).ornaments;
        assert!(
            ornaments
                .iter()
                .all(|o| !matches!(o, Ornament::TableGrid { .. })),
            "la rejilla con filas desbordadas no se emite: {ornaments:?}"
        );
        assert!(ornaments
            .iter()
            .any(|o| matches!(o, Ornament::TableCanvas { .. })));
    }

    #[test]
    fn el_relleno_del_ancla_que_abre_la_fila_se_dobla() {
        // GTK aplica la mitad del `letter-spacing` cuando el tag empieza en el
        // primer carácter de su línea: el ancla que abre la fila se compensa
        // doblando las unidades. Una celda de 8,8 px son 9011 unidades Pango.
        assert_eq!(pad_units(1.0, 8.8, false), 9011);
        assert_eq!(pad_units(1.0, 8.8, true), 18022);
        assert_eq!(pad_units(0.0, 8.8, true), 0);
        // Sin avance medido (vista sin maquetar) no hay relleno posible.
        assert_eq!(pad_units(3.0, 0.0, true), 0);
    }

    #[test]
    fn el_codigo_dentro_de_una_tabla_no_cambia_de_escala() {
        // `code` va a escala 0.9; dentro de una tabla la rejilla se calcula en
        // celdas, así que el código usa `tablecode` (misma escala que la fila).
        let dentro = "| a | b |\n|---|---|\n| `x` | 2 |\n";
        assert_eq!(find(&spans(dentro), "tablecode").len(), 1);
        assert!(find(&spans(dentro), "code").is_empty());
        assert_eq!(find(&spans("un `x` suelto\n"), "code").len(), 1);
    }

    #[test]
    fn alinear_una_tabla_desalineada() {
        let entrada = "Markdown | Less | Pretty\n--- | --- | ---\n*Still* | `renders` | **nicely**\n1 | 2 | 3\n";
        let esperado = [
            "| Markdown | Less      | Pretty     |",
            "| -------- | --------- | ---------- |",
            "| *Still*  | `renders` | **nicely** |",
            "| 1        | 2         | 3          |",
            "",
        ]
        .join("\n");
        assert_eq!(format_tables(entrada).unwrap(), esperado);
    }

    #[test]
    fn alinear_respeta_los_dos_puntos_de_alineacion() {
        let entrada = "| a | b | c |\n| :--- | :---: | ---: |\n| 1 | 2 | 3 |\n";
        let salida = format_tables(entrada).unwrap();
        // Ancho mínimo de columna: tres guiones.
        assert!(salida.contains("| :-- | :-: | --: |"), "{salida}");
        // La celda derecha se rellena por la izquierda.
        assert!(salida.contains("|   3 |"), "{salida}");
    }

    #[test]
    fn alinear_no_toca_las_tablas_dentro_de_un_bloque_de_codigo() {
        let entrada = "```\na | b\n--- | ---\n1 | 2\n```\n";
        assert_eq!(format_tables(entrada), None);
    }

    #[test]
    fn alinear_devuelve_none_si_ya_esta_alineada() {
        let entrada = "| a   | b   |\n| --- | --- |\n| 1   | 2   |\n";
        assert_eq!(format_tables(entrada), None);
    }

    #[test]
    fn alinear_respeta_los_pipes_escapados() {
        let entrada = "| Name | Character |\n| --- | --- |\n| Pipe | \\| |\n";
        let salida = format_tables(entrada).unwrap();
        assert!(salida.contains("\\|"));
        assert_eq!(salida.lines().count(), 3);
    }

    #[test]
    fn alinear_no_absorbe_lineas_ajenas_con_pipes() {
        // La cabecera `#` cierra la tabla aunque contenga un `|`: antes se
        // absorbía como si fuera una fila más y se reformateaba.
        let entrada = "| a | b |\n|---|---|\n| 1 | 2 |\n# Título | con pipe\n";
        let esperado = "| a   | b   |\n| --- | --- |\n| 1   | 2   |\n# Título | con pipe\n";
        assert_eq!(format_tables(entrada).unwrap(), esperado);
    }

    #[test]
    fn alinear_conserva_las_celdas_sobrantes() {
        // La fila es más ancha que la cabecera: la celda extra no se pierde,
        // la tabla crece a tres columnas.
        let entrada = "| a | b |\n|---|---|\n| 1 | 2 | 3 |\n";
        let esperado = "| a   | b   |     |\n| --- | --- | --- |\n| 1   | 2   | 3   |\n";
        assert_eq!(format_tables(entrada).unwrap(), esperado);
    }

    #[test]
    fn alinear_rellena_las_celdas_que_faltan() {
        let entrada = "| a | b | c |\n|---|---|---|\n| 1 | 2 |\n";
        let esperado = "| a   | b   | c   |\n| --- | --- | --- |\n| 1   | 2   |     |\n";
        assert_eq!(format_tables(entrada).unwrap(), esperado);
    }

    #[test]
    fn alinear_conserva_los_finales_crlf() {
        // GtkTextBuffer conserva los \r al abrir ficheros CRLF: las líneas
        // rehechas no pueden salir con LF o el documento queda con EOL mixto.
        let entrada = "| a | b |\r\n|---|---|\r\n| 1 | 22 |\r\n\r\nTexto\r\n";
        let esperado = "| a   | b   |\r\n| --- | --- |\r\n| 1   | 22  |\r\n\r\nTexto\r\n";
        assert_eq!(format_tables(entrada).unwrap(), esperado);
    }

    #[test]
    fn alinear_una_tabla_crlf_ya_alineada_devuelve_none() {
        let entrada = "| a   | b   |\r\n| --- | --- |\r\n| 1   | 2   |\r\n";
        assert_eq!(format_tables(entrada), None);
    }

    #[test]
    fn una_valla_seguida_de_tabulador_cierra_el_bloque() {
        // El spec de CommonMark lo permite; pulldown-cmark, no. Sin esto el
        // bloque se traga el resto del documento.
        let text = "```\ncodigo\n```\t\n\ntexto normal\n";
        let a = analyze(text);
        assert!(a
            .ornaments
            .contains(&Ornament::CodeBlock { first: 0, last: 2 }));
        assert!(find(&a.spans, "codeblock").len() == 1);
    }

    #[test]
    fn normalizar_vallas_conserva_las_posiciones() {
        let text = "```rust\tx\ncodigo\ttabulado\n```\t\n";
        let normalizado = normalize_fences(text);
        assert_eq!(normalizado.len(), text.len());
        // El tabulador de dentro del bloque no se toca.
        assert!(normalizado.contains("codigo\ttabulado"));
        assert!(!normalizado.lines().next_back().unwrap().contains('\t'));
    }

    #[test]
    fn sin_tabuladores_no_se_copia_el_texto() {
        assert!(matches!(
            normalize_fences("```\nx\n```\n"),
            Cow::Borrowed(_)
        ));
    }

    #[test]
    fn texto_vacio_no_revienta() {
        let a = analyze("");
        assert!(a.spans.is_empty() && a.ornaments.is_empty());
    }

    #[test]
    fn cada_adorno_tiene_su_familia() {
        assert_eq!(
            Ornament::CodeBlock { first: 0, last: 1 }.family(),
            OrnamentFamily::Ambient
        );
        assert_eq!(
            Ornament::Table { first: 0, last: 1 }.family(),
            OrnamentFamily::Ambient
        );
        assert_eq!(
            Ornament::Quote { first: 0, last: 1 }.family(),
            OrnamentFamily::Ambient
        );
        assert_eq!(
            Ornament::Bullet { line: 0, depth: 1 }.family(),
            OrnamentFamily::Substitute
        );
        assert_eq!(
            Ornament::Checkbox {
                line: 0,
                checked: false
            }
            .family(),
            OrnamentFamily::Substitute
        );
        assert_eq!(
            Ornament::Rule { line: 0 }.family(),
            OrnamentFamily::Substitute
        );
        assert_eq!(
            Ornament::TableRule { line: 0 }.family(),
            OrnamentFamily::Substitute
        );
        assert_eq!(
            Ornament::Break { offset: 0 }.family(),
            OrnamentFamily::Substitute
        );
        assert_eq!(
            Ornament::TableGrid {
                first: 0,
                last: 1,
                anchor: 1,
                bounds: vec![0, 4],
                pads: Vec::new(),
            }
            .family(),
            OrnamentFamily::Substitute
        );
        assert_eq!(
            Ornament::HeadingRule { line: 0 }.family(),
            OrnamentFamily::Additive
        );
        assert_eq!(
            Ornament::Image {
                line: 0,
                dest: String::new(),
                alt: String::new(),
                options: ImageOptions::default(),
                missing_text: None,
            }
            .family(),
            OrnamentFamily::Additive
        );
    }

    #[test]
    fn en_atenuar_solo_se_pintan_ambientales_y_aditivos() {
        // Documento con un adorno de cada familia disponible hoy: cita y caja
        // de código (ambientales), viñeta y regla (sustitutivos).
        let a = analyze("> cita\n\n- uno\n\n---\n\n```\nx\n```\n");
        let filtrados = ornaments_for(&a.ornaments, MarkupVisibility::Dim);
        assert!(
            filtrados
                .iter()
                .all(|o| o.family() != OrnamentFamily::Substitute),
            "en «Atenuar» no debe pintarse ningún sustitutivo: {filtrados:?}"
        );
        assert!(filtrados
            .iter()
            .any(|o| matches!(o, Ornament::Quote { .. })));
        assert!(filtrados
            .iter()
            .any(|o| matches!(o, Ornament::CodeBlock { .. })));
    }

    #[test]
    fn imagen_sola_en_su_linea_genera_referencia_adorno_y_hueco() {
        let text = "![gato](/tmp/g.png)\n";
        let a = analyze(text);
        assert_eq!(
            a.images,
            vec![ImageRef {
                line: 0,
                start: 0,
                end: 19,
                dest: "/tmp/g.png".to_string(),
                alt: "gato".to_string(),
                options: ImageOptions::default(),
            }]
        );
        assert!(a.ornaments.contains(&Ornament::Image {
            line: 0,
            dest: "/tmp/g.png".to_string(),
            alt: "gato".to_string(),
            options: ImageOptions::default(),
            missing_text: None,
        }));
        // El hueco lo reserva el span de estilo `imagegap`, sobre la línea.
        assert_eq!(find(&a.spans, "imagegap").len(), 1);
        // La marca sigue siendo eso, una marca: visible y editable.
        assert_eq!(
            syntax(text),
            vec![(0, 2, SpanKind::Marker), (6, 19, SpanKind::Marker)]
        );
    }

    #[test]
    fn imagen_con_texto_alrededor_no_genera_nada_nuevo() {
        let text = "ver ![gato](/tmp/g.png) ya\n";
        let a = analyze(text);
        assert!(a.images.is_empty());
        assert!(!a
            .ornaments
            .iter()
            .any(|o| matches!(o, Ornament::Image { .. })));
        assert!(find(&a.spans, "imagegap").is_empty());
        // Pero la imagen sigue decorada como hasta ahora.
        assert_eq!(
            syntax(text),
            vec![(4, 6, SpanKind::Marker), (10, 23, SpanKind::Marker)]
        );
    }

    #[test]
    fn imagen_por_referencia_resuelve_el_destino() {
        let text = "![gato][id]\n\n[id]: /tmp/g.png\n";
        let a = analyze(text);
        assert_eq!(a.images.len(), 1);
        assert_eq!(a.images[0].dest, "/tmp/g.png");
        assert_eq!(a.images[0].alt, "gato");
        assert!(a
            .ornaments
            .iter()
            .any(|o| matches!(o, Ornament::Image { dest, .. } if dest == "/tmp/g.png")));
    }

    #[test]
    fn los_enlaces_quedan_registrados_con_su_destino() {
        let text = "ver [la web](https://example.com) y <https://gnome.org>\n";
        let a = analyze(text);
        assert_eq!(a.links.len(), 2);
        assert_eq!(a.links[0].dest, "https://example.com");
        // El rango cubre el constructo entero, corchetes incluidos.
        assert_eq!(
            &text[a.links[0].start..a.links[0].end],
            "[la web](https://example.com)"
        );
        assert_eq!(a.links[1].dest, "https://gnome.org");
        // Cualquier offset del constructo cae en el enlace.
        let dentro = a.links[0].start + 4;
        assert_eq!(
            link_at(&a.links, dentro).map(|l| l.dest.as_str()),
            Some("https://example.com")
        );
        assert!(link_at(&a.links, 0).is_none());
    }

    #[test]
    fn solo_se_abren_destinos_http_https_y_mailto() {
        for (dest, esperado) in [
            ("https://example.com", true),
            ("http://example.com", true),
            ("HTTPS://Example.com/x", true),
            ("mailto:alguien@example.com", true),
            ("javascript:alert(1)", false),
            ("file:///etc/passwd", false),
            ("data:text/html,<b>x</b>", false),
            ("/tmp/g.png", false),
            ("https://example.com/dos palabras", false),
            ("", false),
        ] {
            assert_eq!(is_openable_link(dest), esperado, "{dest}");
        }
    }

    #[test]
    fn el_id_de_video_se_extrae_de_todas_las_formas_conocidas() {
        for url in [
            "https://www.youtube.com/watch?v=ciawICBvQoE",
            "http://youtube.com/watch?v=ciawICBvQoE&t=30s",
            "https://youtu.be/ciawICBvQoE",
            "https://youtu.be/ciawICBvQoE?t=30",
            "https://www.youtube.com/embed/ciawICBvQoE",
            "https://www.youtube-nocookie.com/embed/ciawICBvQoE",
            "https://m.youtube.com/shorts/ciawICBvQoE",
            "https://i.ytimg.com/vi/ciawICBvQoE/hqdefault.jpg",
            "http://img.youtube.com/vi/ciawICBvQoE/0.jpg",
        ] {
            assert_eq!(
                youtube_video_id(url).as_deref(),
                Some("ciawICBvQoE"),
                "{url}"
            );
        }
        for url in [
            "https://example.com/video",
            "https://www.youtube.com/",
            "https://www.youtube.com/watch?v=corto",
            "https://www.youtube.com/watch?v=",
            "https://img.youtube.com/vi/YOUTUBE_VIDEO_ID_HERE/0.jpg",
            "https://www.youtube.com/watch?list=PL123",
        ] {
            assert_eq!(youtube_video_id(url), None, "{url}");
        }
    }

    #[test]
    fn una_url_de_youtube_sola_en_su_linea_genera_tarjeta() {
        let text = "https://youtu.be/ciawICBvQoE\n";
        let a = analyze(text);
        assert!(a.ornaments.contains(&Ornament::Youtube {
            line: 0,
            url: "https://www.youtube.com/watch?v=ciawICBvQoE".to_string(),
            id: "ciawICBvQoE".to_string(),
        }));
        assert_eq!(find(&a.spans, "youtubegap").len(), 1);
    }

    #[test]
    fn un_enlace_de_youtube_con_texto_alrededor_no_genera_tarjeta() {
        let text = "mira este vídeo https://youtu.be/ciawICBvQoE que está bien\n";
        let a = analyze(text);
        assert!(!a
            .ornaments
            .iter()
            .any(|o| matches!(o, Ornament::Youtube { .. })));
        assert!(find(&a.spans, "youtubegap").is_empty());
    }

    #[test]
    fn un_enlace_con_miniatura_dentro_genera_una_sola_tarjeta() {
        let text = "[![miniatura](https://img.youtube.com/vi/ciawICBvQoE/0.jpg)](https://www.youtube.com/watch?v=ciawICBvQoE&t=30s)\n";
        let a = analyze(text);
        let tarjetas: Vec<&Ornament> = a
            .ornaments
            .iter()
            .filter(|o| matches!(o, Ornament::Youtube { .. }))
            .collect();
        assert_eq!(tarjetas.len(), 1);
        // Manda la URL del documento: el minuto de inicio se conserva.
        assert!(matches!(
            tarjetas[0],
            Ornament::Youtube { url, .. } if url == "https://www.youtube.com/watch?v=ciawICBvQoE&t=30s"
        ));
        // Y no se pinta además la miniatura como imagen en bloque.
        assert!(!a
            .ornaments
            .iter()
            .any(|o| matches!(o, Ornament::Image { .. })));
        assert!(find(&a.spans, "imagegap").is_empty());
        assert_eq!(find(&a.spans, "youtubegap").len(), 1);
    }

    #[test]
    fn una_miniatura_sola_genera_la_tarjeta_de_su_video() {
        let text = "![](https://img.youtube.com/vi/ciawICBvQoE/0.jpg)\n";
        let a = analyze(text);
        assert!(a.ornaments.iter().any(
            |o| matches!(o, Ornament::Youtube { url, .. } if url == "https://www.youtube.com/watch?v=ciawICBvQoE")
        ));
        assert!(!a
            .ornaments
            .iter()
            .any(|o| matches!(o, Ornament::Image { .. })));
    }

    #[test]
    fn un_iframe_de_youtube_genera_tarjeta() {
        let text = "<iframe width=\"560\" height=\"315\" src=\"https://www.youtube.com/embed/ciawICBvQoE\" allowfullscreen></iframe>\n";
        let a = analyze(text);
        assert!(a
            .ornaments
            .iter()
            .any(|o| matches!(o, Ornament::Youtube { id, .. } if id == "ciawICBvQoE")));
        assert_eq!(find(&a.spans, "youtubegap").len(), 1);
    }

    #[test]
    fn una_plantilla_de_youtube_no_genera_tarjeta() {
        // La documentación de ejemplo trae marcadores en vez de vídeos: no son
        // vídeos reales y no deben pintarse como tales.
        let text = "[![IMAGE ALT TEXT HERE](http://img.youtube.com/vi/YOUTUBE_VIDEO_ID_HERE/0.jpg)](http://www.youtube.com/watch?v=YOUTUBE_VIDEO_ID_HERE)\n";
        let a = analyze(text);
        assert!(!a
            .ornaments
            .iter()
            .any(|o| matches!(o, Ornament::Youtube { .. })));
        assert!(find(&a.spans, "youtubegap").is_empty());
    }

    #[test]
    fn el_nombre_de_la_cache_remota_depende_solo_de_la_url() {
        let uno = remote_image_cache_name("https://example.com/a.png");
        assert_eq!(uno, remote_image_cache_name("https://example.com/a.png"));
        assert_ne!(uno, remote_image_cache_name("https://example.com/b.png"));
        assert!(uno.ends_with(".img") && !uno.contains("example.com"));
    }

    #[test]
    fn los_adornos_aditivos_se_pintan_tambien_en_atenuar() {
        let a = analyze("# T\n\n![gato](/tmp/g.png)\n");
        let filtrados = ornaments_for(&a.ornaments, MarkupVisibility::Dim);
        assert!(filtrados
            .iter()
            .any(|o| matches!(o, Ornament::HeadingRule { .. })));
        assert!(filtrados
            .iter()
            .any(|o| matches!(o, Ornament::Image { .. })));
    }

    #[test]
    fn en_ocultar_y_al_enfocar_se_pintan_todos_los_adornos() {
        let a = analyze("> cita\n\n- uno\n\n---\n");
        assert_eq!(
            ornaments_for(&a.ornaments, MarkupVisibility::Hidden),
            a.ornaments
        );
        assert_eq!(
            ornaments_for(&a.ornaments, MarkupVisibility::Focus),
            a.ornaments
        );
    }

    #[test]
    fn un_fence_sin_cerrar_se_detecta_con_su_linea() {
        let text = "# titulo\n\n```rust\nlet x = 1;\nesto queda como codigo\n";
        let a = analyze(text);
        assert_eq!(a.unclosed_fences.len(), 1);
        assert_eq!(a.unclosed_fences[0].line, 3);
        // El offset apunta a la valla de apertura.
        assert_eq!(
            &text[a.unclosed_fences[0].offset..a.unclosed_fences[0].offset + 3],
            "```"
        );
    }

    #[test]
    fn un_fence_cerrado_no_se_reporta_como_abierto() {
        for text in [
            "```\nx\n```\n",
            "```rust\nx\n```\n\ntras el bloque\n",
            // Cerrado al final del documento, sin newline final.
            "```\nx\n```",
        ] {
            let a = analyze(text);
            assert!(a.unclosed_fences.is_empty(), "falso positivo en {text:?}");
        }
    }

    #[test]
    fn un_fence_cerrado_con_tab_en_la_valla_no_se_reporta() {
        // normalize_fences convierte el tab de la valla de cierre en espacio:
        // pulldown ya la ve cerrada y no debe aparecer como abierta.
        let text = "```\nx\n```\t\n\ntexto\n";
        let a = analyze(text);
        assert!(a.unclosed_fences.is_empty());
    }

    #[test]
    fn un_fence_dentro_de_cita_cerrado_no_se_reporta() {
        let text = "> ```rust\n> x\n> ```\n\ntras\n";
        let a = analyze(text);
        assert!(a.unclosed_fences.is_empty());
    }

    #[test]
    fn un_fence_de_tilde_sin_cerrar_se_detecta() {
        let a = analyze("~~~\nx\nresto\n");
        assert_eq!(a.unclosed_fences.len(), 1);
        assert_eq!(a.unclosed_fences[0].line, 1);
    }

    #[test]
    fn la_primera_valla_sin_cerrar_tapa_las_demas() {
        // El informe del usuario: dos vallas sin cerrar (líneas 16 y 262).
        // CommonMark las ve como UN bloque desde la primera hasta EOF, así que
        // la detección reporta solo la primera; cerrarla deja ver la segunda.
        let text = "# a\n\n```\nx\n\n```c#\ny\n";
        let a = analyze(text);
        assert_eq!(a.unclosed_fences.len(), 1);
        assert_eq!(a.unclosed_fences[0].line, 3);
    }

    #[test]
    fn cerrar_vallas_sin_abiertas_devuelve_none() {
        assert_eq!(close_unclosed_fences("```\nx\n```\n"), None);
        assert_eq!(close_unclosed_fences("sin vallas\n"), None);
    }

    #[test]
    fn cerrar_valla_sin_cerrar_la_cierra_donde_empezaba_la_siguiente_seccion() {
        // Valla abierta, luego una cabecera: el cierre se inserta antes de ella.
        let text = "```\ncodigo\n\n# Siguiente\n\ntexto\n";
        let out = close_unclosed_fences(text).unwrap();
        assert!(out.contains("codigo\n\n```\n# Siguiente"), "{out}");
        // Tras cerrar, ya no hay vallas abiertas.
        assert!(analyze(&out).unclosed_fences.is_empty());
    }

    #[test]
    fn cerrar_valla_sin_cerrar_la_cierra_al_eof_si_no_hay_seccion() {
        let text = "```\ncodigo sin cerrar\n";
        let out = close_unclosed_fences(text).unwrap();
        assert!(out.ends_with("```\n"), "{out}");
        assert!(analyze(&out).unclosed_fences.is_empty());
    }

    #[test]
    fn cerrar_valla_tras_el_bom_usa_offsets_del_texto_original() {
        // #208: los offsets de `UnclosedFence` vuelven desplazados por el BOM.
        // Si no, la inserción cae tres bytes antes de la valla.
        let text = "\u{feff}```\ncodigo sin cerrar\n";
        let out = close_unclosed_fences(text).unwrap();
        assert!(out.starts_with("\u{feff}```\n"), "{out}");
        assert!(out.ends_with("```\n"), "{out}");
        assert!(analyze(&out).unclosed_fences.is_empty());
    }

    #[test]
    fn cerrar_vallas_respeta_la_valla_de_tabulador_de_apertura() {
        // Apertura con tab tras la valla (como la del usuario): normalize la
        // convierte en espacio y el bloque queda abierto; se debe cerrar.
        let text = "```\t\ncodigo\n\n# Seccion\n";
        let out = close_unclosed_fences(text).unwrap();
        assert!(out.contains("codigo\n\n```\n# Seccion"), "{out}");
    }

    #[test]
    fn cerrar_vallas_dos_abiertas_cierra_ambas() {
        // Caso del usuario: dos vallas sin cerrar (la segunda era contenido de
        // la primera). Tras cerrar la primera, la segunda queda abierta y
        // también se cierra en una sola pasada.
        let text = "# Encabezado\n\n```\nprimera\n\n```c#\nsegunda\n";
        let out = close_unclosed_fences(text).unwrap();
        assert!(analyze(&out).unclosed_fences.is_empty(), "{out}");
        assert!(out.matches("```").count() >= 4, "{out}");
    }

    #[test]
    fn cerrar_valla_respeta_fence_tilde() {
        let text = "~~~\ncodigo\n\n# Siguiente\n";
        let out = close_unclosed_fences(text).unwrap();
        assert!(out.contains("codigo\n\n~~~\n# Siguiente"), "{out}");
        assert!(analyze(&out).unclosed_fences.is_empty());
    }

    #[test]
    fn el_fichero_del_usuario_se_detecta_y_se_recupera() {
        // Issue #11: fichero de 492 líneas con dos vallas sin cerrar (16 con
        // tabulador y 262). CommonMark ve un único bloque de código de la 16
        // al final; Scribe debe avisar y ofrecer cerrar.
        let text = include_str!("testdata/usuario-vallas-sin-cerrar.md");
        let a = analyze(text);
        // La primera valla sin cerrar (línea 16) es la única visible.
        assert_eq!(a.unclosed_fences.len(), 1);
        assert_eq!(a.unclosed_fences[0].line, 16);

        // La acción cierra la primera y deja a la vista la segunda; al final
        // no queda ninguna valla abierta.
        let fixed = close_unclosed_fences(text).unwrap();
        assert!(analyze(&fixed).unclosed_fences.is_empty());
        // El documento ya no es un único bloque de código hasta el final: la
        // sección «Emphasis» (que en el original quedaba tragada) vuelve a ser
        // un encabezado real.
        assert!(find(&analyze(&fixed).spans, "h1")
            .iter()
            .any(|s| fixed[s.start..s.end].contains("Emphasis")));
    }
}

#[cfg(test)]
mod prueba_tmp {
    use super::*;
    #[test]
    fn listas_spans_tmp() {
        let doc = "# Titulo\n\n- **negrita** en lista\n";
        let a = analyze(doc);
        for span in &a.spans {
            println!(
                "SPAN {}..{} [{}] => {:?}",
                span.start,
                span.end,
                span.tag,
                &doc[span.start..span.end]
            );
        }
        for o in &a.ornaments {
            if let Ornament::Bullet { line, .. } = o {
                println!("BULLET linea {line}");
            }
        }
    }

    #[test]
    fn el_alt_sin_opciones_se_deja_intacto() {
        let (alt, opciones) = parse_alt_options("una foto");
        assert_eq!(alt, "una foto");
        assert!(opciones.is_default());
    }

    #[test]
    fn el_tamano_y_la_alineacion_salen_del_alt() {
        let (alt, o) = parse_alt_options("A photo|480");
        assert_eq!(alt, "A photo");
        assert_eq!((o.width, o.height), (Some(480), None));
        assert_eq!(o.align, ImageAlign::Center);

        let (alt, o) = parse_alt_options("A photo|480x320|right");
        assert_eq!(alt, "A photo");
        assert_eq!((o.width, o.height), (Some(480), Some(320)));
        assert_eq!(o.align, ImageAlign::Right);

        // El orden de las dos partes no importa.
        let (alt, o) = parse_alt_options("A photo|left|300");
        assert_eq!(alt, "A photo");
        assert_eq!(o.width, Some(300));
        assert_eq!(o.align, ImageAlign::Left);

        // Un alt vacío con tamaño también es válido: `![|480](x)`.
        let (alt, o) = parse_alt_options("|480");
        assert_eq!(alt, "");
        assert_eq!(o.width, Some(480));

        // Espacios alrededor del número.
        let (_, o) = parse_alt_options("A photo| 600 x 400 ");
        assert_eq!((o.width, o.height), (Some(600), Some(400)));
    }

    #[test]
    fn una_barra_que_no_es_opcion_se_queda_en_el_alt() {
        for alt in [
            "a|b",
            "tabla|dos columnas",
            "100|",
            "x|480x",
            "a|480x9999999",
            "a|0",
        ] {
            let (limpio, o) = parse_alt_options(alt);
            assert!(o.is_default(), "{alt}");
            assert_eq!(limpio, alt.trim_end(), "{alt}");
        }
    }

    #[test]
    fn las_opciones_se_escriben_y_se_quitan() {
        assert_eq!(with_alt_options("foto", Some(Some(300)), None), "foto|300");
        assert_eq!(
            with_alt_options("foto|300", None, Some(ImageAlign::Right)),
            "foto|300|right"
        );
        // Volver al centro quita la alineación escrita.
        assert_eq!(
            with_alt_options("foto|300|right", None, Some(ImageAlign::Center)),
            "foto|300"
        );
        // Ancho cero es quitar el tamaño, y con él el alto.
        assert_eq!(with_alt_options("foto|300x200", Some(None), None), "foto");
        // Sin argumentos se conserva tal cual.
        assert_eq!(
            with_alt_options("foto|300|right", None, None),
            "foto|300|right"
        );
    }

    #[test]
    fn reescribir_el_alt_conserva_destino_titulo_y_sangria() {
        assert_eq!(
            rewrite_image_alt(
                "![foto](img/a.png \"Titulo\")",
                Some(Some(480)),
                Some(ImageAlign::Right)
            ),
            Some("![foto|480|right](img/a.png \"Titulo\")".to_string())
        );
        assert_eq!(
            rewrite_image_alt("  ![foto|480](a.png)", Some(None), None),
            Some("  ![foto](a.png)".to_string())
        );
        // Una imagen con texto alrededor no es un bloque: no se toca.
        assert_eq!(
            rewrite_image_alt("texto ![foto](a.png)", Some(Some(1)), None),
            None
        );
        assert_eq!(
            rewrite_image_alt("![foto](a.png)", Some(Some(1)), None).as_deref(),
            Some("![foto|1](a.png)")
        );
    }

    #[test]
    fn una_imagen_con_tamano_deja_el_alt_limpio_en_el_analisis() {
        let text = "![foto|480|right](/tmp/g.png)\n";
        let a = analyze(text);
        assert_eq!(a.images[0].alt, "foto");
        assert_eq!(a.images[0].options.width, Some(480));
        assert_eq!(a.images[0].options.align, ImageAlign::Right);
        assert!(a.ornaments.contains(&Ornament::Image {
            line: 0,
            dest: "/tmp/g.png".to_string(),
            alt: "foto".to_string(),
            options: ImageOptions {
                width: Some(480),
                height: None,
                align: ImageAlign::Right,
            },
            missing_text: None,
        }));
        // Las opciones del alt son sintaxis: se marcan como el resto.
        let mut marcas: Vec<(usize, usize)> = a
            .spans
            .iter()
            .filter(|s| s.kind == SpanKind::Marker)
            .map(|s| (s.start, s.end))
            .collect();
        marcas.sort_unstable();
        assert_eq!(marcas, vec![(0, 2), (6, 16), (16, 29)]);
    }

    #[test]
    fn un_bom_inicial_desplaza_los_offsets_y_no_cambia_el_analisis() {
        // Un documento con todos los elementos que guardan offsets: cabecera,
        // lista, casilla, imagen, enlace, cita, regla y bloque de código.
        let sin_bom = "# Título\n\n- uno\n- [x] dos\n\n![foto](x.png)\n\n[enlace](https://ej.com)\n\n> cita\n\n---\n\n```\ncodigo\n```\n";
        let con_bom = format!("\u{feff}{sin_bom}");
        let a = analyze(&con_bom);
        let b = analyze(sin_bom);

        // Los adornos van por línea y el BOM no añade ninguna.
        assert_eq!(a.ornaments, b.ornaments);

        assert_eq!(a.spans.len(), b.spans.len(), "mismos tramos");
        for (x, y) in a.spans.iter().zip(&b.spans) {
            assert_eq!((x.tag, x.kind), (y.tag, y.kind));
            assert_eq!(x.start, y.start + 3);
            assert_eq!(x.end, y.end + 3);
            let elemento = if y.elemento == (0, 0) {
                (0, 0)
            } else {
                (y.elemento.0 + 3, y.elemento.1 + 3)
            };
            assert_eq!(x.elemento, elemento);
        }

        assert_eq!(a.images.len(), b.images.len());
        for (x, y) in a.images.iter().zip(&b.images) {
            assert_eq!((x.start, x.end), (y.start + 3, y.end + 3));
            assert_eq!((x.line, &x.alt), (y.line, &y.alt));
        }

        assert_eq!(a.links.len(), b.links.len());
        for (x, y) in a.links.iter().zip(&b.links) {
            assert_eq!((x.start, x.end), (y.start + 3, y.end + 3));
            assert_eq!(x.dest, y.dest);
        }
    }

    #[test]
    fn una_cabecera_tras_el_bom_se_renderiza_como_cabecera() {
        // #208: sin el desplazamiento, pulldown devuelve un párrafo y la
        // cabecera pierde su estilo.
        let a = analyze("\u{feff}# Título\n");
        assert_eq!(
            a.spans
                .iter()
                .filter(|s| s.tag == "h1")
                .map(|s| (s.start, s.end))
                .collect::<Vec<_>>(),
            vec![(3, 12)]
        );
        assert_eq!(a.ornaments, vec![Ornament::HeadingRule { line: 0 }]);
    }

    #[test]
    fn una_tabla_al_principio_con_bom_conserva_sus_anclas() {
        let sin_bom = "| aaa | bbb |\n|-----|-----|\n| 111 | 222 |\n";
        let con_bom = format!("\u{feff}{sin_bom}");
        let a = analyze(&con_bom);
        let b = analyze(sin_bom);

        let pads = |analysis: &Analysis| -> Vec<usize> {
            analysis
                .ornaments
                .iter()
                .find_map(|o| match o {
                    Ornament::TableGrid { pads, .. } => {
                        Some(pads.iter().map(|p| p.offset).collect())
                    }
                    _ => None,
                })
                .expect("una tabla con geometría suficiente deja rejilla")
        };
        let con = pads(&a);
        let sin = pads(&b);
        assert_eq!(con.len(), sin.len());
        for (x, y) in con.iter().zip(&sin) {
            assert_eq!(*x, y + 3);
            assert_eq!(con_bom.as_bytes()[*x], b'|', "el ancla cae en su pipe");
        }
    }
}
