//! Pacto de bytes (issue #15): abrir y guardar sin editar debe reescribir
//! los bytes originales, y una única edición solo toca sus líneas.
//!
//! Todo headless: no hay `gtk::init` ni ventana. El covenant se apoya en la
//! función pura `guardado::bytes_a_escribir`, que es la conversión «texto del
//! buffer -> bytes del fichero» usada por `file_manager` al guardar. Así puede
//! vivir en el CI normal (sin display).
//!
//! Desde #250 el pacto se comprueba también sobre el camino real de entrada y
//! salida (`leer_texto_async` + `escribir_texto_async`, los dos por GIO), que
//! es por donde pasa de verdad el documento: no hay una copia síncrona que
//! probar en su lugar, y por tanto no puede divergir de lo que hace la
//! aplicación. GIO no necesita display, así que sigue siendo un test del CI
//! normal; el bucle principal que requiere lo monta `guardado::prueba`.

// Al incluir el módulo vía #[path] solo se ejercita una parte de su API; el
// resto aparecería como código muerto aunque la app sí lo use (mismo criterio
// que tests/crash_stress.rs).
#![allow(dead_code)]

#[path = "../src/guardado.rs"]
mod guardado;

use guardado::prueba::esperar;
use guardado::{bytes_a_escribir, escribir_texto_async, leer_texto_async};
use std::path::{Path, PathBuf};

/// Directorio `src/testdata` resuelto desde el manifiesto (independiente del
/// directorio de trabajo desde el que se lance cargo).
fn testdata_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/testdata")
}

/// Todos los ficheros `.md` de `src/testdata`, como bytes crudos.
fn fixtures() -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let dir = testdata_dir();
    let entries = std::fs::read_dir(&dir).expect("leer src/testdata");
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("md") {
            let bytes = std::fs::read(&path).expect("leer fixture");
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            out.push((name, bytes));
        }
    }
    // Orden estable para que los fallos sean reproducibles.
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Sustituye el contenido de la línea `indice` por `nuevo`, conservando el
/// terminador `\r` si la línea original lo tenía. Devuelve el texto editado.
fn sustituir_linea(texto: &str, indice: usize, nuevo: &str) -> String {
    let mut lineas: Vec<String> = texto.split('\n').map(|s| s.to_string()).collect();
    let terminador = if lineas[indice].ends_with('\r') {
        "\r"
    } else {
        ""
    };
    lineas[indice] = format!("{nuevo}{terminador}");
    lineas.join("\n")
}

/// Aserta que, salvo la línea `tocada`, todas las líneas de `editado` son
/// idénticas a las de `original`, incluido el `\r` de los finales CRLF.
fn lineas_intactas(original: &str, editado: &str, tocada: usize) {
    let o: Vec<&str> = original.split('\n').collect();
    let e: Vec<&str> = editado.split('\n').collect();
    assert_eq!(o.len(), e.len(), "mismo número de líneas");
    for (i, (a, b)) in o.iter().zip(e.iter()).enumerate() {
        if i != tocada {
            assert_eq!(a, b, "la línea {i} debe quedar intacta");
        }
    }
}

#[test]
fn abrir_y_guardar_sin_editar_conserva_los_bytes() {
    // Corpus: fixtures de src/testdata + sintéticos con finales LF, CRLF y
    // mixtos generados aquí mismo.
    let mut corpus: Vec<Vec<u8>> = fixtures().into_iter().map(|(_, b)| b).collect();
    corpus.push(b"linea uno\nlinea dos\n\nfin\n".to_vec()); // LF
    corpus.push(b"linea uno\r\nlinea dos\r\n\r\nfin\r\n".to_vec()); // CRLF
    corpus.push(b"lf aqui\ncrlf aqui\r\nmixto\nultima\r\n".to_vec()); // mixto

    for original in &corpus {
        let texto = String::from_utf8(original.clone()).expect("texto utf-8");
        let escritos = bytes_a_escribir(&texto);
        assert_eq!(
            &escritos, original,
            "abrir + guardar sin editar debe ser byte a byte"
        );
    }
}

#[test]
fn el_camino_real_de_lectura_y_escritura_conserva_los_bytes() {
    // El test de arriba prueba la conversión; este prueba el recorrido
    // completo: leer el fichero como lo lee Scribe, escribirlo como lo escribe
    // Scribe, y comparar los bytes del fichero resultante con los de origen.
    // Es lo que de verdad garantiza el pacto desde que la E/S pasa por GIO.
    let dir = std::env::temp_dir().join(format!("scribe-covenant-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("directorio temporal");

    let mut corpus: Vec<(String, Vec<u8>)> = fixtures();
    corpus.push(("lf.md".into(), b"linea uno\nlinea dos\n\nfin\n".to_vec()));
    corpus.push((
        "crlf.md".into(),
        b"linea uno\r\nlinea dos\r\n\r\nfin\r\n".to_vec(),
    ));
    corpus.push((
        "mixto.md".into(),
        b"lf aqui\ncrlf aqui\r\nmixto\nultima\r\n".to_vec(),
    ));
    // Sin salto final: el caso que más fácil se rompe al "arreglar" el texto.
    corpus.push(("sin-salto.md".into(), b"una linea sin salto final".to_vec()));

    for (nombre, original) in &corpus {
        let origen = dir.join(format!("origen-{nombre}"));
        let destino = dir.join(format!("destino-{nombre}"));
        std::fs::write(&origen, original).expect("preparar el fichero de origen");

        let texto = esperar(|fin| leer_texto_async(&gio::File::for_path(&origen), None, fin))
            .map_err(|e| e.mensaje)
            .expect("Scribe lo abre");
        esperar(|fin| escribir_texto_async(&gio::File::for_path(&destino), &texto, None, fin))
            .expect("Scribe lo guarda");

        let escritos = std::fs::read(&destino).expect("leer el resultado");
        assert_eq!(
            &escritos, original,
            "{nombre}: abrir y guardar sin editar debe ser byte a byte"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn guardar_sobre_un_fichero_existente_lo_sustituye_entero() {
    // `replace_contents` sustituye, no añade: un documento que se acorta no
    // puede dejar la cola del anterior detrás.
    let dir = std::env::temp_dir().join(format!("scribe-covenant-rep-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("directorio temporal");
    let fichero = dir.join("nota.md");

    esperar(|fin| {
        escribir_texto_async(
            &gio::File::for_path(&fichero),
            "# titulo largo\n\nmucho cuerpo aqui\n",
            None,
            fin,
        )
    })
    .expect("primer guardado");
    esperar(|fin| escribir_texto_async(&gio::File::for_path(&fichero), "corto\n", None, fin))
        .expect("segundo guardado");

    assert_eq!(std::fs::read(&fichero).expect("leer"), b"corto\n");
    // Y no deja un fichero de respaldo al lado del documento.
    let vecinos: Vec<String> = std::fs::read_dir(&dir)
        .expect("listar")
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(vecinos, vec!["nota.md".to_string()]);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn una_insercion_solo_toca_su_linea() {
    let original = "linea uno\nlinea dos\r\nlinea tres\nlinea cuatro\r\n";
    // Insertar una palabra al final de la línea 1 (índice 1).
    let editado = sustituir_linea(original, 1, "linea dos EDITADA");
    let guardado = String::from_utf8(bytes_a_escribir(&editado)).expect("utf-8");
    lineas_intactas(original, &guardado, 1);
    assert_eq!(guardado.split('\n').nth(1), Some("linea dos EDITADA\r"));
}

#[test]
fn un_borrado_solo_toca_su_linea() {
    let original = "cabecera\ncuerpo largo\npie de página\r\n";
    // Borrar la cola de la línea 1 (índice 1), dejando solo «cuerpo».
    let editado = sustituir_linea(original, 1, "cuerpo");
    let guardado = String::from_utf8(bytes_a_escribir(&editado)).expect("utf-8");
    lineas_intactas(original, &guardado, 1);
    assert_eq!(guardado.split('\n').nth(1), Some("cuerpo"));
}

#[test]
fn un_reemplazo_solo_toca_su_linea() {
    let original = "a\nb\r\nc\nd\r\n";
    // Reemplazar toda la línea 2 (índice 2) por otro texto.
    let editado = sustituir_linea(original, 2, "sustituida");
    let guardado = String::from_utf8(bytes_a_escribir(&editado)).expect("utf-8");
    lineas_intactas(original, &guardado, 2);
    assert_eq!(guardado.split('\n').nth(2), Some("sustituida"));
}
