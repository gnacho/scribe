//! Exportación del documento a PDF reutilizando el análisis de tramos y
//! adornos de `markdown_render` (issue #24).
//!
//! La salida se produce a través del pipeline de impresión de GTK
//! ([`gtk4::PrintOperation`]): el usuario puede imprimir en papel o «imprimir
//! en fichero» (PDF) desde el mismo diálogo. El render es texto temático: cada
//! bloque del documento (cabeceras, bloques de código, tablas, citas, listas,
//! reglas, imágenes) se pinta con su tipografía y color según el tema de
//! exportación elegido, reutilizando los tramos (`Span`) y ornamentos
//! (`Ornament`) que ya calcula el editor para su vista en vivo.
//!
//! # Diseño de paginación
//!
//! La paginación es una **función pura** ([`planificar_paginas`]) que trabaja
//! sobre una lista de [`Bloque`]s con su altura ya medida. Las reglas:
//!
//! - una cabecera no puede quedar como último bloque de una página (huerfana):
//!   baja a la siguiente junto con su contenido;
//! - un bloque de código, tabla, cita o imagen no se parte si cabe entero en
//!   la página restante;
//! - una línea `\newpage` (o un `<div>` con `page-break-after: always`)
//!   fuerza un salto de página.
//!
//! Las alturas se miden con el contexto de cairo del `PrintContext` en
//! `begin_print` (una sola pasada) y se cortan con la función pura sobre las
//! alturas reales. `draw_page` solo pinta la página ya planificada.
//!
//! # Índice del PDF (issue #195)
//!
//! Con el ajuste activo, el PDF empieza con una página (o varias) de índice
//! con los títulos y su número de página REAL. Sin dependencias nuevas y sin
//! tocar el fichero escrito: el cuerpo se pagina igual que siempre, las
//! páginas del índice se anteponen y su número desplaza la numeración. Ver
//! [`entradas_indice`], [`paginar_indice`] y [`numerar_indice`].
//!
//! # Limitaciones conocidas (v1)
//!
//! - **Sin marcadores/outline del PDF**: `GtkPrintOperation` no expone
//!   marcadores PDF, así que el índice es una página de texto y no un outline
//!   navegable. Tampoco hay enlaces internos clicables: las dos cosas exigen
//!   post-procesar el PDF escrito.
//! - **Render con `PangoLayout`** (crate `pangocairo`): Pango aporta el
//!   fallback de fuente por glifo (CJK y scripts complejos), shaping y
//!   ligaduras que la toy API de cairo no da. El ajuste de línea sigue siendo
//!   un word-wrap simple por palabras.
//! - Un bloque de código más alto que una página entera se dibuja recortado:
//!   su continuación a la siguiente página se pierde (caso patológico).
//! - Las listas conservan el marcador del fuente (`-`, `1.`, `- [ ]`). Las
//!   tablas se dibujan como tabla real (columnas con su ancho repartido por
//!   contenido, cabecera en negrita y rejilla ligera); una celda cuyo texto
//!   no cabe envuelve dentro de su columna.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use gettextrs::gettext;
use gtk4::cairo;
use gtk4::pango;
use gtk4::prelude::*;
use pangocairo::functions as pangocairo;

use crate::export_css::Ajustes;
use crate::markdown_render::{analyze, is_br, Analysis, Ornament, SpanKind};
use crate::settings::{
    AppSettings, ExportColorScheme, ExportMonoFont, ExportOrientation, ExportPageSize,
    ExportTemplate, ExportTheme, FontFamily,
};

// ---------------------------------------------------------------------------
// Constantes de maquetación
// ---------------------------------------------------------------------------

/// Altura de línea relativa al tamaño del bloque (cuerpo = 1.4). Es el valor
/// de las plantillas Custom, Article y Letter.
const INTERLINEA: f64 = 1.4;
/// Separación vertical entre bloques consecutivos (puntos).
const ESPACIO_BLOQUE: f64 = 10.0;
/// Padding interior de las cajas (bloques de código y tablas).
const PADDING_CAJA: f64 = 6.0;
/// Padding horizontal del texto dentro de una celda (a cada lado).
const CELDA_PAD: f64 = 6.0;
/// Padding vertical del texto dentro de una fila (arriba y abajo).
const FILA_PAD_V: f64 = 3.0;
/// Alto de un bloque de regla horizontal.
const REGLA_ALTO: f64 = 14.0;
/// Alto del placeholder de una imagen.
const IMAGEN_ALTO: f64 = 42.0;
/// Sangrado horizontal por nivel de lista (puntos).
const INDENT_LISTA: f64 = 18.0;
/// Sangrado de la barra de cita (puntos).
const INDENT_CITA: f64 = 14.0;
/// Escala de las cabeceras por nivel (índice 0 sin uso): misma proporción que
/// la vista del editor.
const ESCALA_CABECERA: [f64; 5] = [1.0, 1.9, 1.5, 1.25, 1.1];
/// Espaciado extra de una cabecera, como fracción del cuerpo (índice 0 sin uso).
const ESPACIADO_CABECERA: [f64; 5] = [0.0, 1.0, 0.8, 0.6, 0.4];
/// Alto de la banda de cabecera/pie, dentro del área de contenido (puntos).
const BANDA_ADORNO: f64 = 18.0;
/// Cuerpo de los adornos de cabecera y pie.
const TAMANO_ADORNO: f64 = 8.0;
/// Nivel máximo de cabecera que entra en el índice del PDF. Un índice con h4
/// en adelante deja de orientar y pasa a ser ruido.
const NIVEL_MAX_INDICE: u8 = 3;
/// Sangrado de una entrada del índice por nivel de cabecera (puntos).
const INDENT_INDICE: f64 = 12.0;
/// Aire a cada lado de los puntos guía de una entrada del índice (puntos).
const HUECO_INDICE: f64 = 6.0;

// ---------------------------------------------------------------------------
// Configuración de exportación
// ---------------------------------------------------------------------------

/// Ajustes de exportación ya resueltos, independientes de GSettings.
#[derive(Debug, Clone)]
pub struct ExportConfig {
    pub esquema: ExportColorScheme,
    pub familia_cuerpo: FontFamily,
    /// Tamaño del cuerpo en puntos.
    pub tamano_cuerpo: f64,
    pub fuente_mono: ExportMonoFont,
    pub papel: ExportPageSize,
    pub orientacion: ExportOrientation,
    pub template: ExportTemplate,
    /// Tema de hoja de estilo incluido, aplicado encima de la plantilla.
    pub theme: ExportTheme,
    /// Hoja de estilo del usuario, aplicada encima del tema.
    pub css_path: Option<std::path::PathBuf>,
    /// Empieza el PDF con una página de índice con los títulos y su número de
    /// página real.
    pub indice: bool,
}

impl ExportConfig {
    /// Construye la configuración a partir de las claves de exportación de
    /// GSettings (independientes de las de lectura).
    pub fn desde_settings(s: &AppSettings) -> Self {
        Self {
            esquema: s.export_color_scheme(),
            familia_cuerpo: s.export_font_family(),
            tamano_cuerpo: s.export_font_size() as f64,
            fuente_mono: s.export_mono_font(),
            papel: s.export_page_size(),
            orientacion: s.export_orientation(),
            template: s.export_template(),
            theme: s.export_theme(),
            css_path: s.export_css_path(),
            indice: s.export_toc(),
        }
    }

    /// Aplica la tipografía y el esquema que impone la plantilla, dejando
    /// intactos los ajustes granulares cuando la plantilla no los fija.
    fn con_plantilla(&self, plantilla: &Plantilla) -> Self {
        let mut config = self.clone();
        if let Some(familia) = plantilla.familia {
            config.familia_cuerpo = familia;
        }
        if let Some(tamano) = plantilla.tamano {
            config.tamano_cuerpo = tamano;
        }
        if let Some(esquema) = plantilla.esquema {
            config.esquema = esquema;
        }
        config
    }
}

// ---------------------------------------------------------------------------
// Plantillas de página
// ---------------------------------------------------------------------------

/// Márgenes de página en puntos.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Margenes {
    superior: f64,
    inferior: f64,
    izquierda: f64,
    derecha: f64,
}

impl Margenes {
    /// Márgenes iguales en los cuatro lados.
    const fn simetricos(margen: f64) -> Self {
        Self {
            superior: margen,
            inferior: margen,
            izquierda: margen,
            derecha: margen,
        }
    }
}

/// Contenido de la banda de cabecera o pie de página.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Adorno {
    Nada,
    /// Título del documento (en la cabecera).
    Titulo,
    /// Número de página «n / total» (en el pie).
    NumeroPagina,
}

/// Valores de maquetación resueltos de una plantilla. Los `None` significan
/// "lo que traiga el ajuste granular" o "el margen por defecto del papel".
#[derive(Debug, Clone, Copy)]
struct Plantilla {
    margenes: Option<Margenes>,
    interlinea: f64,
    espacio_bloque: f64,
    /// Escala de cada nivel de cabecera (índices 1..=4).
    escala: [f64; 5],
    /// Espaciado extra de cabecera como fracción del cuerpo (1..=4).
    espaciado: [f64; 5],
    cabecera: Adorno,
    pie: Adorno,
    bloque_titulo: bool,
    familia: Option<FontFamily>,
    tamano: Option<f64>,
    esquema: Option<ExportColorScheme>,
}

impl Plantilla {
    /// Resuelve la plantilla elegida. Custom no fija nada: reproduce la salida
    /// de siempre con los ajustes granulares del usuario.
    fn desde(config: &ExportConfig) -> Self {
        match config.template {
            ExportTemplate::Custom => Self::custom(),
            ExportTemplate::Article => Self::article(),
            ExportTemplate::Manuscript => Self::manuscript(),
            ExportTemplate::Letter => Self::letter(),
            ExportTemplate::Compact => Self::compact(),
        }
    }

    fn custom() -> Self {
        Self {
            margenes: None,
            interlinea: INTERLINEA,
            espacio_bloque: ESPACIO_BLOQUE,
            escala: ESCALA_CABECERA,
            espaciado: ESPACIADO_CABECERA,
            cabecera: Adorno::Nada,
            pie: Adorno::Nada,
            bloque_titulo: false,
            familia: None,
            tamano: None,
            esquema: None,
        }
    }

    /// Artículo: los valores de siempre, sin adornos ni portada.
    fn article() -> Self {
        Self {
            familia: Some(FontFamily::Sans),
            tamano: Some(11.0),
            esquema: Some(ExportColorScheme::Light),
            ..Self::custom()
        }
    }

    /// Manuscrito: serif, doble espacio, márgenes de una pulgada, portada con
    /// el título, cabecera con el título y número de página al pie.
    fn manuscript() -> Self {
        Self {
            margenes: Some(Margenes::simetricos(72.0)),
            interlinea: 2.0,
            espacio_bloque: 12.0,
            escala: [1.0, 1.5, 1.3, 1.15, 1.05],
            espaciado: [0.0, 1.2, 1.0, 0.8, 0.6],
            cabecera: Adorno::Titulo,
            pie: Adorno::NumeroPagina,
            bloque_titulo: true,
            familia: Some(FontFamily::Serif),
            tamano: Some(12.0),
            esquema: Some(ExportColorScheme::Light),
        }
    }

    /// Carta: como el artículo pero con márgenes más ajustados y sin portada.
    fn letter() -> Self {
        Self {
            margenes: Some(Margenes::simetricos(54.0)),
            ..Self::article()
        }
    }

    /// Compacta: para notas técnicas, cuerpo menor y espaciado apretado.
    fn compact() -> Self {
        Self {
            margenes: Some(Margenes::simetricos(36.0)),
            interlinea: 1.25,
            espacio_bloque: 7.0,
            escala: [1.0, 1.5, 1.3, 1.15, 1.05],
            espaciado: [0.0, 0.8, 0.65, 0.5, 0.35],
            cabecera: Adorno::Nada,
            pie: Adorno::NumeroPagina,
            bloque_titulo: false,
            familia: Some(FontFamily::Sans),
            tamano: Some(10.0),
            esquema: Some(ExportColorScheme::Light),
        }
    }

    /// Escala de una cabecera por nivel.
    fn escala_cabecera(&self, nivel: u8) -> f64 {
        self.escala.get(nivel as usize).copied().unwrap_or(1.0)
    }

    /// Espaciado extra de una cabecera (puntos).
    fn espaciado_cabecera(&self, nivel: u8, tamano_cuerpo: f64) -> f64 {
        tamano_cuerpo * self.espaciado.get(nivel as usize).copied().unwrap_or(0.4)
    }

    /// Banda reservada arriba para la cabecera.
    fn banda_superior(&self) -> f64 {
        if self.cabecera == Adorno::Nada {
            0.0
        } else {
            BANDA_ADORNO
        }
    }

    /// Banda reservada abajo para el pie.
    fn banda_inferior(&self) -> f64 {
        if self.pie == Adorno::Nada {
            0.0
        } else {
            BANDA_ADORNO
        }
    }
}

// ---------------------------------------------------------------------------
// Hoja de estilo del usuario
// ---------------------------------------------------------------------------

/// Carga la hoja de estilo elegida. Un fichero ilegible no aborta la
/// exportación: se avisa por stderr y se sigue con la plantilla.
fn cargar_hoja(config: &ExportConfig) -> Option<Ajustes> {
    let ruta = config.css_path.as_ref()?;
    match crate::export_css::cargar(ruta) {
        Ok(ajustes) => {
            if !ajustes.ignoradas.is_empty() {
                eprintln!(
                    "hoja de estilo {}: propiedades sin efecto en el export: {}",
                    ruta.display(),
                    ajustes.ignoradas.join(", ")
                );
            }
            if ajustes.es_vacio() {
                None
            } else {
                Some(ajustes)
            }
        }
        Err(e) => {
            eprintln!("no se pudo leer la hoja de estilo {}: {e}", ruta.display());
            None
        }
    }
}

/// Aplica encima de la plantilla lo que impone la hoja de estilo. Lo que la
/// hoja no menciona se queda como estaba.
fn aplicar_hoja(
    ajustes: &Ajustes,
    plantilla: &mut Plantilla,
    config: &mut ExportConfig,
    paleta: &mut Paleta,
) {
    if let Some(interlinea) = ajustes.interlinea {
        plantilla.interlinea = interlinea;
    }
    if let Some(espacio) = ajustes.espacio_bloque {
        plantilla.espacio_bloque = espacio;
    }
    if let Some(familia) = ajustes.familia {
        config.familia_cuerpo = familia;
    }
    if let Some(fuente) = ajustes.fuente_mono {
        config.fuente_mono = fuente;
    }
    if let Some(tamano) = ajustes.tamano_cuerpo {
        config.tamano_cuerpo = tamano;
    }
    // El tamaño absoluto de cada cabecera se convierte en escala respecto al
    // cuerpo ya resuelto.
    for nivel in 1..=4usize {
        if let Some(tamano) = ajustes.tamanos_cabecera[nivel] {
            if config.tamano_cuerpo > 0.0 {
                plantilla.escala[nivel] = tamano / config.tamano_cuerpo;
            }
        }
    }
    let c = ajustes.colores;
    if let Some(v) = c.fondo {
        paleta.fondo = v;
    }
    if let Some(v) = c.texto {
        paleta.texto = v;
    }
    if let Some(v) = c.cabecera {
        paleta.cabecera = v;
    }
    if let Some(v) = c.codigo {
        paleta.codigo = v;
    }
    if let Some(v) = c.codigo_fondo {
        paleta.codigo_fondo = v;
    }
    if let Some(v) = c.cita {
        paleta.cita = v;
    }
    if let Some(v) = c.cita_barra {
        paleta.cita_barra = v;
    }
    if let Some(v) = c.enlace {
        paleta.enlace = v;
    }
    if let Some(v) = c.regla {
        paleta.regla = v;
    }
    if let Some(v) = c.tabla_fondo {
        paleta.tabla_fondo = v;
    }
    if let Some(v) = c.tabla_cabecera {
        paleta.tabla_cabecera = v;
    }
    if let Some(v) = c.atenuado {
        paleta.atenuado = v;
    }
}

// ---------------------------------------------------------------------------
// Paleta de colores
// ---------------------------------------------------------------------------

/// Paleta resuelta (claro, oscuro o monocromo). Colores en RGB 0..1.
#[derive(Debug, Clone, Copy)]
struct Paleta {
    fondo: (f64, f64, f64),
    texto: (f64, f64, f64),
    cabecera: (f64, f64, f64),
    codigo: (f64, f64, f64),
    codigo_fondo: (f64, f64, f64),
    cita: (f64, f64, f64),
    cita_barra: (f64, f64, f64),
    enlace: (f64, f64, f64),
    regla: (f64, f64, f64),
    tabla_fondo: (f64, f64, f64),
    tabla_cabecera: (f64, f64, f64),
    atenuado: (f64, f64, f64),
}

fn hex(hex: u32) -> (f64, f64, f64) {
    let r = ((hex >> 16) & 0xff) as f64 / 255.0;
    let g = ((hex >> 8) & 0xff) as f64 / 255.0;
    let b = (hex & 0xff) as f64 / 255.0;
    (r, g, b)
}

/// Resuelve la paleta a partir del esquema elegido y del tema del sistema.
/// Los colores de claro/oscuro siguen los de la vista del editor
/// (`editor::apply_theme`).
fn resolver_paleta(esquema: ExportColorScheme, sistema_oscuro: bool) -> Paleta {
    let oscuro = match esquema {
        ExportColorScheme::System => sistema_oscuro,
        ExportColorScheme::Dark => true,
        ExportColorScheme::Light | ExportColorScheme::Mono => false,
    };
    if esquema == ExportColorScheme::Mono {
        let negro = (0.0, 0.0, 0.0);
        let blanco = (1.0, 1.0, 1.0);
        Paleta {
            fondo: blanco,
            texto: negro,
            cabecera: negro,
            codigo: negro,
            codigo_fondo: (0.95, 0.95, 0.95),
            cita: negro,
            cita_barra: negro,
            enlace: negro,
            regla: negro,
            tabla_fondo: (0.95, 0.95, 0.95),
            tabla_cabecera: (0.90, 0.90, 0.90),
            atenuado: (0.4, 0.4, 0.4),
        }
    } else if oscuro {
        Paleta {
            fondo: hex(0x1e1e1e),
            texto: hex(0xe6e6e6),
            cabecera: hex(0xffffff),
            codigo: hex(0xf0a868),
            codigo_fondo: hex(0x2d2d2d),
            cita: hex(0xc2c2c2),
            cita_barra: hex(0x6f6f6f),
            enlace: hex(0x82b8f0),
            regla: hex(0x4a4a4a),
            tabla_fondo: hex(0x282828),
            tabla_cabecera: hex(0x323232),
            atenuado: hex(0x8f8f8f),
        }
    } else {
        Paleta {
            fondo: hex(0xffffff),
            texto: hex(0x1a1a1a),
            cabecera: hex(0x0f0f0f),
            codigo: hex(0xa34a00),
            codigo_fondo: hex(0xf6f8fa),
            cita: hex(0x54535a),
            cita_barra: hex(0xc0bfbc),
            enlace: hex(0x1a6ed8),
            regla: hex(0xc0bfbc),
            tabla_fondo: hex(0xf8f8f8),
            tabla_cabecera: hex(0xefefef),
            atenuado: hex(0x8b8a88),
        }
    }
}

// ---------------------------------------------------------------------------
// Estilos inline y bloques
// ---------------------------------------------------------------------------

/// Estilo inline de un tramo (combinable por flags).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Estilo {
    pub negrita: bool,
    pub cursiva: bool,
    pub tachado: bool,
    pub codigo: bool,
    pub enlace: bool,
}

/// Frase estilada de una línea (texto + estilo inline).
#[derive(Debug, Clone, Default)]
pub struct Frase {
    pub texto: String,
    pub estilo: Estilo,
    /// Salto de línea duro (`<br>` dentro de una celda): separa en dos líneas
    /// visuales sin aportar texto.
    pub salto: bool,
}

/// Tipo de bloque, para las reglas de paginación.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TipoBloque {
    /// Párrafo (una línea de texto, quizá un elemento de lista).
    #[default]
    Parrafo,
    Cabecera {
        nivel: u8,
    },
    Codigo,
    Tabla,
    Cita,
    Regla,
    Imagen,
    /// Salto de página forzado (`\newpage`): sin contenido.
    Salto,
}

/// Palabra ya medida dentro de una línea visual.
#[derive(Debug, Clone, Default)]
pub struct Palabra {
    pub texto: String,
    pub estilo: Estilo,
    pub ancho: f64,
}

/// Fragmento del documento listo para paginar y dibujar. La función pura de
/// paginación solo lee `tipo` y `alto`; el resto es el contenido para el
/// dibujado.
#[derive(Debug, Clone, Default)]
pub struct Bloque {
    pub tipo: TipoBloque,
    /// Alto total en puntos, incluida su separación inferior.
    pub alto: f64,
    /// Líneas de contenido ya limpias (marcas de bloque eliminadas).
    pub lineas: Vec<String>,
    /// Frases estiladas (para párrafos y cabeceras de una línea).
    pub frases: Vec<Frase>,
    /// Nivel de lista (0 = no es lista; 1..3 = anidamiento).
    pub nivel_lista: u8,
    /// (alt, dest) si el bloque es una imagen.
    pub imagen: Option<(String, String)>,
    /// Líneas visuales ya envueltas y medidas (rellenado en `begin_print`).
    pub envuelto: Vec<Vec<Palabra>>,
    /// Tabla: filas x columnas limpias (fila 0 = cabecera, `\|` resuelto).
    pub celdas: Vec<Vec<String>>,
    /// Tabla: alineación por columna (de la fila delimitadora).
    pub alineacion: Vec<AlineacionCelda>,
    /// Tabla: [fila][columna][línea visual] ya envuelta y medida.
    pub tabla_envuelta: Vec<Vec<Vec<Vec<Palabra>>>>,
    /// Tabla: ancho de contenido por columna (sin el padding de celda).
    pub anchos_columna: Vec<f64>,
}

impl Bloque {
    /// Constructor mínimo para los tests de paginación.
    #[cfg(test)]
    pub fn nuevo(tipo: TipoBloque, alto: f64) -> Self {
        Self {
            tipo,
            alto,
            ..Default::default()
        }
    }
}

/// Una página: lista de índices de bloques del documento.
#[derive(Debug, Clone, PartialEq)]
pub struct Pagina {
    pub bloques: Vec<usize>,
}

/// ¿Es esta línea un salto de página explícito?
///
/// Reconoce `\newpage` (con posibles espacios alrededor) y el div
/// `page-break-after: always` (insensible a mayúsculas), que es la forma que
/// usan algunos exportadores HTML.
fn es_salto_pagina(linea: &str) -> bool {
    let t = linea.trim();
    if t == "\\newpage" {
        return true;
    }
    let lower = t.to_ascii_lowercase();
    lower.contains("page-break-after") && lower.contains("always")
}

// ---------------------------------------------------------------------------
// Análisis inline (escáner simple, no anidado)
// ---------------------------------------------------------------------------

/// Separa el marcador de un elemento de lista del resto de la línea.
/// Devuelve (marcador, resto) o `None` si la línea no es un elemento de lista.
/// El marcador conserva el texto del fuente (`- `, `1. `, `- [x] `).
fn separar_marcador_lista(linea: &str) -> Option<(&str, &str)> {
    let t = linea.trim_start();
    let lead = linea.len() - t.len();
    let (marcador, resto) = if let Some(r) = t
        .strip_prefix("- [ ] ")
        .or_else(|| t.strip_prefix("- [x] "))
    {
        (&t[..6], r)
    } else if let Some(r) = t
        .strip_prefix("- ")
        .or_else(|| t.strip_prefix("* "))
        .or_else(|| t.strip_prefix("+ "))
    {
        (&t[..2], r)
    } else if let Some((n, r)) = prefijo_numero(t) {
        (&t[..n], r)
    } else {
        return None;
    };
    // El sangrado del fuente se descarta: lo da `nivel_lista`.
    Some((&linea[lead..lead + marcador.len()], resto))
}

/// Prefijo `N. ` o `N) ` de una lista ordenada. Devuelve (longitud, resto).
fn prefijo_numero(t: &str) -> Option<(usize, &str)> {
    let n = t.bytes().take_while(|b| b.is_ascii_digit()).count();
    if n == 0 {
        return None;
    }
    let resto = &t[n..];
    if resto.starts_with(". ") || resto.starts_with(") ") {
        Some((n + 2, &resto[2..]))
    } else {
        None
    }
}

/// Busca un cierre delimitado: dado `s` que empieza por `abrir`, devuelve el
/// interior y el avance hasta justo después del `cerrar`.
fn parsear_delimitado(s: &str, abrir: &str, cerrar: &str) -> Option<(String, usize)> {
    let resto = s.strip_prefix(abrir)?;
    let idx = resto.find(cerrar)?;
    Some((resto[..idx].to_string(), abrir.len() + idx + cerrar.len()))
}

/// Enlace inline `[texto](url)`. Solo enlaces con URL (`http`/`https`); el
/// resto (referencias, autolinks) se deja como texto plano en v1.
fn parsear_enlace(s: &str) -> Option<(String, usize)> {
    let cierre = s[1..].find(']')? + 1;
    let etiqueta = &s[1..cierre];
    let resto = &s[cierre + 1..];
    if !resto.starts_with("(http") {
        return None;
    }
    let cierre_paren = resto.find(')')?;
    Some((etiqueta.to_string(), cierre + 1 + cierre_paren + 1))
}

/// Imagen inline `![alt](url)` (o `![alt][ref]`). Devuelve el texto alternativo
/// y el avance hasta el final de la construcción. El editor pinta la imagen en
/// bloque aparte; aquí, dentro de una celda o un párrafo, se queda el alt (como
/// hace `parse_cell_segments` en el editor). Un alt vacío no aporta texto.
fn parsear_imagen(s: &str) -> Option<(String, usize)> {
    let cierre = s[2..].find(']')? + 2;
    let alt = &s[2..cierre];
    let mut avance = cierre + 1;
    let resto = &s[cierre + 1..];
    if resto.starts_with('(') {
        let fin = resto.find(')')?;
        avance += fin + 1;
    } else if resto.starts_with('[') {
        let fin = resto.find(']')?;
        avance += fin + 1;
    }
    Some((alt.to_string(), avance))
}

fn flush(frases: &mut Vec<Frase>, actual: &mut String, estilo: Estilo) {
    if !actual.is_empty() {
        frases.push(Frase {
            texto: std::mem::take(actual),
            estilo,
            salto: false,
        });
    }
}

/// Escanea una línea en busca de estilos inline (`**negrita**`, `*cursiva*`,
/// `` `código` ``, `~~tachado~~`, `[texto](url)`, `![alt](url)`) y devuelve
/// frases estiladas. `en_celda` activa el `<br>` como salto duro (igual que el
/// editor, que solo lo sustituye dentro de una tabla). Escáner simple, no
/// anidado: la primera construcción que cierra gana.
fn segmentar_inline(texto: &str, en_celda: bool) -> Vec<Frase> {
    let mut frases = Vec::new();
    let mut actual = String::new();
    let b = texto.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'!' && texto[i..].starts_with("![") {
            if let Some((alt, avance)) = parsear_imagen(&texto[i..]) {
                flush(&mut frases, &mut actual, Estilo::default());
                if !alt.is_empty() {
                    frases.push(Frase {
                        texto: alt,
                        estilo: Estilo::default(),
                        salto: false,
                    });
                }
                i += avance;
                continue;
            }
        }
        if b[i] == b'<' && en_celda {
            if let Some(fin) = texto[i..].find('>') {
                let candidato = &texto[i..i + fin + 1];
                if is_br(candidato) {
                    flush(&mut frases, &mut actual, Estilo::default());
                    frases.push(Frase {
                        texto: String::new(),
                        estilo: Estilo::default(),
                        salto: true,
                    });
                    i += fin + 1;
                    continue;
                }
            }
        }
        if b[i] == b'[' {
            if let Some((etiqueta, avance)) = parsear_enlace(&texto[i..]) {
                flush(&mut frases, &mut actual, Estilo::default());
                frases.push(Frase {
                    texto: etiqueta,
                    estilo: Estilo {
                        enlace: true,
                        ..Default::default()
                    },
                    salto: false,
                });
                i += avance;
                continue;
            }
        }
        if b[i] == b'`' {
            if let Some((cod, avance)) = parsear_delimitado(&texto[i..], "`", "`") {
                flush(&mut frases, &mut actual, Estilo::default());
                frases.push(Frase {
                    texto: cod,
                    estilo: Estilo {
                        codigo: true,
                        ..Default::default()
                    },
                    salto: false,
                });
                i += avance;
                continue;
            }
        }
        if texto[i..].starts_with("**") {
            if let Some((txt, avance)) = parsear_delimitado(&texto[i..], "**", "**") {
                flush(&mut frases, &mut actual, Estilo::default());
                frases.push(Frase {
                    texto: txt,
                    estilo: Estilo {
                        negrita: true,
                        ..Default::default()
                    },
                    salto: false,
                });
                i += avance;
                continue;
            }
        }
        if texto[i..].starts_with("~~") {
            if let Some((txt, avance)) = parsear_delimitado(&texto[i..], "~~", "~~") {
                flush(&mut frases, &mut actual, Estilo::default());
                frases.push(Frase {
                    texto: txt,
                    estilo: Estilo {
                        tachado: true,
                        ..Default::default()
                    },
                    salto: false,
                });
                i += avance;
                continue;
            }
        }
        if b[i] == b'*' || b[i] == b'_' {
            if let Some((txt, avance)) =
                parsear_delimitado(&texto[i..], &texto[i..i + 1], &texto[i..i + 1])
            {
                flush(&mut frases, &mut actual, Estilo::default());
                frases.push(Frase {
                    texto: txt,
                    estilo: Estilo {
                        cursiva: true,
                        ..Default::default()
                    },
                    salto: false,
                });
                i += avance;
                continue;
            }
        }
        let ch = texto[i..].chars().next().unwrap();
        actual.push(ch);
        i += ch.len_utf8();
    }
    flush(&mut frases, &mut actual, Estilo::default());
    frases
}

// ---------------------------------------------------------------------------
// Construcción de bloques a partir del análisis
// ---------------------------------------------------------------------------

/// Líneas del documento como rangos de bytes (sin `\n` ni `\r`).
fn lineas_doc(texto: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut inicio = 0;
    for linea in texto.split('\n') {
        let contenido = linea.strip_suffix('\r').unwrap_or(linea);
        out.push((inicio, inicio + contenido.len()));
        inicio += linea.len() + 1;
    }
    if texto.ends_with('\n') {
        out.pop();
    }
    if out.is_empty() {
        out.push((0, 0));
    }
    out
}

/// Línea (índice) que contiene el byte `offset`.
fn linea_de(lineas: &[(usize, usize)], offset: usize) -> Option<usize> {
    lineas.iter().position(|&(a, b)| offset >= a && offset < b)
}

/// Quita de una línea de cabecera las almohadillas (`#`) y el espacio que las
/// sigue. Si no hay almohadillas (setext) devuelve la línea tal cual.
fn limpiar_cabecera(linea: &str) -> &str {
    let t = linea.trim_start();
    let hashes = t.bytes().take_while(|b| *b == b'#').count();
    if hashes > 0 && hashes <= 6 {
        let mut rest = &t[hashes..];
        rest = rest.trim_start();
        return rest;
    }
    linea.trim_end()
}

/// ¿Es esta línea el subrayado `===` o `---` de una cabecera setext?
fn es_subrayado_setext(linea: &str) -> bool {
    let t = linea.trim();
    !t.is_empty() && (t.bytes().all(|b| b == b'=') || t.bytes().all(|b| b == b'-'))
}

fn construir_bloques(texto: &str, analisis: &Analysis) -> Vec<Bloque> {
    let lineas = lineas_doc(texto);
    let n = lineas.len();

    // Rangos de bloques de varias líneas, ordenados.
    let mut codigo: Vec<(usize, usize)> = Vec::new();
    let mut tablas: Vec<(usize, usize)> = Vec::new();
    let mut citas: Vec<(usize, usize)> = Vec::new();
    let mut reglas: Vec<usize> = Vec::new();
    let mut imagenes: std::collections::HashMap<usize, (String, String)> =
        std::collections::HashMap::new();
    let mut cabeceras: std::collections::HashMap<usize, u8> = std::collections::HashMap::new();
    let mut listas: std::collections::HashMap<usize, u8> = std::collections::HashMap::new();

    for o in &analisis.ornaments {
        match o {
            Ornament::CodeBlock { first, last } => codigo.push((*first, *last)),
            Ornament::Table { first, last } => tablas.push((*first, *last)),
            Ornament::Quote { first, last } => citas.push((*first, *last)),
            Ornament::Rule { line } => reglas.push(*line),
            Ornament::Image {
                line, dest, alt, ..
            } => {
                imagenes.insert(*line, (alt.clone(), dest.clone()));
            }
            _ => {}
        }
    }
    codigo.sort_unstable();
    tablas.sort_unstable();
    citas.sort_unstable();

    for s in &analisis.spans {
        let nivel_cabecera = match s.tag {
            "h1" => Some(1u8),
            "h2" => Some(2),
            "h3" => Some(3),
            "h4" => Some(4),
            "h5" => Some(5),
            "h6" => Some(6),
            _ => None,
        };
        let nivel_lista = match s.tag {
            "li1" => Some(1u8),
            "li2" => Some(2),
            "li3" => Some(3),
            _ => None,
        };
        if s.kind == SpanKind::Style && (nivel_cabecera.is_some() || nivel_lista.is_some()) {
            if let Some(line) = linea_de(&lineas, s.start) {
                if let Some(nv) = nivel_cabecera {
                    cabeceras.entry(line).or_insert(nv);
                }
                if let Some(nv) = nivel_lista {
                    listas.entry(line).or_insert(nv);
                }
            }
        }
    }

    let cubre = |rangos: &[(usize, usize)], i: usize| -> Option<(usize, usize)> {
        rangos.iter().copied().find(|&(a, b)| i >= a && i <= b)
    };

    let mut bloques: Vec<Bloque> = Vec::new();
    let mut i = 0;
    while i < n {
        let (ls, le) = lineas[i];
        let linea = &texto[ls..le];

        // Saltos de página forzados.
        if es_salto_pagina(linea) {
            bloques.push(Bloque {
                tipo: TipoBloque::Salto,
                ..Default::default()
            });
            i += 1;
            continue;
        }

        // Bloques de varias líneas (código, tabla, cita).
        if let Some((a, b)) = cubre(&codigo, i) {
            let contenido: Vec<String> = lineas[a..=b.min(n - 1)]
                .iter()
                .map(|&(lsj, lej)| texto[lsj..lej].to_string())
                .collect();
            // Quita las vallas de apertura y cierre.
            let contenido = quitar_vallas(&contenido);
            bloques.push(Bloque {
                tipo: TipoBloque::Codigo,
                lineas: contenido,
                ..Default::default()
            });
            i = b + 1;
            continue;
        }
        if let Some((a, b)) = cubre(&tablas, i) {
            let lineas_bloque: Vec<String> = lineas[a..=b.min(n - 1)]
                .iter()
                .map(|&(lsj, lej)| texto[lsj..lej].to_string())
                .collect();
            // La fila delimitadora (la línea de guiones bajo la cabecera) da
            // las alineaciones y no es una fila de datos.
            let mut alineacion: Vec<AlineacionCelda> = Vec::new();
            let mut filas: Vec<Vec<String>> = Vec::new();
            for linea in &lineas_bloque {
                if es_fila_delimitadora(linea) {
                    if let Some(al) = parsear_alineaciones(linea) {
                        alineacion = al;
                    }
                    continue;
                }
                filas.push(partir_fila(linea));
            }
            let columnas = filas.first().map(Vec::len).unwrap_or(0);
            for fila in &mut filas {
                fila.resize(columnas, String::new());
                fila.truncate(columnas);
            }
            alineacion.resize(columnas, AlineacionCelda::default());
            alineacion.truncate(columnas);
            bloques.push(Bloque {
                tipo: TipoBloque::Tabla,
                celdas: filas,
                alineacion,
                ..Default::default()
            });
            i = b + 1;
            continue;
        }
        if let Some((a, b)) = cubre(&citas, i) {
            let lineas_bloque: Vec<String> = lineas[a..=b.min(n - 1)]
                .iter()
                .map(|&(lsj, lej)| quitar_marca_cita(&texto[lsj..lej]))
                .collect();
            bloques.push(Bloque {
                tipo: TipoBloque::Cita,
                lineas: lineas_bloque,
                ..Default::default()
            });
            i = b + 1;
            continue;
        }

        // Regla horizontal.
        if reglas.contains(&i) {
            bloques.push(Bloque {
                tipo: TipoBloque::Regla,
                ..Default::default()
            });
            i += 1;
            continue;
        }

        // Imagen.
        if let Some((alt, dest)) = imagenes.get(&i).cloned() {
            bloques.push(Bloque {
                tipo: TipoBloque::Imagen,
                imagen: Some((alt, dest)),
                ..Default::default()
            });
            i += 1;
            continue;
        }

        // Cabecera.
        if let Some(&nivel) = cabeceras.get(&i) {
            let texto_cabecera = limpiar_cabecera(linea).to_string();
            let frases = segmentar_inline(&texto_cabecera, false);
            let setext = !linea.trim_start().starts_with('#');
            bloques.push(Bloque {
                tipo: TipoBloque::Cabecera { nivel },
                frases,
                ..Default::default()
            });
            // La cabecera setext consume su subrayado en la línea siguiente.
            if setext && i + 1 < n {
                let (lsn, len) = lineas[i + 1];
                if es_subrayado_setext(&texto[lsn..len]) {
                    i += 1;
                }
            }
            i += 1;
            continue;
        }

        // Párrafo (quizá elemento de lista).
        let nivel_lista = listas.get(&i).copied().unwrap_or(0);
        let frases = if nivel_lista > 0 {
            match separar_marcador_lista(linea) {
                Some((marcador, resto)) => {
                    let mut frases = vec![Frase {
                        texto: marcador.to_string(),
                        estilo: Estilo::default(),
                        salto: false,
                    }];
                    frases.extend(segmentar_inline(resto, false));
                    frases
                }
                None => segmentar_inline(linea, false),
            }
        } else {
            segmentar_inline(linea, false)
        };
        bloques.push(Bloque {
            tipo: TipoBloque::Parrafo,
            nivel_lista,
            frases,
            ..Default::default()
        });
        i += 1;
    }

    bloques
}

/// Quita las vallas de apertura y cierre de un bloque de código.
fn quitar_vallas(lineas: &[String]) -> Vec<String> {
    let mut out = lineas.to_vec();
    if out.first().map(|l| es_valla(l)).unwrap_or(false) {
        out.remove(0);
    }
    if out
        .last()
        .map(|l| es_valla(l.trim_start()))
        .unwrap_or(false)
    {
        out.pop();
    }
    out
}

fn es_valla(linea: &str) -> bool {
    let t = linea.trim_start();
    t.starts_with("```") || t.starts_with("~~~")
}

/// Quita el marcador `>` (y su espacio) del principio de una línea de cita.
fn quitar_marca_cita(linea: &str) -> String {
    let t = linea.trim_start();
    let lead = linea.len() - t.len();
    let t = t
        .strip_prefix('>')
        .map(|r| r.strip_prefix(' ').unwrap_or(r))
        .unwrap_or(t);
    let mut out = String::new();
    out.push_str(&linea[..lead]);
    out.push_str(t);
    out
}

/// ¿Es la fila de guiones que separa la cabecera de una tabla?
fn es_fila_delimitadora(linea: &str) -> bool {
    let t = linea.trim();
    !t.is_empty() && t.contains('-') && t.bytes().all(|b| matches!(b, b'|' | b'-' | b':' | b' '))
}

/// Alineación de una columna de tabla (fila 0 delimitadora).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AlineacionCelda {
    #[default]
    Izquierda,
    Centro,
    Derecha,
}

/// Parte una fila de tabla en celdas: corta por `|` no escapado, resuelve
/// `\|` a `|` literal y recorta espacios. Las celdas vacías de los extremos
/// (fruto de los `|` de apertura y cierre del fuente) se descartan.
fn partir_fila(linea: &str) -> Vec<String> {
    let mut celdas: Vec<String> = vec![String::new()];
    let mut escapado = false;
    for ch in linea.chars() {
        if escapado {
            if ch == '|' {
                celdas.last_mut().unwrap().push('|');
            } else {
                celdas.last_mut().unwrap().push('\\');
                celdas.last_mut().unwrap().push(ch);
            }
            escapado = false;
        } else if ch == '\\' {
            escapado = true;
        } else if ch == '|' {
            celdas.push(String::new());
        } else {
            celdas.last_mut().unwrap().push(ch);
        }
    }
    if escapado {
        celdas.last_mut().unwrap().push('\\');
    }
    for celda in &mut celdas {
        *celda = celda.trim().to_string();
    }
    if celdas.first().map(|c| c.is_empty()).unwrap_or(false) {
        celdas.remove(0);
    }
    if celdas.last().map(|c| c.is_empty()).unwrap_or(false) {
        celdas.pop();
    }
    celdas
}

/// Parsea la fila delimitadora de una tabla (`| --- | :-: | --: |`) y devuelve
/// la alineación de cada columna. `None` si la línea no es delimitadora.
fn parsear_alineaciones(linea: &str) -> Option<Vec<AlineacionCelda>> {
    if !es_fila_delimitadora(linea) {
        return None;
    }
    Some(
        partir_fila(linea)
            .into_iter()
            .map(
                |celda| match (celda.starts_with(':'), celda.ends_with(':')) {
                    (true, true) => AlineacionCelda::Centro,
                    (false, true) => AlineacionCelda::Derecha,
                    _ => AlineacionCelda::Izquierda,
                },
            )
            .collect(),
    )
}

/// Reparte el ancho disponible entre columnas dadas sus anchuras naturales
/// (palabra más ancha) y sus mínimos. Si todo cabe, el sobrante se reparte
/// proporcional al ancho natural; si ni los mínimos caben, todo se escala al
/// disponible; si no, se encoge cada columna según su margen (natural menos
/// mínimo) sin bajar del mínimo.
fn calcular_anchos(naturales: &[f64], minimos: &[f64], disponible: f64) -> Vec<f64> {
    let suma: f64 = naturales.iter().sum();
    let suma_min: f64 = minimos.iter().sum();
    if disponible > 0.0 && suma <= disponible {
        let sobrante = disponible - suma;
        return naturales
            .iter()
            .map(|&n| {
                if suma > 0.0 {
                    n + sobrante * (n / suma)
                } else {
                    sobrante / naturales.len().max(1) as f64
                }
            })
            .collect();
    }
    if suma_min >= disponible || suma <= 0.0 {
        let factor = if suma_min > 0.0 {
            disponible / suma_min
        } else {
            1.0
        };
        return minimos.iter().map(|&m| m * factor).collect();
    }
    let deficit = suma - disponible;
    let margen: f64 = naturales
        .iter()
        .zip(minimos)
        .map(|(&n, &m)| (n - m).max(0.0))
        .sum();
    naturales
        .iter()
        .zip(minimos)
        .map(|(&n, &m)| {
            let margen_col = (n - m).max(0.0);
            let recorte = if margen > 0.0 {
                deficit * (margen_col / margen)
            } else {
                0.0
            };
            (n - recorte).max(m)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Paginación (función pura)
// ---------------------------------------------------------------------------

/// Reparte los bloques en páginas respetando la etiqueta de paginación.
///
/// Reglas:
/// - un [`TipoBloque::Salto`] cierra la página actual y no aporta contenido;
/// - una cabecera no puede quedar como último bloque de una página (huerfana):
///   baja a la siguiente junto con su contenido;
/// - un bloque de código/tabla/cita/imagen no se parte si cabe entero en el
///   espacio restante (si es más alto que una página, se dibuja recortado).
pub fn planificar_paginas(bloques: &[Bloque], alto_util: f64) -> Vec<Pagina> {
    let mut paginas: Vec<Pagina> = Vec::new();
    let mut actual: Vec<usize> = Vec::new();
    let mut usado = 0.0f64;

    for (i, b) in bloques.iter().enumerate() {
        if b.tipo == TipoBloque::Salto {
            if !actual.is_empty() {
                paginas.push(Pagina {
                    bloques: std::mem::take(&mut actual),
                });
                usado = 0.0;
            }
            continue;
        }

        let cabe = b.alto <= alto_util - usado;
        let es_cabecera = matches!(b.tipo, TipoBloque::Cabecera { .. });
        // Cabecera huerfana: cabe, pero el bloque siguiente no cabría tras
        // ella, así que la cabecera bajaría sola al pie de página.
        let huerfana = es_cabecera
            && i + 1 < bloques.len()
            && cabe
            && b.alto + bloques[i + 1].alto > alto_util - usado;

        if (!cabe || huerfana) && !actual.is_empty() {
            paginas.push(Pagina {
                bloques: std::mem::take(&mut actual),
            });
            usado = 0.0;
        }
        actual.push(i);
        usado += b.alto;
    }

    if !actual.is_empty() {
        paginas.push(Pagina { bloques: actual });
    }
    if paginas.is_empty() {
        paginas.push(Pagina {
            bloques: Vec::new(),
        });
    }
    paginas
}

// ---------------------------------------------------------------------------
// Índice del PDF
// ---------------------------------------------------------------------------

/// Una entrada del índice: una cabecera del cuerpo y su número de página.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EntradaIndice {
    /// Nivel de la cabecera (1..=[`NIVEL_MAX_INDICE`]).
    pub nivel: u8,
    /// Texto de la cabecera, sin marcas de Markdown.
    pub titulo: String,
    /// Índice del bloque de cabecera dentro del cuerpo.
    pub bloque: usize,
    /// Página del PDF donde cae la cabecera, contando el propio índice y con
    /// base 1 (la primera hoja del PDF es la 1).
    pub pagina: usize,
}

/// Cabeceras que forman el índice, en el orden del documento. Se descartan las
/// de nivel posterior a [`NIVEL_MAX_INDICE`] y las que no tienen texto.
pub fn entradas_indice(bloques: &[Bloque]) -> Vec<EntradaIndice> {
    let mut entradas = Vec::new();
    for (i, b) in bloques.iter().enumerate() {
        let TipoBloque::Cabecera { nivel } = b.tipo else {
            continue;
        };
        if nivel > NIVEL_MAX_INDICE {
            continue;
        }
        let texto: String = b.frases.iter().map(|f| f.texto.as_str()).collect();
        let titulo = texto.split_whitespace().collect::<Vec<_>>().join(" ");
        if titulo.is_empty() {
            continue;
        }
        entradas.push(EntradaIndice {
            nivel,
            titulo,
            bloque: i,
            pagina: 0,
        });
    }
    entradas
}

/// Página (base 0) del plan del cuerpo que contiene el bloque, si alguna.
pub fn pagina_de_bloque(paginas: &[Pagina], bloque: usize) -> Option<usize> {
    paginas.iter().position(|p| p.bloques.contains(&bloque))
}

/// Reparte las filas del índice en páginas. La primera descuenta el alto del
/// título, así que el índice ocupa tantas páginas como haga falta (una fila
/// nunca es más alta que una página, pero si lo fuera quedaría sola).
///
/// Devuelve, por página, los índices de fila que le tocan en orden.
pub fn paginar_indice(altos: &[f64], alto_util: f64, alto_titulo: f64) -> Vec<Vec<usize>> {
    let mut paginas: Vec<Vec<usize>> = Vec::new();
    if altos.is_empty() {
        return paginas;
    }
    let mut actual: Vec<usize> = Vec::new();
    let mut capacidad = (alto_util - alto_titulo).max(1.0);
    let mut usado = 0.0f64;
    for (i, alto) in altos.iter().enumerate() {
        if !actual.is_empty() && usado + alto > capacidad {
            paginas.push(std::mem::take(&mut actual));
            usado = 0.0;
            capacidad = alto_util.max(1.0);
        }
        actual.push(i);
        usado += alto;
    }
    if !actual.is_empty() {
        paginas.push(actual);
    }
    paginas
}

/// Numera las entradas con la página real del PDF: la del bloque en el cuerpo
/// (que no cambia al añadir el índice) más las páginas que ocupa el índice.
pub fn numerar_indice(
    entradas: &mut [EntradaIndice],
    paginas_cuerpo: &[Pagina],
    paginas_indice: usize,
) {
    for entrada in entradas.iter_mut() {
        // Una cabecera siempre cae en alguna página: el `unwrap_or` es la red
        // por si el plan llegara incoherente, y la deja en la primera del
        // cuerpo antes que imprimir un cero.
        entrada.pagina = pagina_de_bloque(paginas_cuerpo, entrada.bloque)
            .map(|p| p + 1 + paginas_indice)
            .unwrap_or(1 + paginas_indice);
    }
}

/// Índice ya paginado y numerado, listo para dibujar.
#[derive(Debug, Default)]
struct Indice {
    /// Páginas del índice, cada una con sus filas ya numeradas.
    paginas: Vec<Vec<EntradaIndice>>,
    /// Título del índice, medido como una cabecera de nivel 1 para que tome el
    /// tamaño, el filete y el espaciado de la plantilla activa.
    titulo: Bloque,
}

/// Título del índice como bloque de cabecera de nivel 1.
fn bloque_indice(titulo: &str) -> Bloque {
    Bloque {
        tipo: TipoBloque::Cabecera { nivel: 1 },
        frases: vec![Frase {
            texto: titulo.to_string(),
            estilo: Estilo::default(),
            salto: false,
        }],
        ..Default::default()
    }
}

/// Alto de una fila del índice: una línea del cuerpo.
fn alto_fila_indice(config: &ExportConfig, plantilla: &Plantilla) -> f64 {
    config.tamano_cuerpo * plantilla.interlinea
}

// ---------------------------------------------------------------------------
// Medición y dibujado con cairo
// ---------------------------------------------------------------------------

/// Familia tipográfica del cuerpo.
fn familia_cuerpo(ff: FontFamily) -> &'static str {
    match ff {
        FontFamily::Sans => "Cantarell",
        FontFamily::Serif => "Source Serif 4",
        FontFamily::Mono => "Adwaita Mono",
    }
}

/// Familia y tamaño de fuente para un estilo dado, a partir del tamaño del
/// bloque. El código usa la monoespaciada al 90% del cuerpo (no del bloque).
fn fuente_para(config: &ExportConfig, estilo: Estilo, tamano_bloque: f64) -> (&'static str, f64) {
    if estilo.codigo {
        (config.fuente_mono.family(), config.tamano_cuerpo * 0.9)
    } else {
        (familia_cuerpo(config.familia_cuerpo), tamano_bloque)
    }
}

/// Tamaño y estilo base de un bloque.
fn tamano_y_estilo(
    tipo: TipoBloque,
    config: &ExportConfig,
    plantilla: &Plantilla,
) -> (f64, Estilo) {
    match tipo {
        TipoBloque::Cabecera { nivel } => (
            config.tamano_cuerpo * plantilla.escala_cabecera(nivel),
            Estilo {
                negrita: true,
                ..Default::default()
            },
        ),
        TipoBloque::Codigo => (
            config.tamano_cuerpo * 0.9,
            Estilo {
                codigo: true,
                ..Default::default()
            },
        ),
        TipoBloque::Tabla => (
            config.tamano_cuerpo * 0.9,
            Estilo {
                codigo: true,
                ..Default::default()
            },
        ),
        TipoBloque::Cita => (
            config.tamano_cuerpo,
            Estilo {
                cursiva: true,
                ..Default::default()
            },
        ),
        _ => (config.tamano_cuerpo, Estilo::default()),
    }
}

/// Crea un `PangoLayout` con la fuente del estilo y el texto, listo para medir
/// o dibujar. La resolución se fija a 72 DPI para que las medidas (`size()` y
/// `baseline()`), divididas por `pango::SCALE`, salgan en puntos: la misma
/// unidad que usa el resto de la maqueta. Pango aporta lo que la toy API de
/// cairo no hace: fallback de fuente por glifo (CJK y scripts complejos),
/// shaping y ligaduras.
fn layout_para(
    cr: &cairo::Context,
    config: &ExportConfig,
    estilo: Estilo,
    tamano_bloque: f64,
    texto: &str,
) -> pango::Layout {
    let (familia, tamano) = fuente_para(config, estilo, tamano_bloque);
    let layout = pangocairo::create_layout(cr);
    pangocairo::context_set_resolution(&layout.context(), 72.0);
    let mut desc = pango::FontDescription::from_string(familia);
    desc.set_size((tamano * pango::SCALE as f64).round() as i32);
    if estilo.negrita {
        desc.set_weight(pango::Weight::Bold);
    }
    if estilo.cursiva {
        desc.set_style(pango::Style::Italic);
    }
    layout.set_font_description(Some(&desc));
    layout.set_text(texto);
    layout
}

/// Ascent de la fuente del estilo, en puntos: distancia de la línea base al
/// borde superior de la línea. Se mide con un texto representativo (`Mg`).
fn ascent_para(
    cr: &cairo::Context,
    config: &ExportConfig,
    estilo: Estilo,
    tamano_bloque: f64,
) -> f64 {
    layout_para(cr, config, estilo, tamano_bloque, "Mg").baseline() as f64 / pango::SCALE as f64
}

fn medir_ancho(
    cr: &cairo::Context,
    config: &ExportConfig,
    estilo: Estilo,
    tamano_base: f64,
    texto: &str,
) -> f64 {
    let layout = layout_para(cr, config, estilo, tamano_base, texto);
    layout.size().0 as f64 / pango::SCALE as f64
}

/// Envuelve una lista de frases en líneas visuales de palabras, cada una de
/// ancho <= `ancho_max`. Una frase con `salto` fuerza un salto de línea duro
/// (el `<br>` de una celda).
fn envolver_frases(
    frases: &[Frase],
    tamano_base: f64,
    config: &ExportConfig,
    cr: &cairo::Context,
    ancho_max: f64,
) -> Vec<Vec<Palabra>> {
    let espacio = medir_ancho(cr, config, Estilo::default(), tamano_base, " ");
    let mut lineas: Vec<Vec<Palabra>> = Vec::new();
    let mut actual: Vec<Palabra> = Vec::new();
    let mut ancho_actual = 0.0;

    for f in frases {
        if f.salto {
            lineas.push(std::mem::take(&mut actual));
            ancho_actual = 0.0;
            continue;
        }
        for word in f.texto.split_whitespace() {
            let ancho = medir_ancho(cr, config, f.estilo, tamano_base, word);
            let palabra = Palabra {
                texto: word.to_string(),
                estilo: f.estilo,
                ancho,
            };
            let extra = if actual.is_empty() { 0.0 } else { espacio };
            if ancho_actual + extra + ancho <= ancho_max || actual.is_empty() {
                actual.push(palabra);
                ancho_actual += extra + ancho;
            } else {
                lineas.push(std::mem::take(&mut actual));
                actual.push(palabra);
                ancho_actual = ancho;
            }
        }
    }
    if !actual.is_empty() {
        lineas.push(actual);
    }
    lineas
}

/// Alto de una fila de tabla: máximo de líneas visuales entre sus celdas.
fn alto_fila_tabla(fila: &[Vec<Vec<Palabra>>], alto_linea: f64) -> f64 {
    let lineas = fila.iter().map(Vec::len).max().unwrap_or(0).max(1);
    lineas as f64 * alto_linea + 2.0 * FILA_PAD_V
}

/// Alto del contenido de un bloque (sin la separación inferior).
fn alto_contenido(b: &Bloque, config: &ExportConfig, plantilla: &Plantilla) -> f64 {
    match b.tipo {
        TipoBloque::Regla => REGLA_ALTO,
        TipoBloque::Imagen => IMAGEN_ALTO,
        TipoBloque::Salto => 0.0,
        TipoBloque::Tabla => {
            let tamano = config.tamano_cuerpo * 0.9;
            let alto_linea = tamano * plantilla.interlinea;
            let mut alto = 2.0 * PADDING_CAJA;
            for fila in &b.tabla_envuelta {
                alto += alto_fila_tabla(fila, alto_linea);
            }
            alto
        }
        _ => {
            let (tamano, _) = tamano_y_estilo(b.tipo, config, plantilla);
            let alto_linea = tamano * plantilla.interlinea;
            let mut alto = b.envuelto.len() as f64 * alto_linea;
            if let TipoBloque::Cabecera { nivel } = b.tipo {
                alto += plantilla.espaciado_cabecera(nivel, config.tamano_cuerpo);
            }
            if b.tipo == TipoBloque::Codigo {
                alto += PADDING_CAJA * 2.0;
            }
            alto
        }
    }
}

/// Mide un bloque (rellena `envuelto` y `alto`) con el contexto de cairo dado.
fn medir_bloque(
    b: &mut Bloque,
    config: &ExportConfig,
    plantilla: &Plantilla,
    cr: &cairo::Context,
    ancho_util: f64,
) {
    let (tamano, estilo_base) = tamano_y_estilo(b.tipo, config, plantilla);
    let ancho_texto = ancho_util - sangrado_x(b, ancho_util);

    let mut envuelto: Vec<Vec<Palabra>> = Vec::new();
    match b.tipo {
        TipoBloque::Cabecera { .. } | TipoBloque::Parrafo => {
            envuelto = envolver_frases(&b.frases, tamano, config, cr, ancho_texto);
        }
        TipoBloque::Codigo | TipoBloque::Cita => {
            for line in &b.lineas {
                let frases = vec![Frase {
                    texto: line.clone(),
                    estilo: estilo_base,
                    salto: false,
                }];
                envuelto.extend(envolver_frases(&frases, tamano, config, cr, ancho_texto));
            }
        }
        TipoBloque::Tabla => medir_tabla(b, config, cr, ancho_util),
        _ => {}
    }
    if b.tipo != TipoBloque::Tabla {
        b.envuelto = envuelto;
    }

    let contenido = alto_contenido(b, config, plantilla);
    b.alto = contenido
        + if b.tipo == TipoBloque::Salto {
            0.0
        } else {
            plantilla.espacio_bloque
        };
}

/// Mide una tabla: reparte anchos de columna por contenido y envuelve cada
/// celda dentro de su columna.
fn medir_tabla(b: &mut Bloque, config: &ExportConfig, cr: &cairo::Context, ancho_util: f64) {
    let columnas = b.celdas.first().map(Vec::len).unwrap_or(0);
    if columnas == 0 {
        b.tabla_envuelta = Vec::new();
        b.anchos_columna = Vec::new();
        return;
    }
    let tamano = config.tamano_cuerpo * 0.9;
    let disponible = (ancho_util - 2.0 * CELDA_PAD * columnas as f64).max(1.0);

    // Anchura natural de cada columna: su palabra más ancha.
    let mut frases_celdas: Vec<Vec<Vec<Frase>>> = Vec::new();
    let mut naturales = vec![0.0f64; columnas];
    for fila in &b.celdas {
        let mut fila_frases: Vec<Vec<Frase>> = Vec::new();
        for (j, celda) in fila.iter().enumerate().take(columnas) {
            let frases = segmentar_inline(celda, true);
            for f in &frases {
                for word in f.texto.split_whitespace() {
                    let ancho = medir_ancho(cr, config, f.estilo, tamano, word);
                    naturales[j] = naturales[j].max(ancho);
                }
            }
            fila_frases.push(frases);
        }
        frases_celdas.push(fila_frases);
    }

    let anchos = calcular_anchos(&naturales, &naturales, disponible);
    b.anchos_columna = anchos.clone();

    // Envuelve cada celda dentro de su columna.
    let mut tabla: Vec<Vec<Vec<Vec<Palabra>>>> = Vec::new();
    for fila_frases in &frases_celdas {
        let mut fila_env: Vec<Vec<Vec<Palabra>>> = Vec::new();
        for (j, frases) in fila_frases.iter().enumerate() {
            let ancho_col = anchos.get(j).copied().unwrap_or(1.0);
            fila_env.push(envolver_frases(frases, tamano, config, cr, ancho_col));
        }
        tabla.push(fila_env);
    }
    b.tabla_envuelta = tabla;
}

/// Sangrado horizontal izquierdo de un bloque (puntos).
fn sangrado_x(b: &Bloque, _ancho_util: f64) -> f64 {
    match b.tipo {
        TipoBloque::Parrafo => INDENT_LISTA * b.nivel_lista as f64,
        TipoBloque::Cita => INDENT_CITA,
        _ => 0.0,
    }
}

/// Parámetros del dibujado que se mantienen entre bloques de una misma página.
#[derive(Clone, Copy)]
struct Lienzo<'a> {
    config: &'a ExportConfig,
    plantilla: &'a Plantilla,
    paleta: &'a Paleta,
    ancho: f64,
}

/// Dibuja un bloque en `(x, y_top)` y devuelve la nueva `y` tras el bloque.
fn dibujar_bloque(cr: &cairo::Context, b: &Bloque, lienzo: Lienzo, x: f64, y_top: f64) -> f64 {
    let Lienzo {
        config,
        plantilla,
        paleta,
        ancho: ancho_util,
    } = lienzo;
    let (tamano, _) = tamano_y_estilo(b.tipo, config, plantilla);
    let alto_linea = tamano * plantilla.interlinea;

    // Fondo de la página (solo en oscuro; el claro y el mono son blancos).
    // Se pinta una vez por página, no aquí.

    match b.tipo {
        TipoBloque::Regla => {
            cr.set_source_rgb(paleta.regla.0, paleta.regla.1, paleta.regla.2);
            cr.set_line_width(1.0);
            cr.move_to(x, y_top + REGLA_ALTO / 2.0);
            cr.line_to(x + ancho_util, y_top + REGLA_ALTO / 2.0);
            let _ = cr.stroke();
        }
        TipoBloque::Imagen => {
            let (alt, _dest) = b
                .imagen
                .as_ref()
                .map(|(a, d)| (a.as_str(), d.as_str()))
                .unwrap_or(("", ""));
            let etiqueta = if alt.is_empty() {
                "[image]".to_string()
            } else {
                format!("[image: {alt}]")
            };
            cr.set_source_rgb(paleta.atenuado.0, paleta.atenuado.1, paleta.atenuado.2);
            cr.rectangle(x + 4.0, y_top + 4.0, ancho_util - 8.0, IMAGEN_ALTO - 8.0);
            let _ = cr.stroke();
            cr.set_source_rgb(paleta.texto.0, paleta.texto.1, paleta.texto.2);
            let layout = layout_para(
                cr,
                config,
                Estilo::default(),
                config.tamano_cuerpo * 0.85,
                &etiqueta,
            );
            let (_, h) = layout.size();
            let alto = h as f64 / pango::SCALE as f64;
            cr.move_to(x + 12.0, y_top + 4.0 + ((IMAGEN_ALTO - 8.0) - alto) / 2.0);
            pangocairo::show_layout(cr, &layout);
        }
        TipoBloque::Salto => {}
        TipoBloque::Tabla => {
            dibujar_tabla(cr, b, lienzo, x, y_top);
        }
        TipoBloque::Codigo
        | TipoBloque::Cita
        | TipoBloque::Cabecera { .. }
        | TipoBloque::Parrafo => {
            let contenido = alto_contenido(b, config, plantilla);
            // Color base del texto según el tipo de bloque.
            let color_texto = match b.tipo {
                TipoBloque::Cabecera { .. } => paleta.cabecera,
                TipoBloque::Cita => paleta.cita,
                _ => paleta.texto,
            };

            // Caja de fondo para código.
            if b.tipo == TipoBloque::Codigo {
                cr.set_source_rgb(
                    paleta.codigo_fondo.0,
                    paleta.codigo_fondo.1,
                    paleta.codigo_fondo.2,
                );
                cr.rectangle(x, y_top, ancho_util, contenido);
                let _ = cr.fill();
            }
            // Barra de cita.
            if b.tipo == TipoBloque::Cita {
                cr.set_source_rgb(
                    paleta.cita_barra.0,
                    paleta.cita_barra.1,
                    paleta.cita_barra.2,
                );
                cr.rectangle(x, y_top, 2.0, contenido);
                let _ = cr.fill();
            }

            let mut cursor_y = y_top;
            if b.tipo == TipoBloque::Codigo {
                cursor_y += PADDING_CAJA;
            }
            if let TipoBloque::Cabecera { nivel } = b.tipo {
                cursor_y += plantilla.espaciado_cabecera(nivel, config.tamano_cuerpo) / 2.0;
            }

            let ascent = ascent_para(cr, config, Estilo::default(), tamano);

            for linea_visual in b.envuelto.iter() {
                let mut x_actual = x + sangrado_x(b, ancho_util);
                if b.tipo == TipoBloque::Codigo {
                    x_actual += PADDING_CAJA;
                }
                for palabra in linea_visual {
                    dibujar_palabra(
                        cr,
                        config,
                        paleta,
                        color_texto,
                        palabra,
                        palabra.estilo,
                        tamano,
                        x_actual,
                        cursor_y + ascent,
                    );
                    x_actual += palabra.ancho;
                    let espacio = medir_ancho(cr, config, Estilo::default(), tamano, " ");
                    x_actual += espacio;
                }
                cursor_y += alto_linea;
            }

            // Filete bajo H1/H2.
            if let TipoBloque::Cabecera { nivel } = b.tipo {
                if nivel <= 2 {
                    let y_regla = y_top + contenido - 4.0;
                    cr.set_source_rgb(paleta.regla.0, paleta.regla.1, paleta.regla.2);
                    cr.set_line_width(1.0);
                    cr.move_to(x, y_regla);
                    cr.line_to(x + ancho_util, y_regla);
                    let _ = cr.stroke();
                }
            }
        }
    }

    y_top + b.alto
}

/// Dibuja una tabla con columnas reales: caja de fondo, filas de datos
/// alternas sombreadas (zebra), franja de cabecera en negrita con filete
/// fuerte, rejilla ligera entre filas y columnas con marco exterior, y texto
/// de celda alineado y envuelto dentro de su columna.
fn dibujar_tabla(cr: &cairo::Context, b: &Bloque, lienzo: Lienzo, x: f64, y_top: f64) {
    let Lienzo {
        config,
        plantilla,
        paleta,
        ancho: ancho_util,
    } = lienzo;
    let tamano = config.tamano_cuerpo * 0.9;
    let alto_linea = tamano * plantilla.interlinea;
    let contenido = alto_contenido(b, config, plantilla);

    // Caja de fondo completa.
    cr.set_source_rgb(
        paleta.tabla_fondo.0,
        paleta.tabla_fondo.1,
        paleta.tabla_fondo.2,
    );
    cr.rectangle(x, y_top, ancho_util, contenido);
    let _ = cr.fill();

    // Zebra: las filas de datos impares llevan un velo gris, como las tablas
    // del editor. La cabecera (fila 0) conserva su propia franja. La última
    // fila se prolonga hasta el marco inferior para que el padding de la caja
    // no se lea como una fila extra.
    let mut y_zebra = y_top + PADDING_CAJA;
    let total_filas = b.tabla_envuelta.len();
    for (i, fila) in b.tabla_envuelta.iter().enumerate() {
        let mut alto_fila = alto_fila_tabla(fila, alto_linea);
        if i + 1 == total_filas {
            alto_fila += PADDING_CAJA;
        }
        if i > 0 && i % 2 == 1 {
            cr.set_source_rgba(0.5, 0.5, 0.5, 0.07);
            cr.rectangle(x, y_zebra, ancho_util, alto_fila);
            let _ = cr.fill();
        }
        y_zebra += alto_fila;
    }

    let ascent = ascent_para(cr, config, Estilo::default(), tamano);
    let espacio = medir_ancho(cr, config, Estilo::default(), tamano, " ");

    // Franja de cabecera (fila 0).
    let alto_cabecera = b
        .tabla_envuelta
        .first()
        .map(|fila| alto_fila_tabla(fila, alto_linea))
        .unwrap_or(0.0);
    if alto_cabecera > 0.0 {
        cr.set_source_rgb(
            paleta.tabla_cabecera.0,
            paleta.tabla_cabecera.1,
            paleta.tabla_cabecera.2,
        );
        cr.rectangle(x, y_top, ancho_util, alto_cabecera);
        let _ = cr.fill();
    }

    let mut y_fila = y_top + PADDING_CAJA;
    for (i, fila) in b.tabla_envuelta.iter().enumerate() {
        let mut x_celda = x + CELDA_PAD;
        for (j, celda) in fila.iter().enumerate() {
            let ancho_col = b.anchos_columna.get(j).copied().unwrap_or(0.0);
            for (k, linea_visual) in celda.iter().enumerate() {
                let ancho_linea: f64 = linea_visual.iter().map(|p| p.ancho).sum::<f64>()
                    + espacio * linea_visual.len().saturating_sub(1) as f64;
                let mut x_texto = match b.alineacion.get(j) {
                    Some(AlineacionCelda::Centro) => x_celda + (ancho_col - ancho_linea) / 2.0,
                    Some(AlineacionCelda::Derecha) => x_celda + (ancho_col - ancho_linea).max(0.0),
                    _ => x_celda,
                };
                let baseline = y_fila + FILA_PAD_V + k as f64 * alto_linea + ascent;
                for palabra in linea_visual {
                    // La fila de cabecera va en negrita.
                    let estilo = if i == 0 {
                        Estilo {
                            negrita: true,
                            ..palabra.estilo
                        }
                    } else {
                        palabra.estilo
                    };
                    dibujar_palabra(
                        cr,
                        config,
                        paleta,
                        paleta.texto,
                        palabra,
                        estilo,
                        tamano,
                        x_texto,
                        baseline,
                    );
                    x_texto += palabra.ancho + espacio;
                }
            }
            x_celda += ancho_col + 2.0 * CELDA_PAD;
        }
        y_fila += alto_fila_tabla(fila, alto_linea);

        // Filete fuerte bajo la cabecera; línea clara entre el resto de filas.
        // La última fila no lleva filete: la cierra el marco exterior.
        if i + 1 < total_filas {
            if i == 0 {
                cr.set_source_rgb(paleta.regla.0, paleta.regla.1, paleta.regla.2);
                cr.set_line_width(1.2);
            } else {
                cr.set_source_rgb(paleta.atenuado.0, paleta.atenuado.1, paleta.atenuado.2);
                cr.set_line_width(0.7);
            }
            cr.move_to(x, y_fila);
            cr.line_to(x + ancho_util, y_fila);
            let _ = cr.stroke();
        }
    }

    // Separadores verticales entre columnas, de lado a lado de la caja.
    if b.anchos_columna.len() >= 2 {
        cr.set_source_rgb(paleta.atenuado.0, paleta.atenuado.1, paleta.atenuado.2);
        cr.set_line_width(0.7);
        let mut acumulado = 0.0;
        for (j, &ancho_col) in b.anchos_columna.iter().enumerate() {
            acumulado += ancho_col + 2.0 * CELDA_PAD;
            if j + 1 < b.anchos_columna.len() {
                let x_v = x + acumulado - CELDA_PAD;
                cr.move_to(x_v, y_top);
                cr.line_to(x_v, y_top + contenido);
            }
        }
        let _ = cr.stroke();
    }

    // Marco exterior: cierra la tabla por los cuatro lados con el mismo trazo
    // de la rejilla interior.
    cr.set_source_rgb(paleta.atenuado.0, paleta.atenuado.1, paleta.atenuado.2);
    cr.set_line_width(0.7);
    cr.rectangle(x, y_top, ancho_util, contenido);
    let _ = cr.stroke();
}

/// Dibuja una palabra con su estilo (incluidos tachado y subrayado manuales).
#[allow(clippy::too_many_arguments)]
fn dibujar_palabra(
    cr: &cairo::Context,
    config: &ExportConfig,
    paleta: &Paleta,
    color_texto: (f64, f64, f64),
    palabra: &Palabra,
    estilo: Estilo,
    tamano: f64,
    x: f64,
    baseline: f64,
) {
    let color = if estilo.enlace {
        paleta.enlace
    } else if estilo.codigo {
        paleta.codigo
    } else {
        color_texto
    };
    cr.set_source_rgb(color.0, color.1, color.2);

    let layout = layout_para(cr, config, estilo, tamano, &palabra.texto);
    let ascent = layout.baseline() as f64 / pango::SCALE as f64;
    cr.move_to(x, baseline - ascent);
    pangocairo::show_layout(cr, &layout);

    let (w, h) = layout.size();
    let ancho = w as f64 / pango::SCALE as f64;
    let descent = h as f64 / pango::SCALE as f64 - ascent;

    // Tachado: raya a media altura de x-height.
    if estilo.tachado {
        cr.set_source_rgb(color.0, color.1, color.2);
        cr.set_line_width(1.0);
        let y = baseline - ascent * 0.33;
        cr.move_to(x, y);
        cr.line_to(x + ancho, y);
        let _ = cr.stroke();
    }
    // Subrayado para enlaces.
    if estilo.enlace {
        cr.set_source_rgb(color.0, color.1, color.2);
        cr.set_line_width(1.0);
        let y = baseline + descent * 0.3;
        cr.move_to(x, y);
        cr.line_to(x + ancho, y);
        let _ = cr.stroke();
    }
}

// ---------------------------------------------------------------------------
// Operación de impresión GTK
// ---------------------------------------------------------------------------

/// Construye una [`gtk4::PrintOperation`] lista para exportar `texto`.
///
/// `begin_print` mide los bloques con cairo y planifica las páginas;
/// Bloque de título que encabeza la primera página de las plantillas con
/// portada. Se mide y pagina como una cabecera de nivel 1.
fn bloque_titulo(titulo: &str) -> Bloque {
    Bloque {
        tipo: TipoBloque::Cabecera { nivel: 1 },
        frases: vec![Frase {
            texto: titulo.to_string(),
            estilo: Estilo::default(),
            salto: false,
        }],
        ..Default::default()
    }
}

/// Texto de una banda de cabecera o pie para la página `pagina` (0-based).
fn texto_adorno(adorno: Adorno, titulo: &str, pagina: usize, total: usize) -> Option<String> {
    match adorno {
        Adorno::Nada => None,
        Adorno::Titulo => Some(titulo.to_string()),
        Adorno::NumeroPagina => Some(format!("{} / {}", pagina + 1, total)),
    }
}

/// Dibuja una línea de adorno centrada en el ancho útil.
fn dibujar_adorno(
    cr: &cairo::Context,
    config: &ExportConfig,
    paleta: &Paleta,
    texto: &str,
    ancho: f64,
    baseline: f64,
) {
    cr.set_source_rgb(paleta.atenuado.0, paleta.atenuado.1, paleta.atenuado.2);
    let recortado = recortar_a_ancho(cr, config, TAMANO_ADORNO, texto, ancho);
    let layout = layout_para(cr, config, Estilo::default(), TAMANO_ADORNO, &recortado);
    let (w, _) = layout.size();
    let ancho_texto = w as f64 / pango::SCALE as f64;
    let ascent = layout.baseline() as f64 / pango::SCALE as f64;
    cr.move_to(((ancho - ancho_texto) / 2.0).max(0.0), baseline - ascent);
    pangocairo::show_layout(cr, &layout);
}

/// Recorta el texto con puntos suspensivos hasta que quepa en `ancho`, medido
/// con la fuente del estilo y tamaño dados.
fn recortar_a_ancho(
    cr: &cairo::Context,
    config: &ExportConfig,
    tamano: f64,
    texto: &str,
    ancho: f64,
) -> String {
    let cabe = |t: &str| medir_ancho(cr, config, Estilo::default(), tamano, t) <= ancho;
    if cabe(texto) {
        return texto.to_string();
    }
    let mut recortado: String = texto.to_string();
    while !recortado.is_empty() {
        recortado.pop();
        let prueba = format!("{}…", recortado.trim_end());
        if cabe(&prueba) {
            return prueba;
        }
    }
    String::new()
}

/// Prepara el índice: mide el título, reparte las filas en páginas y numera
/// cada una con la página del cuerpo donde cae su cabecera, desplazada por las
/// páginas que ocupa el índice. Un documento sin cabeceras no lleva índice.
fn preparar_indice(
    bloques: &[Bloque],
    paginas_cuerpo: &[Pagina],
    cr: &cairo::Context,
    config: &ExportConfig,
    plantilla: &Plantilla,
    ancho_util: f64,
    alto_util: f64,
) -> Indice {
    let mut entradas = entradas_indice(bloques);
    if entradas.is_empty() {
        return Indice::default();
    }
    let mut titulo = bloque_indice(&gettext("Table of contents"));
    medir_bloque(&mut titulo, config, plantilla, cr, ancho_util);
    let altos = vec![alto_fila_indice(config, plantilla); entradas.len()];
    let paginas = paginar_indice(&altos, alto_util, titulo.alto);
    numerar_indice(&mut entradas, paginas_cuerpo, paginas.len());
    Indice {
        paginas: paginas
            .into_iter()
            .map(|filas| filas.into_iter().map(|i| entradas[i].clone()).collect())
            .collect(),
        titulo,
    }
}

/// Dibuja una página del índice: el título (solo en la primera, la paginación
/// ya lo descuenta ahí) con el estilo de la plantilla y una fila por entrada,
/// con puntos guía hasta el número de página alineado a la derecha. Devuelve
/// la `y` final.
fn dibujar_pagina_indice(
    cr: &cairo::Context,
    filas: &[EntradaIndice],
    titulo: Option<&Bloque>,
    lienzo: Lienzo,
    y_top: f64,
) -> f64 {
    let Lienzo {
        config,
        plantilla,
        paleta,
        ancho,
    } = lienzo;
    let mut y = match titulo {
        Some(titulo) => dibujar_bloque(cr, titulo, lienzo, 0.0, y_top),
        None => y_top,
    };
    let tamano = config.tamano_cuerpo;
    let alto_linea = alto_fila_indice(config, plantilla);
    let ascent = ascent_para(cr, config, Estilo::default(), tamano);

    for entrada in filas {
        let sangria = INDENT_INDICE * entrada.nivel.saturating_sub(1) as f64;
        let numero = entrada.pagina.to_string();
        let ancho_numero = medir_ancho(cr, config, Estilo::default(), tamano, &numero);
        let x_numero = ancho - ancho_numero;
        // El título se recorta con puntos suspensivos: una fila es siempre una
        // línea, así que el alto del índice no depende de lo largos que sean
        // los títulos.
        let disponible = (x_numero - 2.0 * HUECO_INDICE - sangria).max(1.0);
        let texto = recortar_a_ancho(cr, config, tamano, &entrada.titulo, disponible);
        let ancho_texto = medir_ancho(cr, config, Estilo::default(), tamano, &texto);
        let baseline = y + ascent;

        cr.set_source_rgb(paleta.texto.0, paleta.texto.1, paleta.texto.2);
        let layout_titulo = layout_para(cr, config, Estilo::default(), tamano, &texto);
        cr.move_to(sangria, baseline - ascent);
        pangocairo::show_layout(cr, &layout_titulo);
        let layout_numero = layout_para(cr, config, Estilo::default(), tamano, &numero);
        cr.move_to(x_numero, baseline - ascent);
        pangocairo::show_layout(cr, &layout_numero);

        // Puntos guía: línea discontinua de puntos, no glifos, para no meter
        // ruido en el texto extraíble del PDF.
        let x_desde = sangria + ancho_texto + HUECO_INDICE;
        let x_hasta = x_numero - HUECO_INDICE;
        if x_hasta > x_desde {
            cr.set_source_rgb(paleta.atenuado.0, paleta.atenuado.1, paleta.atenuado.2);
            cr.set_line_width(1.0);
            cr.set_line_cap(cairo::LineCap::Round);
            cr.set_dash(&[0.5, 3.5], 0.0);
            let y_guia = baseline - ascent * 0.25;
            cr.move_to(x_desde, y_guia);
            cr.line_to(x_hasta, y_guia);
            let _ = cr.stroke();
            cr.set_dash(&[], 0.0);
        }
        y += alto_linea;
    }
    // Los remates redondos eran solo para los puntos: se devuelven al estado
    // normal para no afectar a lo que se pinte después en la misma página.
    cr.set_line_cap(cairo::LineCap::Butt);
    y
}

/// Prepara la operación de impresión. `draw_page` pinta la página ya
/// planificada. `sistema_oscuro` resuelve el esquema `system`.
pub fn crear_operacion(
    config: &ExportConfig,
    texto: &str,
    titulo: &str,
    sistema_oscuro: bool,
) -> gtk4::PrintOperation {
    let mut plantilla = Plantilla::desde(config);
    let mut config = config.con_plantilla(&plantilla);
    let mut paleta = resolver_paleta(config.esquema, sistema_oscuro);
    // Orden de capas: plantilla, tema incluido y, encima de todo, la hoja del
    // usuario, que siempre puede corregir un detalle del tema.
    if let Some(ajustes) = crate::export_themes::ajustes(config.theme) {
        aplicar_hoja(&ajustes, &mut plantilla, &mut config, &mut paleta);
    }
    let hoja = cargar_hoja(&config);
    if let Some(ajustes) = &hoja {
        aplicar_hoja(ajustes, &mut plantilla, &mut config, &mut paleta);
    }

    let op = gtk4::PrintOperation::new();
    op.set_job_name(titulo);

    let setup = gtk4::PageSetup::new();
    let papel = gtk4::PaperSize::new(Some(config.papel.paper_name()));
    setup.set_paper_size_and_default_margins(&papel);
    if let Some(m) = plantilla.margenes {
        setup.set_top_margin(m.superior, gtk4::Unit::Points);
        setup.set_bottom_margin(m.inferior, gtk4::Unit::Points);
        setup.set_left_margin(m.izquierda, gtk4::Unit::Points);
        setup.set_right_margin(m.derecha, gtk4::Unit::Points);
    }
    if let Some(ajustes) = &hoja {
        let m = ajustes.margenes;
        if let Some(v) = m.superior {
            setup.set_top_margin(v, gtk4::Unit::Points);
        }
        if let Some(v) = m.inferior {
            setup.set_bottom_margin(v, gtk4::Unit::Points);
        }
        if let Some(v) = m.izquierda {
            setup.set_left_margin(v, gtk4::Unit::Points);
        }
        if let Some(v) = m.derecha {
            setup.set_right_margin(v, gtk4::Unit::Points);
        }
    }
    setup.set_orientation(match config.orientacion {
        ExportOrientation::Portrait => gtk4::PageOrientation::Portrait,
        ExportOrientation::Landscape => gtk4::PageOrientation::Landscape,
    });
    op.set_default_page_setup(Some(&setup));

    let analisis = analyze(texto);
    let mut iniciales = construir_bloques(texto, &analisis);
    if plantilla.bloque_titulo && !titulo.trim().is_empty() {
        iniciales.insert(0, bloque_titulo(titulo));
    }
    // Márgenes efectivos: el contexto de `draw_page` empieza en el área
    // imprimible, así que hacen falta para pintar el fondo de la hoja entera.
    let margen_sup = setup.top_margin(gtk4::Unit::Points);
    let margen_inf = setup.bottom_margin(gtk4::Unit::Points);
    let margen_izq = setup.left_margin(gtk4::Unit::Points);
    let margen_der = setup.right_margin(gtk4::Unit::Points);

    let bloques: Rc<RefCell<Vec<Bloque>>> = Rc::new(RefCell::new(iniciales));
    let paginas: Rc<RefCell<Vec<Pagina>>> = Rc::new(RefCell::new(Vec::new()));
    let indice: Rc<RefCell<Indice>> = Rc::new(RefCell::new(Indice::default()));
    let banda_sup = plantilla.banda_superior();
    let banda_inf = plantilla.banda_inferior();
    let titulo_adorno = titulo.to_string();
    let con_indice = config.indice;

    {
        let bloques = bloques.clone();
        let paginas = paginas.clone();
        let indice = indice.clone();
        let config = config.clone();
        op.connect_begin_print(move |op, ctx| {
            let cr = ctx.cairo_context();
            let ancho = ctx.width();
            let alto_util = (ctx.height() - banda_sup - banda_inf).max(1.0);
            let cuerpo = {
                let mut bloques = bloques.borrow_mut();
                for b in bloques.iter_mut() {
                    medir_bloque(b, &config, &plantilla, &cr, ancho);
                }
                planificar_paginas(&bloques, alto_util)
            };
            let indice_nuevo = if con_indice {
                preparar_indice(
                    &bloques.borrow(),
                    &cuerpo,
                    &cr,
                    &config,
                    &plantilla,
                    ancho,
                    alto_util,
                )
            } else {
                Indice::default()
            };
            let total = cuerpo.len() + indice_nuevo.paginas.len();
            op.set_n_pages(total as i32);
            *paginas.borrow_mut() = cuerpo;
            *indice.borrow_mut() = indice_nuevo;
        });
    }

    {
        let bloques = bloques.clone();
        let paginas = paginas.clone();
        let indice = indice.clone();
        let config = config.clone();
        op.connect_draw_page(move |_op, ctx, nr| {
            let cr = ctx.cairo_context();
            let ancho = ctx.width();
            let alto_pagina = ctx.height();

            // Fondo de la hoja completa, márgenes incluidos: el contexto de
            // `draw_page` solo cubre el área imprimible.
            let _ = cr.save();
            cr.translate(-margen_izq, -margen_sup);
            cr.set_source_rgb(paleta.fondo.0, paleta.fondo.1, paleta.fondo.2);
            cr.rectangle(
                0.0,
                0.0,
                ancho + margen_izq + margen_der,
                alto_pagina + margen_sup + margen_inf,
            );
            let _ = cr.fill();
            let _ = cr.restore();

            let paginas = paginas.borrow();
            let bloques = bloques.borrow();
            let indice = indice.borrow();
            // El índice va delante: las primeras páginas no son del cuerpo y
            // su número ya está contado.
            let n_indice = indice.paginas.len();
            let total = paginas.len() + n_indice;
            let lienzo = Lienzo {
                config: &config,
                plantilla: &plantilla,
                paleta: &paleta,
                ancho,
            };
            if (nr as usize) < n_indice {
                // El título solo encabeza la primera página del índice: la
                // paginación ya lo descuenta ahí.
                let titulo = (nr == 0).then_some(&indice.titulo);
                dibujar_pagina_indice(&cr, &indice.paginas[nr as usize], titulo, lienzo, banda_sup);
            } else {
                let Some(pagina) = paginas.get(nr as usize - n_indice) else {
                    return;
                };
                let mut y = banda_sup;
                for &idx in &pagina.bloques {
                    if let Some(b) = bloques.get(idx) {
                        y = dibujar_bloque(&cr, b, lienzo, 0.0, y);
                    }
                }
            }

            // Cabecera: en la primera página del cuerpo se omite si la portada
            // ya lleva el título.
            if !(nr as usize == n_indice && plantilla.bloque_titulo) {
                if let Some(t) =
                    texto_adorno(plantilla.cabecera, &titulo_adorno, nr as usize, total)
                {
                    dibujar_adorno(
                        &cr,
                        &config,
                        &paleta,
                        &t,
                        ancho,
                        (banda_sup + TAMANO_ADORNO) / 2.0,
                    );
                }
            }
            if let Some(t) = texto_adorno(plantilla.pie, &titulo_adorno, nr as usize, total) {
                dibujar_adorno(
                    &cr,
                    &config,
                    &paleta,
                    &t,
                    ancho,
                    alto_pagina - banda_inf / 2.0 + TAMANO_ADORNO / 2.0,
                );
            }
        });
    }

    op
}

/// Lanza la operación con la acción pedida y avisa si falla.
fn ejecutar(
    parent: &impl IsA<gtk4::Window>,
    op: &gtk4::PrintOperation,
    accion: gtk4::PrintOperationAction,
    que: &str,
) {
    match op.run(accion, Some(parent)) {
        Ok(gtk4::PrintOperationResult::Error) => {
            if let Some(e) = op.error() {
                glib::g_warning!("scribe", "no se pudo {que}: {e}");
            }
        }
        Ok(_) => {}
        Err(e) => glib::g_warning!("scribe", "no se pudo {que}: {e}"),
    }
}

/// Abre el diálogo de impresión/exportación a PDF para el documento.
pub fn exportar(
    parent: &impl IsA<gtk4::Window>,
    config: &ExportConfig,
    texto: &str,
    titulo: &str,
    sistema_oscuro: bool,
) {
    let op = crear_operacion(config, texto, titulo, sistema_oscuro);
    ejecutar(
        parent,
        &op,
        gtk4::PrintOperationAction::PrintDialog,
        "exportar a PDF",
    );
}

/// Abre la previsualización de impresión con la misma maqueta que el PDF.
pub fn previsualizar(
    parent: &impl IsA<gtk4::Window>,
    config: &ExportConfig,
    texto: &str,
    titulo: &str,
    sistema_oscuro: bool,
) {
    let op = crear_operacion(config, texto, titulo, sistema_oscuro);
    ejecutar(
        parent,
        &op,
        gtk4::PrintOperationAction::Preview,
        "previsualizar la impresión",
    );
}

/// Exporta directamente a `ruta` (sin diálogo). La usan los tests de
/// integración (`tests/export_pdf.rs`); en producción el diálogo interactivo
/// es [`exportar`].
#[allow(dead_code)]
pub fn exportar_a_fichero(
    config: &ExportConfig,
    texto: &str,
    titulo: &str,
    ruta: &Path,
    sistema_oscuro: bool,
) -> Result<(), glib::Error> {
    let op = crear_operacion(config, texto, titulo, sistema_oscuro);
    op.set_export_filename(ruta);
    // La acción Export es síncrona: al volver, el PDF está escrito (resultado
    // `Apply`). El fichero queda completo aunque `is_finished()` solo se ponga
    // a true al emitirse `done`.
    op.run(gtk4::PrintOperationAction::Export, None::<&gtk4::Window>)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn p(alto: f64) -> Bloque {
        Bloque::nuevo(TipoBloque::Parrafo, alto)
    }
    fn h(nivel: u8, alto: f64) -> Bloque {
        Bloque::nuevo(TipoBloque::Cabecera { nivel }, alto)
    }
    fn salto() -> Bloque {
        Bloque::nuevo(TipoBloque::Salto, 0.0)
    }
    fn codigo(alto: f64) -> Bloque {
        Bloque::nuevo(TipoBloque::Codigo, alto)
    }

    #[test]
    fn pdf_la_cabecera_baja_de_pagina_si_quedaria_huerfana() {
        let bloques = [p(35.0), h(1, 10.0), p(10.0)];
        let paginas = planificar_paginas(&bloques, 50.0);
        assert_eq!(paginas.len(), 2);
        assert_eq!(paginas[0].bloques, vec![0]);
        // La cabecera viaja con su contenido a la página siguiente.
        assert_eq!(paginas[1].bloques, vec![1, 2]);
    }

    #[test]
    fn pdf_newpage_fuerza_un_salto_de_pagina() {
        let bloques = [p(20.0), salto(), p(20.0)];
        let paginas = planificar_paginas(&bloques, 50.0);
        assert_eq!(paginas.len(), 2);
        assert_eq!(paginas[0].bloques, vec![0]);
        assert_eq!(paginas[1].bloques, vec![2]);
    }

    #[test]
    fn pdf_un_bloque_de_codigo_no_se_parte_si_cabe_en_una_pagina() {
        // El bloque de código (40) no cabe tras el párrafo (20) en 50, pero sí
        // entero en una página nueva; el párrafo final baja a la tercera.
        let bloques = [p(20.0), codigo(40.0), p(20.0)];
        let paginas = planificar_paginas(&bloques, 50.0);
        assert_eq!(paginas.len(), 3);
        assert_eq!(paginas[1].bloques, vec![1]);
    }

    #[test]
    fn pdf_el_salto_al_principio_no_crea_una_pagina_vacia() {
        let bloques = [salto(), p(10.0), p(10.0)];
        let paginas = planificar_paginas(&bloques, 50.0);
        assert_eq!(paginas.len(), 1);
        assert_eq!(paginas[0].bloques, vec![1, 2]);
    }

    #[test]
    fn pdf_un_documento_vacio_da_una_sola_pagina() {
        let paginas = planificar_paginas(&[], 50.0);
        assert_eq!(paginas.len(), 1);
        assert!(paginas[0].bloques.is_empty());
    }

    #[test]
    fn pdf_un_bloque_mas_alto_que_la_pagina_se_dibuja_solo_y_recortado() {
        let bloques = [p(10.0), codigo(120.0), p(10.0)];
        let paginas = planificar_paginas(&bloques, 50.0);
        // El código (120 > 50) ocupa su propia página; párrafo inicial y final
        // quedan aparte.
        assert_eq!(paginas.len(), 3);
        assert_eq!(paginas[1].bloques, vec![1]);
    }

    #[test]
    fn pdf_detecta_la_linea_newpage() {
        assert!(es_salto_pagina("\\newpage"));
        assert!(es_salto_pagina("  \\newpage  "));
        assert!(es_salto_pagina(
            "<div style=\"page-break-after: always\"></div>"
        ));
        assert!(!es_salto_pagina("newpage"));
        assert!(!es_salto_pagina("texto normal"));
    }

    #[test]
    fn pdf_segmenta_negrita_cursiva_codigo_y_enlace() {
        let frases = segmentar_inline(
            "un **texto** con *cursiva* y `código` y [enlace](http://x)",
            false,
        );
        let estilos: Vec<Estilo> = frases
            .iter()
            .filter(|f| f.estilo != Estilo::default())
            .map(|f| f.estilo)
            .collect();
        assert!(estilos.iter().any(|e| e.negrita));
        assert!(estilos.iter().any(|e| e.cursiva));
        assert!(estilos.iter().any(|e| e.codigo));
        assert!(estilos.iter().any(|e| e.enlace));
        // El texto del enlace no lleva la URL.
        assert!(frases.iter().all(|f| !f.texto.contains("http")));
    }

    #[test]
    fn pdf_la_imagen_inline_deja_solo_el_alt() {
        // #234: `![alt](url)` dentro de una celda no debe volcar el markdown
        // crudo; se queda el texto alternativo.
        let frases = segmentar_inline("antes ![foto](img.png) después", true);
        let plano: String = frases
            .iter()
            .filter(|f| !f.salto)
            .map(|f| f.texto.as_str())
            .collect();
        assert_eq!(plano, "antes foto después");
        // Con referencia (`![alt][ref]`) también se resuelve el alt.
        let frases = segmentar_inline("![foto][ref]", true);
        let plano: String = frases
            .iter()
            .filter(|f| !f.salto)
            .map(|f| f.texto.as_str())
            .collect();
        assert_eq!(plano, "foto");
        // Alt vacío no aporta texto.
        let frases = segmentar_inline("a ![](x) b", true);
        let plano: String = frases
            .iter()
            .filter(|f| !f.salto)
            .map(|f| f.texto.as_str())
            .collect();
        assert_eq!(plano, "a  b");
    }

    #[test]
    fn pdf_el_br_en_una_celda_es_un_salto_duro() {
        // #234: `<br>` dentro de una celda se traduce en una frase con `salto`.
        let frases = segmentar_inline("línea uno<br>línea dos", true);
        assert!(frases.iter().any(|f| f.salto), "falta el salto del <br>");
        let planas: Vec<&str> = frases
            .iter()
            .filter(|f| !f.salto)
            .map(|f| f.texto.as_str())
            .collect();
        assert_eq!(planas, vec!["línea uno", "línea dos"]);
        // Variantes de <br> y mayúsculas.
        for br in ["<br>", "<br/>", "<br />", "<BR>"] {
            let frases = segmentar_inline(&format!("a{br}b"), true);
            assert!(frases.iter().any(|f| f.salto), "{br:?} no hizo salto");
        }
        // Fuera de una celda el <br> queda como texto plano (como el editor).
        let frases = segmentar_inline("a<br>b", false);
        assert!(!frases.iter().any(|f| f.salto));
        assert!(frases.iter().any(|f| f.texto.contains("<br>")));
    }

    #[test]
    fn pdf_el_salto_de_celda_parte_la_linea_visual() {
        // El salto fuerza dos líneas visuales, incluso sin llegar al ancho.
        let frases = segmentar_inline("a<br>b", true);
        assert_eq!(frases.len(), 3); // "a", salto, "b"
        assert!(frases[1].salto);
    }

    #[test]
    fn pdf_separa_el_marcador_de_lista() {
        assert_eq!(separar_marcador_lista("- item"), Some(("- ", "item")));
        assert_eq!(separar_marcador_lista("12. item"), Some(("12. ", "item")));
        assert_eq!(
            separar_marcador_lista("- [x] tarea"),
            Some(("- [x] ", "tarea"))
        );
        assert_eq!(separar_marcador_lista("no es lista"), None);
    }

    #[test]
    fn pdf_partir_fila_basica() {
        assert_eq!(
            partir_fila("| a | b |"),
            vec!["a".to_string(), "b".to_string()]
        );
    }

    #[test]
    fn pdf_partir_fila_sin_pipes_exteriores() {
        assert_eq!(partir_fila("a | b"), vec!["a".to_string(), "b".to_string()]);
    }

    #[test]
    fn pdf_partir_fila_pipe_escapado() {
        assert_eq!(
            partir_fila("| a \\| b | c |"),
            vec!["a | b".to_string(), "c".to_string()]
        );
    }

    #[test]
    fn pdf_partir_fila_recorta_espacios() {
        assert_eq!(
            partir_fila("|   x   |  y  |"),
            vec!["x".to_string(), "y".to_string()]
        );
    }

    #[test]
    fn pdf_partir_fila_celda_vacia() {
        assert_eq!(partir_fila("| |"), vec![String::new()]);
    }

    #[test]
    fn pdf_parsear_alineaciones_de_delimitadora() {
        let al = parsear_alineaciones("| --- | :-: | --: | :- |").unwrap();
        assert_eq!(
            al,
            vec![
                AlineacionCelda::Izquierda,
                AlineacionCelda::Centro,
                AlineacionCelda::Derecha,
                AlineacionCelda::Izquierda,
            ]
        );
    }

    #[test]
    fn pdf_parsear_alineaciones_rechaza_fila_normal() {
        assert!(parsear_alineaciones("| a | b |").is_none());
        assert!(parsear_alineaciones("texto").is_none());
    }

    #[test]
    fn pdf_calcular_anchos_reparte_sobrante_proporcional() {
        let anchos = calcular_anchos(&[10.0, 20.0], &[10.0, 20.0], 60.0);
        assert!((anchos[0] - 20.0).abs() < 1e-6);
        assert!((anchos[1] - 40.0).abs() < 1e-6);
    }

    #[test]
    fn pdf_calcular_anchos_escala_si_no_caben_los_minimos() {
        let anchos = calcular_anchos(&[100.0, 100.0], &[100.0, 100.0], 50.0);
        assert!((anchos[0] - 25.0).abs() < 1e-6);
        assert!((anchos[1] - 25.0).abs() < 1e-6);
    }

    #[test]
    fn pdf_calcular_anchos_encoge_por_margen_respetando_minimos() {
        // Naturales 60/40, mínimos 10/40 y disponible 60: el déficit (40) se
        // reparte por margen (solo la columna 0 tiene margen 50), así que la
        // columna 0 queda en 20 y la 1 no baja de su mínimo.
        let anchos = calcular_anchos(&[60.0, 40.0], &[10.0, 40.0], 60.0);
        assert!((anchos[0] - 20.0).abs() < 1e-6);
        assert!((anchos[1] - 40.0).abs() < 1e-6);
    }

    #[test]
    fn pdf_construir_bloques_estructura_de_tabla() {
        let doc = "| Nombre | Edad |\n| --- | --: |\n| Ana | 34 |\n| Berto | 41 |\n";
        let analisis = analyze(doc);
        let bloques = construir_bloques(doc, &analisis);
        let tabla = bloques
            .iter()
            .find(|b| b.tipo == TipoBloque::Tabla)
            .expect("el documento debe producir un bloque de tabla");
        assert_eq!(
            tabla.celdas,
            vec![
                vec!["Nombre".to_string(), "Edad".to_string()],
                vec!["Ana".to_string(), "34".to_string()],
                vec!["Berto".to_string(), "41".to_string()],
            ]
        );
        assert_eq!(
            tabla.alineacion,
            vec![AlineacionCelda::Izquierda, AlineacionCelda::Derecha]
        );
    }

    fn config_de(template: ExportTemplate) -> ExportConfig {
        ExportConfig {
            esquema: ExportColorScheme::Light,
            familia_cuerpo: FontFamily::Sans,
            tamano_cuerpo: 11.0,
            fuente_mono: ExportMonoFont::AdwaitaMono,
            papel: ExportPageSize::A4,
            orientacion: ExportOrientation::Portrait,
            template,
            theme: ExportTheme::None,
            css_path: None,
            indice: false,
        }
    }

    #[test]
    fn pdf_custom_no_impone_maquetacion_y_conserva_los_ajustes() {
        let config = config_de(ExportTemplate::Custom);
        let plantilla = Plantilla::desde(&config);
        assert!(plantilla.margenes.is_none());
        assert_eq!(plantilla.interlinea, INTERLINEA);
        assert_eq!(plantilla.espacio_bloque, ESPACIO_BLOQUE);
        assert_eq!(plantilla.cabecera, Adorno::Nada);
        assert_eq!(plantilla.pie, Adorno::Nada);
        assert!(!plantilla.bloque_titulo);
        let efectiva = config.con_plantilla(&plantilla);
        assert_eq!(efectiva.tamano_cuerpo, 11.0);
        assert_eq!(efectiva.familia_cuerpo, FontFamily::Sans);
    }

    #[test]
    fn pdf_article_reproduce_los_valores_de_siempre() {
        let config = config_de(ExportTemplate::Article);
        let plantilla = Plantilla::desde(&config);
        assert!(plantilla.margenes.is_none());
        assert_eq!(plantilla.interlinea, INTERLINEA);
        assert_eq!(plantilla.espacio_bloque, ESPACIO_BLOQUE);
        for (nivel, esperado) in [(1, 1.9), (2, 1.5), (3, 1.25), (4, 1.1)] {
            assert_eq!(plantilla.escala_cabecera(nivel), esperado);
        }
        assert_eq!(plantilla.banda_superior(), 0.0);
        assert_eq!(plantilla.banda_inferior(), 0.0);
        assert!(!plantilla.bloque_titulo);
    }

    #[test]
    fn pdf_manuscript_fija_margenes_interlineado_y_adornos() {
        let config = config_de(ExportTemplate::Manuscript);
        let plantilla = Plantilla::desde(&config);
        let margenes = plantilla.margenes.expect("manuscrito fija márgenes");
        assert_eq!(margenes, Margenes::simetricos(72.0));
        assert_eq!(plantilla.interlinea, 2.0);
        assert_eq!(plantilla.cabecera, Adorno::Titulo);
        assert_eq!(plantilla.pie, Adorno::NumeroPagina);
        assert!(plantilla.bloque_titulo);
        assert_eq!(plantilla.banda_superior(), BANDA_ADORNO);
        assert_eq!(plantilla.banda_inferior(), BANDA_ADORNO);
        let efectiva = config.con_plantilla(&plantilla);
        assert_eq!(efectiva.familia_cuerpo, FontFamily::Serif);
        assert_eq!(efectiva.tamano_cuerpo, 12.0);
    }

    #[test]
    fn pdf_compact_aprieta_el_espaciado_y_no_lleva_portada() {
        let config = config_de(ExportTemplate::Compact);
        let plantilla = Plantilla::desde(&config);
        assert_eq!(plantilla.margenes, Some(Margenes::simetricos(36.0)));
        assert_eq!(plantilla.interlinea, 1.25);
        assert_eq!(plantilla.espacio_bloque, 7.0);
        assert!(!plantilla.bloque_titulo);
        assert_eq!(plantilla.pie, Adorno::NumeroPagina);
    }

    #[test]
    fn pdf_letter_usa_margenes_ajustados_y_no_lleva_portada() {
        let config = config_de(ExportTemplate::Letter);
        let plantilla = Plantilla::desde(&config);
        assert_eq!(plantilla.margenes, Some(Margenes::simetricos(54.0)));
        assert!(!plantilla.bloque_titulo);
        assert_eq!(plantilla.cabecera, Adorno::Nada);
    }

    #[test]
    fn pdf_el_bloque_de_titulo_es_una_cabecera_de_nivel_uno() {
        let bloque = bloque_titulo("Mi documento");
        assert_eq!(bloque.tipo, TipoBloque::Cabecera { nivel: 1 });
        assert_eq!(bloque.frases.len(), 1);
        assert_eq!(bloque.frases[0].texto, "Mi documento");
    }

    #[test]
    fn pdf_el_pie_numera_con_el_total_de_paginas() {
        assert_eq!(
            texto_adorno(Adorno::NumeroPagina, "Título", 0, 3),
            Some("1 / 3".to_string())
        );
        assert_eq!(
            texto_adorno(Adorno::Titulo, "Título", 4, 9),
            Some("Título".to_string())
        );
        assert_eq!(texto_adorno(Adorno::Nada, "Título", 0, 1), None);
    }

    #[test]
    fn pdf_la_escala_de_cabecera_desconocida_no_crece() {
        let plantilla = Plantilla::desde(&config_de(ExportTemplate::Article));
        assert_eq!(plantilla.escala_cabecera(0), 1.0);
        assert_eq!(plantilla.escala_cabecera(9), 1.0);
    }

    #[test]
    fn pdf_la_hoja_de_estilo_pisa_a_la_plantilla() {
        let config = config_de(ExportTemplate::Manuscript);
        let mut plantilla = Plantilla::desde(&config);
        let mut config = config.con_plantilla(&plantilla);
        let mut paleta = resolver_paleta(config.esquema, false);
        let ajustes = crate::export_css::analizar(
            "body { font-family: sans-serif; font-size: 10pt; line-height: 1.2; color: #111 }
             h1 { font-size: 20pt }
             p { margin-bottom: 6pt }
             @page { margin: 30pt }",
        );
        aplicar_hoja(&ajustes, &mut plantilla, &mut config, &mut paleta);
        assert_eq!(config.familia_cuerpo, FontFamily::Sans);
        assert_eq!(config.tamano_cuerpo, 10.0);
        assert_eq!(plantilla.interlinea, 1.2);
        assert_eq!(plantilla.espacio_bloque, 6.0);
        assert_eq!(plantilla.escala_cabecera(1), 2.0);
        assert_eq!(plantilla.escala_cabecera(2), 1.3);
        assert_eq!(paleta.texto, (17.0 / 255.0, 17.0 / 255.0, 17.0 / 255.0));
        assert_eq!(ajustes.margenes.superior, Some(30.0));
        assert_eq!(ajustes.margenes.izquierda, Some(30.0));
    }

    /// Resolución de capas tal como la hace `crear_operacion`, sin GTK:
    /// plantilla, tema incluido y hoja del usuario por encima.
    fn resolver_capas(config: &ExportConfig) -> (Plantilla, ExportConfig, Paleta) {
        let mut plantilla = Plantilla::desde(config);
        let mut config = config.con_plantilla(&plantilla);
        let mut paleta = resolver_paleta(config.esquema, false);
        if let Some(ajustes) = crate::export_themes::ajustes(config.theme) {
            aplicar_hoja(&ajustes, &mut plantilla, &mut config, &mut paleta);
        }
        if let Some(ajustes) = cargar_hoja(&config) {
            aplicar_hoja(&ajustes, &mut plantilla, &mut config, &mut paleta);
        }
        (plantilla, config, paleta)
    }

    #[test]
    fn pdf_sin_tema_la_salida_es_la_de_siempre() {
        let config = config_de(ExportTemplate::Article);
        let (plantilla, resuelto, paleta) = resolver_capas(&config);
        let referencia = Plantilla::desde(&config);
        assert_eq!(plantilla.interlinea, referencia.interlinea);
        assert_eq!(plantilla.espacio_bloque, referencia.espacio_bloque);
        assert_eq!(plantilla.escala, referencia.escala);
        assert_eq!(resuelto.familia_cuerpo, FontFamily::Sans);
        assert_eq!(resuelto.tamano_cuerpo, 11.0);
        assert_eq!(
            paleta.texto,
            resolver_paleta(ExportColorScheme::Light, false).texto
        );
    }

    #[test]
    fn pdf_el_tema_impone_tipografia_y_colores() {
        let mut config = config_de(ExportTemplate::Article);
        config.theme = ExportTheme::Sepia;
        let (plantilla, resuelto, paleta) = resolver_capas(&config);
        assert_eq!(resuelto.familia_cuerpo, FontFamily::Serif);
        assert_eq!(resuelto.tamano_cuerpo, 12.0);
        assert_eq!(plantilla.interlinea, 1.75);
        assert_eq!(
            paleta.fondo,
            (
                0xf6 as f64 / 255.0,
                0xef as f64 / 255.0,
                0xe0 as f64 / 255.0
            )
        );
        assert_eq!(
            paleta.texto,
            (
                0x43 as f64 / 255.0,
                0x36 as f64 / 255.0,
                0x2a as f64 / 255.0
            )
        );
        assert!(paleta.atenuado != resolver_paleta(ExportColorScheme::Light, false).atenuado);
    }

    #[test]
    fn pdf_el_tema_no_toca_los_margenes_de_la_plantilla() {
        let mut config = config_de(ExportTemplate::Manuscript);
        config.theme = ExportTheme::Technical;
        let (plantilla, _, _) = resolver_capas(&config);
        assert_eq!(plantilla.margenes.map(|m| m.superior), Some(72.0));
        let mut config = config_de(ExportTemplate::Custom);
        config.theme = ExportTheme::Technical;
        let (plantilla, _, _) = resolver_capas(&config);
        assert!(plantilla.margenes.is_none());
    }

    #[test]
    fn pdf_tabla_lleva_marco_exterior_y_cebra_en_filas_de_datos() {
        use gtk4::cairo::{Context, Format, ImageSurface};
        let (ancho_px, alto_px) = (320, 240);
        let mut superficie =
            ImageSurface::create(Format::ARgb32, ancho_px, alto_px).expect("superficie cairo");
        let cr = Context::new(&superficie).expect("contexto cairo");
        cr.set_source_rgb(1.0, 1.0, 1.0);
        let _ = cr.paint();

        let config = config_de(ExportTemplate::Custom);
        let plantilla = Plantilla::desde(&config);
        let paleta = resolver_paleta(ExportColorScheme::Light, false);
        let mut b = Bloque {
            tipo: TipoBloque::Tabla,
            celdas: vec![
                vec!["A".to_string(), "B".to_string()],
                vec!["1".to_string(), "2".to_string()],
                vec!["3".to_string(), "4".to_string()],
                vec!["5".to_string(), "6".to_string()],
            ],
            alineacion: vec![AlineacionCelda::Izquierda; 2],
            ..Default::default()
        };
        let x = 20.0;
        let y_top = 20.0;
        let ancho_util = 120.0;
        medir_tabla(&mut b, &config, &cr, ancho_util);
        let contenido = alto_contenido(&b, &config, &plantilla);
        b.alto = contenido;
        dibujar_tabla(
            &cr,
            &b,
            Lienzo {
                config: &config,
                plantilla: &plantilla,
                paleta: &paleta,
                ancho: ancho_util,
            },
            x,
            y_top,
        );
        drop(cr);
        superficie.flush();
        let stride = superficie.stride() as usize;
        let datos = superficie.data().expect("datos de la superficie");
        let pixel = |px: i32, py: i32| -> (u8, u8, u8) {
            let i = py as usize * stride + px as usize * 4;
            (datos[i + 2], datos[i + 1], datos[i])
        };

        let tamano = config.tamano_cuerpo * 0.9;
        let alto_linea = tamano * plantilla.interlinea;
        let mut y = y_top + PADDING_CAJA;
        let mut centros = Vec::new();
        for fila in &b.tabla_envuelta {
            let alto_fila = alto_fila_tabla(fila, alto_linea);
            centros.push((y + alto_fila / 2.0) as i32);
            y += alto_fila;
        }
        // En el padding izquierdo (x + 2) no hay texto ni rejilla interior.
        let fondo = |fila: usize| pixel((x + 2.0) as i32, centros[fila]).0;
        assert!(
            fondo(0) < fondo(2),
            "la franja de cabecera destaca del fondo"
        );
        assert!(fondo(1) < fondo(2), "la primera fila de datos lleva zebra");
        assert!(fondo(3) < fondo(2), "la tercera fila de datos lleva zebra");
        assert!(
            fondo(1).abs_diff(fondo(3)) <= 1,
            "las filas pares de datos comparten el mismo tono"
        );

        let minimo = |puntos: &[(i32, i32)]| -> u8 {
            puntos
                .iter()
                .map(|&(px, py)| {
                    let (r, g, b) = pixel(px, py);
                    r.min(g).min(b)
                })
                .min()
                .unwrap_or(255)
        };
        let y_mid = centros[2];
        let x_mid = (x + ancho_util / 2.0) as i32;
        let x_der = (x + ancho_util) as i32;
        let y_inf = (y_top + contenido) as i32;
        assert!(
            minimo(&[(x as i32 - 1, y_mid), (x as i32, y_mid)]) < 220,
            "falta el borde exterior izquierdo"
        );
        assert!(
            minimo(&[(x_der - 1, y_mid), (x_der, y_mid)]) < 220,
            "falta el borde exterior derecho"
        );
        assert!(
            minimo(&[(x_mid, y_top as i32 - 1), (x_mid, y_top as i32)]) < 220,
            "falta el borde exterior superior"
        );
        assert!(
            minimo(&[(x_mid, y_inf - 1), (x_mid, y_inf)]) < 220,
            "falta el borde exterior inferior"
        );
        // La última fila (zebra) llega hasta el marco: el padding inferior no
        // se ve como una fila extra ni hay filete justo encima del marco.
        let x_pad = x_der - 3;
        let tira: Vec<u8> = (y_inf - 8..y_inf - 2)
            .map(|py| pixel(x_pad, py).0)
            .collect();
        assert!(
            tira.iter().all(|&v| v >= 230),
            "hay una línea o banda extra dentro del marco inferior: {tira:?}"
        );
        assert!(
            tira.iter().any(|&v| v.abs_diff(fondo(3)) <= 1),
            "el padding inferior debe seguir el tono de la última fila"
        );
    }

    #[test]
    fn pdf_la_hoja_del_usuario_gana_al_tema() {
        let dir = std::env::temp_dir().join("scribe-tema-y-hoja");
        let _ = std::fs::create_dir_all(&dir);
        let ruta = dir.join("encima.css");
        std::fs::write(&ruta, "body { color: #000000 } h1 { color: #ff0000 }")
            .expect("escribir css");
        let mut config = config_de(ExportTemplate::Article);
        config.theme = ExportTheme::Sepia;
        config.css_path = Some(ruta.clone());
        let (_, _, paleta) = resolver_capas(&config);
        assert_eq!(paleta.texto, (0.0, 0.0, 0.0));
        assert_eq!(paleta.cabecera, (1.0, 0.0, 0.0));
        // El fondo del tema sigue ahí: la hoja solo pisa lo que declara.
        assert_eq!(
            paleta.fondo,
            (
                0xf6 as f64 / 255.0,
                0xef as f64 / 255.0,
                0xe0 as f64 / 255.0
            )
        );
        let _ = std::fs::remove_file(&ruta);
    }

    #[test]
    fn pdf_cada_tema_se_combina_con_cada_plantilla() {
        let temas = [
            ExportTheme::Sepia,
            ExportTheme::HighContrast,
            ExportTheme::Technical,
            ExportTheme::Academic,
        ];
        let plantillas = [
            ExportTemplate::Article,
            ExportTemplate::Manuscript,
            ExportTemplate::Letter,
            ExportTemplate::Compact,
        ];
        for tema in temas {
            for plantilla in plantillas {
                let mut config = config_de(plantilla);
                config.theme = tema;
                let (resuelta, resuelto, paleta) = resolver_capas(&config);
                assert!(resuelto.tamano_cuerpo > 0.0, "{tema:?}/{plantilla:?}");
                assert!(resuelta.interlinea > 0.0, "{tema:?}/{plantilla:?}");
                assert!(resuelta.escala_cabecera(1) > 0.0, "{tema:?}/{plantilla:?}");
                assert!(paleta.fondo != paleta.texto, "{tema:?}/{plantilla:?}");
            }
        }
    }

    #[test]
    fn pdf_una_hoja_que_no_se_puede_leer_no_cambia_el_export() {
        let mut config = config_de(ExportTemplate::Article);
        config.css_path = Some(std::path::PathBuf::from("/no/existe/estilo.css"));
        assert!(cargar_hoja(&config).is_none());
        config.css_path = None;
        assert!(cargar_hoja(&config).is_none());
    }

    #[test]
    fn pdf_una_hoja_vacia_equivale_a_no_tenerla() {
        let dir = std::env::temp_dir().join("scribe-css-vacia");
        let _ = std::fs::create_dir_all(&dir);
        let ruta = dir.join("vacia.css");
        std::fs::write(&ruta, "/* nada que aplicar */\nsection { padding: 2pt }\n")
            .expect("escribir css");
        let mut config = config_de(ExportTemplate::Article);
        config.css_path = Some(ruta.clone());
        assert!(cargar_hoja(&config).is_none());
        std::fs::write(&ruta, "body { color: black }").expect("escribir css");
        assert!(cargar_hoja(&config).is_some());
        let _ = std::fs::remove_file(&ruta);
    }

    // ------------------------------------------------------------------
    // Índice del PDF (#195)
    // ------------------------------------------------------------------

    /// Cabecera de prueba con su texto y su altura ya medida.
    fn cab(nivel: u8, texto: &str, alto: f64) -> Bloque {
        Bloque {
            tipo: TipoBloque::Cabecera { nivel },
            alto,
            frases: vec![Frase {
                texto: texto.to_string(),
                estilo: Estilo::default(),
                salto: false,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn pdf_el_indice_recoge_las_cabeceras_hasta_el_nivel_tres() {
        let bloques = [
            p(10.0),
            cab(1, "Uno", 10.0),
            cab(2, "Dos", 10.0),
            cab(3, "Tres", 10.0),
            cab(4, "Cuatro", 10.0),
        ];
        let entradas = entradas_indice(&bloques);
        let titulos: Vec<&str> = entradas.iter().map(|e| e.titulo.as_str()).collect();
        assert_eq!(titulos, vec!["Uno", "Dos", "Tres"]);
        assert_eq!(entradas[1].nivel, 2);
        assert_eq!(entradas[2].bloque, 3);
    }

    #[test]
    fn pdf_sin_cabeceras_no_hay_pagina_de_indice() {
        assert!(entradas_indice(&[p(10.0), codigo(20.0)]).is_empty());
        assert!(paginar_indice(&[], 700.0, 30.0).is_empty());
    }

    #[test]
    fn pdf_el_titulo_del_indice_junta_las_frases_sin_marcas() {
        let bloque = Bloque {
            tipo: TipoBloque::Cabecera { nivel: 2 },
            frases: vec![
                Frase {
                    texto: "un ".to_string(),
                    estilo: Estilo::default(),
                    salto: false,
                },
                Frase {
                    texto: "texto ".to_string(),
                    estilo: Estilo {
                        negrita: true,
                        ..Default::default()
                    },
                    salto: false,
                },
                Frase {
                    texto: "largo".to_string(),
                    estilo: Estilo::default(),
                    salto: false,
                },
            ],
            ..Default::default()
        };
        let entradas = entradas_indice(&[bloque]);
        assert_eq!(entradas.len(), 1);
        assert_eq!(entradas[0].titulo, "un texto largo");
    }

    #[test]
    fn pdf_el_indice_pasa_a_dos_paginas_y_la_primera_descuenta_el_titulo() {
        // 12 filas de 10 puntos, 100 de alto útil y 20 de título: 8 filas en la
        // primera página y 4 en la segunda.
        let altos = vec![10.0; 12];
        let paginas = paginar_indice(&altos, 100.0, 20.0);
        assert_eq!(paginas.len(), 2);
        assert_eq!(paginas[0], vec![0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(paginas[1], vec![8, 9, 10, 11]);
    }

    #[test]
    fn pdf_las_paginas_del_indice_desplazan_los_numeros_del_cuerpo() {
        // Tres páginas de cuerpo con la cabecera en la segunda: con dos
        // páginas de índice por delante, el título cae en la página 4.
        let bloques = [p(40.0), cab(1, "Intro", 40.0), p(40.0)];
        let cuerpo = planificar_paginas(&bloques, 50.0);
        assert_eq!(cuerpo.len(), 3);
        let mut entradas = entradas_indice(&bloques);
        numerar_indice(&mut entradas, &cuerpo, 2);
        assert_eq!(entradas[0].pagina, 4);
    }

    #[test]
    fn pdf_cada_entrada_lleva_la_pagina_donde_esta_su_bloque() {
        let bloques = [cab(1, "A", 10.0), p(30.0), cab(2, "B", 10.0), p(30.0)];
        let cuerpo = planificar_paginas(&bloques, 50.0);
        let mut entradas = entradas_indice(&bloques);
        let paginas_indice = 1;
        numerar_indice(&mut entradas, &cuerpo, paginas_indice);
        for entrada in &entradas {
            let pagina =
                pagina_de_bloque(&cuerpo, entrada.bloque).expect("el bloque está paginado");
            assert_eq!(entrada.pagina, pagina + 1 + paginas_indice);
        }
        // A abre el documento y B cae en la página siguiente.
        assert_eq!(entradas[0].pagina, 2);
        assert_eq!(entradas[1].pagina, 3);
    }

    #[test]
    fn pdf_el_indice_no_cambia_la_paginacion_del_cuerpo() {
        let bloques = [cab(1, "A", 10.0), p(30.0), cab(2, "B", 10.0), p(30.0)];
        let sin = planificar_paginas(&bloques, 50.0);
        let mut entradas = entradas_indice(&bloques);
        numerar_indice(&mut entradas, &sin, 3);
        // El plan del cuerpo es el mismo: el índice solo desplaza los números.
        assert_eq!(planificar_paginas(&bloques, 50.0), sin);
        assert_eq!(entradas[0].pagina, 4);
    }
}
