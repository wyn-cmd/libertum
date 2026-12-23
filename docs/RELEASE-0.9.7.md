# Libertum 0.9.7

This release lowers graphics memory use at high zoom, makes scrollbar dragging cheaper, and fixes three editor bugs.

## Changes

- **Less graphics memory at high zoom.** Parts of a page outside the window are no longer sent to the graphics card. Scrolling at 400% zoom in a 1920x1080 window went from about 570 MB of graphics memory to about 150 MB on Intel graphics.
- **Cheaper scrollbar dragging.** Dragging the scrollbar moves the page without rebuilding the whole window each time, which takes about 5% less processor time.
- **Fixes.** The caret no longer disappears a few seconds after you stop typing, the first frame of a mouse wheel scroll no longer stands still, and a selection dragged past the edge of the window no longer keeps scrolling after you let go.
- **Documentation.** Refreshed `README.md` with light/dark editor previews, a table of contents, and grouped feature sections.

## Packaging

- Windows `Libertum-Setup.exe` and `Libertum-Setup-0.9.7.exe`.
- Linux `.deb`, `.rpm`, and `.AppImage` for x86_64 and arm64.
- macOS `.dmg` and `.zip` for Apple Silicon.
- `SHA256SUMS` covers every attached file.

## Notes

- Builds are unsigned. Windows SmartScreen may warn on first run. On macOS right-click the app and choose Open.
