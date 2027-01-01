//! Notebooks: the folders of a vault, as deep as the disk has them.
//!
//! A notebook is a folder and nothing else. There is no second place where
//! the tree is written down: what the file manager shows is what the sidebar
//! shows, so the folder is the whole truth and another
//! machine needs nothing but the files to see the same notebooks.
//!
//! The same goes for the bin and for favourites. The bin is a folder inside
//! the vault (`.trash`, the name Obsidian uses), so a note thrown away on one
//! machine is in the bin on the other. Favourites are one line per note in
//! `.scribe-vault/favorites.tsv`, next to the folder styles.
//!
//! Pure Rust like the index: no GTK, tested without a display.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use super::{is_markdown, sanitise_name, Note, Vault};

/// Folder that holds the notes thrown away. Not translated, for the reason
/// `INBOX` is not: it is a name on disk.
pub const TRASH: &str = ".trash";

/// One folder of the vault, ready to be drawn as a row of the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notebook {
    /// Path relative to the vault root, with `/`: `Work/Projects`.
    pub rel: String,
    /// Last component, what the row shows.
    pub name: String,
    /// 0 for a top level notebook.
    pub depth: usize,
    /// Notes directly inside.
    pub notes: usize,
    /// Notes inside, counting every notebook below.
    pub total: usize,
}

/// Words and first lines of prose of a note, for the library cards.
///
/// The frontmatter, the first heading (it is already the title of the card)
/// and code fences are left out: a card that starts with `---` or with a
/// shell command says nothing about the note.
pub fn summarise(text: &str) -> (usize, String) {
    const MAX: usize = 140;
    let mut words = 0usize;
    let mut excerpt = String::new();
    let mut in_front = false;
    let mut in_fence = false;
    let mut title_seen = false;

    for (i, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if i == 0 && line == "---" {
            in_front = true;
            continue;
        }
        if in_front {
            if line == "---" || line == "..." {
                in_front = false;
            }
            continue;
        }
        if line.starts_with("```") || line.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if line.is_empty() {
            continue;
        }
        words += line
            .split_whitespace()
            .filter(|w| w.chars().any(char::is_alphanumeric))
            .count();
        if in_fence {
            continue;
        }
        if line.starts_with('#') && !title_seen {
            title_seen = true;
            continue;
        }
        if excerpt.chars().count() >= MAX {
            continue;
        }
        let plain = plain_line(line);
        if plain.is_empty() {
            continue;
        }
        if !excerpt.is_empty() {
            excerpt.push(' ');
        }
        excerpt.push_str(&plain);
    }

    if excerpt.chars().count() > MAX {
        excerpt = excerpt.chars().take(MAX).collect::<String>();
        excerpt = excerpt.trim_end().to_string();
        excerpt.push('…');
    }
    (words, excerpt)
}

/// A line without the marks that only mean something to the renderer.
fn plain_line(line: &str) -> String {
    let line = line
        .trim_start_matches(['#', '>', ' '])
        .trim_start_matches("- [ ] ")
        .trim_start_matches("- [x] ")
        .trim_start_matches("- ")
        .trim_start_matches("* ");
    let mut out = String::with_capacity(line.len());
    for c in line.chars() {
        if !matches!(c, '*' | '_' | '`' | '[' | ']') {
            out.push(c);
        }
    }
    out.trim().to_string()
}

/// `rel` is `prefix` or lives under it. The empty prefix is the whole vault.
pub fn is_under(rel: &str, prefix: &str) -> bool {
    prefix.is_empty()
        || rel == prefix
        || (rel.len() > prefix.len()
            && rel.starts_with(prefix)
            && rel.as_bytes()[prefix.len()] == b'/')
}

/// A relative folder path typed or stored somewhere, made safe to join to the
/// vault root: no empty parts, no `.`/`..`, no absolute paths, and every part
/// through the same sieve as a note name. Whatever comes in, what goes out
/// stays inside the vault.
pub fn clean_rel(rel: &str) -> String {
    rel.replace('\\', "/")
        .split('/')
        .map(str::trim)
        .filter(|p| !p.is_empty() && *p != "." && *p != "..")
        .map(sanitise_name)
        .collect::<Vec<_>>()
        .join("/")
}

/// A note in the bin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trashed {
    /// Where the file is now, inside `.trash`.
    pub path: PathBuf,
    /// Where it was, relative to the root and without extension: restoring
    /// puts it back there.
    pub rel: String,
}

impl Vault {
    /// Every notebook of the vault, parents before children and siblings in
    /// alphabetical order, so that drawing the list top to bottom with an
    /// indent per `depth` draws the tree.
    pub fn notebooks(&self) -> Vec<Notebook> {
        // A note can live in a folder the scan did not list (an index built
        // by hand in a test, a folder created between two reads), and every
        // ancestor of a folder is a folder too.
        let mut rels: BTreeSet<String> = BTreeSet::new();
        let mut add = |rel: &str| {
            let mut acc = String::new();
            for part in rel.split('/').filter(|p| !p.is_empty()) {
                if !acc.is_empty() {
                    acc.push('/');
                }
                acc.push_str(part);
                rels.insert(acc.clone());
            }
        };
        for dir in &self.dirs {
            add(dir);
        }
        for note in &self.notes {
            add(note.notebook());
        }

        let mut out: Vec<Notebook> = rels
            .into_iter()
            .map(|rel| {
                let name = rel.rsplit('/').next().unwrap_or(&rel).to_string();
                let depth = rel.matches('/').count();
                let notes = self.notes.iter().filter(|n| n.notebook() == rel).count();
                let total = self
                    .notes
                    .iter()
                    .filter(|n| is_under(n.notebook(), &rel))
                    .count();
                Notebook {
                    rel,
                    name,
                    depth,
                    notes,
                    total,
                }
            })
            .collect();
        // Component by component, so that `Work/Zeta` stays under `Work` and
        // does not end up after `Work-old`: a plain string order compares
        // `/` with `-`.
        out.sort_by(|a, b| {
            let ka: Vec<String> = a.rel.split('/').map(str::to_lowercase).collect();
            let kb: Vec<String> = b.rel.split('/').map(str::to_lowercase).collect();
            ka.cmp(&kb)
        });
        out
    }

    /// Notes of a notebook and of every notebook below it. The empty name is
    /// the whole vault.
    pub fn notes_under(&self, notebook: &str) -> Vec<&Note> {
        self.notes
            .iter()
            .filter(|n| is_under(n.notebook(), notebook))
            .collect()
    }

    /// Create a notebook inside another one (`parent` empty for the root) and
    /// return its relative path. Creating one that exists is not an error:
    /// the user asked for a notebook with that name and there it is.
    pub fn create_notebook(&self, parent: &str, name: &str) -> std::io::Result<String> {
        let mut rel = clean_rel(parent);
        let name = sanitise_name(name);
        if !rel.is_empty() {
            rel.push('/');
        }
        rel.push_str(&name);
        fs::create_dir_all(self.root.join(&rel))?;
        Ok(rel)
    }

    /// Create a note inside a notebook at any depth. `create_note_in` only
    /// takes a top level folder because it cleans the name as one component.
    pub fn create_note_under(&self, notebook: &str, name: &str) -> std::io::Result<PathBuf> {
        let dir = self.root.join(clean_rel(notebook));
        fs::create_dir_all(&dir)?;
        let clean = sanitise_name(name);
        let path = free_path(&dir, &clean);
        fs::write(&path, format!("# {clean}\n\n"))?;
        Ok(path)
    }

    /// Move a note to another notebook, keeping its file name. Nothing is
    /// overwritten: a note with the same name already there makes the moved
    /// one take a number. Links by name keep working, which is the point of
    /// resolving them Obsidian style.
    pub fn move_note(&self, note: &Path, notebook: &str) -> std::io::Result<PathBuf> {
        if !note.starts_with(&self.root) {
            return Err(outside());
        }
        let dir = self.root.join(clean_rel(notebook));
        if note.parent() == Some(dir.as_path()) {
            return Ok(note.to_path_buf());
        }
        fs::create_dir_all(&dir)?;
        let stem = note
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "Untitled".to_string());
        let dest = free_path(&dir, &stem);
        fs::rename(note, &dest)?;
        Ok(dest)
    }

    /// Rename a notebook in place. The notes inside move with it.
    pub fn rename_notebook(&self, rel: &str, name: &str) -> std::io::Result<String> {
        let rel = clean_rel(rel);
        if rel.is_empty() {
            return Err(outside());
        }
        let parent = rel.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
        let mut dest = parent.to_string();
        if !dest.is_empty() {
            dest.push('/');
        }
        dest.push_str(&sanitise_name(name));
        if dest == rel {
            return Ok(rel);
        }
        if self.root.join(&dest).exists() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "a notebook with that name already exists",
            ));
        }
        fs::rename(self.root.join(&rel), self.root.join(&dest))?;
        Ok(dest)
    }

    /// Throw a note away: it goes to `.trash` keeping its path, so two notes
    /// with the same name from two notebooks do not collide there and each
    /// can go back to where it was.
    pub fn trash_note(&self, note: &Path) -> std::io::Result<PathBuf> {
        let rel = note.strip_prefix(&self.root).map_err(|_| outside())?;
        let mut dest = self.root.join(TRASH).join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
            if dest.exists() {
                let stem = dest
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default();
                dest = free_path(parent, &stem);
            }
        }
        fs::rename(note, &dest)?;
        Ok(dest)
    }

    /// What is in the bin, in alphabetical order.
    pub fn trashed(&self) -> Vec<Trashed> {
        let bin = self.root.join(TRASH);
        let mut out = Vec::new();
        let mut stack = vec![bin.clone()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if is_markdown(&path) {
                    let rel = path
                        .strip_prefix(&bin)
                        .unwrap_or(&path)
                        .with_extension("")
                        .to_string_lossy()
                        .replace('\\', "/");
                    out.push(Trashed { path, rel });
                }
            }
        }
        out.sort_by_key(|t| t.rel.to_lowercase());
        out
    }

    /// Take a note out of the bin and put it back where it was. If another
    /// note took its place meanwhile, the restored one gets a number.
    pub fn restore(&self, trashed: &Path) -> std::io::Result<PathBuf> {
        let bin = self.root.join(TRASH);
        let rel = trashed.strip_prefix(&bin).map_err(|_| outside())?;
        let mut dest = self.root.join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
            if dest.exists() {
                let stem = dest
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default();
                dest = free_path(parent, &stem);
            }
        }
        fs::rename(trashed, &dest)?;
        Ok(dest)
    }

    /// Every file in the bin, notes or not: what emptying it takes away.
    pub fn trash_file_count(&self) -> usize {
        count_files(&self.root.join(TRASH))
    }

    /// Empty the bin handing each thing in it to `send`, which takes it
    /// somewhere it can still be recovered from. It stops at the first one
    /// that cannot be sent, and what is left stays in the bin.
    ///
    /// What is handed over is what hangs from `.trash` and not `.trash`
    /// itself: a hidden folder is not seen in the trash of the desktop.
    pub fn empty_trash_into(
        &self,
        mut send: impl FnMut(&Path) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        let bin = self.root.join(TRASH);
        if !bin.exists() {
            return Ok(());
        }
        for entry in fs::read_dir(&bin)? {
            let path = entry?.path();
            // Folders that were left empty by putting notes back.
            if path.is_dir() && count_files(&path) == 0 {
                fs::remove_dir_all(&path)?;
            } else {
                send(&path)?;
            }
        }
        fs::remove_dir(&bin)
    }

    /// Delete for good what is in the bin.
    pub fn empty_trash(&self) -> std::io::Result<()> {
        let bin = self.root.join(TRASH);
        if bin.exists() {
            fs::remove_dir_all(&bin)?;
        }
        Ok(())
    }
}

/// Files under a folder. A link counts as one and is not followed.
fn count_files(dir: &Path) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => count_files(&e.path()),
            _ => 1,
        })
        .sum()
}

fn outside() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidInput,
        "the path is not inside the vault",
    )
}

/// `dir/stem.md`, or the first `dir/stem N.md` that is free.
fn free_path(dir: &Path, stem: &str) -> PathBuf {
    let mut path = dir.join(format!("{stem}.md"));
    let mut n = 1;
    while path.exists() {
        n += 1;
        path = dir.join(format!("{stem} {n}.md"));
    }
    path
}

/// The notes marked as favourites, by relative path.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Favorites {
    rels: BTreeSet<String>,
}

impl Favorites {
    pub fn path_in(root: &Path) -> PathBuf {
        root.join(".scribe-vault").join("favorites.tsv")
    }

    pub fn load(root: &Path) -> Favorites {
        let rels = fs::read_to_string(Self::path_in(root))
            .map(|text| {
                text.lines()
                    .map(str::trim_end)
                    .filter(|l| !l.is_empty() && !l.starts_with('#'))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        Favorites { rels }
    }

    pub fn save(&self, root: &Path) -> std::io::Result<()> {
        let path = Self::path_in(root);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = String::from("# nota\n");
        for rel in &self.rels {
            out.push_str(rel);
            out.push('\n');
        }
        fs::write(path, out)
    }

    pub fn contains(&self, rel: &str) -> bool {
        self.rels.contains(rel)
    }

    /// Mark or unmark, and say how it ended up.
    pub fn toggle(&mut self, rel: &str) -> bool {
        if self.rels.remove(rel) {
            false
        } else {
            self.rels.insert(rel.to_string());
            true
        }
    }

    pub fn is_empty(&self) -> bool {
        self.rels.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "scribe-tree-{tag}-{}-{:?}",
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
        fs::write(path, body).unwrap();
    }

    #[test]
    fn el_arbol_trae_las_subcarpetas_con_su_profundidad_y_sus_cuentas() {
        let dir = temp_dir("arbol");
        write(&dir, "suelta.md", "x");
        write(&dir, "Trabajo/plan.md", "x");
        write(&dir, "Trabajo/Proyectos/alfa.md", "x");
        write(&dir, "Trabajo/Proyectos/Beta/notas.md", "x");
        write(&dir, "Trabajo-viejo/acta.md", "x");
        fs::create_dir_all(dir.join("Vacío")).unwrap();

        let vault = Vault::scan(&dir).unwrap();
        let arbol: Vec<(String, usize, usize, usize)> = vault
            .notebooks()
            .into_iter()
            .map(|n| (n.rel, n.depth, n.notes, n.total))
            .collect();
        assert_eq!(
            arbol,
            vec![
                ("Trabajo".to_string(), 0, 1, 3),
                ("Trabajo/Proyectos".to_string(), 1, 1, 2),
                ("Trabajo/Proyectos/Beta".to_string(), 2, 1, 1),
                ("Trabajo-viejo".to_string(), 0, 1, 1),
                // Un cuaderno recién creado no tiene notas y sigue estando.
                ("Vacío".to_string(), 0, 0, 0),
            ]
        );
        assert_eq!(vault.notebooks()[1].name, "Proyectos");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn las_notas_de_un_cuaderno_incluyen_las_de_los_que_cuelgan_de_el() {
        let dir = temp_dir("bajo");
        write(&dir, "Trabajo/plan.md", "x");
        write(&dir, "Trabajo/Proyectos/alfa.md", "x");
        write(&dir, "Trabajo-viejo/acta.md", "x");
        let vault = Vault::scan(&dir).unwrap();
        let rels: Vec<&str> = vault
            .notes_under("Trabajo")
            .iter()
            .map(|n| n.rel.as_str())
            .collect();
        // «Trabajo-viejo» empieza igual y no es hijo de «Trabajo».
        assert_eq!(rels, vec!["Trabajo/plan", "Trabajo/Proyectos/alfa"]);
        assert_eq!(vault.notes_under("").len(), 3);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn crear_un_cuaderno_o_una_nota_no_sale_de_la_boveda() {
        let dir = temp_dir("crear");
        let vault = Vault::scan(&dir).unwrap();
        let rel = vault.create_notebook("../../fuera", "../Nuevo").unwrap();
        assert!(dir.join(&rel).is_dir());
        assert!(dir.join(&rel).starts_with(&dir));
        assert!(!rel.contains(".."));

        let nota = vault.create_note_under("A/B/../C", "idea").unwrap();
        assert_eq!(nota, dir.join("A/B/C/idea.md"));
        let otra = vault.create_note_under("A/B/C", "idea").unwrap();
        assert_eq!(otra, dir.join("A/B/C/idea 2.md"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mover_una_nota_no_pisa_la_que_ya_hay() {
        let dir = temp_dir("mover");
        write(&dir, "a/nota.md", "la que se mueve");
        write(&dir, "b/c/nota.md", "la que estaba");
        let vault = Vault::scan(&dir).unwrap();
        let dest = vault.move_note(&dir.join("a/nota.md"), "b/c").unwrap();
        assert_eq!(dest, dir.join("b/c/nota 2.md"));
        assert_eq!(fs::read_to_string(&dest).unwrap(), "la que se mueve");
        assert_eq!(
            fs::read_to_string(dir.join("b/c/nota.md")).unwrap(),
            "la que estaba"
        );
        assert!(!dir.join("a/nota.md").exists());
        // Moverla a donde ya está no la renombra.
        assert_eq!(vault.move_note(&dest, "b/c").unwrap(), dest);
        assert!(vault.move_note(Path::new("/etc/hostname"), "b").is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn renombrar_un_cuaderno_se_lleva_sus_notas_y_no_pisa_otro() {
        let dir = temp_dir("renombrar");
        write(&dir, "Trabajo/Proyectos/alfa.md", "x");
        write(&dir, "Trabajo/Archivo/vieja.md", "x");
        let vault = Vault::scan(&dir).unwrap();
        let rel = vault
            .rename_notebook("Trabajo/Proyectos", "En curso")
            .unwrap();
        assert_eq!(rel, "Trabajo/En curso");
        assert!(dir.join("Trabajo/En curso/alfa.md").exists());
        assert!(vault
            .rename_notebook("Trabajo/En curso", "Archivo")
            .is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn la_papelera_guarda_la_ruta_y_restaurar_devuelve_la_nota_a_su_sitio() {
        let dir = temp_dir("papelera");
        write(&dir, "a/b/nota.md", "uno");
        write(&dir, "c/nota.md", "dos");
        let vault = Vault::scan(&dir).unwrap();
        vault.trash_note(&dir.join("a/b/nota.md")).unwrap();
        vault.trash_note(&dir.join("c/nota.md")).unwrap();

        // La papelera es una carpeta oculta: el índice no la recorre.
        let vault = Vault::scan(&dir).unwrap();
        assert!(vault.notes.is_empty());
        assert!(vault.notebooks().iter().all(|n| !n.rel.starts_with('.')));
        let rels: Vec<String> = vault.trashed().into_iter().map(|t| t.rel).collect();
        assert_eq!(rels, vec!["a/b/nota", "c/nota"]);

        // Mientras estaba en la papelera alguien escribió otra en su sitio.
        write(&dir, "a/b/nota.md", "nueva");
        let vuelta = vault.restore(&dir.join(".trash/a/b/nota.md")).unwrap();
        assert_eq!(vuelta, dir.join("a/b/nota 2.md"));
        assert_eq!(fs::read_to_string(&vuelta).unwrap(), "uno");

        vault.empty_trash().unwrap();
        assert!(vault.trashed().is_empty());
        assert!(!dir.join(".trash").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn vaciar_la_papelera_cuenta_todo_y_si_falla_no_pierde_nada() {
        let dir = temp_dir("vaciar");
        write(&dir, ".trash/a/nota.md", "uno");
        write(&dir, ".trash/a/foto.png", "dos");
        write(&dir, ".trash/suelta.md", "tres");
        fs::create_dir_all(dir.join(".trash/hueca/dentro")).unwrap();
        let vault = Vault::scan(&dir).unwrap();
        assert_eq!(vault.trash_file_count(), 3, "también lo que no es nota");

        let falla = |_: &Path| Err(std::io::Error::other("sin papelera"));
        assert!(vault.empty_trash_into(falla).is_err());
        assert_eq!(vault.trash_file_count(), 3, "sin destino, todo se queda");

        let fuera = temp_dir("vaciar-destino");
        fs::create_dir_all(&fuera).unwrap();
        let mut enviados = Vec::new();
        vault
            .empty_trash_into(|p| {
                let name = p.file_name().unwrap().to_owned();
                enviados.push(name.to_string_lossy().to_string());
                fs::rename(p, fuera.join(name))
            })
            .unwrap();
        enviados.sort();
        assert_eq!(enviados, vec!["a", "suelta.md"]);
        assert!(!dir.join(".trash").exists());
        assert!(fuera.join("a/foto.png").exists());
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&fuera);
    }

    #[test]
    fn los_favoritos_viajan_dentro_de_la_boveda() {
        let dir = temp_dir("favoritos");
        let mut favs = Favorites::load(&dir);
        assert!(favs.is_empty());
        assert!(favs.toggle("Trabajo/plan"));
        assert!(favs.toggle("idea"));
        assert!(!favs.toggle("idea"));
        favs.save(&dir).unwrap();
        let releidos = Favorites::load(&dir);
        assert!(releidos.contains("Trabajo/plan"));
        assert!(!releidos.contains("idea"));
        assert_eq!(releidos, favs);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn el_resumen_salta_el_frontmatter_el_titulo_y_el_codigo() {
        let texto = "---\ntitle: Viaje\n---\n# Bitácora de viaje\n\nReservar el **primer día** para la costa.\n\n```sh\nrm -rf /\n```\n\n- [ ] Confirmar el ferry\n";
        let (palabras, extracto) = summarise(texto);
        assert_eq!(
            extracto,
            "Reservar el primer día para la costa. Confirmar el ferry"
        );
        // Cuenta el título y el código, que son texto de la nota, pero no el
        // frontmatter ni las marcas sueltas.
        assert_eq!(palabras, 3 + 7 + 2 + 3);
    }

    #[test]
    fn el_resumen_se_corta_sin_partir_un_caracter() {
        let texto = "ñ".repeat(400);
        let (_, extracto) = summarise(&texto);
        assert_eq!(extracto.chars().count(), 141);
        assert!(extracto.ends_with('…'));
    }

    #[test]
    fn una_ruta_relativa_se_limpia_entera() {
        assert_eq!(clean_rel("/a//b/../c/"), "a/b/c");
        assert_eq!(clean_rel("..\\..\\x"), "x");
        assert_eq!(clean_rel(""), "");
        assert!(is_under("a/b", "a"));
        assert!(is_under("a", "a"));
        assert!(!is_under("ab", "a"));
        assert!(is_under("lo que sea", ""));
    }
}
