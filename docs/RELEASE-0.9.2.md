# Libertum 0.9.2

This release is about battery life. Libertum now does much less work while you type, scroll and leave the window alone, and large documents open and edit far faster.

## Changes

- **Lower power use while typing.** Typing in a still page no longer redraws extra bands, and unchanged pages, metrics and thumbnails are reused instead of rebuilt.
- **Large documents.** A 770 page, 268K word test document now shows its first screen in under 100 ms (it took about 2.2 seconds) and finishes background pagination in about 2.5 seconds (it took about 4.3).
- **Smarter layout workers.** On battery, documents under 100 pages use two layout workers and longer documents use three. On mains power Libertum uses its normal count.
- **Faster edits in long documents.** Page lookups, section lookups, table of contents checks and footnote numbering no longer scan the whole document, and structural edits stop re-flowing once the pages after them are unchanged.
- **Quieter background work.** Spellcheck, checklist refresh and autosave wait longer on battery in large documents, and chapter page pinning is limited while you type or while pagination runs.
- **Lighter recovery saves.** Large documents use faster compression for recovery files.
- **Graphics.** Libertum asks for the low power GPU by default, skips redraws for hidden windows, and uses cheaper page tinting and image blits.
- **Audio.** Playback on Windows waits on an event instead of polling.
- **Settings.** Clicking inside the Settings window no longer closes it. Only Escape, the Close button or a click outside it does.

## Packaging

- Windows `Libertum-Setup.exe` and `Libertum-Setup-0.9.2.exe`.
- Linux `.deb`, `.rpm`, and `.AppImage`.
- macOS `.dmg` and `.zip` for Apple Silicon and Intel.
- `SHA256SUMS` covers every attached file.

## Notes

- Builds are unsigned. Windows SmartScreen may warn on first run. On macOS right-click the app and choose Open.
- Timings come from one test machine and will differ on yours.
