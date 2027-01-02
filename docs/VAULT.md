# Scribe Vault

Scribe Vault is a second application built from this tree: the editor of
Scribe with a vault around it. Scribe itself has no vault (#305) and does not
change.

```sh
cargo run --bin scribe-vault      # the vault application
cargo run                         # Scribe, as always
make install-vault                # binary, schema, desktop entry, icons
```

`scribe-vault` and `io.github.gnacho.ScribeVault` are working names. They
are written in `Cargo.toml`, `src/settings.rs`, the two `data/` files, the
`install-vault` rule and `scripts/vault-schema.sh`.

## How the two applications differ

`src/main_vault.rs` only includes `src/main.rs`, so cargo builds the same
program twice. `main.rs` picks the application ID from `CARGO_BIN_NAME`, and
everything else asks `settings::edicion()`:

| | Scribe | Scribe Vault | tests (any other ID) |
| --- | --- | --- | --- |
| vault | never | always | follows the `vault-mode` key |
| GSettings schema | `…Scribe` | `…ScribeVault` | `…Scribe` |
| list of vaults on disk | no | yes | no (memory only) |

The second schema is a copy of the first under another ID and path
(`extends` is refused for a schema with a path). `scripts/vault-schema.sh`
writes it, and a unit test fails when the two drift.

The Scribe binary still carries the vault code, switched off. A Cargo feature
would remove it, at the price of building the two binaries separately.

## What is where

Everything is under `src/vault/`, declared from `src/vault.rs` with explicit
paths because the test binaries include that file through `#[path]`.

- `tree.rs`: notebooks are the folders of the vault, at any depth. Trash is
  `<vault>/.trash`, which keeps the path of each note so it can be put back.
  Favorites are `<vault>/.scribe-vault/favorites.tsv`. Folder styles
  (`folders.tsv`, already there) are now keyed by the whole relative path and
  inherited by the notebooks below.
- `registry.rs`: the vaults of this user and which one is open, in
  `$XDG_CONFIG_HOME/scribe-vault/vaults.tsv`. Name, folder, icon and
  color per vault.
- `preview.rs`: the beginning of a note as Pango markup, for the cards. It is
  made when the note is indexed, and is a label: an editor per card would be
  too much.
- `look.rs`: what a notebook or a vault is drawn with. The choices are those
  of Folio: an icon of the theme, the first letter, initials (words,
  camelCase, snake_case) or an image, of which a small copy is kept in
  `<vault>/.scribe-vault/icons`. It goes in the icon column of `folders.tsv`
  and `vaults.tsv`, where whatever is not an icon name starts with `@`.
- `conflict.rs`: recognises the "conflicted copy" files of a syncing program.
- `panel.rs`: the only module that draws. Switcher and "New Note" on top of
  the sidebar, the views under the search entry (all, favorites, trash, notebooks,
  tasks) and then what there is to choose from: in the library, the notebook
  tree and the notes it shows; with a note open, the notes of its notebook,
  its headings and its backlinks. The search looks inside the text too. The
  library of cards in place of the editor, and the inspector on the right. It also puts
  the note in a sheet, with the cover of its notebook (the name of the
  note is in it) and a status bar under it
  (`wrap_editor`). The "Back" button is put by the window in its header bar. The layout follows Helion Notes, with
  code of our own: its license is AGPL-3.0-only and that of Scribe is not.
- A notebook at the top with no color gets the least used one of the palette
  (`Vault::give_colors`), written in `folders.tsv` so that it stays.
- `weblink.rs`: the "Link" button. The marks of a link are never shown, so the
  address is asked for in a dialog. An address that is selected becomes a link
  at once, and with the cursor in a link (`[[...]]` too) the dialog changes that
  one. The context menu of a link has the same, from `offer_link` in `editor.rs`.
- `icons.rs`: the icons of Lucide and the dialog to choose one. GTK fills the
  outline of a symbolic icon and these are strokes, so they are drawn from
  their geometry. `scripts/update-lucide.py` writes `data/lucide/icons.tsv`
  (one line per icon); `words-es.tsv`, by hand, is what lets them be searched
  in Spanish. Stored as `@lucide:name`.
- `complete.rs`: the names of the notes offered while a `[[link]]` is written,
  both in the text and in "New Linked Note". A popover of our own: the
  completion of GtkSourceView goes by words, and a name has spaces.
- `inspector.rs`: the buttons on the right, in four tabs (Insert, Format,
  Style, Info) after the ones of Helion Notes. Only what Markdown can hold is
  there: no text color, no alignment, no decorated paragraphs. It is open from
  the start where the window has room, and only while a note is on screen.
- `format.rs`: what those buttons do to the text, as functions from text to
  text, and `apply`, which does it to the buffer in one undo step.

The window places those widgets, hands the index to `Panel::refresh`
from `paint_vault`, and answers through `panel::Hooks`.

## Vaults are local folders

The application does not sync and knows nothing about servers. Whoever wants
the vault on several machines keeps the folder in one that is already synced.

The panel watches the folders of the vault and reads it again when something
outside the application changes it. Notes whose name carries the
`(conflicted copy …)` mark are listed under "Conflicts". Styles, favorites and
trash are in hidden folders, which some syncing programs skip by default.

Emptying the trash sends what is in it to the trash of the system. Where there
is none (network folders, USB sticks) it offers to delete for good, in a
question of its own.

## Pending

- Font, size, spacing and width are those of the application, not of each note.
- The notebook tree is always expanded.
- Notebooks cannot be renamed, moved or deleted from the interface
  (`rename_notebook` exists in the model).
- Notes move between notebooks from the inspector only, not by dragging.
- The cover of a note is the color of its notebook; it cannot be an image.
- It is not on Flathub, where it would be an application of its own.
- Only Spanish has the strings of the vault translated.
