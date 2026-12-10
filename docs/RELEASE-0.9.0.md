# Libertum 0.9.0

Focus Mode gives you a quiet writing view with only the text, a minimal formatting bar and a lighter way of drawing pages.

## Changes

- **Focus Mode.** Choose View > Focus Mode or press Ctrl+Shift+F (Shift+Cmd+F on macOS) to switch to a stripped-back writing view. It hides the full toolbar, sidebar and page thumbnails, switches to pageless layout while active, and restores your previous layout when you exit.
- **Minimal focus bar.** While Focus Mode is on, a centred bar offers bold, italic, underline, Heading 1 to Heading 3, bulleted lists and an Exit Focus button.
- **Lightweight page rendering.** Focus Mode enables a lite rendering path (`PageRenderer::set_lite`) that skips watermarks, draws plain tables, reduces and dithers large pictures (`ImageRole::Picture`) while keeping QR codes crisp (`ImageRole::QrCode`), and shows placeholders for linked video and audio.
- **Smaller strip cache.** While Focus Mode is active, the document view lowers its strip cache and kept-page budget (`LITE_HANDLE_CACHE_BYTES` and `LITE_KEEP_PAGES`) and clears sidebar chapter pins.
- **Benchmarking.** A new `focus_cost` example in `libertum-app` measures cold and warm page rasterisation times in both normal and lightweight modes.

## Not in this release

- Work skins in the beta reader are still not available.
- Per-section page size remains open.

## Packaging

- Windows `Libertum-Setup.exe` and `Libertum-Setup-0.9.0.exe`.
- Linux `.deb`, `.rpm` and `.AppImage`.
- macOS `.dmg` and `.zip` for Apple Silicon and Intel.
- `SHA256SUMS` covers every attached file.

## Notes

- Builds are unsigned. Windows SmartScreen may warn on first run. On macOS right-click the app and choose Open.
