//! Plain text, for the `.txt` export.

use libertum_model::{Block, Document, NoteKind, Paragraph, Table, TableCell, TableRow};

use crate::{Chapter, chapter_blocks};

/// The whole document as text: paragraphs separated by blank lines, table rows as tab-
/// separated cells, and the footnotes and endnotes collected at the end.
pub fn document_text(document: &Document) -> String {
    let mut out = text_blocks(document.body().iter());
    let notes = notes_text(document);
    if !out.is_empty() && !notes.is_empty() {
        out.push_str("\n\n");
    }
    out + &notes
}

/// The text of one chapter, heading included.
pub fn chapter_text(document: &Document, chapter: &Chapter) -> String {
    // The summary and notes are about the chapter, not part of it: tag suggestions drawn
    // from this text should not count their words.
    let blocks = chapter_blocks(document, chapter).into_iter();
    text_blocks(blocks.filter(|block| !crate::html::is_chapter_item(block)))
}

fn text_blocks<'a>(blocks: impl Iterator<Item = &'a Block>) -> String {
    let parts: Vec<String> = blocks
        .filter_map(|block| match block {
            Block::Paragraph(paragraph) if paragraph.props.toc_target.is_some() => None,
            Block::Paragraph(paragraph) => Some(paragraph.text().to_owned()),
            Block::Table(table) => Some(table_text(table)),
        })
        .collect();
    parts.join("\n\n")
}

fn table_text(table: &Table) -> String {
    let cell_text = |cell: &TableCell| {
        let paragraphs: Vec<&str> = cell.paragraphs.iter().map(Paragraph::text).collect();
        paragraphs.join(" ")
    };
    let row_text = |row: &TableRow| {
        let cells = row.cells.iter().filter(|cell| !cell.merged_into_above);
        cells.map(cell_text).collect::<Vec<_>>().join("\t")
    };
    table
        .rows
        .iter()
        .map(row_text)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Footnotes and endnotes in document order, numbered. Their reference marks stay in the
/// paragraph text. This section gives the reader the note bodies.
fn notes_text(document: &Document) -> String {
    let mut out = String::new();
    let mut number = 0usize;
    for paragraph in document.paragraphs() {
        for note in paragraph.notes() {
            number += 1;
            let kind = match note.kind {
                NoteKind::Footnote => "Footnote",
                NoteKind::Endnote => "Endnote",
            };
            out.push_str(&format!("{number}. {kind}: {}\n", note.text));
        }
    }
    out.trim_end().to_owned()
}
