# Libertum 0.7.2

This release reads Word 97-2003 `.doc` files, gives the frame rate limit an Auto setting that
climbs while scrolling stays smooth, and makes an assistant easier to connect and more useful
once it is connected.

## Changes

- **Word 97-2003 import.** A new `libertum-doc` crate reads the compound file, piece table,
  formatting pages, style sheet, font table and section properties, and opens a `.doc` as a new
  unsaved document. Text, character and paragraph formatting, section layout, headers and footers
  and page-number fields come across; pictures, tables, notes, lists, borders and tab stops do not,
  and the import says what it left out. A text box in a header and a straight line in a paragraph
  are placed using the drawing records, so the cover page this was written for lays out close to
  the reference render. Headers and footers can now carry a font, though DOCX, ODT and RTF saves
  still write plain header text.
- **Auto frame rate limit.** Settings > Frame rate limit now has **Auto** as the default where
  "No limit" used to be. It starts at 60 fps and, after four windows of scrolling close to what
  the current step delivers on the display, tries half the refresh rate and then the refresh rate
  itself (72 and 144 on a 144 Hz screen). A step that does not hold is undone and tried again after
  a longer wait. The page-sharpness governor now measures against the delivered rate, so a fixed
  cap of 90 on a 144 Hz screen no longer looks like a shortfall and lowers page sharpness.
- **MCP token that survives a restart.** The token is made once and stored in `settings.toml`,
  which is written mode 0600 on Unix. A client connected once keeps working across launches;
  **New token** replaces it and disconnects every client. Settings offers buttons that copy a
  Claude Code command, a JSON config for other tools, and a Claude Desktop config.
- **More assistant tools.** `format_range` now sets font, size, colour, highlight, super/subscript
  and letter spacing. New tools format paragraphs and lists, set headers and footers and page
  setup, set links, and report the current format and page layout. Each edit is one undo step and
  is described in the approval prompt. Links are limited to http, https and mailto.
- **Claude Desktop through stdio.** `libertum --mcp-stdio` forwards JSON-RPC lines to the running
  app and needs no Node or extra program. It reads the token and address from Libertum's own
  files, accepts only loopback addresses, and writes nothing but protocol messages to standard
  output.
- The documentation now covers connecting an assistant, and the decisions log records the
  choices behind `.doc` import, Auto and the MCP changes.

## Not in this release

- **Per-section page setup.** Still the next roadmap feature.
- **Writing `.doc`.** Import is read only; Save asks for another format.
- **Pictures, tables, lists and notes from `.doc`.** Only one cover page was available to test
  against, so other Word files will lose more.
- **Claude Desktop itself.** The bridge was checked against Claude Code and a real protocol
  exchange; the desktop app is not installed on the machine used to build this release. Windows
  and macOS are also unchecked.
- **Auto on other refresh rates.** The steps were tested in unit tests, not on 120, 90 or 144 Hz
  displays.

## Packaging

- Windows: `Libertum-Setup.exe` and `Libertum-Setup-0.7.2.exe`.
- Linux: `.deb`, `.rpm` and `.AppImage`.
- macOS: `.dmg` and `.zip` for Apple Silicon and Intel.
- `SHA256SUMS` covers every attached file.

## Notes

- Builds are unsigned. Windows SmartScreen may warn on first run; on macOS, right-click the app
  and choose **Open**.
- Auto starts each run at 60 fps; it is not saved between sessions.
