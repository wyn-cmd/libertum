# Libertum 0.9.5

This release cuts work done during typing, scrolling, and pointer movement, adds per-document ignored spelling words, hooks up word deletion shortcuts, and trims unused vendored code and old example programs.

## Changes

- **Lighter typing, scrolling, and pointer handling.** Keystroke redraws wait briefly for finished page strips so an edit draws one frame instead of two. Pointer movement is coalesced once per frame and skipped in subscriptions unless a drag is active. Scrolling now steps directly inside the canvas and notifies the app only when visible pages change or motion settles. Background spelling waits until the page stops moving.
- **Battery and power checks.** Auto frame cap stays at 60 fps on battery and re-evaluates when power state changes. Battery lookups are cached for 30 seconds and refreshed on a background thread so slow OS queries do not stall the UI. Documents without audio players skip player searches during edits, scrolling, and saving.
- **Per-document ignored spelling words.** Words marked as accepted are stored with the document across native, DOCX, and ODT round trips, with undo support.
- **Editing shortcuts.** Ctrl+Backspace and Ctrl+Delete (Option on macOS) now delete whole words along with adjacent whitespace when the page has focus.
- **Clean-up.** Removed unused Android, iOS, web, and Orbital backends plus old changelogs from the vendored `winit` crate. Dropped nine obsolete phase example programs and unused helpers. Shared RTF encoding controls, cross-reference and date field refreshes, caret splits for page and section breaks, and new document setup.
- **Website refresh.** Updated the project site layout, styling, and interactive scripts for 0.9.5.

## Packaging

- Windows `Libertum-Setup.exe` and `Libertum-Setup-0.9.5.exe`.
- Linux `.deb`, `.rpm`, and `.AppImage`.
- macOS `.dmg` and `.zip` for Apple Silicon and Intel.
- `SHA256SUMS` covers every attached file.

## Notes

- Builds are unsigned. Windows SmartScreen may warn on first run. On macOS right-click the app and choose Open.
