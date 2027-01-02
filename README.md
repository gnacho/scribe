# Scribe

<p align="center">
  <a href="README.md">English</a> |
  <a href="README.es.md">Español</a>
</p>

<p align="center">
  <a href="https://flathub.org/apps/io.github.gnacho.Scribe"><img alt="Flathub" src="https://img.shields.io/badge/Flathub-io.github.gnacho.Scribe-4a90d9"></a>
  <a href="https://github.com/gnacho/scribe/releases"><img alt="Release" src="https://img.shields.io/github/v/release/gnacho/scribe"></a>
  <a href="LICENSE"><img alt="License: AGPL-3.0-or-later" src="https://img.shields.io/badge/license-AGPL--3.0--or--later-blue"></a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/hero-en-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="assets/hero-en-light.png">
    <img alt="Scribe editor window showing Markdown text with live WYSIWYG rendering" src="assets/hero-en-light.png" width="800">
  </picture>
</p>

Scribe is a native GNOME Markdown editor that renders your document as you type: no preview switch, one surface. Built with Rust, GTK 4 and libadwaita.
It renders Markdown live on the editing buffer so headings look like headings
and bold text looks bold, without switching to a separate preview or a browser
engine.

See it in action at [scribe.cloudless.club](https://scribe.cloudless.club): every
feature working, screenshots in light and dark, a live typing demo and install
instructions for Flathub, .deb, .rpm, AppImage and AUR.

Available on Flathub:

```sh
flatpak install flathub io.github.gnacho.Scribe
```

This repository builds two applications on the same editor:

| | Scribe | [Scribe Vault](#scribe-vault) |
| --- | --- | --- |
| For | Opening and writing a Markdown file, wherever it is | Keeping many notes together, in notebooks |
| Window | Tabs, recent files, outline | Library of notes, links between them, tasks, formatting panel |
| Install | Flathub, `.deb`, `.rpm`, AppImage, AUR | `.deb`, `.rpm`, AppImage |

They install side by side, each with its own preferences, and you can have only
the one you need.

## Why does this exist?

I wanted a Markdown editor that felt like part of GNOME, not a port of a web
app. The ones I tried either wrapped a browser engine (ProseMirror, Milkdown
inside WebKit) and consumed hundreds of megabytes, or showed a plain source
buffer next to a rendered preview. I kept both panes open, going back and forth
between them instead of just writing.

The idea is an editor where the source text IS the preview: the buffer stays
plain Markdown, but the rendering happens on top with `GtkTextTag`. There is
nothing to sync, no HTML under the hood, no browser engine to bundle. It
started as mockups for a GTK4 design exploration and evolved into something I
actually use to draft notes and docs.

## Why this stack?

- **Rust + GTK4 + libadwaita** &mdash; native toolkit, no Electron. The binary
  is around 8 MB and idles at a few dozen megabytes of RAM. A WebKit-based
  editor would be ten times that before opening a file.
- **GtkSourceView 5** for the text buffer and **pulldown-cmark** for Markdown
  parsing, then custom `GtkTextTag` spans for rendering. No HTML or CSS in the
  preview. The editor is a single `GtkTextView` with decorations applied to the
  buffer.
- **No database, no server, no JavaScript.** It is a desktop application that
  opens, edits and saves files. Preferences go through GSettings.

## Features

- **Live WYSIWYG rendering** on the editing buffer: headings at real scale,
  bold/italic/strikethrough, inline and fenced code, quotes, links, images,
  footnotes, tables and HTML blocks via `GtkTextTag` spans.
- **Rich rendered view** on top of the buffer (`snapshot_layer`): rounded code
  blocks, tables as a visual grid (bold header, painted column separators and a
  rule where the delimiter row was), a rule under H1/H2, vertical quote bars,
  drawn bullets per nesting level, checkable task boxes and horizontal rules.
  The mark a decoration replaces is **shrunk** instead of hidden.
- **Spell checking**: misspelt words are underlined as you type, with
  suggestions and "ignore/add to dictionary" in the context menu; the language
  follows the system locale and it can be switched off in Preferences.
- **Tables of prose as real tables**: when a table's prose cells cannot fit
  its delimiter geometry (the common long-form table), the source rows collapse
  and the table is painted as a canvas: every cell wraps within its column,
  the header is bold with a rule, and alignments are honoured. The row under
  the cursor shows its raw source for editing.
- **Local images in block**: when an `![alt](path)` is alone on its line and
  the file exists (relative to the document), it is painted scaled below the
  mark (max 144 px, 20 MB limit, cache of 64). Missing files show a discreet
  placeholder. The buffer is never modified: no widgets, no characters
  inserted. In the Flatpak, a document can arrive without its folder. If it links
  images in that folder, a bar offers to allow access to it, and Scribe remembers
  the folders you allowed.
- **Image size and alignment from the alt**: write `![A photo|480](photo.png)` to
  show it 480 px wide, `|480x320` to cap both sides, and `|center` or `|right`
  to place it in the column. It is the form Obsidian uses, and other renderers
  either honour it or show the image at its natural size, so the file stays
  valid Markdown. The right-click menu on the image writes it for you (Small,
  Medium, Large, Original size, and the three alignments). Without a size, an
  image is never enlarged and the block gap fits the image.
- **Remote images**: when the destination is a URL, Scribe asks for its size
  first (20 MB limit), downloads it and caches it on disk under
  `~/.cache/scribe/images`, so later runs paint it without going out again. A
  URL that fails keeps the placeholder and is not retried on every redraw.
- **YouTube cards**: a video that is alone on its line, written as a Markdown
  link, a bare URL or an `<iframe>`, is drawn below the line as a 16:9 card
  with its thumbnail and a play badge. The line stays visible and editable, and
  there is no embedded player: clicking the card opens your browser.
- **Ctrl+click a link** opens the destination with the default application;
  holding Ctrl over one shows where it goes. Only `http`, `https` and `mailto`
  are offered, so the click stays a text click (cursor, selection) when there is
  nothing to open.
- **Configurable markup visibility**: dim the syntax markers (`**`, `#`,
  backticks) everywhere, hide them, or reveal them on the cursor line. Because
  of a GTK bug ([gtk#8346](https://gitlab.gnome.org/GNOME/gtk/-/issues/8346)),
  "hide" currently *shrinks* the marks (scale ~0) instead of removing them;
  when GTK ships the fix, real hiding returns on its own.
- **Any GtkSourceView style scheme**: Preferences > Appearance lists the
  schemes installed on the system and paints the body text and the background
  with the chosen one. Automatic keeps the current behaviour.
- **Reading mode** (View > Reading Mode) hides the editor and leaves the
  rendered document with the whole window. Asking for it with the panel closed
  opens it, and leaving goes back to exactly what was there before.
- **Focus mode** (Ctrl+Shift+F) dims everything except the current paragraph.
- **Typewriter mode** (Ctrl+Shift+T, or the header icon) keeps the cursor
  vertically centered.
- **Split preview on the right** (Ctrl+Shift+P) renders the full document in a
  side panel using the same `GtkTextTag` engine, so you can keep an eye on the
  outline while you write. It is a keyboard shortcut, listed in the shortcuts
  window: the View menu keeps the modes most people use.
- **Find in the document** (Ctrl+F): a search bar inside the editor pane, with a
  match counter, next/previous buttons and Enter/Shift+Enter.
- **Spell checking** through Enchant, with the dictionary of the system locale
  (hunspell `es_ES`, `en_US` and so on) and English as the fallback. Misspelt
  words are underlined without recolouring the text, and right-clicking one
  offers the suggestions. Switch in Preferences > Editor. With no dictionary
  installed nothing is marked.
- **Ctrl+B/I/K** wraps the selection in `**`, `*` or backticks.
- **Align tables** (Ctrl+Alt+T) reformats all tables in the document so their
  columns line up in the source.
- **List continuation**: pressing Enter starts the next item and re-numbers
  ordered lists. Leaving an item empty closes the list. Tab indents an item one
  level and Shift+Tab takes it back out.
- **Reload from disk**: a file changed by another program is loaded again
  without waiting for the window to regain focus, and the view and the cursor
  stay where they were. Unsaved edits are never replaced: F5 asks first.
- **Zoom** (Ctrl +/&minus;/0).
- **Header bar** follows GNOME Text Editor: open button with recent files
  dropdown, new tab button, centered title, split preview toggle and main menu.
- **Preferences** window with three pages: Appearance, Editor and Export.
- **Export to PDF** (Ctrl+P): print or export the document through the GTK
  print pipeline, reusing the same span/ornament analysis as the editor.
  Headings, code blocks, quotes and tables are themed, with separate export
  settings (color scheme, fonts, page size and orientation) and careful
  pagination (no orphan headings, `\newpage` support).
- **Page templates** (Custom, Article, Manuscript, Letter, Compact) group
  margins, body and code typography, line spacing, heading scale, header and
  footer and an optional title block. The same template feeds both the exported
  file and the preview, so what you see is what prints.
- **Print preview** (menu, next to Export to PDF) renders the real pages through
  the export pipeline before committing to paper or a file.
- **Table of contents**: with the Preferences > Export switch, the PDF starts
  with an index page listing the h1 to h3 headings with the page where each one
  falls. The numbers are the real ones, and a long index flows onto more pages.
- **Your own stylesheet**: an optional CSS file applies on top of the chosen
  template (see [Stylesheets](#stylesheets)).
- **Files**: open, save and save-as with `GtkFileDialog`, atomic writes,
  unsaved-changes warning, configurable autosave.
- **Network locations**: a document does not have to live on this computer.
  Anything GIO can reach is opened and saved by URI, so a share mounted in Files
  (SMB, SFTP, WebDAV, Google Drive) works like a local file, and so does
  `scribe sftp://host/notes.md` on the command line. Recent files and the
  recovery snapshot keep the URI, so a reopened document finds its way back.
  Pasting or dropping a picture works there too: the copy goes into `images/`
  next to the document, over the network, without blocking the editor.
- **Sidebar** (F9) with filterable recent files and a navigable outline.
- **Light and dark theme** follows the GtkSourceView style scheme; the
  Preferences pick the colour scheme explicitly (follow system, light, dark).
- **Integration**: `scribe file.md` and "Open with" from the file manager.
- **Translated UI** (gettext): English plus Spanish, German, French, Italian,
  Brazilian Portuguese, Russian, Simplified Chinese, Japanese, Dutch, Polish,
  Czech and Swedish. New translations go in `po/` (see `po/update-pot.sh`).

## Scribe Vault

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/vault-library-en-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="assets/vault-library-en-light.png">
    <img alt="Scribe Vault showing the library: cards of notes with the color of their notebook" src="assets/vault-library-en-light.png" width="800">
  </picture>
</p>

A vault is a folder of yours. Notebooks are the folders inside it and notes are
plain `.md` files, so any other editor can open them, Scribe included. Your
notes stay where they are if you stop using the application. What is not text
(the color of a notebook, the favorites, the trash) goes in hidden folders next
to them.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/vault-note-en-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="assets/vault-note-en-light.png">
    <img alt="A note open in Scribe Vault, with its table, the list of backlinks and the formatting panel" src="assets/vault-note-en-light.png" width="800">
  </picture>
</p>

It writes with the editor described above, and adds:

- **Library**: the notes of a notebook, or all of them, as cards or as a list.
- **Notebooks** with a color and an icon of their own, favorites and a trash.
- **Links between notes**: type `[[` and the names are offered. Each note lists
  the ones that link to it.
- **Tasks**: the notes that have any, with how many are done.
- **Search** by name and inside the text.
- **Formatting panel** with headings, lists, tables and links, for those who do
  not write Markdown by hand.
- **Several vaults**, with a switcher at the top of the sidebar.

**It does not sync.** To have the notes on several computers, keep the folder
in one that is already synced (OpenCloud, Nextcloud, Syncthing). Changes that
arrive from outside are picked up, and the "conflicted copy" files those
programs leave are listed apart so that you can sort them out.

**What is missing**: notebooks are renamed, moved and deleted from the file
manager, a note changes notebook from the panel and not by dragging it, and the
parts that belong only to Scribe Vault are in English and Spanish for now.

Download the `.deb`, `.rpm` or AppImage called `scribe-vault` from the
[releases](https://github.com/gnacho/scribe/releases), or build it with
`make install-vault`. It is not on Flathub.

## How the rendering works

Two modules, neither depending on application types:

- **`src/markdown_render.rs`** parses Markdown with pulldown-cmark and returns
  two lists: *spans* (byte ranges with a `GtkTextTag` name) and *ornaments*
  (elements keyed by line number to be painted). GTK-independent, unit-tested
  without a display.
- **`src/markdown_view.rs`** is a `GtkSourceView` subclass that implements
  `snapshot_layer`, the vfunc GTK exposes for drawing below or above text. It
  works in buffer coordinates (GTK handles scrolling) and draws with
  `gsk::PathBuilder`.

Markers replaced by an ornament (bullets, `[x]`, `---`, `>`, fences, pipes) are
shrunk rather than hidden: the tiny glyph stays in GTK's layout, so the
invisible-text abort path of GNOME/gtk#8346 is unreachable by construction.

## Themes and stylesheets

Export styles come in two layers that stack: a page template decides the
geometry (margins, leading, heading sizes, running header and footer, title
block), and a theme decides typography and colour. `Preferences > Export > Theme`
offers four bundled themes, written with our own values and compiled into the
binary so there is nothing extra to install:

| Theme | What it does |
| --- | --- |
| None | Leave the template as it is |
| Sepia | Cream paper, warm serif, wide leading and large headings for long reading |
| High contrast | Bigger sans text, black on white, blue links, for printing |
| Technical | Everything monospaced with tight spacing and navy headings, for notes and code |
| Academic | Eleven point serif with double leading and small headings, like a journal page |

Any theme combines with any template. The `Stylesheet` row of the same group
takes a CSS file from disk, applied on top of the theme, so it can correct a
single detail of it. The parser is a mapped subset, not a CSS engine: the
export paints and paginates with cairo, so each declaration is translated into a
value the layout already understands, and anything outside this table is ignored
(the export warns once and keeps going).

| Selector | Properties |
| --- | --- |
| `@page` | `margin`, `margin-top`, `margin-right`, `margin-bottom`, `margin-left` (`pt`, `mm`, `cm`, `in`, `px`) |
| `body`, `html`, `:root` | `font-family`, `font-size`, `line-height`, `color`, `background-color`, `margin-bottom`, `--block-spacing`, `--muted-color` |
| `p` | `line-height`, `color`, `margin-bottom`, `--block-spacing` |
| `h1` to `h4` | `font-size`, `color` |
| `pre`, `code` | `font-family`, `color`, `background-color` |
| `blockquote` | `color`, `border-color` (the quote bar) |
| `a` | `color` |
| `table` | `color`, `background-color` |
| `th` | `color`, `background-color` |
| `hr` | `color` |

When the sheet says nothing about a value, the template keeps its own, and
removing the file restores the previous output exactly. Example:

```css
@page { margin: 2cm 2.5cm }
body {
  font-family: "Source Serif 4", serif;
  font-size: 11pt;
  line-height: 1.6;
  color: #1a1a1a;
  --block-spacing: 8pt;
}
h1 { font-size: 20pt; color: #003366 }
pre { background-color: #f5f5f5 }
```

## Limitations

- **UTF-8 only.** Files are read as UTF-8 and written back byte for byte. A
  file in another encoding (Latin-1, UTF-16, and so on) does not open. A
  leading UTF-8 BOM is kept as it is, and Scribe never adds one.
- **The source is the preview.** Rendering is a set of `GtkTextTag` spans and
  painted ornaments over the buffer, not a layout engine. HTML in the source is
  not interpreted: it stays as dimmed text in the editor and is dropped in the
  split preview. The result is an approximation of the Markdown, not a copy of
  a browser rendering.
- **No export to HTML.** The find bar (Ctrl+F)
  searches the active document, with case sensitivity and regular expressions as
  options. Ctrl+H reveals a second row with Replace and Replace All, so the
  replacement is done in place, not in a dialog.
- **PDF export has no outline/bookmarks.** `GtkPrintOperation` does not expose
  PDF bookmarks, so the table of contents is a printed page: the viewer outline
  and clickable internal links are not there.
- **Images**: local files up to 20 MB are painted, at most 144 px tall, and
  remote URLs are downloaded with the same limits. Inline images (not alone on
  their line), missing files and downloads that fail show the placeholder.
- **The image cache has no expiry.** A picture edited on disk is not refreshed
  until the document is reopened, and a downloaded one is reused from
  `~/.cache/scribe/images` until you delete that directory.
- **Videos are not played inside the editor.** The card is drawn from the video
  id and a thumbnail fetched from `i.ytimg.com`, and clicking it opens the
  browser. A link whose id is not a valid 11-character id is left as text.
- In "hide" mode the marks are concealed per element, Obsidian-style: the
  markers around the element the cursor is in (or touching) reveal; the rest
  stay shrunk. Heading, list and quote markers reveal on their line instead.
  Marks are shrunk, not removed (see above).

## Privacy

Scribe collects nothing and has no accounts, telemetry or cloud. The only
requests it makes are the ones a document asks for: remote images and video
thumbnails referenced by the text are downloaded to be painted and cached under
`~/.cache/scribe/images`. Nothing is ever uploaded. See
[PRIVACY.md](PRIVACY.md).

## Screenshots

**Main window with live Markdown rendering**

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/hero-en-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="assets/hero-en-light.png">
  <img alt="Main editor window with headings, bold, italic, a quote, a list, an aligned table and a picture painted from a URL" src="assets/hero-en-light.png" width="800">
</picture>

**Split preview (Ctrl+Shift+P) and find in the document**

<p align="center">
  <img alt="Editor with the split preview on the right rendering the same document" src="assets/screenshot-split-en-light.png" width="800">
</p>

<p align="center">
  <img alt="Find bar inside the editor pane with next and previous" src="assets/screenshot-find-en-light.png" width="800">
</p>

**Preferences window**

<p align="center">
  <img alt="Preferences window with Appearance, Editor and Export pages" src="assets/screenshot-preferences-en-light.png" width="800">
</p>

**Focus mode (everything dimmed except the current paragraph)**

<p align="center">
  <img alt="Focus mode in the editor showing a dimmed document with the current paragraph highlighted" src="assets/screenshot-focus-en-light.png" width="800">
</p>

## Build requirements

- Rust 1.85 or later
- GTK4 (&ge; 4.14), libadwaita (&ge; 1.5), GtkSourceView 5 and GLib
  development files
- GNU gettext (`msgfmt`) to compile the translations

Arch / CachyOS:

```sh
sudo pacman -S rust gtk4 libadwaita gtksourceview5 glib2 gettext
```

Debian / Ubuntu:

```sh
sudo apt install libgtk-4-dev libadwaita-1-dev libgtksourceview-5-dev libenchant-2-dev libglib2.0-dev gettext
```

Fedora:

```sh
sudo dnf install gtk4-devel libadwaita-devel gtksourceview5-devel enchant2-devel glib2-devel gettext
```

## Install from Flathub

Flathub is the easiest way to install Scribe, and it updates with the rest of
your system:

```sh
flatpak install flathub io.github.gnacho.Scribe
flatpak run io.github.gnacho.Scribe
```

The listing is at [flathub.org/apps/io.github.gnacho.Scribe](https://flathub.org/apps/io.github.gnacho.Scribe).
It ships x86_64 and aarch64 builds. The `.deb`, `.rpm` and AppImage packages
below are built for every release as well, if you prefer to install them by
hand.

## Build and install locally

Install to `~/.local` (no root) with:

```sh
make install
```

For Scribe Vault, `make install-vault`. Neither installs the other.

This builds the release binary and installs the binary to `~/.local/bin`, the
GSettings schema to `~/.local/share/glib-2.0/schemas` (recompiled with
`glib-compile-schemas`), the desktop entry and the icons. `make build` compiles
in release mode and `make check` runs fmt, clippy and the tests.

The GSettings schema is mandatory, not optional: when a release adds a new
preference, the app aborts if the installed schema is stale (it no longer
contains the new key). `make install` recompiles it so that does not happen.

## Build and run

```sh
cargo build --release
cargo run
```

For development you can point at the local schema instead of installing it:

```sh
glib-compile-schemas data/
GSETTINGS_SCHEMA_DIR=$PWD/data cargo run
```

If the schema is not found at all, the app starts with defaults (preferences
are not saved) and logs a warning to stderr.

## Flatpak

The manifest Flathub builds lives in
[flathub/io.github.gnacho.Scribe](https://github.com/flathub/io.github.gnacho.Scribe),
and that is where each release is bumped: the repository there is the source of
truth, this one keeps no copy of it.

[build-aux/flatpak](build-aux/flatpak) is a separate manifest that builds the
local checkout against the GNOME 51 runtime, which is what you want while
working on the app. Its `cargo-sources.json` is generated with
[flatpak-cargo-generator](https://github.com/flatpak/flatpak-builder-tools/tree/master/cargo)
from the committed `Cargo.lock`:

```sh
cargo generate-lockfile
python3 flatpak-cargo-generator.py Cargo.lock -o build-aux/flatpak/cargo-sources.json
cd build-aux/flatpak
flatpak-builder --user --install build-dir io.github.gnacho.Scribe.yml --force-clean
```

The build runs `cargo --offline`, so a dependency that is in `Cargo.lock` but
not in `cargo-sources.json` fails the build with `no matching package named`.
Regenerate the file whenever dependencies change, not only on release.

## Development

```sh
git clone https://github.com/gnacho/scribe.git
cd scribe
cargo build
cargo test
cargo run
```

## License

AGPL-3.0-or-later. See [LICENSE](LICENSE).
