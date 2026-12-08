# Libertum 0.8.1

This release adds text boxes and chapter items you can copy straight into AO3 fields, makes page numbers survive saving in Word and OpenDocument, and shows the installed version in Settings and the update dialog.

## Changes

- **Text boxes and chapter items.** Insert > Text Box puts a one-cell box below the caret with the caret ready inside it, and nothing already written is overwritten. Insert > Chapter Items opens a hover submenu with Chapter Summary, Chapter Notes and Chapter End Notes. Each item is a bold editable title over an empty body with its own pastel colour. Boxes are ordinary one-column tables with a recognisable style, so programs that keep tables keep the box. They survive a round trip through Libertum files, DOCX, ODT and RTF with their kind, title and text intact.
- **AO3 chapter items.** The AO3 Chapter window now has a Chapter items section with a Copy button for each item. Each item goes to its own AO3 field instead of the chapter body, which also removes it from the chapter word count and tag suggestions. Empty items are skipped and items in several chapters are copied in document order.
- **Page numbers that save.** A page number is now written as a page field in the header or footer the position asks for and read back as the section setting. This covers bottom-centre and top-right numbers, mirrored numbers that switch sides on even pages, and hide on the first page. Existing header and footer text is kept, and a Word footer holding only a page field opens as the setting rather than duplicate text. The same round trip works in ODT and Libertum files.
- **Editor fixes around tables.** Deleting or typing over a selection that crosses a table no longer eats the paragraphs after it, and a partly selected table is left whole. A paragraph is inserted between a box and a neighbouring table so the two do not merge into one in Word and RTF.
- **Version shown in the app.** Settings shows Installed version and the update dialog shows the latest and installed versions side by side.
- The release workflow now marks each release as Latest explicitly, so the update checker follows the version you just published.

## Not in this release

- **Editing box structure.** Row and column changes, merge and split, and Table-menu styles are ignored on a box. Delete Table still removes the whole box.
- **Work skins in the beta reader and audio output on Windows and macOS.** Work skins are still not available. Audio output on Windows and macOS is now written (winmm and AudioQueue) but has only been compile-checked. See decisions.md, 2026-12-08.

## Packaging

- Windows `Libertum-Setup.exe` and `Libertum-Setup-0.8.1.exe`.
- Linux `.deb`, `.rpm` and `.AppImage`.
- macOS `.dmg` and `.zip` for Apple Silicon and Intel.
- `SHA256SUMS` covers every attached file.

## Notes

- Builds are unsigned. Windows SmartScreen may warn on first run. On macOS right-click the app and choose Open.
- Windows and macOS were built in CI but the new box, chapter item and page number behaviour was exercised on Linux only.
