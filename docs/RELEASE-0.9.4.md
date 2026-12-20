# Libertum 0.9.4

This release trims duplicate code across the workspace, fixes several layout and rendering inconsistencies, and cuts unnecessary background wake-ups and memory copies.

## Changes

- **Quieter battery usage.** Music playback ticks now pause when the window is unfocused or in Focus Mode and slow to once per second on battery. The performance overlay pauses when the window loses focus. Auto frame cap stays at 60 fps on battery, occluded windows clear pending redraw deadlines, macOS now reports battery state, and background spell checks run at background priority.
- **Faster rendering and caches.** Image resizing now borrows the decoded buffer instead of cloning it. Non-variable glyph lookups skip hashing empty variation coordinates. Page cache eviction uses an ordered LRU map, GPU scenes track LRU order and reuse decoded image blobs, vertical text reuses scratch buffers and culls tables against the band, and table cells hash directly without temporary allocations.
- **Less repeated layout work.** Ruby readings are shaped once and cached with their spec instead of being rebuilt three times. Batch paragraph swaps skip renumbering notes when note kinds have not changed.
- **Cleaner shared code.** Added a shared ZIP package container, standard paper matching, and percent decoding in `libertum-formats-common` and wired them into the DOCX, ODT, RTF, HTML, and Markdown crates. Unified ranged paragraph annotation handling in `libertum-model`, table rectangle emission across CPU and PDF rendering, and shared modal card, menu card, and flat button helpers across `libertum-app`. Removed the three unused Phase 0 spike examples.
- **Bug fixes.** Preserved the `upright` flag across batch paragraph swaps, aligned GPU `page_pixel_size` with the CPU renderer for vertical pages, clamped cross-reference ranges to paragraph length, and checked hex digits before slicing DOCX colour strings.

## Packaging

- Windows `Libertum-Setup.exe` and `Libertum-Setup-0.9.4.exe`.
- Linux `.deb`, `.rpm`, and `.AppImage`.
- macOS `.dmg` and `.zip` for Apple Silicon and Intel.
- `SHA256SUMS` covers every attached file.

## Notes

- Builds are unsigned. Windows SmartScreen may warn on first run. On macOS right-click the app and choose Open.
