# Roadmap 0.7.0 to 0.7.4

0.7.0 holds three features that belong together; after it each release is one feature on its own
branch. Each branch starts from the previous one (or from `main` once the previous release is
merged), so a release only adds its own work. A release is done when fmt, clippy (`-D warnings`,
with and without `--all-features`), the workspace tests and the macOS compile check pass, the
performance budgets in PLAN.md §2 still hold if layout or the canvas changed, and
`docs/RELEASE-<version>.md` and `docs/STATUS.md` are written. Anything not checked is listed, not
claimed.

| Branch | Version | Feature | Status |
|--------|---------|---------|--------|
| release/0.7.0 | 0.7.0 | Hyperlinks (including Markdown), rich footnote and endnote bodies, rich-text clipboard | built, tests pass, not yet checked by eye; see the release notes for what the clipboard does not do yet |
| release/0.7.1 | 0.7.1 | Per-section page setup | planned |
| release/0.7.2 | 0.7.2 | Comments | planned |
| release/0.7.3 | 0.7.3 | Nested tables | planned |
| release/0.7.4 | 0.7.4 | Floating and cropped images | planned |

The order after 0.7.0 is the order of the earlier roadmap, which was set by risk: per-section page
setup is mostly an interface over what layout already does, comments add a new range type, nested
tables change cell content, and floating images change the line breaker, so they come last.

## 0.7.0: hyperlinks, rich footnotes, rich clipboard

Built on branch release/0.7.0. See `docs/RELEASE-0.7.0.md` for what it does and what it leaves out.

- **Hyperlinks.** `Link { range, url, title }` on a paragraph, with the editor commands, the
  Insert > Link… dialog, Ctrl/Cmd+click, and Markdown, DOCX, ODT, RTF, HTML and native files.
  Left for later: PDF link annotations, auto-linking typed addresses, a bookmark picker.
- **Rich footnote and endnote bodies.** A note keeps its text as before and adds `runs` and
  `links`. Imported formatting and links are kept and drawn at the page bottom; the Notes pane
  edits the text and keeps the formatting around the edit. Left for later: formatting buttons
  for a note body in the pane, RTF note formatting, Ctrl+click on a link in a page-bottom note.
- **Rich-text clipboard.** Copy and paste inside Libertum keep formatting, links, notes, pictures
  and paragraph styles; Paste as plain text (Ctrl/Cmd+Shift+V). Left for later: HTML or RTF on the
  system clipboard, which needs a platform clipboard library beside the one the interface toolkit
  uses (a decision to take before it is built; see the release notes).

## 2. Per-section page setup (0.7.1)

Layout already uses each section's own geometry, but the Document pane edits every section at
once. Add a scope control (This section, Whole document) for paper size, orientation, margins,
columns and header/footer options, and a section list or indicator in the inspector.

- Editor: page-setup commands take a section range; undo restores each section.
- Inspector: scope selector and the caret's section name.
- Formats already store sections, so this should need only tests that a per-section edit
  round-trips through DOCX, ODT and RTF.
- Performance: a section edit must repaginate from that section, not from the start.

## 3. Comments (0.7.2)

Review comments anchored to a range: author, date, text and a resolved flag, in a side list
and as a marker in the page margin.

- Model: `Comment { range, author, date, text, resolved }` on a paragraph (ruby-style range).
- UI: Insert > Comment, a Comments pane, resolve, delete, next and previous.
- Formats: native, DOCX (`comments.xml`, range markers and replies), ODT (`office:annotation`),
  HTML (dropped with a notice), Markdown (dropped with a notice), PDF (optional text
  annotations, off by default). Replies may be read as flat comments in the first version.
- Exports never include comments unless the writer asks (AO3 and EPUB never do).
- Open question: author name source (a Settings field).

## 4. Nested tables (0.7.3)

A cell holds blocks today; allow a table inside a cell.

- Model: a cell's content can contain a table; depth limit of 4 for layout cost.
- Layout: cell content height includes the nested table; pagination of rows that contain one
  keeps the row together unless it cannot fit a page.
- Editor: Insert table inside a cell, caret movement in and out, merge and split behave on the
  outer table only.
- Formats: DOCX and ODT (both support it), RTF (currently refused: add `\itap`), HTML, native.
  Markdown has none: flatten with a loss report entry.

## 5. Floating and cropped images (0.7.4)

Today pictures are inline only; floating, cropped and rotated ones are refused on import.

- Model: crop rectangle on an image; floating images with anchor paragraph, offset,
  wrap mode (square, top and bottom, behind, in front).
- Layout: text wraps around a floating image's exclusion box; this is the riskiest change to
  the line breaker and pagination, so it comes last, behind a performance check on the 343-page
  fixture and the 5,000-page autoscroll.
- Cropping first (no layout impact beyond the displayed size), floating second.
- Formats: DOCX `wp:anchor` and `a:srcRect`, ODT `draw:frame` anchoring and `fo:clip`, native,
  HTML (float and object-position), PDF. RTF and Markdown keep the picture inline and report it.
