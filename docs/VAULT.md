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
  `$XDG_CONFIG_HOME/scribe-vault/vaults.tsv`. Name, folder, icon, color and
  sync location per vault.
- `sync.rs`: see below.
- `panel.rs`: the only module that draws. Switcher and "New Note" on top of
  the sidebar, views and notebook tree under the search entry, the library of
  cards in place of the editor, and the inspector on the right. The layout
  follows Helion Notes.

The window places those four widgets, hands the index to `Panel::refresh`
from `paint_vault`, and answers through `panel::Hooks`.

## OpenCloud

Two ways, and a vault can use either.

**The folder is synced by the OpenCloud client.** Nothing to configure. The
panel watches the vault's folders and reads the vault again when something
outside the application changes it. Notes whose name carries the client's
`(conflicted copy …)` mark are listed under "Conflicts". The client does not
sync hidden files unless told to, so styles, favorites and trash stay on
each machine until "Sync hidden files" is on.

**The application syncs on its own**, against the WebDAV location of a Space
(`davs://cloud.example.com/remote.php/dav/spaces/<space-id>/`; an `https://`
address is accepted and converted). Set it in the switcher, then "Sync Now".

- `sync::plan` compares three lists (last sync, local, remote) and returns
  what to do. It touches nothing and is where the cases are tested.
- `sync::run` carries the plan out through GIO, so the transport and the
  credentials are GVfs's: the app token is asked for by the mount operation
  and kept in the keyring. It runs on a worker thread.
- Nothing is deleted for good. A file deleted on the server goes to the
  local trash; a file changed on both sides keeps both versions, the local
  one as a conflicted copy, on both sides.
- A side that lists nothing when the last sync had files is refused: that is
  what an unmounted location looks like.
- `.scribe-vault/folders.tsv` and `favorites.tsv` are synced; `.trash`, other
  hidden files and `sync.tsv` (the memory of the last sync) are not.

Not done yet: syncing on a timer or on save, a progress indication for large
vaults, and the Flatpak permissions for the vault application. `sync::run`
has only been run against a local folder standing in for the server; it has
not been run against an OpenCloud server.

## Also pending

- The notebook tree is always expanded.
- Notebooks cannot be renamed, moved or deleted from the interface
  (`rename_notebook` exists in the model).
- Notes move between notebooks from the inspector only, not by dragging.
- Cards have no cover image.
- An icon, a metainfo file and packaging for the vault application.
- The catalogs were merged with `xgettext --language=C` because this gettext
  has no Rust extractor. Run `po/update-pot.sh` with gettext 0.24 or later to
  regenerate them properly. Only Spanish has the new strings translated.
