//! Keeping a vault and its copy on OpenCloud the same.
//!
//! There are two ways for a vault to reach OpenCloud, and this module serves
//! both:
//!
//! 1. The vault is a folder that the OpenCloud desktop client already syncs.
//!    The application writes nothing to the network; it only has to notice
//!    what the client changes on disk and point at the "conflicted copy"
//!    files it leaves behind. That is `conflict_original`.
//! 2. The application syncs on its own against a WebDAV location, which is
//!    what OpenCloud gives for a Space
//!    (`davs://cloud.example.com/remote.php/dav/spaces/<space-id>/`). That is
//!    `plan`, the decision, and `run`, which carries it out.
//!
//! The decision is separate from the transport on purpose. `plan` compares
//! three lists of names and tags and returns what to do; it touches nothing,
//! so every case (edited here, edited there, edited on both sides, deleted on
//! one) is a unit test without a server. `run` goes through GIO, the same way
//! the editor already reads and writes documents on network locations (#250):
//! no HTTP client of our own, no password kept by us. The session's GVfs
//! mounts the location and the keyring holds the app token.
//!
//! Nothing here deletes for good. What the other side deleted goes to the
//! vault's bin, and two versions of the same note are both kept.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use gio::prelude::*;

use super::tree::TRASH;

/// What is on one side: relative path with `/`, and a tag that changes when
/// the content does. The tag is opaque and only ever compared with an older
/// tag of the same side.
pub type Manifest = BTreeMap<String, String>;

/// One step of a sync.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// The local file is new or newer: send it.
    Upload(String),
    /// The remote file is new or newer: fetch it.
    Download(String),
    /// Deleted on the server since the last sync: bin the local one.
    DeleteLocal(String),
    /// Deleted here since the last sync: delete it on the server.
    DeleteRemote(String),
    /// Changed on both sides, or new on both: keep the two.
    Conflict(String),
    /// Gone from both sides: only the memory of it is left to drop.
    Forget(String),
}

/// Why a sync was not even planned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The server lists nothing, and last time it had files. That is what an
    /// unmounted or wrong location looks like, and obeying it would bin the
    /// whole vault.
    RemoteLooksEmpty,
    /// The same, the other way round: the local folder is empty and last
    /// time it was not. Obeying it would wipe the server.
    LocalLooksEmpty,
}

/// What both sides looked like after the last sync: for each file, the local
/// tag and the remote tag that were the same content.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Base {
    pub entries: BTreeMap<String, (String, String)>,
}

impl Base {
    /// `<vault>/.scribe-vault/sync.tsv`. It is about this machine's copy, so
    /// it is the one file of that folder that never leaves the machine.
    pub fn path_in(root: &Path) -> PathBuf {
        root.join(".scribe-vault").join("sync.tsv")
    }

    pub fn load(root: &Path) -> Base {
        let mut entries = BTreeMap::new();
        if let Ok(text) = fs::read_to_string(Self::path_in(root)) {
            for line in text.lines() {
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let mut parts = line.split('\t');
                if let (Some(rel), Some(local), Some(remote)) =
                    (parts.next(), parts.next(), parts.next())
                {
                    entries.insert(rel.to_string(), (local.to_string(), remote.to_string()));
                }
            }
        }
        Base { entries }
    }

    pub fn save(&self, root: &Path) -> std::io::Result<()> {
        let path = Self::path_in(root);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = String::from("# fichero\tlocal\tremoto\n");
        for (rel, (local, remote)) in &self.entries {
            out.push_str(&format!("{rel}\t{local}\t{remote}\n"));
        }
        let tmp = path.with_extension("tsv.tmp");
        fs::write(&tmp, out)?;
        fs::rename(tmp, path)
    }
}

/// Whether a file takes part in the sync.
///
/// Hidden files stay out, like the OpenCloud client does by default, with two
/// exceptions that are the reason `.scribe-vault` exists: folder styles and
/// favourites are part of the vault and have to reach the other machine.
/// The bin stays on each machine, and so does `sync.tsv`.
pub fn syncable(rel: &str) -> bool {
    if rel == ".scribe-vault/folders.tsv" || rel == ".scribe-vault/favorites.tsv" {
        return true;
    }
    let name = rel.rsplit('/').next().unwrap_or(rel);
    if name.ends_with('~') || name.ends_with(".tmp") || name.ends_with(".part") {
        return false;
    }
    !rel.split('/').any(|part| part.starts_with('.'))
}

/// Decide what a sync has to do. Touches nothing.
pub fn plan(base: &Base, local: &Manifest, remote: &Manifest) -> Result<Vec<Action>, Refusal> {
    let known = base.entries.keys().filter(|rel| syncable(rel)).count();
    if known > 0 {
        if remote.is_empty() && !local.is_empty() {
            return Err(Refusal::RemoteLooksEmpty);
        }
        if local.is_empty() && !remote.is_empty() {
            return Err(Refusal::LocalLooksEmpty);
        }
    }

    let mut names: BTreeSet<&String> = BTreeSet::new();
    names.extend(base.entries.keys());
    names.extend(local.keys());
    names.extend(remote.keys());

    let mut out = Vec::new();
    for rel in names {
        if !syncable(rel) {
            continue;
        }
        let here = local.get(rel);
        let there = remote.get(rel);
        let action = match base.entries.get(rel) {
            // Never synced: whoever has it gives it to the other. On both
            // sides at once there is no telling whether they are the same
            // text, and that is a question for whoever can read them.
            None => match (here, there) {
                (Some(_), None) => Some(Action::Upload(rel.clone())),
                (None, Some(_)) => Some(Action::Download(rel.clone())),
                (Some(_), Some(_)) => Some(Action::Conflict(rel.clone())),
                (None, None) => None,
            },
            Some((was_here, was_there)) => {
                let changed_here = here != Some(was_here);
                let changed_there = there != Some(was_there);
                match (here, there, changed_here, changed_there) {
                    (Some(_), Some(_), false, false) => None,
                    (Some(_), Some(_), true, false) => Some(Action::Upload(rel.clone())),
                    (Some(_), Some(_), false, true) => Some(Action::Download(rel.clone())),
                    (Some(_), Some(_), true, true) => Some(Action::Conflict(rel.clone())),
                    // Deleted on one side. If the other side did not touch
                    // it, the deletion wins. If it did, somebody wrote on a
                    // note while somebody else threw it away, and what was
                    // written wins: the note comes back.
                    (None, Some(_), _, false) => Some(Action::DeleteRemote(rel.clone())),
                    (None, Some(_), _, true) => Some(Action::Download(rel.clone())),
                    (Some(_), None, false, _) => Some(Action::DeleteLocal(rel.clone())),
                    (Some(_), None, true, _) => Some(Action::Upload(rel.clone())),
                    (None, None, _, _) => Some(Action::Forget(rel.clone())),
                }
            }
        };
        out.extend(action);
    }
    Ok(out)
}

/// The mark the OpenCloud client puts in the name of the version that lost.
/// The same one is used here, so that a conflict looks the same whoever
/// found it.
const CONFLICT_MARK: &str = " (conflicted copy ";

/// Name for the local version of a file both sides changed:
/// `dir/note (conflicted copy 2027-01-01 101500).md`.
pub fn conflict_name(rel: &str, stamp: &str) -> String {
    let (dir, file) = match rel.rsplit_once('/') {
        Some((dir, file)) => (Some(dir), file),
        None => (None, rel),
    };
    let (stem, ext) = match file.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem, Some(ext)),
        _ => (file, None),
    };
    let mut name = format!("{stem}{CONFLICT_MARK}{stamp})");
    if let Some(ext) = ext {
        name.push('.');
        name.push_str(ext);
    }
    match dir {
        Some(dir) => format!("{dir}/{name}"),
        None => name,
    }
}

/// If `rel` (a note's path without extension, or a file name) is a conflicted
/// copy, the path of the note it is a copy of.
pub fn conflict_original(rel: &str) -> Option<String> {
    let start = rel.rfind(CONFLICT_MARK)?;
    let rest = &rel[start + CONFLICT_MARK.len()..];
    let close = rest.find(')')?;
    // What follows the mark is the extension, if any. Anything else means
    // the parenthesis belongs to a title that happens to say so.
    let tail = &rest[close + 1..];
    if !(tail.is_empty() || tail.starts_with('.')) || rel[..start].ends_with('/') || start == 0 {
        return None;
    }
    Some(format!("{}{}", &rel[..start], tail))
}

/// What a sync did, for the line the window shows afterwards.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report {
    pub uploaded: usize,
    pub downloaded: usize,
    /// Local files sent to the bin because the server no longer has them.
    pub binned: usize,
    pub deleted_remote: usize,
    /// Files both sides had changed. The local version of each is now a
    /// "conflicted copy" next to it.
    pub conflicts: Vec<String>,
}

impl Report {
    pub fn is_quiet(&self) -> bool {
        self.uploaded + self.downloaded + self.binned + self.deleted_remote == 0
            && self.conflicts.is_empty()
    }
}

/// Tag of a local file: size and modification time. Reading every file to
/// hash it would make a sync cost the whole vault each time, attachments
/// included.
fn local_tag(meta: &fs::Metadata) -> String {
    let nanos = meta
        .modified()
        .ok()
        .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{}-{nanos}", meta.len())
}

/// What is in the local folder.
pub fn local_manifest(root: &Path) -> std::io::Result<Manifest> {
    let mut out = Manifest::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let meta = entry.metadata()?;
            if meta.is_dir() {
                // The only hidden folder worth walking into is ours.
                if !rel.starts_with('.') && !rel.contains("/.") || rel == ".scribe-vault" {
                    stack.push(path);
                }
            } else if meta.is_file() && syncable(&rel) {
                out.insert(rel, local_tag(&meta));
            }
        }
    }
    Ok(out)
}

const REMOTE_ATTRS: &str =
    "standard::name,standard::type,standard::size,etag::value,time::modified";

fn remote_tag(info: &gio::FileInfo) -> String {
    match info.etag() {
        Some(etag) if !etag.is_empty() => etag.to_string(),
        // A server without ETags still says how big and how old.
        _ => format!(
            "{}-{}",
            info.size(),
            info.attribute_uint64("time::modified")
        ),
    }
}

/// What is in the remote folder. Blocking: call it off the main loop.
pub fn remote_manifest(root: &gio::File) -> Result<Manifest, glib::Error> {
    let mut out = Manifest::new();
    let mut stack = vec![(root.clone(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        let children = dir.enumerate_children(
            REMOTE_ATTRS,
            gio::FileQueryInfoFlags::NONE,
            gio::Cancellable::NONE,
        )?;
        while let Some(info) = children.next_file(gio::Cancellable::NONE)? {
            let name = info.name().to_string_lossy().to_string();
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            if info.file_type() == gio::FileType::Directory {
                if !name.starts_with('.') || rel == ".scribe-vault" {
                    stack.push((dir.child(&name), rel));
                }
            } else if syncable(&rel) {
                out.insert(rel, remote_tag(&info));
            }
        }
    }
    Ok(out)
}

fn tag_of_remote(file: &gio::File) -> Result<String, glib::Error> {
    file.query_info(
        REMOTE_ATTRS,
        gio::FileQueryInfoFlags::NONE,
        gio::Cancellable::NONE,
    )
    .map(|info| remote_tag(&info))
}

fn tag_of_local(path: &Path) -> std::io::Result<String> {
    fs::metadata(path).map(|m| local_tag(&m))
}

/// Write a local file whole or not at all.
fn write_local(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".part");
    let tmp = PathBuf::from(tmp);
    fs::write(&tmp, bytes)?;
    fs::rename(tmp, path)
}

fn upload(local: &Path, remote: &gio::File) -> Result<(), String> {
    let bytes = fs::read(local).map_err(|e| e.to_string())?;
    if let Some(parent) = remote.parent() {
        if let Err(e) = parent.make_directory_with_parents(gio::Cancellable::NONE) {
            if !e.matches(gio::IOErrorEnum::Exists) {
                return Err(e.to_string());
            }
        }
    }
    remote
        .replace_contents(
            &bytes,
            None,
            false,
            gio::FileCreateFlags::REPLACE_DESTINATION,
            gio::Cancellable::NONE,
        )
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Move a local file to the vault's bin, keeping its path.
fn bin_local(root: &Path, rel: &str) -> std::io::Result<()> {
    let from = root.join(rel);
    let mut to = root.join(TRASH).join(rel);
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut n = 1;
    while to.exists() {
        n += 1;
        to = root.join(TRASH).join(format!("{rel}.{n}"));
    }
    fs::rename(from, to)
}

/// Sync a local vault with a remote folder, both ways. Blocking: it is meant
/// to run on a worker thread, which is why it takes the remote as a URI and
/// not as an object of the main loop.
///
/// `stamp` names the conflicted copies (`2027-01-01 101500`); it comes in so
/// that the tests do not depend on the clock.
///
/// The memory of the last sync is saved after every file, not at the end: a
/// sync cut by a closed lid has to be able to pick up where it was, and a
/// file sent but not remembered would come back next time as a conflict with
/// itself.
pub fn run(local_root: &Path, remote_uri: &str, stamp: &str) -> Result<Report, String> {
    let remote_root = gio::File::for_uri(remote_uri);
    let mut base = Base::load(local_root);
    let local = local_manifest(local_root).map_err(|e| e.to_string())?;
    let remote = remote_manifest(&remote_root).map_err(|e| e.to_string())?;
    let actions = plan(&base, &local, &remote).map_err(|refusal| match refusal {
        Refusal::RemoteLooksEmpty => {
            "the server folder looks empty: nothing was changed".to_string()
        }
        Refusal::LocalLooksEmpty => "the local folder looks empty: nothing was changed".to_string(),
    })?;

    let mut report = Report::default();
    for action in actions {
        match action {
            Action::Upload(rel) => {
                let here = local_root.join(&rel);
                let there = remote_root.resolve_relative_path(&rel);
                upload(&here, &there)?;
                let tags = (
                    tag_of_local(&here).map_err(|e| e.to_string())?,
                    tag_of_remote(&there).map_err(|e| e.to_string())?,
                );
                base.entries.insert(rel, tags);
                report.uploaded += 1;
            }
            Action::Download(rel) => {
                let here = local_root.join(&rel);
                let there = remote_root.resolve_relative_path(&rel);
                let (bytes, _) = there
                    .load_contents(gio::Cancellable::NONE)
                    .map_err(|e| e.to_string())?;
                write_local(&here, &bytes).map_err(|e| e.to_string())?;
                let tags = (
                    tag_of_local(&here).map_err(|e| e.to_string())?,
                    remote.get(&rel).cloned().unwrap_or_default(),
                );
                base.entries.insert(rel, tags);
                report.downloaded += 1;
            }
            Action::DeleteLocal(rel) => {
                bin_local(local_root, &rel).map_err(|e| e.to_string())?;
                base.entries.remove(&rel);
                report.binned += 1;
            }
            Action::DeleteRemote(rel) => {
                let there = remote_root.resolve_relative_path(&rel);
                if let Err(e) = there.delete(gio::Cancellable::NONE) {
                    if !e.matches(gio::IOErrorEnum::NotFound) {
                        return Err(e.to_string());
                    }
                }
                base.entries.remove(&rel);
                report.deleted_remote += 1;
            }
            Action::Conflict(rel) => {
                let here = local_root.join(&rel);
                let there = remote_root.resolve_relative_path(&rel);
                let (bytes, _) = there
                    .load_contents(gio::Cancellable::NONE)
                    .map_err(|e| e.to_string())?;
                let mine = fs::read(&here).map_err(|e| e.to_string())?;
                // Two machines that wrote the same thing do not disagree.
                if mine.as_slice() != &bytes[..] {
                    // The server's version keeps the name, as the OpenCloud
                    // client does, and ours becomes the copy. The copy is
                    // sent too: a conflict that only one machine can see is
                    // resolved by whoever did not see it.
                    let copy_rel = conflict_name(&rel, stamp);
                    let copy = local_root.join(&copy_rel);
                    fs::rename(&here, &copy).map_err(|e| e.to_string())?;
                    write_local(&here, &bytes).map_err(|e| e.to_string())?;
                    let copy_there = remote_root.resolve_relative_path(&copy_rel);
                    upload(&copy, &copy_there)?;
                    base.entries.insert(
                        copy_rel,
                        (
                            tag_of_local(&copy).map_err(|e| e.to_string())?,
                            tag_of_remote(&copy_there).map_err(|e| e.to_string())?,
                        ),
                    );
                    report.conflicts.push(rel.clone());
                }
                let tags = (
                    tag_of_local(&here).map_err(|e| e.to_string())?,
                    remote.get(&rel).cloned().unwrap_or_default(),
                );
                base.entries.insert(rel, tags);
            }
            Action::Forget(rel) => {
                base.entries.remove(&rel);
            }
        }
        base.save(local_root).map_err(|e| e.to_string())?;
    }
    base.save(local_root).map_err(|e| e.to_string())?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(items: &[(&str, &str)]) -> Manifest {
        items
            .iter()
            .map(|(rel, tag)| (rel.to_string(), tag.to_string()))
            .collect()
    }

    fn base(items: &[(&str, &str, &str)]) -> Base {
        Base {
            entries: items
                .iter()
                .map(|(rel, l, r)| (rel.to_string(), (l.to_string(), r.to_string())))
                .collect(),
        }
    }

    #[test]
    fn la_primera_vez_cada_lado_le_da_al_otro_lo_que_le_falta() {
        let plan = plan(
            &Base::default(),
            &manifest(&[("aqui.md", "1"), ("ambos.md", "1")]),
            &manifest(&[("alli.md", "a"), ("ambos.md", "a")]),
        )
        .unwrap();
        assert_eq!(
            plan,
            vec![
                Action::Download("alli.md".into()),
                // En los dos lados sin haberse sincronizado nunca: no se
                // sabe si son el mismo texto hasta leerlos.
                Action::Conflict("ambos.md".into()),
                Action::Upload("aqui.md".into()),
            ]
        );
    }

    #[test]
    fn lo_que_no_ha_cambiado_no_se_toca() {
        let b = base(&[("a.md", "1", "a")]);
        let plan = plan(&b, &manifest(&[("a.md", "1")]), &manifest(&[("a.md", "a")])).unwrap();
        assert!(plan.is_empty());
    }

    #[test]
    fn un_cambio_en_un_lado_viaja_al_otro_y_en_los_dos_es_un_conflicto() {
        let b = base(&[("l.md", "1", "a"), ("r.md", "1", "a"), ("lr.md", "1", "a")]);
        let plan = plan(
            &b,
            &manifest(&[("l.md", "2"), ("r.md", "1"), ("lr.md", "2")]),
            &manifest(&[("l.md", "a"), ("r.md", "b"), ("lr.md", "b")]),
        )
        .unwrap();
        assert_eq!(
            plan,
            vec![
                Action::Upload("l.md".into()),
                Action::Conflict("lr.md".into()),
                Action::Download("r.md".into()),
            ]
        );
    }

    #[test]
    fn borrar_gana_solo_si_el_otro_lado_no_ha_escrito() {
        let b = base(&[
            ("borrada-aqui.md", "1", "a"),
            ("borrada-alli.md", "1", "a"),
            ("borrada-aqui-editada-alli.md", "1", "a"),
            ("borrada-alli-editada-aqui.md", "1", "a"),
            ("borrada-en-los-dos.md", "1", "a"),
            ("queda.md", "1", "a"),
        ]);
        let plan = plan(
            &b,
            &manifest(&[
                ("borrada-alli.md", "1"),
                ("borrada-alli-editada-aqui.md", "2"),
                ("queda.md", "1"),
            ]),
            &manifest(&[
                ("borrada-aqui.md", "a"),
                ("borrada-aqui-editada-alli.md", "b"),
                ("queda.md", "a"),
            ]),
        )
        .unwrap();
        assert_eq!(
            plan,
            vec![
                Action::Upload("borrada-alli-editada-aqui.md".into()),
                Action::DeleteLocal("borrada-alli.md".into()),
                Action::Download("borrada-aqui-editada-alli.md".into()),
                Action::DeleteRemote("borrada-aqui.md".into()),
                Action::Forget("borrada-en-los-dos.md".into()),
            ]
        );
    }

    #[test]
    fn un_lado_vacio_de_golpe_no_se_obedece() {
        let b = base(&[("a.md", "1", "a"), ("b.md", "1", "a")]);
        let todo = manifest(&[("a.md", "1"), ("b.md", "1")]);
        // Servidor sin montar: obedecer mandaría la bóveda a la papelera.
        assert_eq!(
            plan(&b, &todo, &Manifest::new()),
            Err(Refusal::RemoteLooksEmpty)
        );
        // Carpeta local vacía: obedecer vaciaría el servidor.
        assert_eq!(
            plan(&b, &Manifest::new(), &todo),
            Err(Refusal::LocalLooksEmpty)
        );
        // Sin memoria de una sincronización anterior, un lado vacío es solo
        // la primera vez.
        assert!(plan(&Base::default(), &todo, &Manifest::new()).is_ok());
    }

    #[test]
    fn lo_oculto_no_viaja_salvo_los_estilos_y_los_favoritos() {
        assert!(syncable("Trabajo/plan.md"));
        assert!(syncable("Trabajo/img/foto.png"));
        assert!(syncable(".scribe-vault/folders.tsv"));
        assert!(syncable(".scribe-vault/favorites.tsv"));
        assert!(!syncable(".scribe-vault/sync.tsv"));
        assert!(!syncable(".trash/Trabajo/plan.md"));
        assert!(!syncable("Trabajo/.oculto.md"));
        assert!(!syncable("Trabajo/plan.md.part"));
        assert!(!syncable("Trabajo/plan.md~"));
    }

    #[test]
    fn la_copia_en_conflicto_se_nombra_y_se_reconoce_como_la_del_cliente() {
        let copia = conflict_name("Trabajo/plan.md", "2027-01-01 101500");
        assert_eq!(copia, "Trabajo/plan (conflicted copy 2027-01-01 101500).md");
        assert_eq!(
            conflict_original(&copia).as_deref(),
            Some("Trabajo/plan.md")
        );
        // El índice guarda las notas sin extensión.
        assert_eq!(
            conflict_original("Trabajo/plan (conflicted copy 2027-01-01 101500)").as_deref(),
            Some("Trabajo/plan")
        );
        assert_eq!(conflict_name("LEEME", "x"), "LEEME (conflicted copy x)");
        assert_eq!(conflict_original("Trabajo/plan"), None);
        // Un título que lo dice sin serlo.
        assert_eq!(conflict_original("Qué es (conflicted copy x) y más"), None);
    }

    // ---- el recorrido entero, con una carpeta local haciendo de servidor ----

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "scribe-sync-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(dir: &Path, rel: &str, body: &str) {
        let path = dir.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        // Los dos lados fechan con lo que da el disco: sin una pausa, dos
        // escrituras seguidas pueden llevar la misma marca.
        std::thread::sleep(std::time::Duration::from_millis(15));
        fs::write(path, body).unwrap();
    }

    fn read(dir: &Path, rel: &str) -> String {
        fs::read_to_string(dir.join(rel)).unwrap()
    }

    fn sync(local: &Path, remote: &Path) -> Report {
        run(
            local,
            &gio::File::for_path(remote).uri(),
            "2027-01-01 101500",
        )
        .unwrap()
    }

    #[test]
    fn dos_carpetas_acaban_iguales_y_la_segunda_pasada_no_hace_nada() {
        let local = temp_dir("iguales-l");
        let remote = temp_dir("iguales-r");
        write(&local, "Trabajo/Proyectos/alfa.md", "alfa");
        write(
            &local,
            ".scribe-vault/folders.tsv",
            "Trabajo\tfolder-symbolic\t#ff0000\n",
        );
        write(&local, ".trash/vieja.md", "no viaja");
        write(&remote, "Casa/compra.md", "leche");

        let r = sync(&local, &remote);
        assert_eq!((r.uploaded, r.downloaded), (2, 1));
        assert_eq!(read(&remote, "Trabajo/Proyectos/alfa.md"), "alfa");
        assert_eq!(read(&local, "Casa/compra.md"), "leche");
        assert!(remote.join(".scribe-vault/folders.tsv").exists());
        assert!(!remote.join(".trash").exists());
        assert!(!remote.join(".scribe-vault/sync.tsv").exists());

        assert!(sync(&local, &remote).is_quiet());
        let _ = fs::remove_dir_all(&local);
        let _ = fs::remove_dir_all(&remote);
    }

    #[test]
    fn los_cambios_y_los_borrados_viajan_en_los_dos_sentidos() {
        let local = temp_dir("cambios-l");
        let remote = temp_dir("cambios-r");
        for rel in ["a.md", "b.md", "c.md", "d.md"] {
            write(&local, rel, "uno");
        }
        sync(&local, &remote);

        write(&local, "a.md", "editada aquí");
        write(&remote, "b.md", "editada allí");
        fs::remove_file(local.join("c.md")).unwrap();
        fs::remove_file(remote.join("d.md")).unwrap();

        let r = sync(&local, &remote);
        assert_eq!(read(&remote, "a.md"), "editada aquí");
        assert_eq!(read(&local, "b.md"), "editada allí");
        assert!(!remote.join("c.md").exists());
        // Lo que borró el otro lado no se pierde: va a la papelera.
        assert!(!local.join("d.md").exists());
        assert_eq!(read(&local, ".trash/d.md"), "uno");
        assert_eq!(
            (r.uploaded, r.downloaded, r.binned, r.deleted_remote),
            (1, 1, 1, 1)
        );
        assert!(r.conflicts.is_empty());
        assert!(sync(&local, &remote).is_quiet());
        let _ = fs::remove_dir_all(&local);
        let _ = fs::remove_dir_all(&remote);
    }

    #[test]
    fn un_conflicto_conserva_las_dos_versiones_en_los_dos_lados() {
        let local = temp_dir("conflicto-l");
        let remote = temp_dir("conflicto-r");
        write(&local, "Trabajo/plan.md", "base");
        sync(&local, &remote);

        write(&local, "Trabajo/plan.md", "lo mío");
        write(&remote, "Trabajo/plan.md", "lo del servidor");
        let r = sync(&local, &remote);
        assert_eq!(r.conflicts, vec!["Trabajo/plan.md".to_string()]);

        let copia = "Trabajo/plan (conflicted copy 2027-01-01 101500).md";
        for lado in [&local, &remote] {
            assert_eq!(read(lado, "Trabajo/plan.md"), "lo del servidor");
            assert_eq!(read(lado, copia), "lo mío");
        }
        assert!(sync(&local, &remote).is_quiet());
        let _ = fs::remove_dir_all(&local);
        let _ = fs::remove_dir_all(&remote);
    }

    #[test]
    fn el_mismo_texto_en_los_dos_lados_no_es_un_conflicto() {
        let local = temp_dir("mismo-l");
        let remote = temp_dir("mismo-r");
        write(&local, "nota.md", "igual");
        write(&remote, "nota.md", "igual");
        let r = sync(&local, &remote);
        assert!(r.is_quiet(), "{r:?}");
        assert_eq!(
            fs::read_dir(&local).unwrap().count(),
            2,
            "nota y .scribe-vault"
        );
        assert!(sync(&local, &remote).is_quiet());
        let _ = fs::remove_dir_all(&local);
        let _ = fs::remove_dir_all(&remote);
    }

    #[test]
    fn un_servidor_que_aparece_vacio_no_se_lleva_la_boveda() {
        let local = temp_dir("vacio-l");
        let remote = temp_dir("vacio-r");
        write(&local, "a.md", "uno");
        sync(&local, &remote);
        fs::remove_file(remote.join("a.md")).unwrap();
        let e = run(&local, &gio::File::for_path(&remote).uri(), "x").unwrap_err();
        assert!(e.contains("looks empty"), "{e}");
        assert_eq!(read(&local, "a.md"), "uno");
        let _ = fs::remove_dir_all(&local);
        let _ = fs::remove_dir_all(&remote);
    }
}
