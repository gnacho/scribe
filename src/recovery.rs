//! Recuperación de documentos con cambios sin guardar (issue #23).
//!
//! Mientras un documento está modificado, Scribe escribe una copia de su
//! texto en el directorio de estado de XDG (`~/.local/state/scribe/
//! recuperacion/`). Si la aplicación muere sin cerrar con gracia (un crash o
//! un apagado), esos snapshots quedan en disco y se ofrecen al arrancar para
//! recuperarlos, descartarlos o dejarlos para más tarde.
//!
//! El módulo separa las funciones puras (nombre de fichero, serialización)
//! de la E/S (escribir, listar, borrar), de modo que las primeras se prueban
//! con unit tests headless y las segundas contra un directorio temporal.
//!
//! La ubicación del documento se guarda como texto y no como ruta: desde #250
//! un documento puede vivir donde no hay ruta local, y lo que se anota es su
//! URI. El formato no cambia por ello, es el mismo campo: los snapshots
//! escritos por versiones anteriores llevan una ruta absoluta, y quien los lee
//! los resuelve con `g_file_new_for_commandline_arg`, que entiende las dos
//! cosas. Así una recuperación pendiente de la versión anterior sigue
//! funcionando tras actualizar, que es justo cuando más duele perderla.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::settings::{edicion, Edicion};

/// Marca mágica de la primera línea de cada snapshot: identifica el formato y
/// permite descartar ficheros corruptos o ajenos al listar.
const MAGIA: &str = "scribe-recovery-v1";

/// Subdirectorio (relativo al state dir de XDG) donde viven los snapshots.
const SUBDIR: &str = "scribe/recuperacion";

/// El de Scribe Vault. Cada aplicación ofrece al arrancar los snapshots que
/// encuentra, y no sabe cuáles son de un proceso vivo: con un directorio
/// común, abrir una ofrecía descartar lo que la otra tenía sin guardar.
const SUBDIR_VAULT: &str = "scribe-vault/recuperacion";

/// Contador monotónico de ids de documento dentro de esta ejecución.
static SIGUIENTE_ID: AtomicU64 = AtomicU64::new(1);

/// Un snapshot de recuperación: el texto del documento y sus metadatos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// Nombre del fichero en disco (sin la ruta del directorio).
    pub nombre: String,
    /// Texto completo del documento en el momento del snapshot.
    pub texto: String,
    /// Dónde vivía el documento, si tenía fichero asociado. Es un URI en los
    /// snapshots nuevos y una ruta absoluta en los de antes de #250.
    pub ubicacion: Option<String>,
    /// Título legible para mostrar en el diálogo de recuperación.
    pub titulo: String,
    /// Marca de tiempo UNIX (segundos) del último guardado.
    pub timestamp: u64,
}

/// Construye la ruta de los snapshots a partir del state dir base (pura, para
/// tests): `<base>/scribe/recuperacion`, o el de Scribe Vault.
fn dir_desde_base(base: &Path, edicion: Edicion) -> PathBuf {
    base.join(match edicion {
        Edicion::Vault => SUBDIR_VAULT,
        _ => SUBDIR,
    })
}

/// Directorio de estado de la aplicación donde se guardan los snapshots.
/// Respeta `XDG_STATE_HOME`; si no está definida (o está vacía), usa
/// `~/.local/state`, el fallback de la especificación XDG Base Directory.
pub fn dir_recuperacion() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| glib::home_dir().join(".local/state"));
    dir_desde_base(&base, edicion())
}

/// Id único y estable para un documento durante esta ejecución. Se usa en el
/// nombre del snapshot para que sea estable por documento aunque cambie su
/// ruta (p. ej. con «guardar como»).
pub fn nuevo_id_doc() -> u64 {
    SIGUIENTE_ID.fetch_add(1, Ordering::Relaxed)
}

/// Nombre de fichero estable para el snapshot de un documento: combina el pid
/// y el id del documento. Es puro y determinista, lo que permite borrar el
/// snapshot del documento sin guardar su nombre.
pub fn nombre_snapshot(pid: u32, id_doc: u64) -> String {
    format!("{pid}-{id_doc}.scribe-recovery")
}

/// Marca de tiempo UNIX actual en segundos.
fn ahora() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// --- serialización ------------------------------------------------------

/// Escapa los bytes problemáticos de un campo de cabecera (ruta o título)
/// para que quepa en una sola línea: `%` → `%25`, `\n` → `%0A`, `\r` → `%0D`.
/// El texto del documento no pasa por aquí: va en el cuerpo, sin escapar.
fn codificar_campo(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '%' => out.push_str("%25"),
            '\n' => out.push_str("%0A"),
            '\r' => out.push_str("%0D"),
            _ => out.push(c),
        }
    }
    out
}

/// Inverso de [`codificar_campo`].
fn decodificar_campo(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let resto: String = chars.by_ref().take(2).collect();
        match resto.as_str() {
            "25" => out.push('%'),
            "0A" => out.push('\n'),
            "0D" => out.push('\r'),
            // Secuencia desconocida: se conserva tal cual (no se pierde nada
            // por no interpretar un «%» mal formado).
            _ => {
                out.push('%');
                out.push_str(&resto);
            }
        }
    }
    out
}

/// Serializa un snapshot a su representación en disco:
///
/// ```text
/// scribe-recovery-v1
/// <timestamp>
/// <ubicación codificada (vacía si no hay fichero)>
/// <título codificado>
/// <texto (cuerpo, sin escapar)>
/// ```
///
/// Pura: no toca el sistema de ficheros.
pub fn serializar_snapshot(
    texto: &str,
    ubicacion: Option<&str>,
    titulo: &str,
    timestamp: u64,
) -> String {
    let ubicacion = codificar_campo(ubicacion.unwrap_or(""));
    let titulo = codificar_campo(titulo);
    format!("{MAGIA}\n{timestamp}\n{ubicacion}\n{titulo}\n{texto}")
}

/// Parsea un snapshot desde su contenido en disco. Devuelve `Err` si el
/// fichero no es un snapshot válido (marca mágica incorrecta o timestamp no
/// numérico), para que [`listar_snapshots`] pueda descartarlo en silencio.
pub fn parsear_snapshot(nombre: &str, contenido: &str) -> Result<Snapshot, String> {
    let mut partes = contenido.splitn(5, '\n');
    let magia = partes.next().unwrap_or("");
    if magia != MAGIA {
        return Err(format!("marca mágica desconocida: {magia}"));
    }
    let timestamp = partes
        .next()
        .ok_or_else(|| "falta el timestamp".to_string())?
        .parse::<u64>()
        .map_err(|e| format!("timestamp no válido: {e}"))?;
    let ubicacion_cod = partes
        .next()
        .ok_or_else(|| "falta la ubicación".to_string())?;
    let titulo_cod = partes.next().ok_or_else(|| "falta el título".to_string())?;
    // El resto (quinta parte de splitn) es el cuerpo íntegro, con sus saltos.
    let cuerpo = partes.next().unwrap_or("");
    let ubicacion = {
        let u = decodificar_campo(ubicacion_cod);
        if u.is_empty() {
            None
        } else {
            Some(u)
        }
    };
    Ok(Snapshot {
        nombre: nombre.to_string(),
        texto: cuerpo.to_string(),
        ubicacion,
        titulo: decodificar_campo(titulo_cod),
        timestamp,
    })
}

// --- E/S ----------------------------------------------------------------

/// Escribe el snapshot de un documento en `dir`. Crea el directorio si no
/// existe y escribe atómicamente (a un temporal y renombrando) para no dejar
/// un snapshot a medias si el proceso muere durante la escritura: el snapshot
/// anterior del documento se conserva hasta que el nuevo está completo.
pub fn escribir_snapshot(
    dir: &Path,
    nombre: &str,
    texto: &str,
    ubicacion: Option<&str>,
    titulo: &str,
) -> Result<(), String> {
    crear_dir_privado(dir)?;
    let contenido = serializar_snapshot(texto, ubicacion, titulo, ahora());
    let destino = dir.join(nombre);
    let tmp = dir.join(format!("{nombre}.tmp"));
    escribir_privado(&tmp, &contenido)?;
    fs::rename(&tmp, &destino).map_err(|e| format!("renombrar a {destino:?}: {e}"))
}

/// Crea el directorio de snapshots accesible solo por su dueño (`0700`).
///
/// El snapshot guarda texto que el usuario **no** ha decidido guardar, y lo
/// escribe en una ruta que no ha elegido. Con el umask habitual (`022`) eso
/// acababa en un directorio `755` legible por cualquier cuenta del equipo
/// (issue #330).
fn crear_dir_privado(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("crear {dir:?}: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Se aplica siempre, no solo al crearlo, para estrechar también los
        // directorios que dejaron las versiones anteriores.
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("permisos de {dir:?}: {e}"))?;
    }
    Ok(())
}

/// Escribe `contenido` en `ruta` de forma que nadie más pueda leerlo (`0600`).
///
/// El modo se fija al **crear** el fichero y no después de escribir, para que
/// el contenido no llegue a estar un instante accesible a otros (#330).
fn escribir_privado(ruta: &Path, contenido: &str) -> Result<(), String> {
    use std::io::Write;
    let mut opciones = fs::OpenOptions::new();
    opciones.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opciones.mode(0o600);
    }
    let mut f = opciones
        .open(ruta)
        .map_err(|e| format!("escribir {ruta:?}: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // `mode` solo manda cuando el fichero se crea. Si el temporal ya
        // existía de una ejecución anterior, conservaría sus permisos viejos,
        // así que se estrecha antes de escribir nada dentro.
        f.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("permisos de {ruta:?}: {e}"))?;
    }
    f.write_all(contenido.as_bytes())
        .map_err(|e| format!("escribir {ruta:?}: {e}"))
}

/// Estrecha a `0600` los snapshots que dejaron versiones anteriores.
///
/// Los que ya están en disco son los que importan a quien actualiza, porque
/// se escribieron con el umask y pueden llevar meses ahí (#330). Devuelve
/// cuántos cambió. Los errores se ignoran: esto es higiene, no una operación
/// que deba impedir arrancar.
pub fn proteger_snapshots_existentes(dir: &Path) -> usize {
    #[cfg(not(unix))]
    {
        let _ = dir;
        0
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let Ok(entradas) = fs::read_dir(dir) else {
            return 0;
        };
        // El directorio también: `crear_dir_privado` solo corre cuando se
        // escribe un snapshot, así que quien actualiza y no modifica nada se
        // quedaría con el `755` que dejó el umask de la versión anterior.
        if let Ok(meta) = fs::metadata(dir) {
            if meta.permissions().mode() & 0o077 != 0 {
                let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
            }
        }
        let mut cambiados = 0;
        for entrada in entradas.flatten() {
            let ruta = entrada.path();
            let Ok(meta) = entrada.metadata() else {
                continue;
            };
            if !meta.is_file() || meta.permissions().mode() & 0o077 == 0 {
                continue;
            }
            if fs::set_permissions(&ruta, fs::Permissions::from_mode(0o600)).is_ok() {
                cambiados += 1;
            }
        }
        cambiados
    }
}

/// Lista los snapshots pendientes en `dir`, ordenados del más reciente al más
/// antiguo. Ignora en silencio los ficheros ajenos o corruptos.
pub fn listar_snapshots(dir: &Path) -> Vec<Snapshot> {
    let Ok(entradas) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut snapshots: Vec<Snapshot> = Vec::new();
    for entrada in entradas.flatten() {
        let nombre = entrada.file_name().to_string_lossy().into_owned();
        if !nombre.ends_with(".scribe-recovery") {
            continue;
        }
        let Ok(contenido) = fs::read_to_string(entrada.path()) else {
            continue;
        };
        if let Ok(snap) = parsear_snapshot(&nombre, &contenido) {
            snapshots.push(snap);
        }
    }
    snapshots.sort_by_key(|s| std::cmp::Reverse(s.timestamp));
    snapshots
}

/// Borra el snapshot `nombre` de `dir`. Devuelve `Ok` también si no existía.
pub fn borrar_snapshot(dir: &Path, nombre: &str) -> Result<(), String> {
    let destino = dir.join(nombre);
    match fs::remove_file(&destino) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("borrar {destino:?}: {e}")),
    }
}

/// Borra todos los snapshots de `pid` (al cerrar con gracia). Devuelve el
/// número de ficheros borrados.
pub fn limpiar_de_este_pid(dir: &Path, pid: u32) -> usize {
    let Ok(entradas) = fs::read_dir(dir) else {
        return 0;
    };
    let prefijo = format!("{pid}-");
    let mut borrados = 0;
    for entrada in entradas.flatten() {
        let nombre = entrada.file_name().to_string_lossy().into_owned();
        if nombre.starts_with(&prefijo)
            && nombre.ends_with(".scribe-recovery")
            && fs::remove_file(entrada.path()).is_ok()
        {
            borrados += 1;
        }
    }
    borrados
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    static CONTADOR: AtomicU32 = AtomicU32::new(0);

    /// Crea un directorio temporal único por test y lo devuelve (el test
    /// debe borrarlo al final).
    fn tempdir() -> PathBuf {
        let n = CONTADOR.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("scribe-recovery-test-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(unix)]
    fn modo(ruta: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(ruta).unwrap().permissions().mode() & 0o777
    }

    #[test]
    #[cfg(unix)]
    fn un_snapshot_nuevo_no_lo_puede_leer_nadie_mas() {
        // #330: guarda texto que el usuario NO ha decidido guardar, en una
        // ruta que no ha elegido. Con el umask habitual salía a 644.
        let dir = tempdir().join("nido");
        let nombre = nombre_snapshot(std::process::id(), 1);
        escribir_snapshot(&dir, &nombre, "secreto", None, "Sin título").unwrap();
        assert_eq!(modo(&dir.join(&nombre)), 0o600, "el snapshot");
        assert_eq!(modo(&dir), 0o700, "el directorio");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    #[cfg(unix)]
    fn los_snapshots_de_versiones_anteriores_se_estrechan() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir();
        let viejo = dir.join("388007-1.scribe-recovery");
        std::fs::write(&viejo, "secreto de antes").unwrap();
        std::fs::set_permissions(&viejo, std::fs::Permissions::from_mode(0o644)).unwrap();

        assert_eq!(proteger_snapshots_existentes(&dir), 1, "uno estrechado");
        assert_eq!(modo(&viejo), 0o600);
        assert_eq!(modo(&dir), 0o700, "también el directorio");
        // Idempotente: lo que ya está bien no se cuenta ni se toca.
        assert_eq!(proteger_snapshots_existentes(&dir), 0, "ya estaban bien");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    #[cfg(unix)]
    fn el_directorio_se_estrecha_aunque_no_haya_snapshots_que_tocar() {
        use std::os::unix::fs::PermissionsExt;
        // Medido con el binario real: quien actualiza y abre Scribe sin
        // modificar nada no escribe ningún snapshot, así que el directorio se
        // quedaba con el 755 de la versión anterior.
        let dir = tempdir();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();

        assert_eq!(proteger_snapshots_existentes(&dir), 0, "no hay ficheros");
        assert_eq!(modo(&dir), 0o700);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    #[cfg(unix)]
    fn un_temporal_que_sobrevivio_no_deja_el_contenido_al_descubierto() {
        use std::os::unix::fs::PermissionsExt;
        // `mode` de OpenOptions solo manda al CREAR. Si el .tmp quedó de una
        // ejecución anterior con permisos anchos, hay que estrecharlo antes
        // de escribir dentro.
        let dir = tempdir();
        let nombre = nombre_snapshot(std::process::id(), 2);
        let tmp = dir.join(format!("{nombre}.tmp"));
        std::fs::write(&tmp, "restos").unwrap();
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644)).unwrap();

        escribir_snapshot(&dir, &nombre, "secreto", None, "Sin título").unwrap();
        assert_eq!(modo(&dir.join(&nombre)), 0o600);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn dir_recuperacion_cuelga_del_state_dir() {
        assert_eq!(
            dir_desde_base(Path::new("/estado"), Edicion::Scribe),
            PathBuf::from("/estado/scribe/recuperacion")
        );
        // Aparte: una aplicación no ofrece descartar lo de la otra.
        assert_eq!(
            dir_desde_base(Path::new("/estado"), Edicion::Vault),
            PathBuf::from("/estado/scribe-vault/recuperacion")
        );
    }

    #[test]
    fn nombre_snapshot_es_estable_y_unico() {
        assert_eq!(nombre_snapshot(42, 7), "42-7.scribe-recovery");
        // Mismo pid + id → mismo nombre (estable para un documento).
        assert_eq!(nombre_snapshot(42, 7), nombre_snapshot(42, 7));
        // Distinto id o distinto pid → distinto nombre.
        assert_ne!(nombre_snapshot(42, 7), nombre_snapshot(42, 8));
        assert_ne!(nombre_snapshot(42, 7), nombre_snapshot(43, 7));
    }

    #[test]
    fn serializacion_y_parseo_round_trip() {
        let texto = "# Título\n\nLínea con % y %0A literal\nfinal\n";
        let original = Snapshot {
            nombre: "x.scribe-recovery".to_string(),
            texto: texto.to_string(),
            ubicacion: Some("file:///ruta/con%20espacio.md".to_string()),
            titulo: "Mi nota".to_string(),
            timestamp: 1_234_567_890,
        };
        let ser = serializar_snapshot(
            &original.texto,
            original.ubicacion.as_deref(),
            &original.titulo,
            original.timestamp,
        );
        let parsed = parsear_snapshot("x.scribe-recovery", &ser).unwrap();
        assert_eq!(parsed, original);
    }

    #[test]
    fn snapshot_sin_fichero_redondea_con_ubicacion_vacia() {
        let ser = serializar_snapshot("cuerpo", None, "Sin título", 5);
        let parsed = parsear_snapshot("x.scribe-recovery", &ser).unwrap();
        assert_eq!(parsed.ubicacion, None);
        assert_eq!(parsed.texto, "cuerpo");
        assert_eq!(parsed.titulo, "Sin título");
        assert_eq!(parsed.timestamp, 5);
    }

    #[test]
    fn ubicacion_y_titulo_con_saltos_se_codifican() {
        let ser = serializar_snapshot("cuerpo", Some("/a\nb.md"), "título\nmultilínea", 5);
        let parsed = parsear_snapshot("x.scribe-recovery", &ser).unwrap();
        assert_eq!(parsed.ubicacion.as_deref(), Some("/a\nb.md"));
        assert_eq!(parsed.titulo, "título\nmultilínea");
        assert_eq!(parsed.texto, "cuerpo");
    }

    #[test]
    fn parseo_descarta_marca_desconocida() {
        let err = parsear_snapshot("x.scribe-recovery", "magia rota\n1\n\n\n").unwrap_err();
        assert!(err.contains("marca mágica"), "error inesperado: {err}");
    }

    #[test]
    fn parseo_descarta_timestamp_no_valido() {
        let err = parsear_snapshot("x.scribe-recovery", "scribe-recovery-v1\nno-numérico\n\n\n")
            .unwrap_err();
        assert!(err.contains("timestamp"), "error inesperado: {err}");
    }

    #[test]
    fn un_snapshot_de_una_version_anterior_conserva_su_ruta() {
        // #250: el campo pasó de ruta a URI sin cambiar de formato. Un
        // snapshot escrito antes de ese cambio lleva una ruta absoluta y se
        // tiene que seguir leyendo: quien actualiza con una recuperación
        // pendiente no puede perderla.
        let antiguo = "scribe-recovery-v1\n1700000000\n/home/ana/notas/plan.md\nplan.md\n# plan\n";
        let parsed = parsear_snapshot("x.scribe-recovery", antiguo).unwrap();
        assert_eq!(parsed.ubicacion.as_deref(), Some("/home/ana/notas/plan.md"));
        assert_eq!(parsed.titulo, "plan.md");
        assert_eq!(parsed.texto, "# plan\n");
    }

    #[test]
    fn escribe_lista_y_borra_con_tempdir() {
        let dir = tempdir();
        escribir_snapshot(&dir, "100-1.scribe-recovery", "texto uno", None, "Uno").unwrap();
        escribir_snapshot(
            &dir,
            "100-2.scribe-recovery",
            "texto dos",
            Some("file:///b.md"),
            "Dos",
        )
        .unwrap();

        let listado = listar_snapshots(&dir);
        assert_eq!(listado.len(), 2);

        borrar_snapshot(&dir, "100-1.scribe-recovery").unwrap();
        let restantes = listar_snapshots(&dir);
        assert_eq!(restantes.len(), 1);
        assert_eq!(restantes[0].titulo, "Dos");

        // Borrar algo que no existe no es un error.
        assert!(borrar_snapshot(&dir, "100-1.scribe-recovery").is_ok());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn listar_ordena_por_timestamp_descendente() {
        let dir = tempdir();
        let viejo = serializar_snapshot("viejo", None, "Viejo", 100);
        let nuevo = serializar_snapshot("nuevo", None, "Nuevo", 200);
        std::fs::write(dir.join("100-1.scribe-recovery"), viejo).unwrap();
        std::fs::write(dir.join("100-2.scribe-recovery"), nuevo).unwrap();

        let listado = listar_snapshots(&dir);
        assert_eq!(listado.len(), 2);
        assert_eq!(listado[0].titulo, "Nuevo");
        assert_eq!(listado[1].titulo, "Viejo");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn listar_descarta_ficheros_corruptos() {
        let dir = tempdir();
        std::fs::write(dir.join("basura.txt"), "no es un snapshot").unwrap();
        std::fs::write(dir.join("100-1.scribe-recovery"), "magia rota").unwrap();
        escribir_snapshot(&dir, "100-2.scribe-recovery", "válido", None, "Válido").unwrap();

        let listado = listar_snapshots(&dir);
        assert_eq!(listado.len(), 1);
        assert_eq!(listado[0].titulo, "Válido");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn limpiar_de_este_pid_no_toca_otros() {
        let dir = tempdir();
        escribir_snapshot(&dir, "100-1.scribe-recovery", "a", None, "A").unwrap();
        escribir_snapshot(&dir, "200-1.scribe-recovery", "b", None, "B").unwrap();

        let borrados = limpiar_de_este_pid(&dir, 100);
        assert_eq!(borrados, 1);

        let restantes = listar_snapshots(&dir);
        assert_eq!(restantes.len(), 1);
        assert_eq!(restantes[0].nombre, "200-1.scribe-recovery");

        std::fs::remove_dir_all(&dir).ok();
    }
}
