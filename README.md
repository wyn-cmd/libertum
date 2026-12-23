# Libertum

[![CI](https://github.com/wyn-cmd/libertum/actions/workflows/ci.yml/badge.svg)](https://github.com/wyn-cmd/libertum/actions/workflows/ci.yml)

Product page at [wyn-cmd.github.io/libertum](https://wyn-cmd.github.io/libertum/).

Libertum is a desktop word processor for long manuscripts, written in Rust for Windows, macOS and Linux. It opens and saves ODT and DOCX directly, supports RTF, Markdown, HTML and its own `.lbtd` format, and uses a Pages-style layout with the document on the left and the inspector on the right.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="site/assets/main-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="site/assets/main-light.png">
  <img alt="Libertum editor showing a formatted chapter with headings, a bulleted list, a table, and the right-hand Format inspector" src="site/assets/main-light.png">
</picture>

## Contents

- [Features](#features)
  - [Writing and layout](#writing-and-layout)
  - [Files, templates and export](#files-templates-and-export)
  - [Scrolling, power and benchmarks](#scrolling-power-and-benchmarks)
  - [Updates](#updates)
- [Installation](#installation)
  - [Windows](#windows)
  - [Linux](#linux)
  - [macOS](#macos)
- [Building from source](#building-from-source)
- [Frame times and environment variables](#frame-times-and-environment-variables)
- [Connecting an AI assistant (MCP)](#connecting-an-ai-assistant-mcp)
- [Repository layout](#repository-layout)
- [Notes on the code](#notes-on-the-code)
- [Acknowledgements](#acknowledgements)
- [Licence](#licence)

---

## Features

The largest test document is a 343-page novel with footnotes, images, a table of contents and cross-references. See [`docs/STATUS.md`](docs/STATUS.md) for current progress and open items, and [`PLAN.md`](PLAN.md) for the architecture and performance budgets.

### Writing and layout

- **Editing**: Caret and selection by mouse or keyboard, undo and redo, plain-text clipboard, find and replace, and IME input.
- **Formatting**: Character and paragraph formatting, paragraph styles, lists, borders, tab stops, columns, hyphenation and ligatures. Mixed selections display as mixed.
- **Page setup**: Page size, orientation, margins, per-section layout, first-page and even-page headers and footers, page numbers, text watermarks, booklet view, page thumbnails, pageless mode, full screen and zoom (including trackpad pinch on Wayland and macOS).
- **Page colour and themes**: White, nine soft tints or any hex colour (preserved in `.lbtd`, DOCX, ODT, HTML and PDF), plus view-only **Document**, **Sepia** and **Dark** page themes that never alter the file.
- **Long documents**: Self-updating tables of contents (live Word content-control TOC and ODT index), footnotes and endnotes, bookmarks and cross-references, inline images, and tables that split across pages with repeating header rows and editable merged cells.

### Files, templates and export

- **Document formats**: Direct open and save for ODT, DOCX, RTF, Markdown, HTML and `.lbtd`, plus import for EPUB, Word 97-2003 (`.doc`) and AO3 downloads. Includes autosave, crash recovery, recent files, drag and drop, version history and a library view.
- **Chapters and templates**: **Insert > Chapter from File…** and **Chapter from Copied HTML** insert a chapter after the caret as a single undo step. Built-in Blank, Manuscript and Book templates, plus custom user templates copied from ODT, DOCX or `.lbtd`.
- **Export**: Searchable PDF, PDF/A-2b, EPUB 3, RTF, plain text, Markdown and plain HTML.
- **AO3 workflow**: Chapter HTML export with character, pairing and keyword suggestions learned in a local library, plus **Mark as Posted** and **View > Compare with Posted** (with per-change Keep and Revert to Posted).

### Scrolling, power and benchmarks

- **Adaptive frame rate**: Settings includes a frame rate limit (**Auto** by default, or 30, 60, 90, 120 fps, or uncapped). On desktops and mains power, Auto starts at 60 fps or the nearest even step above it and works up to the display's refresh rate while the computer keeps up. On battery, Auto holds to that lowest step (60 on 120 Hz, 72 on 144 Hz).
- **Fast-scroll power saving**: Optional **Save power when scrolling fast** mode shows soft pages during a fling and sharpens them as you slow down. The first and last two pages, chapter headings and contents targets stay cached for instant jumps.
- **Benchmark**: **Settings > Benchmark** times scrolling, typing and saving across generated documents of growing size, finds the largest size held at 60, 90 or 120 fps, and keeps the last ten runs.

### Updates

- Checks GitHub at most once a day (can be turned off in Settings).
- **Update now** downloads the matching build, verifies it against `SHA256SUMS` and installs it directly (Windows installer, AppImage, macOS app, or `.deb`/`.rpm` through the desktop's administrator prompt), falling back to the release page only if verification fails.

---

## Installation

Pre-built binaries are published on the [Releases](https://github.com/wyn-cmd/libertum/releases) page.

### Windows

Download `Libertum-Setup.exe` from [Releases](https://github.com/wyn-cmd/libertum/releases) (or a CI artifact) and double-click it. It installs for the current user under `%LOCALAPPDATA%\Libertum` with no administrator rights, creates Start menu and desktop shortcuts, registers "Open with" for `.lbtd`, `.odt`, `.docx`, `.rtf` and `.md`, and writes `Libertum-Uninstall.ps1` beside the program. Close Libertum before running a newer installer to update.

Builds are unsigned, so SmartScreen may warn on first run: choose **More info**, then **Run anyway**.

### Linux

Releases include unsigned `.deb`, `.rpm`, AppImage and plain binary archives for `x86_64` and `arm64`:

```sh
sudo apt install ./libertum_<version>_amd64.deb      # Debian, Ubuntu, ...
sudo dnf install ./libertum-<version>-1.x86_64.rpm   # Fedora, openSUSE, ...
```

Packages install `libertum` to `/usr/bin` along with a desktop entry, icon and `.lbtd` MIME type. Remove with `sudo apt remove libertum` or `sudo dnf remove libertum`. They are built on Ubuntu 24.04 (glibc 2.39+: Debian 13, Ubuntu 24.04, Fedora 41 and newer) and depend on fontconfig, X11, Wayland, `libxkbcommon`, Vulkan and EGL/GLES. On older distributions, build from source.

The AppImage bundles its own font, input, Wayland and graphics libraries and only needs host X11/XCB and glibc:

```sh
chmod +x Libertum-<version>-x86_64.AppImage
./Libertum-<version>-x86_64.AppImage
```

Pinch-to-zoom requires Wayland (on X11, use Ctrl + two-finger scroll). Update checks use system `curl` when installed.

### macOS

Download `Libertum-<version>-macos-arm64.dmg` (Apple Silicon), open the disk image and drag **Libertum** to Applications. Because the app is signed ad hoc rather than notarised, right-click Libertum in Finder on first launch, choose **Open**, then **Open** again. It registers `.lbtd`, `.odt`, `.docx`, `.rtf` and `.md` in Finder.

---

## Building from source

Requires Rust stable (workspace declares 1.92, MSVC toolchain on Windows).

```sh
cargo run --release -p libertum-app          # the binary is named `libertum`
cargo test --workspace
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
packaging/linux/build-packages.sh            # dist/libertum_<version>_amd64.deb and .rpm
```

Use a release build when evaluating feel or performance. Debug builds paginate much more slowly, and the budgets in `PLAN.md` §2 are release numbers.

Packaging scripts:
- **Windows**: `powershell -ExecutionPolicy Bypass -File packaging\windows\build-installer.ps1` writes `dist\Libertum-Setup-<version>.exe` (`packaging\windows\install.ps1` installs from an existing folder).
- **Linux**: `.deb`, `.rpm` and AppImage scripts live under `packaging/linux/`.
- **macOS**: `packaging/macos/build-app.sh` builds the app bundle and `.dmg` on a Mac.
- **Releases**: Pushing a `v<version>` tag runs `.github/workflows/release.yml`, producing platform bundles, `SHA256SUMS` and release notes from `docs/RELEASE-<version>.md`.

---

## Frame times and environment variables

Settings has a **Show performance overlay** switch (off by default) that shows frame rate and frame time in the top-right corner, and a **Frame rate limit** setting (Auto by default) for quieter scrolling and typing.

Handy environment variables for screenshots and measurements (full list in [`CONTRIBUTING.md`](CONTRIBUTING.md)):

| Variable | Effect |
|---|---|
| `LIBERTUM_OPEN=<path>` | Start with that document instead of the home screen |
| `LIBERTUM_DEMO=1` | Open the generated 500-page demo document |
| `LIBERTUM_THEME=light\|dark` | Force a light or dark UI theme |
| `LIBERTUM_PERF=1` | Log frame and update timings, per-message update cost and named UI-thread sections |
| `LIBERTUM_PREVIEW=<n>` | Override fast-scroll preview scale (`2` half, `3` third, `off` none) |
| `LIBERTUM_AUTOSCROLL=1` | Scroll to the last page and exit (scrolling benchmark) |
| `ICED_FULL_REDRAW=1` | Disable partial redraws and draw whole frames when checking rendering issues |

---

## Connecting an AI assistant (MCP)

Libertum includes an optional local MCP server (off by default, bound to `127.0.0.1` only) so an assistant can read and, if permitted, edit the open document.

### Setup

1. Open Settings and enable **Developer mode**, then **MCP connectors**.
2. Enable **Allow edits** if you want the assistant to modify the document (otherwise it is read-only).
3. On the first edit attempt from each client, Libertum prompts you to **Allow this session**, **Always allow** or **Deny**. Every edit is a single undo step.

Settings displays the local endpoint (normally `http://127.0.0.1:49821/mcp`, or another free port if busy) and buttons that copy ready-to-paste client configs. The bearer token is generated once and saved in `settings.toml` (owner-readable on Linux and macOS). **New token** rotates it and disconnects existing clients.

### Client configuration

- **Claude Code**: Click **Copy Claude Code command** in Settings and run it in a terminal:
  ```sh
  claude mcp add --transport http libertum http://127.0.0.1:49821/mcp --header "Authorization: Bearer <token>"
  ```
  Verify with `claude mcp list` (should show `Connected`).
- **Cursor, VS Code and other HTTP MCP tools**: Click **Copy JSON config** in Settings and paste the `mcpServers` entry (`"type": "http"` with the endpoint and `Authorization` header) into your tool's MCP config (or `.mcp.json`).
- **Claude Desktop (stdio bridge)**: Click **Copy Claude Desktop config** in Settings, open Claude Desktop **Settings > Developer > Edit Config**, merge the `mcpServers` entry into `claude_desktop_config.json`, save and restart Claude Desktop. The bridge (`libertum --mcp-stdio`) needs no Node installation and automatically reads the token from `settings.toml` and endpoint from `mcp-endpoint.txt` while Libertum is running. The same bridge works with any stdio MCP client:
  ```sh
  claude mcp add libertum -- /path/to/libertum --mcp-stdio
  ```
- **Claude on the web (`claude.ai`)**: Not supported. Libertum deliberately binds to `127.0.0.1` only and cannot be reached from external servers.

### Available tools

| Category | Tools |
|---|---|
| Inspect | `list_documents`, `read_text`, `search_text`, `get_selection`, `get_outline`, `get_styles`, `get_format`, `get_page_layout` |
| Text | `insert_text`, `replace_range` (empty replacement deletes; newline starts a paragraph) |
| Characters | `format_range` (bold, italic, underline, strikethrough, font, size, colour, highlight, superscript/subscript, letter spacing) |
| Paragraphs | `set_paragraph_style`, `format_paragraphs` (alignment, indents, spacing, line spacing, keep with next/together, page break before), `set_list` (bullets, numbers, letters, outline) |
| Links | `set_link` (`http`, `https` and `mailto` only) |
| Page | `set_header_footer` (`{page}` / `{pages}`, alignment, visibility, first/odd/even variants), `set_page_setup` (paper, orientation, margins) |

Paragraphs are 0-indexed and offsets are UTF-8 byte offsets. Tools do not edit tables, images, footnotes or comments, and cannot open or save files. Open and save documents in Libertum itself.

---

## Repository layout

| Path | Purpose |
|---|---|
| `crates/libertum-model` | Document tree, invertible operations, undo/redo, styles, tables |
| `crates/libertum-layout` | Text shaping (parley), line breaking, incremental pagination |
| `crates/libertum-render` | Page rendering (`tiny-skia` on CPU, optional `vello` on GPU) |
| `crates/libertum-editor` | Caret, selection, typing, formatting commands, find and replace |
| `crates/libertum-doc` | Word 97-2003 `.doc` import (read-only) |
| `crates/libertum-docx`, `-odt`, `-rtf`, `-markdown`, `-html`, `-native` | Format import and export |
| `crates/libertum-diff` | Paragraph and word comparison for Compare with Posted |
| `crates/libertum-export` | Chapter splitting, AO3 HTML, EPUB and plain text |
| `crates/libertum-library` | Atomic saves, change detection and version history on disk |
| `crates/libertum-formats-common` | Shared format helpers |
| `crates/libertum-installer` | Single-file Windows installer |
| `crates/libertum-app` | Iced desktop application: window, canvas, inspector, toolbar |
| `docs/` | Status, architecture decisions, measurements, native format spec, accessibility |
| `tests/fixtures/` | Round-trip fixtures for every supported format |

---

## Notes on the code

- Every document mutation is an `Operation` with an exact inverse verified by property tests. Undo is the same machinery running backwards.
- Nothing on the keystroke path grows with document size: layout is cached per paragraph, pagination is incremental and only visible pages are rasterised.
- Core UI/GPU crate versions are pinned together (`iced` 0.14, `wgpu` 27, `vello` 0.7). Check `PLAN.md` §4.5 before bumping them.

---

## Acknowledgements

Libertum embeds data and libraries under their own licences (full texts in [`docs/third-party-licences.md`](docs/third-party-licences.md)):

- **Hyphenation patterns** via `hypher` (MIT or Apache-2.0, Typst authors): English (US) by Gerard D.C. Kuiken and Ukrainian by Maksym Polyakov (MIT, 1998-2001), used unmodified.
- **Spelling**: `spellbook` (MPL-2.0) with bundled Hunspell dictionaries for British and American English, Ukrainian (MPL 1.1) and Russian (BSD-style) in `crates/libertum-app/assets/dictionaries/`.
- **East Asian word boundaries**: ICU4X `icu_segmenter` and its compiled dictionary data (Unicode-3.0).
- **Icons**: Lucide (ISC).

## Licence

No licence has been chosen yet. The source is public, but that is not a grant to reuse it. Dependencies and embedded data are listed with their licences in [`docs/third-party-licences.md`](docs/third-party-licences.md).
