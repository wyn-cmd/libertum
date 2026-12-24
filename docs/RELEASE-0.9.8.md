# Libertum 0.9.8

This release adds automatic capitals while you type, uses less power when scrolling, opens long documents faster, and brings a new logo.

## Changes

- **Automatic capitals.** The first word of a sentence or paragraph gets its capital as you type, with a dotted line under it until the text cursor reaches it. Right-click the word to change it back, or press Ctrl+Z. Abbreviations, initials, addresses, list items, table cells and pasted text are left alone. It is on by default, and you can turn it off in Settings > Corrections.
- **Less power when scrolling.** Text and graphics that did not change between frames are reused. On a Linux laptop with Intel graphics, scrolling a 400,000-word document took 9 to 14% less processor time and 19 to 28% less graphics time than 0.9.7.
- **Cheaper page edges and shadows.** Page strips that are fully opaque skip blending, which cut their graphics time by about 35% in a test on Intel graphics, and the page shadow uses half as many rectangles, which cut its graphics time by about 33%. Page and glyph caches also look things up faster, and unchanged parts of a buffer are no longer sent to the graphics card.
- **Faster opening of long documents.** Laying out a 1,318-page document takes about 12% less time.
- **New logo.** A quill replaces the crow: white on coral, or coral on black when Libertum is dark. The running app's icon follows the theme on Windows, macOS and Linux with X11. On Wayland, and in launchers and shortcuts, it stays white on coral.

## Packaging

- Windows `Libertum-Setup.exe` and `Libertum-Setup-0.9.8.exe`.
- Linux `.deb`, `.rpm`, and `.AppImage` for x86_64 and arm64.
- macOS `.dmg` and `.zip` for Apple Silicon.
- `SHA256SUMS` covers every attached file.

## Notes

- Builds are unsigned. Windows SmartScreen may warn on first run. On macOS right-click the app and choose Open.
