# Libertum 0.8.0

This release puts QR codes in documents, previews a chapter the way AO3 will show it, orders the
story checklist on a timeline, opens Settings from the start screen, and lets you drag the sidebar
edge.

## Changes

- **QR codes in documents.** Insert > QR code opens a pop-up with a live preview. The code goes on
  its own centred line; left and right can be chosen, and Justify draws as centre. A code is stored
  as an inline picture named `qr:<text>`, so its text survives a round trip through DOCX, ODT and
  Libertum's own format. Format > "Edit QR code..." changes it later as one undo step. New documents
  use error correction Medium, a 4-module quiet zone and 144 pt, and the pop-up shows how much text
  fits. The encoder is Nayuki's `qrcodegen` in the new `libertum-qr` crate; the `rqrr` reader used to
  check the codes is a test-only dependency and is not in the shipped binary.
- **QR codes on AO3.** Plain HTML and EPUB write the code as a PNG with the text as its alt text.
  AO3 cannot host pictures, and the block-glyph version came out ragged in testing, so Settings >
  "QR codes in AO3 chapters" can use goQR.me or QR Gen instead. Picking a service is not enough: it
  is used only after you acknowledge the notice. The code's text goes in the picture's address,
  every reader's browser contacts the service, and a service that changes or closes breaks chapters
  already posted. Libertum itself sends nothing. With no service chosen, an exported chapter says
  `[QR Code]` where the code belongs.
- **AO3 beta reader.** View > AO3 beta reader exports each chapter the way AO3 takes it, reads it
  back and draws it in a read-only pageless view styled from AO3's own sheets. You can select, copy
  and find text, switch the browser and screen width, and right-click a selection to highlight it
  or correct the underlying writer's paragraph. The reader is a mode of the main window; leaving it
  puts your document back, and the reader is closed first when the document or window closes so
  nothing is saved from it.
- **Checklist timeline.** Checklist points can be placed on a timeline with a chapter and a
  when/where label. The Timeline tab lists them in order, shows what is still unplaced, and lets you
  cross off and undo events.
- **Settings and page defaults from the start screen.** A gear button beside "Choose a Template"
  opens the same Settings window as View > Settings. Settings gains "Page for new documents": paper,
  orientation and margins for the next Blank or Book document. Manuscript and documents added as
  templates keep their own page setup.
- **Sidebar and right-click fix.** The inspector edge can be dragged to resize it, and the width is
  saved on release. Right-clicking selected text now keeps the selection and opens the menu; the
  caret moves only when you click outside the selection.
- The decisions log records the AO3 sanitiser findings, the QR service trade-off and what was and
  was not checked. `docs/qr-services.md` lists the services considered.

## Not in this release

- **Work skins in the beta reader.** Not supported yet.
- **A live AO3 comparison.** The reader reproduces AO3's saved stylesheets, not a live page, and
  the service picture was not checked on AO3 itself. Work skins and a chapter whose text AO3 changed
  are not handled; a correction across two paragraphs is refused.
- **Windows and macOS checks of the new UI.** The builds are made in CI, but the QR pop-up, beta
  reader, timeline, settings and sidebar drag were exercised on Linux only.
- **Audio output on Windows and macOS.** Still unavailable; unchanged from 0.7.2.

## Packaging

- Windows: `Libertum-Setup.exe` and `Libertum-Setup-0.8.0.exe`.
- Linux: `.deb`, `.rpm` and `.AppImage`.
- macOS: `.dmg` and `.zip` for Apple Silicon and Intel.
- `SHA256SUMS` covers every attached file.

## Notes

- Builds are unsigned. Windows SmartScreen may warn on first run; on macOS, right-click the app
  and choose **Open**.
- A QR code that uses a service puts its text in a public web address. Do not use one for anything
  private.
