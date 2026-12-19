//! The indexing layer over a whole vault, end to end: a folder of notes is
//! written to a temporary directory and read back through `Vault::scan`.
//!
//! The prototype ran these against a sample vault committed to its repo. Here
//! the vault is built by the test instead: the notes and the cases they cover
//! are then visible in the same file as the assertions, and nothing on disk
//! can drift away from what the test expects. It also keeps the repository
//! free of a folder that the app would write into the moment it opened it.

#[path = "../src/vault.rs"]
mod vault;

use std::fs;
use std::path::{Path, PathBuf};

use vault::{Vault, DAILY, INBOX};

fn write(root: &Path, rel: &str, body: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().expect("the note has a folder")).expect("create the folder");
    fs::write(path, body).expect("write the note");
}

/// A vault with one of each case the index has to get right: frontmatter
/// titles, an aliased link, a broken link, wikilinks inside code, the two
/// folders that have their own place, and the two hidden folders that must
/// never be walked into.
fn sample() -> (PathBuf, Vault) {
    let root = std::env::temp_dir().join(format!(
        "scribe-vault-index-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after the epoch")
            .as_nanos()
    ));
    fs::create_dir_all(&root).expect("create the vault");

    write(
        &root,
        "index.md",
        "---\ntitle: The vault index\n---\n\n# Index\n\nEverything starts here.\n",
    );
    write(
        &root,
        "journal.md",
        // The link to the index is on line 5 and the panel shows that line.
        "# Journal\n\nWhat I did.\n\nBack to [[index]] when in doubt.\n\nSee [[projects/scribe-vault|the plan]] for backlinks.\n",
    );
    write(
        &root,
        &format!("{DAILY}/2026-12-17.md"),
        "# 2026-12-17\n\nRead [[index]].\n",
    );
    write(
        &root,
        &format!("{INBOX}/loose idea.md"),
        "A thought with no home yet.\n",
    );
    write(
        &root,
        "projects/scribe-vault.md",
        "---\ntitle: The Scribe-vault plan\n---\n\nFrom [[index]] to [[missing-note]].\n\n\
         Inline `[[not a link]]` stays text, and so does the block:\n\n\
         ```\n[[not in a block either]]\n```\n",
    );
    write(
        &root,
        "recipes/bread.md",
        "# Bread\n\nFlour, water, salt.\n",
    );

    // Hidden folders: Obsidian's own and ours, with the folder styles.
    write(&root, ".obsidian/app.json", "{}\n");
    write(
        &root,
        ".scribe-vault/folders.tsv",
        "# folder\ticon\tcolor\nprojects\tapplications-science-symbolic\t#3584e4\nrecipes\tfood\t#33d17a\n",
    );

    let vault = Vault::scan(&root).expect("the sample vault can be scanned");
    (root, vault)
}

#[test]
fn the_whole_vault_is_indexed_and_hidden_folders_are_skipped() {
    let (root, vault) = sample();
    let mut rels: Vec<&str> = vault.notes.iter().map(|n| n.rel.as_str()).collect();
    rels.sort_unstable();
    assert_eq!(
        rels,
        vec![
            "Inbox/loose idea",
            "Journal/2026-12-17",
            "index",
            "journal",
            "projects/scribe-vault",
            "recipes/bread",
        ]
    );
    assert!(vault
        .notes
        .iter()
        .all(|n| !n.rel.contains(".obsidian") && !n.rel.contains(".scribe-vault")));
    fs::remove_dir_all(root).ok();
}

#[test]
fn the_two_fixed_folders_are_listed_like_any_other() {
    let (root, vault) = sample();
    // Inbox and Journal are folders like the rest: the sidebar shows them in
    // the same list and gives them the same icon and colour (#282).
    assert_eq!(vault.folders(), vec![INBOX, DAILY, "projects", "recipes"]);
    assert_eq!(vault.notes_in_folder(DAILY).len(), 1);
    assert_eq!(vault.notes_in_folder(INBOX).len(), 1);

    // Notes at the root belong to the empty folder.
    let mut root_notes: Vec<&str> = vault
        .notes_in_folder("")
        .iter()
        .map(|n| n.rel.as_str())
        .collect();
    root_notes.sort_unstable();
    assert_eq!(root_notes, vec!["index", "journal"]);
    fs::remove_dir_all(root).ok();
}

#[test]
fn folder_styles_are_read_from_the_vault_and_missing_ones_fall_back() {
    let (root, vault) = sample();
    assert_eq!(
        vault.styles.get("projects").icon,
        "applications-science-symbolic"
    );
    assert_eq!(vault.styles.get("projects").color, "#3584e4");
    assert_eq!(vault.styles.get("recipes").color, "#33d17a");
    assert_eq!(vault.styles.get("no-style-here").icon, "folder-symbolic");
    fs::remove_dir_all(root).ok();
}

#[test]
fn recents_returns_notes_and_honours_the_limit() {
    let (root, vault) = sample();
    assert_eq!(vault.recent(3).len(), 3);
    assert_eq!(vault.recent(100).len(), vault.notes.len());
    fs::remove_dir_all(root).ok();
}

#[test]
fn the_frontmatter_title_wins_over_the_file_name() {
    let (root, vault) = sample();
    assert_eq!(
        vault
            .resolve("index")
            .expect("index resolves")
            .display_name(),
        "The vault index"
    );
    assert_eq!(
        vault
            .resolve("projects/scribe-vault")
            .expect("the plan resolves")
            .display_name(),
        "The Scribe-vault plan"
    );
    fs::remove_dir_all(root).ok();
}

#[test]
fn a_note_knows_which_notes_link_to_it() {
    let (root, vault) = sample();
    let back = vault.backlinks("index");
    let mut origins: Vec<&str> = back.iter().map(|(note, _)| note.rel.as_str()).collect();
    origins.sort_unstable();
    assert_eq!(
        origins,
        vec!["Journal/2026-12-17", "journal", "projects/scribe-vault"]
    );

    // Each backlink carries the line and the context the panel shows.
    let (_, link) = back
        .iter()
        .find(|(note, _)| note.rel == "journal")
        .expect("the journal links to the index");
    assert_eq!(link.line, 5);
    assert!(link.context.contains("[[index]]"));
    fs::remove_dir_all(root).ok();
}

#[test]
fn a_broken_link_is_listed_and_links_inside_code_are_not_links() {
    let (root, vault) = sample();
    let pending: Vec<&str> = vault
        .unresolved_links()
        .iter()
        .map(|(_, l)| l.target.as_str())
        .collect();
    assert_eq!(pending, vec!["missing-note"]);

    let all_targets: Vec<&str> = vault
        .notes
        .iter()
        .flat_map(|n| n.links.iter())
        .map(|l| l.target.as_str())
        .collect();
    assert!(!all_targets.iter().any(|t| t.contains("not a link")));
    assert!(!all_targets.iter().any(|t| t.contains("not in a block")));
    fs::remove_dir_all(root).ok();
}

#[test]
fn an_alias_does_not_change_what_the_link_points_at() {
    let (root, vault) = sample();
    let journal = vault.resolve("journal").expect("the journal resolves");
    let aliased = journal
        .links
        .iter()
        .find(|l| l.target == "projects/scribe-vault")
        .expect("the aliased link keeps its real target");
    assert!(aliased.context.contains("the plan"));
    assert!(vault.resolve(&aliased.target).is_some());
    fs::remove_dir_all(root).ok();
}

#[test]
fn the_search_finds_text_in_any_note() {
    let (root, vault) = sample();
    let hits = vault.search("backlinks", 10);
    assert!(!hits.is_empty(), "at least one hit");
    assert!(hits.iter().any(|h| h.rel == "journal"));
    fs::remove_dir_all(root).ok();
}
