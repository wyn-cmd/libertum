# Libertum 0.7.1

A performance and polish release: pages keep scrolling smoothly on slower machines, the caret
looks like the text being typed, and more pages stay ready either side of the view.

This is a patch release. The 0.7.x roadmap's per-section page setup is not part of it.

## Changes

- **Page sharpness while scrolling.** Settings has a new **Page sharpness while scrolling** choice, **Auto** or **Always sharp**. Pages in view are always rastered at full resolution. With **Auto**, the pages being prepared around the view may be rastered at 2/3, 1/2 or 1/3 of the screen's resolution and stretched until they scroll in, which costs less processor and graphics work while scrolling. A frame-rate governor measures the rate during a scroll against the lower of the frame-rate limit and the display's refresh rate; it steps down only after three slow samples in a row and probes back up after several samples near the limit, waiting longer after a failed probe so it does not switch back and forth. The tier it settles on is saved, so later sessions start from it. The performance pill (Settings > Show performance) shows the current ring resolution as a percentage and changes colour with it.
- **Frame-rate limit changes restart the search.** Changing the limit, or switching between **Auto** and **Always sharp**, starts the calibration again from full resolution.
- **A window out of focus redraws once a second.** Unattended scripted and benchmark runs are exempt.
- **The caret follows the text.** A bold caret is a heavier bar, and an italic caret leans right at the angle the renderer uses: the synthetic slant when the font has no italic face, otherwise the angle the italic face declares. Vertical text keeps a horizontal bar across the column.
- **More pages stay ready.** The strip cache grows from 160 MB to 200 MB and keeps 15 pages either side of the view (was 10), so scrolling back a screenful or two stays instant. Pinned chapter pages are still budgeted so they cannot crowd out the pages being read.
- **Faster flings do less work.** During a fling only the pages in view are rastered; the ring around them waits until the scroll slows and then catches up. Reduced-resolution ring pages get their sharp render when the render worker is otherwise idle.
- **The checklist scope popup scrolls.** Its list is capped at 220 points, so a long story no longer pushes the buttons off the screen.
- **Internal.** MCP tests each get a free port instead of sharing the default one, and each raster logs its page, scale, strip count and duration at debug level.

## Not in this release

- **Per-section page setup.** The roadmap's next feature is not part of 0.7.1.
- **A manual sharpness tier.** The setting offers **Auto** and **Always sharp** only; the intermediate tiers are chosen by the governor.
- **A precise italic angle for every font.** A font without an italic face is drawn at a synthetic slant, and the caret uses that same angle. Where no italic text precedes the caret, it falls back to 14 degrees until there is text to measure.
- **Verification by eye.** The adaptive sharpness, the background frame cap and the slanted caret are covered by unit tests and builds, but were not checked on a real desktop on each platform.

## Packaging

- Windows: `Libertum-Setup.exe` and `Libertum-Setup-0.7.1.exe`.
- Linux: `.deb`, `.rpm` and `.AppImage`.
- macOS: `.dmg` and `.zip` for Apple Silicon and Intel.
- `SHA256SUMS` covers every attached file.

## Notes

- Builds are unsigned. Windows SmartScreen may warn on first run; on macOS, right-click the app and choose **Open**.
- The first scroll after installing may run at full resolution while **Auto** measures; it settles within a few seconds of scrolling.
