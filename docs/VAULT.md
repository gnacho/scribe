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
- `conflict.rs`: recognises the conflicted copies of the OpenCloud client.
- `panel.rs`: the only module that draws. Switcher and "New Note" on top of
  the sidebar, views and notebook tree under the search entry, the library of
  cards in place of the editor, and the inspector on the right. The layout
  follows Helion Notes.

The window places those four widgets, hands the index to `Panel::refresh`
from `paint_vault`, and answers through `panel::Hooks`.

## OpenCloud

The application does not sync. Put the vault in a folder that the OpenCloud
desktop client syncs and there is nothing else to configure.

The panel watches the folders of the vault and reads it again when something
outside the application changes it. Notes whose name carries the client's
`(conflicted copy …)` mark are listed under "Conflicts". The client does not
sync hidden files unless told to, so styles, favorites and trash stay on each
machine until "Sync hidden files" is on.

## Pending

- The notebook tree is always expanded.
- Notebooks cannot be renamed, moved or deleted from the interface
  (`rename_notebook` exists in the model).
- Notes move between notebooks from the inspector only, not by dragging.
- Cards have no cover image.
- An icon, a metainfo file and packaging for the vault application.
- Only Spanish has the strings of the vault translated.
