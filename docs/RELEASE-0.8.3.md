# Libertum 0.8.3

Settings now offers 120 and 144 as fixed frame rate limits, typing in a long document does far less work, and the Chapter Items hover card lines up with its menu row. This release also adds benchmarks and examples for measuring large documents and tables.

## Changes

- **Higher frame rate limits.** Settings > Frame rate limit now includes 120 and 144 alongside No limit, 30, 60, 90 and Auto. Both new choices are fixed caps. Auto is unchanged and still steps through the rates the display can deliver.
- **Typing in long documents.** `DocView::sync` no longer builds a snapshot for a paragraph the edit did not touch, and page hashes are refreshed only up to the last page the edit rebuilt when the page count did not change and nothing was published in between. A test types 120 characters at the start, middle and end of a long generated book and compares the published hashes with a layout built from scratch after every keystroke.
- **Table structure edits.** Inserting or removing a table row no longer re-paginates once for each paragraph that comes or goes. The layout drops its pages once and lays them out again, using new `insert_paragraph_unpaginated` and `remove_paragraph_unpaginated` methods in `libertum-layout`.
- **Chapter Items card position.** The hover card under Insert > Chapter Items now starts alongside the Chapter Items row instead of at the top of the menu. Menu row heights and padding are shared between the menu and the card so the two stay in step.
- **Measuring large documents.** New examples build a manuscript-shaped Libertum file and report the UI thread cost of one typed character. Two new Criterion benches cover full pagination and cell edits in documents with up to 30,000 table rows, and a plain Rust bench times a row insertion the way the app handles it.

## Not in this release

- No 120 Hz or 144 Hz display was available here, so the two new caps were checked by unit tests only.
- Work skins in the beta reader are still not available.
- The new benchmarks record timings on this machine and are not promises for other hardware.

## Packaging

- Windows `Libertum-Setup.exe` and `Libertum-Setup-0.8.3.exe`.
- Linux `.deb`, `.rpm` and `.AppImage`.
- macOS `.dmg` and `.zip` for Apple Silicon and Intel.
- `SHA256SUMS` covers every attached file.

## Notes

- Builds are unsigned. Windows SmartScreen may warn on first run. On macOS right-click the app and choose Open.
- A fixed cap can only lower the rate, so 120 on a 60 Hz display still shows 60.
