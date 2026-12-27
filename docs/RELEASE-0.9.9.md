# Libertum 0.9.9

This release removes the unused GPU page renderer, tidies the code and comments, and brings the build documentation up to date.

## Changes

- **GPU page renderer removed.** Pages were already drawn on the processor, so the experimental vello renderer, its capability checks and its smoke tests are gone. The `vello` dependency is dropped, which makes the project quicker to build and smaller to download.
- **Tidier code.** Comments across the project were rewritten in plainer language, and the format readers and writers got a clean up with no change to what they produce.
- **Documentation.** The README, CONTRIBUTING guide, plan and status notes now describe the processor-only renderer and the pinned versions.
- **Continuous integration.** The workflow no longer builds or tests the GPU feature.

## Packaging

- Windows `Libertum-Setup.exe` and `Libertum-Setup-0.9.9.exe`.
- Linux `.deb`, `.rpm`, and `.AppImage` for x86_64 and arm64.
- macOS `.dmg` and `.zip` for Apple Silicon.
- `SHA256SUMS` covers every attached file.

## Notes

- Builds are unsigned. Windows SmartScreen may warn on first run. On macOS right-click the app and choose Open.
