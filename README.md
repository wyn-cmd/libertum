# Libertum

[![CI](https://github.com/wyn-cmd/libertum/actions/workflows/ci.yml/badge.svg)](https://github.com/wyn-cmd/libertum/actions/workflows/ci.yml)

Product page at [wyn-cmd.github.io/libertum](https://wyn-cmd.github.io/libertum/).

Libertum is a desktop word processor for long manuscripts. It runs on Windows, macOS and
Linux, and it is written in Rust.

It opens and saves ODT and DOCX directly, reads and writes RTF, Markdown and HTML, imports EPUB,
Word 97-2003 (`.doc`) and AO3 downloads, and keeps its own format (`.lbtd`) for documents that need
more than the interchange formats can hold. The window follows Pages: the page sits on the left
and the inspector on the right, with the Format and Document buttons switching between the
formatting and document panes.

The largest test document is a 343-page novel with footnotes, images, a table of contents and
cross-references.

## What works

- Editing: caret and selection by mouse or keyboard, undo and redo, plain-text clipboard, IME
  input.
- Formatting: character and paragraph formatting, paragraph styles, lists, borders, tab stops,
  columns, hyphenation and ligatures. Changes apply to the selection, and a mixed selection
  shows as mixed.
- Pages: page size, orientation, margins, per-section layout, headers and footers with first
  page and even page variants, page numbers, text watermarks, booklet view, page thumbnails,
  full screen and zoom, including a trackpad pinch on Wayland and macOS. There is also a
  pageless mode that shows the document as one long column.
- Scrolling and power: Settings has a frame rate limit (Auto, or 30, 60 or 90 fps; Auto starts at
  60 and works up to the screen's refresh rate while the computer keeps up), a page theme
  (Document, Sepia or Dark, which changes only what you see and never the file), and an optional
  **Save power when scrolling fast** switch that shows soft pages during a fling and draws the
  sharp ones when you slow down. The first and last two pages, and the pages of chapter headings
  and contents entries, stay cached, so a jump or a scroll-bar drag lands on a drawn page.
- Page colour: White, nine soft tints or any hex colour, shown in both themes and kept in
  Libertum, Word, OpenDocument, HTML and PDF files.
- Long documents: a table of contents that updates itself, footnotes and endnotes, bookmarks
  and cross-references, inline images, and tables that split across pages with repeating header
  rows and editable merged cells.
- Files: ODT, DOCX, RTF, Markdown, HTML and `.lbtd`, plus EPUB, Word 97-2003 (`.doc`) and AO3
  downloads imported as new documents, with find and replace, autosave and crash recovery,
  recent files, drag and drop, right-click menus, a settings window, version history and a
  library view.
- Chapters: **Insert > Chapter from File…** and **Chapter from Copied HTML** add a chapter
  after the caret as one undo step.
- Templates: Blank, Manuscript and Book are built in. Add your own from an ODT, DOCX or
  Libertum (`.lbtd`) document on the home screen; the template is a copy in Libertum's data
  folder, and removing it leaves the original alone.
- Export: PDF with searchable text, PDF/A-2b, EPUB 3, RTF, plain text, Markdown and plain
  HTML. A chapter can also be exported as HTML for AO3, with full names, repeated phrases and
  tags learned in a local library.
- Benchmark: **Settings > Benchmark** measures scrolling, typing and saving on generated
  documents of growing size, finds the largest size the computer holds at 60, 90 or 120 fps,
  and keeps the last ten results.
- Tables of contents: opens a Word or LibreOffice contents list, rebuilds it from the headings,
  and saves its own as a live Word content-control TOC or ODT index.
- AO3 export: suggests characters, pairings and keywords from the chapter's own text, and
  copies a chapter title or the ticked tags. **Mark as Posted** keeps a local copy of a
  chapter, and **View > Compare with Posted** shows what changed since then, with Keep and
  Revert to Posted for each change.
- Updates: asks GitHub at most once a day whether a newer release exists. **Update now**
  downloads the right build, checks it against `SHA256SUMS` and installs it by itself
  (Windows installer, AppImage, macOS app, or a `.deb`/`.rpm` through the desktop's own
  administrator prompt); only a failed check falls back to the release page. The check can
  be turned off in Settings.

`docs/STATUS.md` has the current state and the open items. `PLAN.md` covers the architecture,
the performance budgets and the phase list. Of the planned work, the main pieces still missing
are proofreading and AO3 sync.

## Install on Windows

Download `Libertum-Setup.exe` from the [Releases](https://github.com/wyn-cmd/libertum/releases)
page, or take it from a CI artifact, or build it yourself. Double-click it and it installs for
the current user, with no administrator rights. The program goes in `%LOCALAPPDATA%\Libertum`,
with Start menu and desktop shortcuts, and Libertum is registered in "Open with" for `.lbtd`,
`.odt`, `.docx`, `.rtf` and `.md`. Running the installer again updates an installed copy, so
close Libertum first. It also writes `Libertum-Uninstall.ps1` beside the program.

Nothing is code-signed, so SmartScreen may warn you the first time. Choose "More info", then
"Run anyway". Once Libertum is the default handler for a document type, double-clicking one of
those files opens it straight in the editor.

## Install on Linux

A release includes a `.deb`, an `.rpm`, an AppImage and a zip with the plain binary. They are
all unsigned.

```sh
sudo apt install ./libertum_0.7.1_amd64.deb                  # Debian, Ubuntu, ...
sudo dnf install ./libertum-0.7.1-1.x86_64.rpm               # Fedora, openSUSE, ...
```

The packages put `libertum` in `/usr/bin` and install a desktop entry, the icon and a MIME
entry for `.lbtd` files, so the app appears in the application menu and in "Open with". Remove
it with `sudo apt remove libertum` or `sudo dnf remove libertum`.

They are built on Ubuntu 24.04 and need glibc 2.39 or newer: Debian 13, Ubuntu 24.04, Fedora 41
and later. The packages depend on fontconfig, X11, Wayland, `libxkbcommon`, Vulkan and EGL/GLES
because the fonts, the window system and the compositor are chosen at run time. If your
distribution is older, build Libertum from source.

The AppImage carries its own font, input, Wayland and graphics libraries, and only needs the
host's X11/XCB and glibc:

```sh
chmod +x Libertum-0.7.1-x86_64.AppImage
./Libertum-0.7.1-x86_64.AppImage
```

Pinch-to-zoom needs a Wayland session. On X11, Ctrl + two-finger scroll zooms.
Update checks use the system `curl` (the packages recommend it); without it the rest of
the app is unaffected and updates stay manual.

## Install on macOS

Download `Libertum-<version>-macos-arm64.dmg` for Apple Silicon or
`Libertum-<version>-macos-x64.dmg` for Intel, open the disk image and drag **Libertum** to
Applications. The app is signed ad hoc rather than notarised, so Gatekeeper will complain the
first time: right-click Libertum in Finder, choose **Open**, then **Open** again. It handles
`.lbtd`, `.odt`, `.docx`, `.rtf` and `.md` from Finder.

## Building from source

Rust stable. The workspace declares 1.92, CI builds with stable, and development happens on
1.100. On Windows the toolchain is MSVC.

```sh
cargo run --release -p libertum-app          # the binary is named `libertum`
cargo test --workspace
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
packaging/linux/build-packages.sh             # dist/libertum_<version>_amd64.deb and .rpm
```

Use a release build for anything you judge by feel. A debug build pages much more slowly, and
the performance budgets in `PLAN.md` §2 are all release numbers.

The Windows installer is packed with `powershell -ExecutionPolicy Bypass -File
packaging\windows\build-installer.ps1`, which writes `dist\Libertum-Setup-<version>.exe`.
Pushing a `v<version>` tag runs `.github/workflows/release.yml`, which builds the platform
bundles, writes `SHA256SUMS` and publishes the release notes from `docs/RELEASE-<version>.md`.
`packaging\windows\install.ps1` performs the same install by hand from a folder that holds
`libertum.exe`. The Linux packages and the AppImage have scripts under `packaging/linux/`; the
macOS bundle and disk image are built by `packaging/macos/build-app.sh` on a Mac.

### Frame times

Settings has a **Show performance overlay** switch that draws frame rate and frame time in the
top-right corner while it is on. It is off by default. The window redraws every frame while the
overlay is shown, so turn it off after measuring. Settings also has a **Frame rate limit** (no
limit, Auto by default, or 30, 60 or 90 fps) for quieter scrolling and typing. It can only lower
the rate: the screen's refresh rate still applies, so 90 does nothing on a 60 Hz screen. Auto
starts at 60 and, while scrolling holds within 2 fps of what the current step delivers, tries the
next one: half the refresh rate where that is above 60 (72 on 144 Hz), then the refresh rate
itself (90, 120, 144). A step that does not hold is undone and retried after a longer wait.

## Connecting an AI assistant (MCP)

Libertum can run a small MCP server so an AI assistant such as Claude can read the document you
have open and, if you allow it, edit it. It is off by default and listens on this computer only.

### Turn it on

1. Open Settings and switch on **Developer mode**, then **MCP connectors**.
2. To let the assistant make changes, switch on **Allow edits**. Without it the assistant can
   only read.
3. The first time each assistant tries to edit, Libertum asks you: **Allow this session**, **Always
   allow** or **Deny**. Every edit is one step that Undo takes back.

Settings then shows the address (normally `http://127.0.0.1:49821/mcp`) and buttons that copy what
each assistant needs. The token is made once and kept in `settings.toml` (readable only by you on
Linux and macOS), so an assistant you connect once keeps working after Libertum restarts.
**New token** replaces it and disconnects every assistant. If port 49821 is busy Libertum picks
another, and the buttons then copy the address in use.

### Claude Code

Press **Copy Claude Code command** in Settings and paste it into a terminal. It looks like this:

```
claude mcp add --transport http libertum http://127.0.0.1:49821/mcp --header "Authorization: Bearer <token>"
```

Then ask Claude about or to change the open document. `claude mcp list` should show
`libertum ... Connected`. Checked against Claude Code 2.1.337 on Linux.

### Other tools that connect to a web address (Cursor, VS Code, and so on)

Press **Copy JSON config** and paste the result into the tool's MCP settings (for Claude Code's
project file, `.mcp.json`). It is an `mcpServers` entry with `"type": "http"`, the address and an
`Authorization` header. Tools that cannot send a header cannot connect.

### Claude Desktop

Claude Desktop starts a program and talks to it over standard input and output, so Libertum
includes that program: `libertum --mcp-stdio` forwards to the Libertum that is running. Nothing
else to install (no Node).

1. Start Libertum with **Developer mode** and **MCP connectors** on (see above).
2. Press **Copy Claude Desktop config** in Settings.
3. In Claude Desktop open Settings > Developer > Edit Config, merge the copied `mcpServers` entry
   into `claude_desktop_config.json`, save, and restart Claude Desktop.

The entry is just the path of the Libertum program and `--mcp-stdio`. It holds no token and no
address: the bridge reads the token from Libertum's `settings.toml` and the address from
`mcp-endpoint.txt` beside it, so it keeps working after a restart, a busy port or a new token.
Libertum must be running when Claude Desktop starts the bridge; if it is not, the assistant is
told to open Libertum. The path is the one Libertum is running from, so press the button again if
you move or reinstall it.

The same command works for any assistant that starts MCP programs:

```
claude mcp add libertum -- /path/to/libertum --mcp-stdio
```

Checked: Claude Code connects through the bridge (`claude mcp list` shows Connected), and an edit
and a read-back worked through it against the running app. **Not checked: Claude Desktop itself**
(not installed where this was built); Claude Desktop's config location and menu names may differ
by version.

### Claude on the web (claude.ai)

It cannot connect. Claude on the web reaches connectors from Anthropic's servers, which cannot
see `127.0.0.1` on your computer, and Libertum's server is deliberately not reachable from
outside. Putting it on the internet through a tunnel would let anyone who learns the token edit
your documents, and web connectors expect a sign-in flow that Libertum does not implement, so
this is not supported.

### What an assistant can do

| Need | Tools |
|---|---|
| Look | `list_documents`, `read_text`, `search_text`, `get_selection`, `get_outline`, `get_styles`, `get_format`, `get_page_layout` |
| Text | `insert_text`, `replace_range` (an empty replacement deletes; a newline starts a paragraph) |
| Characters | `format_range`: bold, italic, underline, strikethrough, font, size, colour, highlight, superscript or subscript, letter spacing |
| Paragraphs | `set_paragraph_style` (headings and other styles), `format_paragraphs` (alignment, indents, spacing, line spacing, keep with next, keep together, page break before), `set_list` (bullets, numbers, letters, outline) |
| Links | `set_link` (http, https and mailto only) |
| Page | `set_header_footer` (text with `{page}` and `{pages}`, alignment, show or hide, different first page, different odd and even), `set_page_setup` (paper, orientation, margins) |

Paragraphs are numbered from 0 and offsets are UTF-8 byte offsets inside a paragraph. The
assistant should read first and edit after, because paragraph numbers shift when paragraphs are
added or removed.

Limits: the tools do not read or edit tables, images, footnotes or comments, and cannot create,
open or save a document, so open the document first and save it yourself. Markdown and plain text
keep little of this formatting when saved; headers, footers and page setup belong to the formats
that have pages (DOCX, ODT, RTF, Libertum). `list_documents` shows the format of the open file.

### Environment variables

A few variables are handy for screenshots and measurements:

| Variable | Effect |
|---|---|
| `LIBERTUM_OPEN=<path>` | Start with that document instead of the home screen |
| `LIBERTUM_DEMO=1` | Open the generated 500-page demo document |
| `LIBERTUM_THEME=light\|dark` | Force a theme |
| `LIBERTUM_PERF=1` | Log frame and update timings, update time by message and named UI-thread sections |
| `LIBERTUM_PREVIEW=<n>` | Force the fast-scroll page preview scale whatever Settings says: `2` half, `3` a third, `off` none. Unset: the Settings choice applies (off by default), at a third |
| `LIBERTUM_AUTOSCROLL=1` | Scroll to the last page and exit (a scrolling benchmark) |

The full list is in `CONTRIBUTING.md`.

## Repository layout

| Path | What it is |
|---|---|
| `crates/libertum-model` | Document tree, operations with exact inverses, undo/redo, styles, tables |
| `crates/libertum-layout` | Text shaping (parley), line breaking, pagination |
| `crates/libertum-render` | Page rendering: tiny-skia on the CPU, optionally vello on the GPU |
| `crates/libertum-editor` | Cursor, selection, typing, formatting commands, find and replace |
| `crates/libertum-doc` | Word 97-2003 `.doc` import (read only) |
| `crates/libertum-docx`, `-odt`, `-rtf`, `-markdown`, `-html`, `-native` | Format import and export |
| `crates/libertum-diff` | Paragraph and word comparison for Compare with Posted |
| `crates/libertum-export` | Chapter splitting, AO3 HTML, EPUB and plain text |
| `crates/libertum-library` | Atomic saves, change detection and version history on disk |
| `crates/libertum-formats-common` | Code the format crates share |
| `crates/libertum-installer` | The single-file Windows installer |
| `crates/libertum-app` | The Iced application: window, canvas, inspector, toolbar |
| `docs/` | Current status, decisions, measurements, the native format specification, accessibility notes |
| `tests/fixtures/` | Round-trip fixtures for every format |

## Notes on the code

- Every document change is an `Operation` with an exact inverse, and the model tests check each
  one with a property test. Undo is the same machinery running backwards.
- Nothing on the keystroke path may grow with document size. Layout is cached per paragraph,
  pagination is incremental, and only visible pages are rendered.
- Third-party versions are pinned together on purpose (iced 0.14, wgpu 27, vello 0.7). Read
  `PLAN.md` §4.5 before bumping any of them.

## Acknowledgements

Libertum embeds data and libraries that carry their own licences and notices. The full list,
with the licence texts, is in `docs/third-party-licences.md`. The main ones:

- **Hyphenation patterns**, from the hyph-utf8 package through the `hypher` crate (MIT or
  Apache-2.0, by the Typst authors): English (US) by Gerard D.C. Kuiken (all-permissive
  notice) and Ukrainian by Maksym Polyakov (MIT, 1998-2001). The patterns are used unmodified.
- **Spelling**: the `spellbook` crate (MPL-2.0) with the bundled Hunspell dictionaries for
  British and American English, Ukrainian (MPL 1.1) and Russian (BSD-style). Each
  dictionary's licence is in `crates/libertum-app/assets/dictionaries/`.
- **East Asian word boundaries**: ICU4X `icu_segmenter` and its dictionary data
  (Unicode-3.0).
- **Icons**: Lucide (ISC).

## Licence

No licence has been chosen yet. The source is public, but that is not a grant to reuse it.
Dependencies and embedded data are listed with their licences in
`docs/third-party-licences.md`.
