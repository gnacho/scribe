//! Los idiomas se declaran en `po/LINGUAS`, pero `Cargo.toml` tiene que
//! listarlos uno a uno para los paquetes deb y rpm (issue #328). Este test
//! falla si un idioma de `LINGUAS` no tiene su catálogo o falta en alguno de
//! los dos paquetes, y si hay un catálogo en `po/` que `LINGUAS` no nombra.
//!
//! Solo lee ficheros del repo, así que corre en el CI normal sin display.

use std::path::Path;

fn leer(rel: &str) -> String {
    let ruta = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&ruta).unwrap_or_else(|e| panic!("no se pudo leer {rel}: {e}"))
}

fn linguas() -> Vec<String> {
    leer("po/LINGUAS")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(String::from)
        .collect()
}

#[test]
fn cada_idioma_de_linguas_va_en_los_paquetes_deb_y_rpm() {
    let cargo = leer("Cargo.toml");
    let idiomas = linguas();
    assert!(!idiomas.is_empty(), "po/LINGUAS no declara ningún idioma");
    for l in &idiomas {
        let mo = format!("target/scribe-locale/{l}/LC_MESSAGES/scribe.mo");
        let deb = format!("[\"{mo}\", \"usr/share/locale/{l}/LC_MESSAGES/\", \"644\"]");
        let rpm = format!("dest = \"/usr/share/locale/{l}/LC_MESSAGES/scribe.mo\"");
        assert!(
            cargo.contains(&deb),
            "{l}: falta en los assets deb de Cargo.toml"
        );
        assert!(
            cargo.contains(&rpm),
            "{l}: falta en los assets rpm de Cargo.toml"
        );
    }
}

#[test]
fn cada_catalogo_de_po_esta_en_linguas_y_al_reves() {
    let idiomas = linguas();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("po");
    let mut catalogos: Vec<String> = std::fs::read_dir(&dir)
        .expect("leer po/")
        .filter_map(|e| {
            let nombre = e.ok()?.file_name().into_string().ok()?;
            nombre.strip_suffix(".po").map(String::from)
        })
        .collect();
    catalogos.sort();
    let mut declarados = idiomas.clone();
    declarados.sort();
    assert_eq!(catalogos, declarados, "po/*.po y po/LINGUAS no coinciden");
}

#[test]
fn el_manifiesto_flatpak_instala_los_idiomas_de_linguas() {
    let manifiesto = leer("build-aux/flatpak/io.github.gnacho.Scribe.yml");
    assert!(
        manifiesto.contains("done < po/LINGUAS"),
        "el manifiesto Flatpak debe recorrer po/LINGUAS, no nombrar catálogos sueltos"
    );
}
