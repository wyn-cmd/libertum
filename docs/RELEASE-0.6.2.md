# Libertum 0.6.2

## Changes

- **Insert > Section Break works again.** The entry in the Insert menu and toolbar now splits the paragraph at the caret, marks the second half as a section start and gives it a section of its own, carrying the page setup, headers and columns of the section being left. It is one undo step, and redo puts it back. 0.6.1 shipped a patch for this menu entry that referred to methods that do not exist and stopped the app from compiling; the underlying model operation and editor command now exist and have tests.
- **AO3 tag suggestions stop rescanning the story.** The full character names used by a chapter window were worked out from the whole document on every click and every re-rank. They are now kept with the document id and revision they were read at, so an unchanged document is scanned once and an edit makes the next window read the new names. A document other than the open one is never served from the cache.
- **A trackpad fling starts when the fingers lift.** On Wayland the compositor sends an empty wheel event when a gesture ends. The canvas now passes that event on, and the app starts the fling from the movement of the last moment instead of waiting for its idle timer, which showed as a stop followed by a jump. Ordinary wheel notches and slow drags are unaffected.
- **`LIBERTUM_SCROLLTRACE=1`** prints each trackpad event and glide frame with a timestamp, for telling late input from uneven frames when looking at a stuttering fling. Unset, it costs nothing.
- **The app tests live in their own files.** The update-loop and Date & Time test modules moved out of `app.rs` into `src/app/tests.rs` and `src/app/date_time_tests.rs`, with their tests unchanged. Nothing in the application changed with them.

## Packaging

- Windows: `Libertum-Setup.exe` and `Libertum-Setup-0.6.2.exe`.
- Linux: `.deb`, `.rpm` and `.AppImage`.
- macOS: `.dmg` and `.zip` for Apple Silicon and Intel.
- `SHA256SUMS` covers every attached file.
- Existing installations are offered 0.6.2 by the in-app updater; on Linux the `.deb` and `.rpm` install themselves through the desktop's administrator prompt.

## Notes

- Builds are unsigned. Windows SmartScreen may warn on first run; on macOS, right-click the app and choose **Open**.
- The new section starts a section with the same settings as the old one; changing those settings still happens in the Layout and Section panes. Deleting a section break by Backspace is not supported yet — Undo removes it.
- The name cache and the scroll-trace switch change no saved file or exported document. No document format changed incompatibly; files opened and saved by 0.6.1 still open.
- The fling change was checked on Wayland with a trackpad; X11, macOS and Windows scrolling were not measured. Frame pacing and the cost of the name cache were not measured.
