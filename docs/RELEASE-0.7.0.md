# Libertum 0.7.0

Three features that belong together: hyperlinks, formatted footnotes and a clipboard that keeps formatting.

## Changes

- **Hyperlinks.** A paragraph can now hold links: a range of its text with an address and an optional tooltip. **Insert > Link…** (Ctrl+K, Cmd+K on a Mac) links the selected text, or inserts new text as a link; the same dialog edits the link the caret is in and has **Remove Link** and **Open**. Ctrl+click (Cmd+click on a Mac) a link on the page opens it; a link to a bookmark (`#name`) moves the caret there. Link text is drawn blue and underlined on the page and in PDF.
- **Markdown.** `[text](address "title")` is read into the model, and a link added in the app is written back as Markdown. An edited paragraph keeps its links as before; an unedited file still opens and saves byte for byte. Links are no longer reported as lost, and the "a hyperlink is shown as its text" warning is gone.
- **Word, OpenDocument, RTF and HTML.** Links are read and written: `w:hyperlink` with an external relationship or an anchor (Word's own contents entries, which point at `_Toc` bookmarks, are still rebuilt rather than kept as links), `text:a`, a `HYPERLINK` field, and `<a href>`. Word is given the usual blue and underline on the link text; Libertum takes that look off again when it reads the file, so removing a link leaves plain text. RTF links carry no colour or underline of their own.
- **Libertum files.** Links are stored in `.lbtd`; older files open as before.
- **AO3 and EPUB export.** Web and email links are written as `<a href>`. A link to a bookmark, or to any other kind of address, is written as plain text.
- **Footnotes and endnotes keep their formatting and links.** A note body is still plain text first (search, word count and the Notes pane use that), with formatting and links over ranges of it. Word, OpenDocument and HTML notes are read with their bold, italic, underline, colour, highlight, size and links, and written back the same way; Word links in a note are written as `HYPERLINK` fields, because a note part has no relationships of its own. The page-bottom note and its number are drawn with the formatting, in blue and underlined for a link. Libertum files store it; older files open as before. A note of several paragraphs, or with a table or picture, is still flattened to one paragraph of text, with a warning. Editing a note in the Notes pane changes its text and keeps the formatting around the edit: a stretch you delete loses its formatting, and text you add takes none.
- **Copy and paste inside Libertum keep everything.** Copying text and pasting it in the same or another open document keeps its character formatting, links, footnotes, pictures and paragraph styles (a style the other document lacks becomes Body; lists start a new list; a bookmark whose name is taken is left off). Pasting is one undo step. **Paste as plain text** (Ctrl+Shift+V, Cmd+Shift+V on a Mac, or in the right-click menu) pastes the text alone. Libertum pastes the formatted copy only while the clipboard still holds the text it copied; anything copied elsewhere in the meantime pastes as plain text.
- **Safety.** Only `http`, `https` and `mailto` addresses are ever opened. A `file:` or `javascript:` link can be stored in a file you open, but clicking it does nothing, and the dialog does not accept one.

## Not in this release

- **Rich text from other programs.** Text copied in Word, a browser or LibreOffice still pastes as plain text, and text copied in Libertum pastes as plain text elsewhere. The interface toolkit's clipboard carries plain text only. Carrying HTML or RTF would need a second clipboard library (arboard, MIT or Apache-2.0, supports HTML on all three systems), and on Linux its Wayland support depends on the desktop: GNOME does not offer the protocol it needs, so it would fall back to X11 and be unreliable there. I stopped short of adding it; say if you want it, and it should be tried on each system by hand.
- Formatting buttons for a footnote body in the Notes pane: the text box the interface toolkit provides reports no selection, so formatting arrives from imported files and from copying.
- RTF footnote formatting: an RTF note is still read and written as plain text, with a warning.
- A link inside a page-bottom footnote is drawn as a link but cannot be Ctrl+clicked; AO3 and EPUB export do not write footnotes at all, as before.
- PDF links are blue and underlined but not clickable: link annotations over arbitrary text ranges need line geometry from the layout, and were left out.
- Typed or pasted web addresses are not turned into links by themselves.
- Creating a link to a bookmark from the dialog is possible by typing `#name`; there is no bookmark picker.
- EPUB export of internal links is not done.

## Packaging

- Windows: `Libertum-Setup.exe` and `Libertum-Setup-0.7.0.exe`.
- Linux: `.deb`, `.rpm` and `.AppImage`.
- macOS: `.dmg` and `.zip` for Apple Silicon and Intel.
- `SHA256SUMS` covers every attached file.

## Notes

- Builds are unsigned. Windows SmartScreen may warn on first run; on macOS, right-click the app and choose **Open**.
- Not checked: a link or a formatted footnote opened in Word, LibreOffice or Pages by eye; the link dialog, Ctrl+click and copy and paste on a real desktop on each platform; Windows and macOS builds (the macOS compile check was not run: the target is not installed here).
