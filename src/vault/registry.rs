//! The vaults this user has, and which one is open.
//!
//! Scribe Vault works with several vaults, each one a folder somewhere on
//! disk: one for work, one for the house, one shared with somebody. The list
//! is the only thing about the vault that does not live inside a vault, so it
//! goes to the user's configuration directory, in the same tab separated
//! format as the folder styles: readable, diffable, no dependency.
//!
//! What belongs to a vault and should travel with it (folder styles,
//! favourites, the bin) stays inside the vault. What is in this file is what
//! is true of this machine only: where the folder is here, and where it
//! syncs to.

use std::fs;
use std::path::{Path, PathBuf};

use super::{valid_color, valid_icon};

/// One vault of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Name shown in the switcher. Starts as the folder name.
    pub name: String,
    /// The folder, on this machine.
    pub root: PathBuf,
    pub icon: String,
    pub color: String,
    /// Where it syncs to, a `davs://` location, or empty when the folder is
    /// synced by something else (the OpenCloud client) or not at all.
    pub remote: String,
}

pub const DEFAULT_ICON: &str = "folder-symbolic";
pub const DEFAULT_COLOR: &str = "#7764d8";

impl Entry {
    pub fn for_root(root: &Path) -> Entry {
        let name = root
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| root.to_string_lossy().to_string());
        Entry {
            name,
            root: root.to_path_buf(),
            icon: DEFAULT_ICON.to_string(),
            color: DEFAULT_COLOR.to_string(),
            remote: String::new(),
        }
    }
}

/// A field cannot carry a tab or a line break: it would be read back as two
/// fields or two vaults.
fn field(value: &str) -> String {
    value.replace(['\t', '\n', '\r'], " ").trim().to_string()
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Registry {
    pub entries: Vec<Entry>,
    /// Position of the open vault. Meaningless while the list is empty.
    pub active: usize,
}

impl Registry {
    /// `$XDG_CONFIG_HOME/scribe-vault/vaults.tsv`.
    pub fn default_path() -> PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("scribe-vault").join("vaults.tsv")
    }

    pub fn load(path: &Path) -> Registry {
        let mut reg = Registry::default();
        let Ok(text) = fs::read_to_string(path) else {
            return reg;
        };
        for line in text.lines() {
            let line = line.trim_end_matches(['\r', '\n']);
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let parts: Vec<&str> = line.split('\t').collect();
            // The mark, the name and the folder are the least a line needs.
            // The rest falls back to the defaults, so a file written by hand
            // with three columns is a valid file.
            if parts.len() < 3 || parts[2].is_empty() {
                continue;
            }
            let root = PathBuf::from(parts[2]);
            if !root.is_absolute() || reg.entries.iter().any(|e| e.root == root) {
                continue;
            }
            let mut entry = Entry::for_root(&root);
            if !parts[1].trim().is_empty() {
                entry.name = parts[1].trim().to_string();
            }
            if let Some(icon) = parts.get(3).filter(|i| valid_icon(i)) {
                entry.icon = icon.to_string();
            }
            if let Some(color) = parts.get(4).filter(|c| valid_color(c)) {
                entry.color = color.to_string();
            }
            if let Some(remote) = parts.get(5) {
                entry.remote = remote.trim().to_string();
            }
            if parts[0] == "*" {
                reg.active = reg.entries.len();
            }
            reg.entries.push(entry);
        }
        reg
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = String::from("# abierta\tnombre\tcarpeta\ticono\tcolor\tremoto\n");
        for (i, e) in self.entries.iter().enumerate() {
            out.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\t{}\n",
                if i == self.active { "*" } else { "-" },
                field(&e.name),
                field(&e.root.to_string_lossy()),
                field(&e.icon),
                field(&e.color),
                field(&e.remote),
            ));
        }
        // Written aside and renamed: a list cut in half by a full disk would
        // be a list of vaults the user no longer has.
        let tmp = path.with_extension("tsv.tmp");
        fs::write(&tmp, out)?;
        fs::rename(tmp, path)
    }

    /// The open vault.
    pub fn current(&self) -> Option<&Entry> {
        self.entries.get(self.active)
    }

    pub fn current_mut(&mut self) -> Option<&mut Entry> {
        self.entries.get_mut(self.active)
    }

    pub fn position(&self, root: &Path) -> Option<usize> {
        self.entries.iter().position(|e| e.root == root)
    }

    /// Add a folder and open it. Adding one that is already in the list just
    /// opens it: the same folder twice would be two rows that are one vault.
    pub fn open(&mut self, root: &Path) -> usize {
        let i = match self.position(root) {
            Some(i) => i,
            None => {
                self.entries.push(Entry::for_root(root));
                self.entries.len() - 1
            }
        };
        self.active = i;
        i
    }

    pub fn select(&mut self, index: usize) -> bool {
        if index < self.entries.len() {
            self.active = index;
            true
        } else {
            false
        }
    }

    /// Take a vault out of the list. The folder is not touched: forgetting
    /// where a vault is and deleting the notes in it are different things.
    pub fn forget(&mut self, index: usize) -> Option<Entry> {
        if index >= self.entries.len() {
            return None;
        }
        let gone = self.entries.remove(index);
        if self.active > index || self.active >= self.entries.len() {
            self.active = self.active.saturating_sub(1);
        }
        Some(gone)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "scribe-registry-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.join("vaults.tsv")
    }

    #[test]
    fn la_lista_se_guarda_y_se_relee_con_la_boveda_abierta() {
        let path = temp_file("ida-y-vuelta");
        let mut reg = Registry::default();
        reg.open(Path::new("/home/ana/Notas"));
        reg.open(Path::new("/home/ana/Nube/Trabajo"));
        reg.entries[1].name = "Trabajo\tcon tabulador".to_string();
        reg.entries[1].color = "#1c71d8".to_string();
        reg.entries[1].remote = "davs://cloud.example.com/remote.php/dav/spaces/abc/".to_string();
        reg.select(0);
        reg.save(&path).unwrap();

        let releida = Registry::load(&path);
        assert_eq!(releida.active, 0);
        assert_eq!(releida.entries.len(), 2);
        assert_eq!(releida.entries[0].name, "Notas");
        // El tabulador del nombre no parte la línea en más campos.
        assert_eq!(releida.entries[1].name, "Trabajo con tabulador");
        assert_eq!(releida.entries[1].color, "#1c71d8");
        assert_eq!(releida.entries[1].remote, reg.entries[1].remote);
        assert_eq!(
            releida.current().unwrap().root,
            Path::new("/home/ana/Notas")
        );
    }

    #[test]
    fn abrir_dos_veces_la_misma_carpeta_no_la_duplica() {
        let mut reg = Registry::default();
        assert_eq!(reg.open(Path::new("/a")), 0);
        assert_eq!(reg.open(Path::new("/b")), 1);
        assert_eq!(reg.open(Path::new("/a")), 0);
        assert_eq!(reg.entries.len(), 2);
        assert_eq!(reg.active, 0);
    }

    #[test]
    fn olvidar_una_boveda_deja_abierta_una_que_existe() {
        let mut reg = Registry::default();
        for r in ["/a", "/b", "/c"] {
            reg.open(Path::new(r));
        }
        // Abierta la última; se olvida la primera y sigue abierta /c.
        reg.forget(0);
        assert_eq!(reg.current().unwrap().root, Path::new("/c"));
        // Se olvida la abierta, que es la última: pasa a la anterior.
        reg.forget(1);
        assert_eq!(reg.current().unwrap().root, Path::new("/b"));
        reg.forget(0);
        assert!(reg.current().is_none());
        assert!(reg.forget(0).is_none());
    }

    #[test]
    fn un_fichero_escrito_a_mano_o_roto_no_tumba_la_lista() {
        let path = temp_file("roto");
        fs::write(
            &path,
            "# comentario\n\
             basura sin tabuladores\n\
             -\tRelativa\tno/absoluta\n\
             *\t\t/home/ana/Notas\n\
             -\tRepetida\t/home/ana/Notas\n\
             -\tRara\t/home/ana/Rara\ticono con espacios\tcolor: red; }\n",
        )
        .unwrap();
        let reg = Registry::load(&path);
        assert_eq!(reg.entries.len(), 2);
        assert_eq!(reg.entries[0].name, "Notas");
        assert_eq!(reg.active, 0);
        // Un icono o un color que no valen caen a los de por defecto: el
        // color acaba en una hoja de estilos.
        assert_eq!(reg.entries[1].icon, DEFAULT_ICON);
        assert_eq!(reg.entries[1].color, DEFAULT_COLOR);
    }
}
