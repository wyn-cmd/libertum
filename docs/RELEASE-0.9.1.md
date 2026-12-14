# Libertum 0.9.1

This release polishes Focus Mode, fixes a strip cache bug under the smaller lightweight cache, adds a running header to the Manuscript template, and ships the product website.

## Changes

- **Focus Mode bar.** The Focus Mode bar now uses segmented controls for bold, italic, and underline with mixed selection state, and adds a Body button beside H1, H2, and H3.
- **Lightweight strip cache fix.** Pinned strips are now capped at half of the handle cache so pinned pages cannot crowd out pages currently in view when Focus Mode uses its smaller cache.
- **Manuscript running header.** New Manuscript documents now add a right-aligned running header with the surname and title on pages after the first page alongside top-right page numbers.
- **Home screen template alignment.** Built-in templates now have a Templates heading and the Add template card uses matching outer border spacing so rows line up cleanly.
- **Product website.** Added the GitHub Pages site with light, dark, and midnight theme previews, direct release download links, and the `site_sample` example for generating screenshots.
- **Test stability.** Fixed a flaky audio test race and cleaned up render and cache paths.

## Packaging

- Windows `Libertum-Setup.exe` and `Libertum-Setup-0.9.1.exe`.
- Linux `.deb`, `.rpm`, and `.AppImage`.
- macOS `.dmg` and `.zip` for Apple Silicon and Intel.
- `SHA256SUMS` covers every attached file.

## Notes

- Builds are unsigned. Windows SmartScreen may warn on first run. On macOS right-click the app and choose Open.
