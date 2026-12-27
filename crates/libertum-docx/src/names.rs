//! Names in Word files that the reader and the writer share.

use libertum_model::{NoteKind, StyleId};

/// The built-in paragraph styles: the `w:styleId` Word gives them, the `w:name` Word writes, and
/// another name some files use.
pub(crate) const BUILTIN_STYLES: [(StyleId, &str, &str, &str); 7] = [
    (StyleId::BODY, "Normal", "Normal", "Body"),
    (StyleId::TITLE, "Title", "Title", "Title"),
    (StyleId::HEADING_1, "Heading1", "heading 1", "Heading 1"),
    (StyleId::HEADING_2, "Heading2", "heading 2", "Heading 2"),
    (StyleId::HEADING_3, "Heading3", "heading 3", "Heading 3"),
    (StyleId::HEADING_4, "Heading4", "heading 4", "Heading 4"),
    (StyleId::QUOTE, "Quote", "Quote", "Quote"),
];

/// Word's sixteen highlight colours (`w:highlight`).
pub(crate) const HIGHLIGHTS: [(&str, [u8; 3]); 16] = [
    ("yellow", [0xFF, 0xFF, 0x00]),
    ("green", [0x00, 0xFF, 0x00]),
    ("cyan", [0x00, 0xFF, 0xFF]),
    ("magenta", [0xFF, 0x00, 0xFF]),
    ("blue", [0x00, 0x00, 0xFF]),
    ("red", [0xFF, 0x00, 0x00]),
    ("darkBlue", [0x00, 0x00, 0x80]),
    ("darkCyan", [0x00, 0x80, 0x80]),
    ("darkGreen", [0x00, 0x80, 0x00]),
    ("darkMagenta", [0x80, 0x00, 0x80]),
    ("darkRed", [0x80, 0x00, 0x00]),
    ("darkYellow", [0x80, 0x80, 0x00]),
    ("darkGray", [0x80, 0x80, 0x80]),
    ("lightGray", [0xC0, 0xC0, 0xC0]),
    ("black", [0x00, 0x00, 0x00]),
    ("white", [0xFF, 0xFF, 0xFF]),
];

/// The element name of a note; the notes part, its root and its marker are named after it.
pub(crate) fn note_name(kind: NoteKind) -> &'static str {
    match kind {
        NoteKind::Footnote => "footnote",
        NoteKind::Endnote => "endnote",
    }
}
