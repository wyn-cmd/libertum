# Libertum 0.9.6

This release improves frame pacing on high-refresh displays, adds partial redraw support through a vendored copy of `iced_wgpu`, adds Linux arm64 builds, and drops Intel macOS builds.

## Changes

- **Smoother frame pacing.** Frame caps close to an even fraction of the display refresh rate now lock to that exact number of refreshes so frames stay on screen evenly. The vendored Wayland backend also tracks `wp_presentation` feedback so timers align with real display refreshes instead of drifting.
- **Auto frame cap memory.** Auto mode picks even refresh divisors starting at 60 fps or higher, remembers the rate reached between sessions, and recalculates when moving between displays with different refresh rates.
- **Lower idle and redraw work.** Added a vendored `iced_wgpu` 0.14.0 crate for partial redraws, with `ICED_FULL_REDRAW=1` available to force full-frame drawing when checking rendering issues. Frame subscriptions only broadcast when animations or the performance overlay need them.
- **Platform builds.** Added Linux arm64 `.deb`, `.rpm`, and `.AppImage` packages in CI, releases, and the self-updater. Removed macOS Intel (`x86_64`) builds.
- **Clean-up.** Removed a stale `allow(dead_code)` annotation in app state and updated third-party licence notes for vendored `iced_wgpu`.

## Packaging

- Windows `Libertum-Setup.exe` and `Libertum-Setup-0.9.6.exe`.
- Linux `.deb`, `.rpm`, and `.AppImage` for x86_64 and arm64.
- macOS `.dmg` and `.zip` for Apple Silicon.
- `SHA256SUMS` covers every attached file.

## Notes

- Builds are unsigned. Windows SmartScreen may warn on first run. On macOS right-click the app and choose Open.
