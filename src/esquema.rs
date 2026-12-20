//! Un esquema de GtkSourceView hecho a partir de un tema de texto (#297).
//!
//! `GtkSourceView` no pinta el fondo ni el texto base desde el CSS del
//! widget: los saca de su *style scheme*. Mientras los temas de Scribe solo
//! fueran colores sueltos, su `fondo` y su `primer_plano` no llegaban a la
//! pantalla, y «Gruvbox Dark» se dibujaba sobre blanco con el título en
//! crema. La salida es darle a cada tema su esquema.
//!
//! El esquema se escribe en la caché, no en los datos del usuario: es un
//! derivado del tema y se puede regenerar siempre. Borrarlo a mano no rompe
//! nada.

use crate::tema::Tema;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Prefijo de los identificadores generados. Lleva el nombre de la
/// aplicación para no chocar con un esquema instalado en el sistema.
const PREFIJO: &str = "scribe-tema-";

/// Carpeta donde viven los esquemas generados.
pub fn dir() -> PathBuf {
    glib::user_cache_dir().join("scribe").join("styles")
}

/// Identificador del esquema de un tema.
pub fn id_de(tema: &Tema) -> String {
    format!("{PREFIJO}{}", tema.id)
}

/// Escribe el esquema del tema y devuelve su identificador.
///
/// Devuelve `None` si no se puede escribir (disco lleno, caché de solo
/// lectura): quien llama se queda con el esquema de antes, que es peor pero
/// no es un fallo que merezca interrumpir a nadie.
pub fn generar(tema: &Tema, dir: &Path) -> Option<String> {
    std::fs::create_dir_all(dir).ok()?;
    let id = id_de(tema);
    let ruta = dir.join(format!("{id}.xml"));
    let xml = xml_de(tema, &id);
    // Escritura atómica: un esquema a medias es un fichero que
    // GtkSourceView rechaza entero, y el editor se quedaría sin fondo.
    let temporal = dir.join(format!("{id}.xml.tmp"));
    {
        let mut f = std::fs::File::create(&temporal).ok()?;
        f.write_all(xml.as_bytes()).ok()?;
        f.sync_all().ok()?;
    }
    std::fs::rename(&temporal, &ruta).ok()?;
    Some(id)
}

/// El XML del esquema. Público para poder mirarlo en un test sin tocar el
/// disco.
pub fn xml_de(tema: &Tema, id: &str) -> String {
    let fondo = &tema.fondo;
    let texto = &tema.primer_plano;
    // La selección y la línea actual no están en el tema: se derivan del
    // acento y del fondo. Un esquema sin ellas las hereda del tema GTK, que
    // es justo lo que crea las combinaciones ilegibles.
    let seleccion = mezclar(&tema.acento, fondo, 0.30);
    let linea_actual = mezclar(texto, fondo, 0.06);
    let numeros = mezclar(texto, fondo, 0.45);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!-- Generado por Scribe a partir del tema «{nombre}». No editar: se
     reescribe solo. -->
<style-scheme id="{id}" name="{nombre}" version="1.0">
  <author>Scribe</author>
  <description>{nombre}</description>
  <style name="text" background="{fondo}" foreground="{texto}"/>
  <style name="selection" background="{seleccion}" foreground="{texto}"/>
  <style name="current-line" background="{linea_actual}"/>
  <style name="cursor" foreground="{acento}"/>
  <style name="line-numbers" background="{fondo}" foreground="{numeros}"/>
  <style name="draw-spaces" foreground="{numeros}"/>
</style-scheme>
"#,
        nombre = escapar(&tema.nombre),
        acento = tema.acento,
    )
}

/// Escapa lo que va dentro de un atributo o de un texto XML.
fn escapar(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Mezcla dos colores `#rrggbb`, con `peso` de `a` sobre `b`.
fn mezclar(a: &str, b: &str, peso: f32) -> String {
    let (ar, ag, ab) = componentes(a);
    let (br, bg, bb) = componentes(b);
    let c = |x: u32, y: u32| ((x as f32) * peso + (y as f32) * (1.0 - peso)).round() as u32;
    format!(
        "#{:02x}{:02x}{:02x}",
        c(ar, br).min(255),
        c(ag, bg).min(255),
        c(ab, bb).min(255)
    )
}

fn componentes(hex: &str) -> (u32, u32, u32) {
    let v = u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or(0);
    ((v >> 16) & 0xff, (v >> 8) & 0xff, v & 0xff)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn el_esquema_lleva_el_fondo_y_el_texto_del_tema() {
        let tema = Tema::sepia();
        let xml = xml_de(&tema, &id_de(&tema));
        assert!(
            xml.contains(r##"<style name="text" background="#f5efe0" foreground="#43392a"/>"##),
            "el esquema tiene que llevar los colores del tema; es {xml}"
        );
        assert!(xml.contains(r#"id="scribe-tema-sepia""#), "{xml}");
    }

    #[test]
    fn un_tema_oscuro_da_un_esquema_oscuro() {
        let tema = Tema::gruvbox_dark();
        let xml = xml_de(&tema, &id_de(&tema));
        // #282828, el fondo declarado, que antes no llegaba a la pantalla.
        assert!(xml.contains(r##"background="#282828""##), "{xml}");
    }

    #[test]
    fn la_seleccion_sale_de_mezclar_acento_y_fondo() {
        // Mitad y mitad de negro y blanco es gris medio: la mezcla no se
        // desborda ni se queda en uno de los dos extremos.
        assert_eq!(mezclar("#000000", "#ffffff", 0.5), "#808080");
        assert_eq!(mezclar("#ffffff", "#000000", 1.0), "#ffffff");
        assert_eq!(mezclar("#ffffff", "#000000", 0.0), "#000000");
    }

    #[test]
    fn un_nombre_con_comillas_no_rompe_el_xml() {
        let mut tema = Tema::claro();
        tema.nombre = "Mi \"tema\" & cía".into();
        let xml = xml_de(&tema, "x");
        assert!(xml.contains("Mi &quot;tema&quot; &amp; cía"), "{xml}");
        assert!(!xml.contains("name=\"Mi \"tema\""), "{xml}");
    }

    #[test]
    fn generar_escribe_un_fichero_que_se_puede_releer() {
        let dir = std::env::temp_dir().join(format!("scribe-esquema-{}", std::process::id()));
        let tema = Tema::sepia();
        let id = generar(&tema, &dir).expect("tendría que poder escribir en temp");
        let leido = std::fs::read_to_string(dir.join(format!("{id}.xml"))).unwrap();
        assert!(leido.contains("#f5efe0"), "{leido}");
        // Sin restos del fichero temporal.
        assert!(!dir.join(format!("{id}.xml.tmp")).exists());
        std::fs::remove_dir_all(&dir).ok();
    }
}
