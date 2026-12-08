# Libertum 0.8.2

This release adds audio output on Windows and macOS, shows licences in Settings, replaces the folders dependency with code in the tree, and makes the Auto theme find a dark or light choice on more Linux desktops.

## Changes

- **Audio on Windows and macOS.** Players now use waveOut on Windows and AudioQueue on macOS. Both use the same output path as Linux, with four short buffers and device-level latency reporting. Clips with more than two channels are downmixed to stereo using a fixed channel layout, with centre and surround sounds lowered and the low-frequency channel left out. MP3 files without a length header now get their duration by reading packet headers, so the progress bar and seeking work. Neither backend needs an SDK header. They are compile-checked on both targets but have not been run with a sound device here.
- **About in Settings.** Settings has an About section with the installed version, the system it is running on and five in-place notices. Libertum, third-party licences, the Mozilla Public License, dictionary licences and all built libraries can be read there without leaving Settings. A generator in `tools/gen-notices.py` rebuilds the notice texts from Cargo metadata and the bundled licence files, and a test fails when a built library is missing from the list.
- **Folders without a dependency.** The `directories` crate is gone, along with its MPL-licensed `option-ext` dependency. In-tree code now resolves the same config and data folders on Linux, macOS and Windows, so existing settings and recovery snapshots stay where they are. The Windows path uses the known-folder API rather than an environment variable.
- **Auto theme on Linux.** When the system gives no preference, Libertum now checks Cutefish, KDE and GNOME settings in that order before falling back. The theme setting is called Auto and the app says whether it is following a dark or light choice, or could not tell.
- The licence notes now record which libraries are built in and that MPL texts ship with the app.

## Not in this release

- **Sound verified on real Windows and macOS machines.** The backends compile for both targets and the downmix and MP3 tests pass, but playback was not heard on either system.
- **Work skins in the beta reader.** Still not available.
- **Windows and macOS folder and theme paths on real machines.** The Linux paths were compared against the old dependency and the Windows and macOS code was type-checked and exercised under Wine where possible, not run natively.

## Packaging

- Windows `Libertum-Setup.exe` and `Libertum-Setup-0.8.2.exe`.
- Linux `.deb`, `.rpm` and `.AppImage`.
- macOS `.dmg` and `.zip` for Apple Silicon and Intel.
- `SHA256SUMS` covers every attached file.

## Notes

- Builds are unsigned. Windows SmartScreen may warn on first run. On macOS right-click the app and choose Open.
- Audio devices are opened only while a clip plays.
