//! Vault model: a plain folder of Markdown files, Obsidian style.
//!
//! Brought in from the `scribe-vault` prototype for #271. The index is pure
//! Rust on purpose: no GTK, no I/O beyond reading the folder, so the whole
//! indexing layer is unit tested without a display. The same goes for the
//! submodules that extend it (`tree`, `registry`, `conflict`); the only one that
//! draws is `panel`.
//!
//! The window uses the scan and the note list since phase 2 (#274). The rest
//! (links, backlinks, search, daily notes, folder styles) is waiting for the
//! phases that show it, so the module keeps `allow(dead_code)` until then.
#![allow(dead_code)]

// The path is spelled out because this file is also compiled from `tests/`
// through `#[path]`, and there a bare `mod tree;` would be looked up next to
// this file instead of inside `vault/`.
#[path = "vault/complete.rs"]
pub mod complete;
#[path = "vault/conflict.rs"]
pub mod conflict;
#[path = "vault/format.rs"]
pub mod format;
#[path = "vault/icons.rs"]
pub mod icons;
#[path = "vault/inspector.rs"]
pub mod inspector;
#[path = "vault/look.rs"]
pub mod look;
#[path = "vault/panel.rs"]
pub mod panel;
#[path = "vault/preview.rs"]
pub mod preview;
#[path = "vault/registry.rs"]
pub mod registry;
#[path = "vault/tree.rs"]
pub mod tree;
#[path = "vault/weblink.rs"]
pub mod weblink;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Folder that collects quick captures, the "inbox" of the vault.
///
/// These two names are **not** translated, on purpose. They are directory
/// names on disk: translating them would make the same vault grow a second
/// inbox the day its owner changes the interface language, and would stop a
/// vault from being readable by the same person on two machines. They match
/// what Obsidian vaults usually carry.
pub const INBOX: &str = "Inbox";
/// Folder that holds one note per day.
pub const DAILY: &str = "Journal";

/// Civil date from a Unix timestamp, UTC, after Howard Hinnant's
/// `civil_from_days`. Avoids pulling a date crate in for one format.
pub fn civil_from_unix(seconds: i64) -> (i64, u32, u32) {
    let days = seconds.div_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Today as `YYYY-MM-DD`, the name a daily note gets.
pub fn today_stamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (y, m, d) = civil_from_unix(secs);
    format!("{y:04}-{m:02}-{d:02}")
}

/// A `[[wikilink]]` found in note text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WikiLink {
    /// Note name the link points at, without `#heading` or `|alias`.
    pub target: String,
    /// Text shown instead of the target, from `[[target|alias]]`.
    pub alias: Option<String>,
    /// Heading part of `[[target#heading]]`.
    pub heading: Option<String>,
    /// Offset of the first `[` in characters, not bytes: GtkTextBuffer uses
    /// character offsets.
    pub start: usize,
    /// Offset just past the last `]`, in characters.
    pub end: usize,
}

impl WikiLink {
    /// What the editor should show for this link.
    pub fn label(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.target)
    }
}

/// A link as stored in the index, with the line it was found on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkRef {
    pub target: String,
    /// 1-based line number.
    pub line: usize,
    /// The whole line, trimmed, used as context in the backlinks panel.
    pub context: String,
}

/// Una nota que falta y todos los sitios desde los que se la enlaza (#284).
pub type Roto<'a> = (String, Vec<(&'a Note, &'a LinkRef)>);

/// A note: one Markdown file in the vault.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    /// Absolute path on disk.
    pub path: PathBuf,
    /// Path relative to the vault root, with `/` separators and no extension.
    pub rel: String,
    /// File name without extension.
    pub stem: String,
    /// `title:` from the YAML frontmatter, when present.
    pub title: Option<String>,
    /// Outgoing links.
    pub links: Vec<LinkRef>,
    /// Last modification, used by the Recent list.
    pub modified: SystemTime,
    /// Words and tasks in the body, for the library cards.
    pub counts: tree::Counts,
    /// First lines as they are read, in Pango markup, for the library cards.
    pub preview: String,
    /// The whole text in lower case, which is what searching looks at.
    pub text: std::sync::Arc<str>,
}

impl Note {
    /// Name to show in lists: frontmatter title wins over the file name.
    pub fn display_name(&self) -> &str {
        self.title.as_deref().unwrap_or(&self.stem)
    }

    /// The notebook this note lives in: its whole folder path inside the
    /// vault, `Work/Projects`, empty for notes at the root.
    pub fn notebook(&self) -> &str {
        match self.rel.rsplit_once('/') {
            Some((head, _)) => head,
            None => "",
        }
    }

    /// Top level folder this note lives in, empty for notes at the root.
    pub fn folder(&self) -> &str {
        match self.rel.split_once('/') {
            Some((head, _)) => head,
            None => "",
        }
    }
}

/// How a folder is shown in the sidebar. Icon and colour are the bit Folio
/// gets right: a vault you recognise at a glance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderStyle {
    pub icon: String,
    pub color: String,
}

impl Default for FolderStyle {
    fn default() -> Self {
        FolderStyle {
            icon: "folder-symbolic".to_string(),
            color: "#9a9996".to_string(),
        }
    }
}

/// A colour is only accepted as `#rgb` or `#rrggbb`. The file comes from
/// inside the vault, written by whoever had it open before, and the value
/// ends up in a style sheet: taking it on trust means letting that file write
/// CSS (#282).
fn valid_color(c: &str) -> bool {
    let Some(hex) = c.strip_prefix('#') else {
        return false;
    };
    matches!(hex.len(), 3 | 6) && hex.chars().all(|c| c.is_ascii_hexdigit())
}

/// An icon name is only accepted with letters, digits and dashes, which is
/// what every name in the icon theme looks like. An unknown one still has to
/// degrade on its own, which GTK does by drawing nothing.
fn valid_icon_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

/// Whether this is something a notebook can be drawn with: an icon name or
/// one of the looks of `look.rs`.
fn valid_icon(stored: &str) -> bool {
    look::Look::parse(stored).is_some()
}

/// Per folder styles, stored inside the vault so they travel with it.
#[derive(Debug, Default, Clone)]
pub struct FolderStyles {
    entries: HashMap<String, FolderStyle>,
}

impl FolderStyles {
    /// `<vault>/.scribe-vault/folders.tsv`, a tab separated file on purpose:
    /// readable, diffable and with no serialisation dependency.
    pub fn path_in(root: &Path) -> PathBuf {
        root.join(".scribe-vault").join("folders.tsv")
    }

    pub fn load(root: &Path) -> FolderStyles {
        let mut entries = HashMap::new();
        if let Ok(text) = fs::read_to_string(Self::path_in(root)) {
            for line in text.lines() {
                let line = line.trim_end();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let mut parts = line.split('\t');
                let (Some(folder), Some(icon), Some(color)) =
                    (parts.next(), parts.next(), parts.next())
                else {
                    continue;
                };
                // Un valor que no vale cae al de por defecto en vez de
                // tirar la línea entera: quien escribió un color raro
                // seguramente acertó con el icono.
                let fallback = FolderStyle::default();
                entries.insert(
                    folder.to_string(),
                    FolderStyle {
                        icon: if valid_icon(icon) {
                            icon.to_string()
                        } else {
                            fallback.icon.clone()
                        },
                        color: if valid_color(color) {
                            color.to_string()
                        } else {
                            fallback.color
                        },
                    },
                );
            }
        }
        FolderStyles { entries }
    }

    pub fn save(&self, root: &Path) -> std::io::Result<()> {
        let path = Self::path_in(root);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut names: Vec<&String> = self.entries.keys().collect();
        names.sort();
        let mut out = String::from("# carpeta\ticono\tcolor\n");
        for name in names {
            let style = &self.entries[name];
            out.push_str(&format!("{}\t{}\t{}\n", name, style.icon, style.color));
        }
        fs::write(path, out)
    }

    pub fn get(&self, folder: &str) -> FolderStyle {
        self.entries.get(folder).cloned().unwrap_or_default()
    }

    /// Style of a notebook at any depth: its own, or the one of the nearest
    /// notebook above it that has one. Colouring `Work` colours what hangs
    /// from it, and a notebook inside can still stand out with its own.
    pub fn inherited(&self, rel: &str) -> FolderStyle {
        let mut at = rel;
        loop {
            if let Some(style) = self.entries.get(at) {
                return style.clone();
            }
            match at.rsplit_once('/') {
                Some((parent, _)) => at = parent,
                None => return FolderStyle::default(),
            }
        }
    }

    pub fn set(&mut self, folder: &str, style: FolderStyle) {
        self.entries.insert(folder.to_string(), style);
    }

    /// Go back to the style of the notebook above, or to the plain one.
    pub fn unset(&mut self, folder: &str) {
        self.entries.remove(folder);
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// A search hit inside the vault.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub path: PathBuf,
    pub rel: String,
    /// 1-based line number.
    pub line: usize,
    pub text: String,
}

/// The whole vault index.
#[derive(Debug, Default)]
pub struct Vault {
    pub root: PathBuf,
    pub notes: Vec<Note>,
    pub styles: FolderStyles,
    /// Every folder under the root, relative and with `/`, whether it holds
    /// notes or not: a notebook that was just created is still a notebook.
    pub dirs: Vec<String>,
}

/// Folders never walked into: app metadata and version control.
fn is_skipped_dir(name: &str) -> bool {
    name.starts_with('.') || name == "node_modules"
}

fn is_markdown(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(str::to_lowercase)
            .as_deref(),
        Some("md") | Some("markdown")
    )
}

/// Character offsets where each line starts, used to turn a link offset into a
/// line number without rescanning the text once per link.
fn line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (i, c) in text.chars().enumerate() {
        if c == '\n' {
            starts.push(i + 1);
        }
    }
    starts
}

/// 1-based line number for a character offset.
fn line_of(starts: &[usize], offset: usize) -> usize {
    match starts.binary_search(&offset) {
        Ok(i) => i + 1,
        Err(i) => i,
    }
}

/// `title:` out of a leading YAML frontmatter block, if there is one.
pub fn frontmatter_title(text: &str) -> Option<String> {
    let mut lines = text.lines();
    if lines.next()?.trim_end() != "---" {
        return None;
    }
    for line in lines {
        let trimmed = line.trim_end();
        if trimmed == "---" || trimmed == "..." {
            return None;
        }
        if let Some(rest) = trimmed.strip_prefix("title:") {
            let value = rest.trim().trim_matches('"').trim_matches('\'').trim();
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

/// Find every `[[wikilink]]` in `text`, skipping fenced and inline code.
///
/// Offsets are in characters so they can be fed straight to GtkTextBuffer.
pub fn parse_wikilinks(text: &str) -> Vec<WikiLink> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut at_line_start = true;
    let mut in_fence = false;
    let mut in_inline_code = false;

    while i < chars.len() {
        let c = chars[i];

        if c == '\n' {
            at_line_start = true;
            in_inline_code = false;
            i += 1;
            continue;
        }

        if at_line_start {
            let mut j = i;
            while j < chars.len() && (chars[j] == ' ' || chars[j] == '\t') {
                j += 1;
            }
            if j + 2 < chars.len() && chars[j] == '`' && chars[j + 1] == '`' && chars[j + 2] == '`'
            {
                in_fence = !in_fence;
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                continue;
            }
        }

        if c != ' ' && c != '\t' {
            at_line_start = false;
        }

        if in_fence {
            i += 1;
            continue;
        }

        if c == '`' {
            in_inline_code = !in_inline_code;
            i += 1;
            continue;
        }

        if in_inline_code {
            i += 1;
            continue;
        }

        if c == '[' && i + 1 < chars.len() && chars[i + 1] == '[' {
            let mut j = i + 2;
            let mut close = None;
            while j + 1 < chars.len() && chars[j] != '\n' {
                if chars[j] == ']' && chars[j + 1] == ']' {
                    close = Some(j);
                    break;
                }
                j += 1;
            }
            if let Some(end_idx) = close {
                let inner: String = chars[i + 2..end_idx].iter().collect();
                let (link_part, alias) = match inner.split_once('|') {
                    Some((l, a)) => (l.to_string(), Some(a.trim().to_string())),
                    None => (inner.clone(), None),
                };
                let (target, heading) = match link_part.split_once('#') {
                    Some((t, h)) => (t.trim().to_string(), Some(h.trim().to_string())),
                    None => (link_part.trim().to_string(), None),
                };
                if !target.is_empty() {
                    out.push(WikiLink {
                        target,
                        alias: alias.filter(|a| !a.is_empty()),
                        heading: heading.filter(|h| !h.is_empty()),
                        start: i,
                        end: end_idx + 2,
                    });
                }
                i = end_idx + 2;
                continue;
            }
        }

        i += 1;
    }

    out
}

/// Turn a free text name into a safe file name inside the vault: no path
/// separators, never empty.
fn sanitise_name(name: &str) -> String {
    let clean: String = name
        .trim()
        .chars()
        .map(|c| if c == '/' || c == '\\' { '-' } else { c })
        .collect();
    let clean = clean.trim_matches('.').trim().to_string();
    if clean.is_empty() {
        "Untitled".to_string()
    } else {
        clean
    }
}

/// Normalised key used to match a link target against a note.
fn norm(value: &str) -> String {
    value
        .trim()
        .trim_start_matches("./")
        .trim_end_matches(".md")
        .trim_end_matches(".markdown")
        .replace('\\', "/")
        .to_lowercase()
}

impl Vault {
    /// Walk `root` and index every Markdown file under it.
    pub fn scan(root: impl AsRef<Path>) -> std::io::Result<Vault> {
        let root = root.as_ref().to_path_buf();
        let mut notes = Vec::new();
        let mut dirs = Vec::new();
        let mut stack = vec![root.clone()];

        while let Some(dir) = stack.pop() {
            let entries = match fs::read_dir(&dir) {
                Ok(entries) => entries,
                Err(_) => continue,
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().to_string();
                if path.is_dir() {
                    if !is_skipped_dir(&name) {
                        if let Ok(rel) = path.strip_prefix(&root) {
                            dirs.push(rel.to_string_lossy().replace('\\', "/"));
                        }
                        stack.push(path);
                    }
                } else if is_markdown(&path) && !name.starts_with('.') {
                    if let Some(note) = Self::read_note(&root, &path) {
                        notes.push(note);
                    }
                }
            }
        }

        notes.sort_by_key(|n| n.rel.to_lowercase());
        dirs.sort_by_key(|d| d.to_lowercase());
        let styles = FolderStyles::load(&root);
        Ok(Vault {
            root,
            notes,
            styles,
            dirs,
        })
    }

    fn read_note(root: &Path, path: &Path) -> Option<Note> {
        let text = fs::read_to_string(path).ok()?;
        let rel_path = path.strip_prefix(root).unwrap_or(path);
        let rel = rel_path
            .with_extension("")
            .to_string_lossy()
            .replace('\\', "/");
        let stem = path.file_stem()?.to_string_lossy().to_string();
        let starts = line_starts(&text);
        let links = parse_wikilinks(&text)
            .into_iter()
            .map(|link| {
                let line = line_of(&starts, link.start);
                let context = text
                    .lines()
                    .nth(line.saturating_sub(1))
                    .unwrap_or("")
                    .trim()
                    .to_string();
                LinkRef {
                    target: link.target,
                    line,
                    context,
                }
            })
            .collect();

        let modified = fs::metadata(path)
            .and_then(|m| m.modified())
            .unwrap_or(UNIX_EPOCH);

        let title = frontmatter_title(&text);
        let preview = preview::markup(&text, title.as_deref().unwrap_or(&stem));
        Some(Note {
            path: path.to_path_buf(),
            rel,
            stem,
            title,
            links,
            modified,
            counts: tree::count(&text),
            preview,
            text: text.to_lowercase().into(),
        })
    }

    /// Give a color to each notebook at the top that has none: the one of
    /// `palette` used the least so far. It is written down, so that it stays
    /// when other notebooks come and go and is the same on every machine. The
    /// ones inside take it from the one above, as always.
    pub fn give_colors(&mut self, palette: &[&str]) {
        let plain = FolderStyle::default().color;
        let mut tops: Vec<&String> = self.dirs.iter().filter(|d| !d.contains('/')).collect();
        tops.sort();
        let (given, without): (Vec<&String>, Vec<&String>) = tops
            .into_iter()
            .partition(|d| self.styles.get(d).color != plain);
        let mut times: Vec<usize> = palette
            .iter()
            .map(|c| {
                let same = |d: &&&String| self.styles.get(d).color.eq_ignore_ascii_case(c);
                given.iter().filter(same).count()
            })
            .collect();
        if without.is_empty() || palette.is_empty() {
            return;
        }
        for dir in without {
            // `min_by_key` takes the first of the ones that are equal.
            let at = (0..palette.len()).min_by_key(|i| times[*i]).unwrap_or(0);
            times[at] += 1;
            let mut style = self.styles.get(dir);
            style.color = palette[at].to_string();
            self.styles.set(dir, style);
        }
        // A vault that cannot be written has them all the same while open.
        if let Err(e) = self.styles.save(&self.root) {
            eprintln!("scribe: the colors of the notebooks could not be saved: {e}");
        }
    }

    /// Top level folders that hold notes, sorted. `Inbox` and `Journal` are
    /// in here like any other: the sidebar lists them in the same place as
    /// the rest and styles them the same way, so leaving them out would mean
    /// the two folders a vault always has are the two that cannot have a
    /// colour (#282).
    pub fn folders(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .notes
            .iter()
            .map(|n| n.folder().to_string())
            .filter(|f| !f.is_empty())
            .collect();
        names.sort_by_key(|f| f.to_lowercase());
        names.dedup();
        names
    }

    /// Notes directly inside a top level folder. The empty name means the
    /// vault root.
    pub fn notes_in_folder(&self, folder: &str) -> Vec<&Note> {
        self.notes.iter().filter(|n| n.folder() == folder).collect()
    }

    /// Most recently modified notes first.
    pub fn recent(&self, limit: usize) -> Vec<&Note> {
        let mut notes: Vec<&Note> = self.notes.iter().collect();
        notes.sort_by(|a, b| {
            b.modified
                .cmp(&a.modified)
                .then_with(|| a.rel.to_lowercase().cmp(&b.rel.to_lowercase()))
        });
        notes.truncate(limit);
        notes
    }

    /// Relative name of the daily note for a `YYYY-MM-DD` stamp.
    pub fn daily_rel(stamp: &str) -> String {
        format!("{DAILY}/{stamp}")
    }

    /// Open today's note, creating it with a heading when it is the first
    /// time. `stamp` is injected so this can be tested without a clock.
    pub fn open_or_create_daily(&self, stamp: &str) -> std::io::Result<PathBuf> {
        let rel = Self::daily_rel(stamp);
        if let Some(note) = self.resolve(&rel) {
            return Ok(note.path.clone());
        }
        let path = self.root.join(format!("{rel}.md"));
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        if !path.exists() {
            fs::write(&path, format!("# {stamp}\n\n"))?;
        }
        Ok(path)
    }

    /// Create a note inside a top level folder, creating the folder if needed.
    /// An empty folder name means the vault root.
    pub fn create_note_in(&self, folder: &str, name: &str) -> std::io::Result<PathBuf> {
        let clean = sanitise_name(name);
        let dir = if folder.trim().is_empty() {
            self.root.clone()
        } else {
            self.root.join(sanitise_name(folder))
        };
        fs::create_dir_all(&dir)?;
        let mut path = dir.join(format!("{clean}.md"));
        let mut n = 1;
        while path.exists() {
            n += 1;
            path = dir.join(format!("{clean} {n}.md"));
        }
        fs::write(&path, format!("# {clean}\n\n"))?;
        Ok(path)
    }

    /// Create a quick capture in the inbox folder.
    pub fn create_in_inbox(&self, name: &str) -> std::io::Result<PathBuf> {
        self.create_note_in(INBOX, name)
    }

    /// Resolve a link target to a note, Obsidian style: exact relative path
    /// first, then a path suffix, then the bare file name. Ties go to the
    /// shortest path so that `[[index]]` prefers `index.md` over
    /// `deep/folder/index.md`.
    pub fn resolve(&self, target: &str) -> Option<&Note> {
        let key = norm(target);
        if key.is_empty() {
            return None;
        }

        let mut best: Option<&Note> = None;
        let mut best_rank = u8::MAX;

        for note in &self.notes {
            let rel = norm(&note.rel);
            let stem = norm(&note.stem);
            let rank = if rel == key {
                0
            } else if rel.ends_with(&format!("/{key}")) {
                1
            } else if stem == key {
                2
            } else {
                continue;
            };

            let better = match best {
                None => true,
                Some(current) => {
                    rank < best_rank
                        || (rank == best_rank
                            && (note.rel.len(), note.rel.as_str())
                                < (current.rel.len(), current.rel.as_str()))
                }
            };
            if better {
                best = Some(note);
                best_rank = rank;
            }
        }

        best
    }

    /// The note that lives at this path, if it belongs to the vault. Used to
    /// know whether the document being edited is a note of this vault, and
    /// which one, so its backlinks can be looked up.
    pub fn note_at(&self, path: &Path) -> Option<&Note> {
        if let Some(note) = self.notes.iter().find(|n| n.path == path) {
            return Some(note);
        }
        // The same file can be reached by more than one path: a symlink, a
        // `..` in the middle. Canonicalising settles it, but only once the
        // path is known to be inside the vault, so looking at a document from
        // somewhere else does not hit the disk once per note.
        let canon = fs::canonicalize(path).ok()?;
        let root = fs::canonicalize(&self.root).ok()?;
        if !canon.starts_with(&root) {
            return None;
        }
        self.notes
            .iter()
            .find(|n| fs::canonicalize(&n.path).ok().as_deref() == Some(canon.as_path()))
    }

    /// Re-read one note from disk, so what it links to is up to date without
    /// walking the whole vault again. Adds it if it is new, drops it if it is
    /// gone, and reports whether anything changed.
    pub fn refresh_note(&mut self, path: &Path) -> bool {
        let position = self.notes.iter().position(|n| n.path == path);
        let fresh = if path.starts_with(&self.root) {
            Self::read_note(&self.root, path)
        } else {
            None
        };
        match (position, fresh) {
            (Some(i), Some(note)) => {
                if self.notes[i] == note {
                    return false;
                }
                self.notes[i] = note;
                true
            }
            (Some(i), None) => {
                self.notes.remove(i);
                true
            }
            (None, Some(note)) => {
                self.notes.push(note);
                self.notes.sort_by_key(|n| n.rel.to_lowercase());
                true
            }
            (None, None) => false,
        }
    }

    /// Notes that link to `rel`, with the line and context of each link.
    pub fn backlinks(&self, rel: &str) -> Vec<(&Note, &LinkRef)> {
        let target_rel = norm(rel);
        let mut out = Vec::new();
        for note in &self.notes {
            if norm(&note.rel) == target_rel {
                continue;
            }
            for link in &note.links {
                if self
                    .resolve(&link.target)
                    .map(|n| norm(&n.rel) == target_rel)
                    .unwrap_or(false)
                {
                    out.push((note, link));
                }
            }
        }
        out
    }

    /// Links whose target is not a note, each with the note it was written
    /// in (#284).
    ///
    /// The note comes along because listing a broken link without saying
    /// where it is leaves the reader to grep for it.
    pub fn unresolved_links(&self) -> Vec<(&Note, &LinkRef)> {
        self.notes
            .iter()
            .flat_map(|n| n.links.iter().map(move |l| (n, l)))
            .filter(|(_, l)| self.resolve(&l.target).is_none())
            .collect()
    }

    /// The same, grouped by the note that is missing (#284).
    ///
    /// Grouping is not cosmetic: one missing note can be linked from a dozen
    /// places, and creating it once mends all of them. A flat list would
    /// offer to create it a dozen times.
    ///
    /// Targets that differ only in case or in surrounding spaces are the same
    /// missing note, because that is how `resolve` reads them; the spelling
    /// kept is the first one found, so the report says what is actually
    /// written in the vault. Ordered by target so that the list does not
    /// shuffle between runs.
    pub fn unresolved_by_target(&self) -> Vec<Roto<'_>> {
        // La clave de agrupación va aparte de lo que se enseña: se agrupa por
        // el destino normalizado, pero se escribe el que está en la nota.
        let mut grupos: Vec<(String, Roto<'_>)> = Vec::new();
        for (note, link) in self.unresolved_links() {
            let clave = norm(&link.target);
            match grupos.iter_mut().find(|(k, _)| *k == clave) {
                Some((_, (_, apariciones))) => apariciones.push((note, link)),
                None => grupos.push((clave, (link.target.clone(), vec![(note, link)]))),
            }
        }
        grupos.sort_by(|a, b| a.0.cmp(&b.0));
        grupos.into_iter().map(|(_, roto)| roto).collect()
    }

    /// Plain case-insensitive full text search across the vault.
    pub fn search(&self, query: &str, limit: usize) -> Vec<Hit> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return Vec::new();
        }
        let mut hits = Vec::new();
        for note in &self.notes {
            let Ok(text) = fs::read_to_string(&note.path) else {
                continue;
            };
            for (idx, line) in text.lines().enumerate() {
                if line.to_lowercase().contains(&needle) {
                    hits.push(Hit {
                        path: note.path.clone(),
                        rel: note.rel.clone(),
                        line: idx + 1,
                        text: line.trim().to_string(),
                    });
                    if hits.len() >= limit {
                        return hits;
                    }
                }
            }
        }
        hits
    }

    /// Notes whose name or path matches `query`, for the sidebar filter.
    pub fn filter(&self, query: &str) -> Vec<&Note> {
        let needle = query.trim().to_lowercase();
        self.notes
            .iter()
            .filter(|n| {
                needle.is_empty()
                    || n.rel.to_lowercase().contains(&needle)
                    || n.display_name().to_lowercase().contains(&needle)
            })
            .collect()
    }

    /// Count of links per note, handy for a quick vault summary.
    pub fn link_counts(&self) -> HashMap<String, usize> {
        self.notes
            .iter()
            .map(|n| (n.rel.clone(), n.links.len()))
            .collect()
    }

    /// Path a new note with this name would get, inside the vault root.
    pub fn path_for_new_note(&self, name: &str) -> PathBuf {
        self.root.join(format!("{}.md", sanitise_name(name)))
    }

    /// Follow a link target: return the note it points at, or create that note
    /// when the link is broken. This is what a click on a red wikilink does.
    pub fn open_or_create(&self, target: &str) -> std::io::Result<PathBuf> {
        match self.resolve(target) {
            Some(note) => Ok(note.path.clone()),
            None => self.create_note(target),
        }
    }

    /// Create an empty note on disk and return its path. Existing files are
    /// never overwritten: a numeric suffix is added instead.
    pub fn create_note(&self, name: &str) -> std::io::Result<PathBuf> {
        let mut path = self.path_for_new_note(name);
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let mut n = 1;
        while path.exists() {
            n += 1;
            path = self.root.join(format!("{stem} {n}.md"));
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&path, format!("# {stem}\n\n"))?;
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "scribe-vault-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(dir: &Path, rel: &str, body: &str) {
        let path = dir.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }

    #[test]
    fn un_estilo_de_carpeta_con_valores_raros_cae_al_de_por_defecto() {
        let dir = temp_dir("estilos-malos");
        write(&dir, "index.md", "# Index\n");
        let styles_path = FolderStyles::path_in(&dir);
        fs::create_dir_all(styles_path.parent().unwrap()).unwrap();
        // El fichero lo escribe otra aplicación: un color que en realidad es
        // CSS, y un icono con una ruta dentro.
        fs::write(
            &styles_path,
            "projects\tfolder-documents-symbolic\t#3584e4\n\
             raro\t../../etc/passwd\tred; background: url(evil)\n",
        )
        .unwrap();

        let vault = Vault::scan(&dir).unwrap();
        let bueno = vault.styles.get("projects");
        assert_eq!(bueno.icon, "folder-documents-symbolic");
        assert_eq!(bueno.color, "#3584e4");

        let malo = vault.styles.get("raro");
        let defecto = FolderStyle::default();
        assert_eq!(malo.icon, defecto.icon, "un icono con ruta no se usa");
        assert_eq!(
            malo.color, defecto.color,
            "un color que es una declaración CSS no se usa"
        );

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn los_colores_validos_son_solo_rgb_y_rrggbb() {
        assert!(valid_color("#fff"));
        assert!(valid_color("#3584E4"));
        assert!(!valid_color("3584e4"), "sin almohadilla no vale");
        assert!(!valid_color("#35"), "longitud rara");
        assert!(!valid_color("#zzzzzz"), "no es hexadecimal");
        assert!(!valid_color("red"), "los nombres CSS no se aceptan");
        assert!(!valid_color("#fff; background: red"));
    }

    #[test]
    fn note_at_encuentra_la_nota_de_un_fichero_del_vault_y_no_la_de_fuera() {
        let dir = temp_dir("note-at");
        write(&dir, "index.md", "# Index\n");
        write(&dir, "projects/plan.md", "# Plan\n");
        let vault = Vault::scan(&dir).unwrap();

        assert_eq!(
            vault.note_at(&dir.join("projects/plan.md")).map(|n| &n.rel),
            Some(&"projects/plan".to_string())
        );
        // Un fichero de fuera no es una nota de este vault, aunque exista.
        let fuera = temp_dir("note-at-fuera");
        write(&fuera, "otra.md", "# Otra\n");
        assert!(vault.note_at(&fuera.join("otra.md")).is_none());
        assert!(vault.note_at(&dir.join("no-existe.md")).is_none());

        fs::remove_dir_all(&dir).ok();
        fs::remove_dir_all(&fuera).ok();
    }

    #[test]
    fn note_at_resuelve_el_mismo_fichero_escrito_con_un_rodeo() {
        let dir = temp_dir("note-at-rodeo");
        write(&dir, "projects/plan.md", "# Plan\n");
        let vault = Vault::scan(&dir).unwrap();

        // La misma nota, nombrada dando un rodeo por el padre. Sin
        // canonicalizar, la comparación de rutas diría que no es ninguna.
        let rodeo = dir.join("projects/../projects/plan.md");
        assert_eq!(
            vault.note_at(&rodeo).map(|n| &n.rel),
            Some(&"projects/plan".to_string())
        );

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn refresh_note_actualiza_los_enlaces_de_una_nota_sin_releer_el_vault() {
        let dir = temp_dir("refresh-note");
        write(&dir, "index.md", "# Index\n");
        write(&dir, "notes.md", "# Notes\n");
        let mut vault = Vault::scan(&dir).unwrap();
        assert!(vault.backlinks("notes").is_empty());

        // Se enlaza desde el índice: hasta que no se relee, el vault sigue
        // creyendo que nadie apunta a «notes».
        write(&dir, "index.md", "# Index\n\nGoes to [[notes]].\n");
        assert!(vault.backlinks("notes").is_empty());

        assert!(vault.refresh_note(&dir.join("index.md")));
        let refs = vault.backlinks("notes");
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].0.rel, "index");
        assert_eq!(refs[0].1.line, 3);
        // Releer sin cambios no miente diciendo que cambió algo.
        assert!(!vault.refresh_note(&dir.join("index.md")));

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn refresh_note_anade_la_nota_nueva_y_quita_la_que_ya_no_esta() {
        let dir = temp_dir("refresh-note-alta-baja");
        write(&dir, "index.md", "# Index\n");
        let mut vault = Vault::scan(&dir).unwrap();
        assert_eq!(vault.notes.len(), 1);

        write(&dir, "nueva.md", "# Nueva\n");
        assert!(vault.refresh_note(&dir.join("nueva.md")));
        assert_eq!(vault.notes.len(), 2);
        assert!(vault.resolve("nueva").is_some());

        fs::remove_file(dir.join("nueva.md")).unwrap();
        assert!(vault.refresh_note(&dir.join("nueva.md")));
        assert_eq!(vault.notes.len(), 1);
        assert!(vault.resolve("nueva").is_none());

        // Un fichero de fuera del vault no entra por esta puerta.
        let fuera = temp_dir("refresh-note-fuera");
        write(&fuera, "ajena.md", "# Ajena\n");
        assert!(!vault.refresh_note(&fuera.join("ajena.md")));
        assert_eq!(vault.notes.len(), 1);

        fs::remove_dir_all(&dir).ok();
        fs::remove_dir_all(&fuera).ok();
    }

    #[test]
    fn un_wikilink_simple_se_parsea_con_offsets_de_caracteres() {
        let links = parse_wikilinks("hola [[nota]] final");
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].target, "nota");
        assert_eq!(links[0].start, 5);
        assert_eq!(links[0].end, 13);
        assert_eq!(links[0].label(), "nota");
    }

    #[test]
    fn los_offsets_cuentan_caracteres_no_bytes() {
        // "ñ" occupies two bytes: a byte offset would be off by one here.
        let links = parse_wikilinks("ñ [[nota]]");
        assert_eq!(links[0].start, 2);
        let text = "ñ [[nota]]";
        let chars: Vec<char> = text.chars().collect();
        let slice: String = chars[links[0].start..links[0].end].iter().collect();
        assert_eq!(slice, "[[nota]]");
    }

    #[test]
    fn alias_y_heading_se_separan_del_destino() {
        let links = parse_wikilinks("[[carpeta/nota#Seccion|texto visible]]");
        assert_eq!(links[0].target, "carpeta/nota");
        assert_eq!(links[0].heading.as_deref(), Some("Seccion"));
        assert_eq!(links[0].alias.as_deref(), Some("texto visible"));
        assert_eq!(links[0].label(), "texto visible");
    }

    #[test]
    fn el_codigo_no_produce_wikilinks() {
        let text = "antes `[[inline]]` medio\n```\n[[en bloque]]\n```\ndespues [[real]]";
        let links = parse_wikilinks(text);
        assert_eq!(links.len(), 1, "solo el de fuera de codigo: {links:?}");
        assert_eq!(links[0].target, "real");
    }

    #[test]
    fn un_corchete_sin_cerrar_no_rompe_el_parser() {
        let links = parse_wikilinks("[[sin cerrar\nsiguiente [[bien]]");
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].target, "bien");
    }

    #[test]
    fn el_titulo_sale_del_frontmatter_cuando_existe() {
        assert_eq!(
            frontmatter_title("---\ntitle: Mi nota\ntags: [a]\n---\ncuerpo"),
            Some("Mi nota".to_string())
        );
        assert_eq!(frontmatter_title("# Sin frontmatter"), None);
        assert_eq!(frontmatter_title("---\ntags: [a]\n---\n"), None);
    }

    #[test]
    fn el_escaneo_ignora_carpetas_ocultas_y_ordena_las_notas() {
        let dir = temp_dir("scan");
        write(&dir, "b.md", "b");
        write(&dir, "a.md", "a");
        write(&dir, "sub/c.md", "c");
        write(&dir, ".obsidian/plugin.md", "no");
        write(&dir, "nota.txt", "no");

        let vault = Vault::scan(&dir).unwrap();
        let rels: Vec<&str> = vault.notes.iter().map(|n| n.rel.as_str()).collect();
        assert_eq!(rels, vec!["a", "b", "sub/c"]);

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn resolve_prefiere_ruta_exacta_y_luego_la_mas_corta() {
        let dir = temp_dir("resolve");
        write(&dir, "index.md", "raiz");
        write(&dir, "deep/folder/index.md", "hondo");
        write(&dir, "proyectos/casa.md", "casa");

        let vault = Vault::scan(&dir).unwrap();
        assert_eq!(vault.resolve("index").unwrap().rel, "index");
        assert_eq!(
            vault.resolve("deep/folder/index").unwrap().rel,
            "deep/folder/index"
        );
        assert_eq!(
            vault.resolve("folder/index").unwrap().rel,
            "deep/folder/index"
        );
        assert_eq!(vault.resolve("CASA").unwrap().rel, "proyectos/casa");
        assert_eq!(vault.resolve("casa.md").unwrap().rel, "proyectos/casa");
        assert!(vault.resolve("no existe").is_none());

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn los_backlinks_traen_la_nota_la_linea_y_el_contexto() {
        let dir = temp_dir("backlinks");
        write(&dir, "destino.md", "# Destino\n");
        write(&dir, "origen.md", "intro\nmira [[destino]] aqui\n");
        write(&dir, "otra.md", "sin enlaces\n");
        write(&dir, "auto.md", "yo mismo [[auto]]\n");

        let vault = Vault::scan(&dir).unwrap();
        let back = vault.backlinks("destino");
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].0.rel, "origen");
        assert_eq!(back[0].1.line, 2);
        assert_eq!(back[0].1.context, "mira [[destino]] aqui");

        // A note never backlinks to itself.
        assert!(vault.backlinks("auto").is_empty());

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn los_enlaces_rotos_se_listan_como_no_resueltos() {
        let dir = temp_dir("unresolved");
        write(&dir, "a.md", "[[existe]] y [[fantasma]]\n");
        write(&dir, "existe.md", "ok\n");

        let vault = Vault::scan(&dir).unwrap();
        let pending: Vec<&str> = vault
            .unresolved_links()
            .iter()
            .map(|(_, l)| l.target.as_str())
            .collect();
        assert_eq!(pending, vec!["fantasma"]);

        // Y con la nota en la que está escrito: un informe que dice que algo
        // está roto sin decir dónde deja al lector buscándolo a mano (#284).
        let (note, link) = vault.unresolved_links()[0];
        assert_eq!(note.rel, "a");
        assert_eq!(link.line, 1);

        fs::remove_dir_all(&dir).unwrap();
    }

    // #284: una nota que falta enlazada desde varios sitios es UN problema,
    // no varios, porque se arregla creándola una vez.
    #[test]
    fn los_enlaces_rotos_se_agrupan_por_la_nota_que_falta() {
        let dir = temp_dir("unresolved-grouped");
        write(&dir, "a.md", "[[fantasma]]\n");
        write(&dir, "b.md", "otra cosa\n\n[[Fantasma]] y [[limbo]]\n");

        let vault = Vault::scan(&dir).unwrap();
        let grupos = vault.unresolved_by_target();
        let destinos: Vec<&str> = grupos.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(
            destinos,
            vec!["fantasma", "limbo"],
            "ordenados y sin repetir"
        );

        let (_, apariciones) = &grupos[0];
        assert_eq!(
            apariciones.len(),
            2,
            "«fantasma» y «Fantasma» son la misma nota que falta, porque así \
             los lee resolve"
        );
        let sitios: Vec<(&str, usize)> = apariciones
            .iter()
            .map(|(n, l)| (n.rel.as_str(), l.line))
            .collect();
        assert_eq!(
            sitios,
            vec![("a", 1), ("b", 3)],
            "cada aparición dice su nota y su línea, que es lo que hace falta \
             para ir a corregir la errata"
        );

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn la_busqueda_es_insensible_a_mayusculas_y_devuelve_linea() {
        let dir = temp_dir("search");
        write(&dir, "uno.md", "primera\nHola Mundo\n");
        write(&dir, "dos.md", "nada\n");

        let vault = Vault::scan(&dir).unwrap();
        let hits = vault.search("hola", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].rel, "uno");
        assert_eq!(hits[0].line, 2);
        assert_eq!(hits[0].text, "Hola Mundo");
        assert!(vault.search("   ", 10).is_empty());

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn el_filtro_del_sidebar_mira_ruta_y_nombre_mostrado() {
        let dir = temp_dir("filter");
        write(&dir, "proyectos/casa.md", "---\ntitle: Reforma\n---\n");
        write(&dir, "diario.md", "hoy\n");

        let vault = Vault::scan(&dir).unwrap();
        assert_eq!(vault.filter("proy").len(), 1);
        assert_eq!(vault.filter("reforma")[0].rel, "proyectos/casa");
        assert_eq!(vault.filter("").len(), 2);

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn la_fecha_civil_se_calcula_sin_dependencias() {
        assert_eq!(civil_from_unix(0), (1970, 1, 1));
        assert_eq!(civil_from_unix(1_766_000_000), (2025, 12, 17));
        // A leap day, the classic off by one.
        assert_eq!(civil_from_unix(1_709_164_800), (2024, 2, 29));
        // Before the epoch, where naive division breaks.
        assert_eq!(civil_from_unix(-1), (1969, 12, 31));
    }

    #[test]
    fn el_sello_de_hoy_tiene_formato_de_nota_diaria() {
        let stamp = today_stamp();
        assert_eq!(stamp.len(), 10, "{stamp}");
        let parts: Vec<&str> = stamp.split('-').collect();
        assert_eq!(parts.len(), 3);
        assert!(parts[0].parse::<u32>().unwrap() >= 2026);
        assert_eq!(Vault::daily_rel(&stamp), format!("{DAILY}/{stamp}"));
    }

    #[test]
    fn las_carpetas_son_todas_las_que_tienen_notas_incluidas_las_fijas() {
        let dir = temp_dir("folders");
        write(&dir, "raiz.md", "a");
        write(&dir, "proyectos/uno.md", "b");
        write(&dir, "Proyectos/dos.md", "b2");
        write(&dir, "recetas/tres.md", "c");
        write(&dir, &format!("{DAILY}/2026-12-18.md"), "d");
        write(&dir, &format!("{INBOX}/captura.md"), "e");

        let vault = Vault::scan(&dir).unwrap();
        // On Linux "Proyectos" and "proyectos" are two different folders on
        // disk, so both are listed. Sorting is case insensitive so they end up
        // next to each other instead of split by the uppercase block.
        // Journal e Inbox salen como una carpeta más: la barra lateral las
        // lista en el mismo sitio que el resto y les pone el mismo estilo.
        assert_eq!(
            vault.folders(),
            vec!["Inbox", "Journal", "Proyectos", "proyectos", "recetas"]
        );
        // Repeated notes in one folder never duplicate the folder entry.
        assert_eq!(
            vault.folders().iter().filter(|f| *f == "recetas").count(),
            1
        );

        // A note at the root reports an empty folder.
        assert_eq!(vault.resolve("raiz").unwrap().folder(), "");
        assert_eq!(vault.notes_in_folder("").len(), 1);
        assert_eq!(vault.notes_in_folder("recetas").len(), 1);
        assert_eq!(vault.notes_in_folder(DAILY).len(), 1);
        assert_eq!(vault.notes_in_folder(INBOX).len(), 1);

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn recientes_ordena_por_fecha_de_modificacion() {
        let dir = temp_dir("recent");
        write(&dir, "vieja.md", "v");
        write(&dir, "media.md", "m");
        write(&dir, "nueva.md", "n");
        // Touch them in a known order, with a gap the filesystem can tell apart.
        for (name, secs) in [("vieja", 0u64), ("media", 2), ("nueva", 4)] {
            let path = dir.join(format!("{name}.md"));
            let when = std::time::SystemTime::now() - std::time::Duration::from_secs(10 - secs);
            let file = fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(when).unwrap();
        }

        let vault = Vault::scan(&dir).unwrap();
        let order: Vec<&str> = vault.recent(10).iter().map(|n| n.stem.as_str()).collect();
        assert_eq!(order, vec!["nueva", "media", "vieja"]);
        assert_eq!(vault.recent(2).len(), 2);

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn la_nota_de_hoy_se_crea_una_vez_y_luego_se_reutiliza() {
        let dir = temp_dir("daily");
        let vault = Vault::scan(&dir).unwrap();

        let first = vault.open_or_create_daily("2026-12-18").unwrap();
        assert_eq!(first, dir.join(DAILY).join("2026-12-18.md"));
        assert!(fs::read_to_string(&first)
            .unwrap()
            .starts_with("# 2026-12-18"));

        // Write something and make sure a second call does not wipe it.
        fs::write(&first, "# 2026-12-18\n\ncontenido del dia\n").unwrap();
        let vault = Vault::scan(&dir).unwrap();
        let again = vault.open_or_create_daily("2026-12-18").unwrap();
        assert_eq!(again, first);
        assert!(fs::read_to_string(&first)
            .unwrap()
            .contains("contenido del dia"));

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn la_bandeja_de_entrada_crea_la_carpeta_al_vuelo() {
        let dir = temp_dir("inbox");
        let vault = Vault::scan(&dir).unwrap();

        let first = vault.create_in_inbox("Idea suelta").unwrap();
        assert_eq!(first.parent().unwrap(), dir.join(INBOX));
        let second = vault.create_in_inbox("Idea suelta").unwrap();
        assert_eq!(second.file_name().unwrap(), "Idea suelta 2.md");

        let vault = Vault::scan(&dir).unwrap();
        assert_eq!(vault.notes_in_folder(INBOX).len(), 2);

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn crear_dentro_de_una_carpeta_no_escapa_del_vault() {
        let dir = temp_dir("create-in");
        let vault = Vault::scan(&dir).unwrap();

        let inside = vault.create_note_in("proyectos", "Plan").unwrap();
        assert_eq!(inside, dir.join("proyectos").join("Plan.md"));

        // An empty folder means the root.
        let root_note = vault.create_note_in("", "Suelta").unwrap();
        assert_eq!(root_note.parent().unwrap(), dir);

        // Traversal in either argument stays inside the vault.
        let escaped = vault.create_note_in("../fuera", "../mala").unwrap();
        assert!(escaped.starts_with(&dir), "{}", escaped.display());
        assert_eq!(escaped.parent().unwrap().parent().unwrap(), dir);

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn each_notebook_gets_a_color_of_its_own_and_keeps_it() {
        let dir = temp_dir("colors");
        for name in ["Casa", "Trabajo/Cliente", "Viajes"] {
            fs::create_dir_all(dir.join(name)).unwrap();
        }
        let mut styles = FolderStyles::default();
        let mine = FolderStyle {
            icon: "@lucide:plane".to_string(),
            color: "#111111".to_string(),
        };
        styles.set("Viajes", mine.clone());
        styles.save(&dir).unwrap();
        let palette = ["#aa0000", "#00aa00"];
        let open = || {
            let mut vault = Vault::scan(&dir).unwrap();
            vault.give_colors(&palette);
            vault.styles
        };
        let styles = open();
        assert_eq!(styles.get("Casa").color, "#aa0000");
        assert_eq!(styles.get("Trabajo").color, "#00aa00");
        assert_eq!(styles.inherited("Trabajo/Cliente").color, "#00aa00");
        assert_eq!(styles.get("Viajes"), mine, "what was chosen stays");

        // One that comes first by name does not move the others.
        fs::create_dir_all(dir.join("Amigos")).unwrap();
        fs::remove_dir_all(dir.join("Casa")).unwrap();
        let styles = open();
        assert_eq!(styles.get("Amigos").color, "#aa0000", "the one left free");
        assert_eq!(styles.get("Trabajo").color, "#00aa00");

        // With nothing to give, nothing is written.
        let file = FolderStyles::path_in(&dir);
        fs::write(&file, fs::read_to_string(&file).unwrap() + "# mine\n").unwrap();
        open();
        assert!(fs::read_to_string(&file).unwrap().ends_with("# mine\n"));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn los_estilos_de_carpeta_se_guardan_dentro_del_vault_y_se_releen() {
        let dir = temp_dir("styles");
        write(&dir, "proyectos/uno.md", "a");

        let vault = Vault::scan(&dir).unwrap();
        assert!(vault.styles.is_empty());
        // Unknown folders fall back to a sane default instead of failing.
        assert_eq!(vault.styles.get("proyectos"), FolderStyle::default());

        let mut styles = vault.styles.clone();
        styles.set(
            "proyectos",
            FolderStyle {
                icon: "emblem-ok-symbolic".into(),
                color: "#1c71d8".into(),
            },
        );
        styles.save(&dir).unwrap();
        assert!(FolderStyles::path_in(&dir).exists());

        // The style file lives in a hidden folder, so it is never indexed.
        let vault = Vault::scan(&dir).unwrap();
        assert_eq!(vault.notes.len(), 1);
        assert_eq!(vault.styles.get("proyectos").icon, "emblem-ok-symbolic");
        assert_eq!(vault.styles.get("proyectos").color, "#1c71d8");

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn un_fichero_de_estilos_corrupto_no_tumba_el_vault() {
        let dir = temp_dir("styles-bad");
        write(&dir, "nota.md", "a");
        let path = FolderStyles::path_in(&dir);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            "# comentario\nlinea sin tabuladores\nbuena\ticono\t#fff\n\n",
        )
        .unwrap();

        let vault = Vault::scan(&dir).unwrap();
        assert_eq!(vault.styles.get("buena").color, "#fff");
        assert_eq!(
            vault.styles.get("linea sin tabuladores"),
            FolderStyle::default()
        );

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn seguir_un_enlace_roto_crea_la_nota_y_uno_bueno_la_abre() {
        let dir = temp_dir("follow");
        write(&dir, "existe.md", "# Existe\n");
        let vault = Vault::scan(&dir).unwrap();

        // A good link opens the existing file, it never creates a copy.
        let opened = vault.open_or_create("existe").unwrap();
        assert_eq!(opened, dir.join("existe.md"));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);

        // A broken link creates the note the author meant to write.
        let created = vault.open_or_create("fantasma").unwrap();
        assert_eq!(created, dir.join("fantasma.md"));
        assert!(created.exists());

        // And once it exists, following it again reuses it.
        let vault = Vault::scan(&dir).unwrap();
        assert_eq!(vault.open_or_create("fantasma").unwrap(), created);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn crear_una_nota_no_pisa_la_existente() {
        let dir = temp_dir("create");
        let vault = Vault::scan(&dir).unwrap();

        let first = vault.create_note("Nueva").unwrap();
        assert_eq!(first.file_name().unwrap(), "Nueva.md");
        assert!(fs::read_to_string(&first).unwrap().starts_with("# Nueva"));

        let second = vault.create_note("Nueva").unwrap();
        assert_eq!(second.file_name().unwrap(), "Nueva 2.md");
        assert!(first.exists() && second.exists());

        // A slash in the name must not escape the vault root.
        let nested = vault.create_note("../fuera").unwrap();
        assert_eq!(nested.parent().unwrap(), vault.root);

        fs::remove_dir_all(&dir).unwrap();
    }
}
