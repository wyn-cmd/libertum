# Libertum 0.9.3

This release builds on 0.9.2 with further battery savings, OC character support in the import popup, and consistent click handling inside every modal popup.

## Changes

- **Quieter music playback ticks.** The music progress timer now sleeps in a single background thread instead of spawning a new thread every 250 ms.
- **Smarter background pagination waiting.** The background paginator sleeps for the exact remaining quiet period instead of waking up every 50 ms.
- **Steadier caret while typing.** Caret blink ticks that arrive right after a keystroke or move keep the caret visible instead of causing an extra flicker.
- **Save unfound characters as OCs.** When a character search in the import popup finds no match on AO3, you can save the name directly as an original character.
- **Popups stay open on inside clicks.** Clicking inside any modal popup no longer closes it. Only Escape, the Close button, or a click outside it does.

## Packaging

- Windows `Libertum-Setup.exe` and `Libertum-Setup-0.9.3.exe`.
- Linux `.deb`, `.rpm`, and `.AppImage`.
- macOS `.dmg` and `.zip` for Apple Silicon and Intel.
- `SHA256SUMS` covers every attached file.

## Notes

- Builds are unsigned. Windows SmartScreen may warn on first run. On macOS right-click the app and choose Open.
