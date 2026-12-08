//! Text boxes and chapter items survive saving in every format that keeps tables.

use libertum_docx::Docx;
use libertum_model::{Block, BoxKind, Document, Paragraph};
use libertum_native::Native;
use libertum_odt::Odt;
use libertum_rtf::Rtf;

fn document() -> Document {
    let mut document = Document::new();
    let mut blocks = vec![Block::Paragraph(Paragraph::new(
        document.alloc_id(),
        "Before",
    ))];
    for (kind, text) in [
        (BoxKind::ChapterSummary, "The summary"),
        (BoxKind::ChapterNotes, "Notes up front"),
        (BoxKind::ChapterEndNotes, "Thanks!"),
        (BoxKind::Plain, "Just a box"),
    ] {
        let mut table = document.new_box(kind, 400.0);
        if kind == BoxKind::ChapterNotes {
            // The title is the writer's to change.
            table.rows[0].cells[0].paragraphs =
                vec![Paragraph::new(document.alloc_id(), "Before you read")];
        }
        let body = table.rows.last_mut().unwrap().cells.first_mut().unwrap();
        body.paragraphs = vec![Paragraph::new(document.alloc_id(), text)];
        blocks.push(Block::Table(table));
        blocks.push(Block::Paragraph(Paragraph::new(document.alloc_id(), "")));
    }
    blocks.push(Block::Paragraph(Paragraph::new(
        document.alloc_id(),
        "After",
    )));
    document.append_blocks(blocks);
    document
}

fn check(label: &str, back: &Document) {
    let boxes: Vec<_> = back
        .body()
        .iter()
        .filter_map(|b| b.as_table())
        .map(|t| {
            (
                t.box_kind(),
                t.box_title(),
                t.box_body()
                    .iter()
                    .map(|p| p.text().to_owned())
                    .collect::<Vec<_>>(),
                t.header_rows,
            )
        })
        .collect();
    assert_eq!(
        boxes,
        vec![
            (
                Some(BoxKind::ChapterSummary),
                Some("Chapter Summary".to_owned()),
                vec!["The summary".to_owned()],
                1
            ),
            (
                Some(BoxKind::ChapterNotes),
                Some("Before you read".to_owned()),
                vec!["Notes up front".to_owned()],
                1
            ),
            (
                Some(BoxKind::ChapterEndNotes),
                Some("Chapter End Notes".to_owned()),
                vec!["Thanks!".to_owned()],
                1
            ),
            (Some(BoxKind::Plain), None, vec!["Just a box".to_owned()], 0),
        ],
        "{label}"
    );
}

#[test]
fn boxes_round_trip_through_lbtd() {
    let bytes = Native::new(document()).to_bytes().expect("save");
    check("lbtd", Native::parse(&bytes).expect("open").document());
}

#[test]
fn boxes_round_trip_through_docx() {
    let bytes = Docx::new(document()).to_bytes().expect("save");
    check("docx", Docx::parse(&bytes).expect("open").document());
}

#[test]
fn boxes_round_trip_through_odt() {
    let bytes = Odt::new(document()).to_bytes().expect("save");
    check("odt", Odt::parse(&bytes).expect("open").document());
}

#[test]
fn boxes_round_trip_through_rtf() {
    let bytes = Rtf::new(document()).to_bytes().expect("save");
    check("rtf", Rtf::parse(&bytes).expect("open").document());
}
