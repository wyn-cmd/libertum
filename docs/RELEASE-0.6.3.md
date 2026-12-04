# Libertum 0.6.3

## Changes

- **Zooming no longer blanks the page while the new scale renders.** The stand-in picture shown before a render completes was chosen from which strip plans existed, not from which strips were still in the cache. The cache evicts the oldest strips first, which are exactly the stand-ins, so a plan could outlive its strips and produce a blank page. Stand-ins are now judged by what the cache holds: a plan is skipped when none of its strips remain, and the one covering the most of the page is used, with the nearest scale breaking a tie.
- **The page before an edit is kept as a stand-in only while enough of it is still there.** The previous plan at the same scale is drawn sharp while at least half its strips are cached; below that, a cached picture at another scale is used and drawn smoothed, so a partly evicted old page does not mask a better stand-in.
- A regression test zooms to an unrendered scale fifty times with the strips of one plan cached and another plan's strips evicted, and checks that the cached page is the one drawn each time.

## Packaging

- Windows: `Libertum-Setup.exe` and `Libertum-Setup-0.6.3.exe`.
- Linux: `.deb`, `.rpm` and `.AppImage`.
- macOS: `.dmg` and `.zip` for Apple Silicon and Intel.
- `SHA256SUMS` covers every attached file.
- Existing installations are offered 0.6.3 by the in-app updater; on Linux the `.deb` and `.rpm` install themselves through the desktop's administrator prompt.

## Notes

- Builds are unsigned. Windows SmartScreen may warn on first run; on macOS, right-click the app and choose **Open**.
- This changes only the temporary picture shown until a zoom or edit finishes rendering. Nothing is saved differently, and no document format changed incompatibly; files opened and saved by 0.6.2 still open.
- The choice of stand-in was not measured on a trackpad or on a 500-page document, and no timing comparison was made against 0.6.2.
