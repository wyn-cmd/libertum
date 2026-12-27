//! Round-trip, container-shape and refusal tests for the native format.

use std::sync::Arc;

use libertum_model::{
    Block, BlockId, Bookmark, CharFormat, CrossRef, CrossRefKind, DateTimeField, DateTimeFormat,
    DateTimeSource, Document, HeaderFooter, HeadersFooters, InlineImage, Media, Note, NoteKind,
    ParaProps, Paragraph, Run, Section, StyleId, Table, TableCell, TableRow, TableStyle,
    test_png_header,
};
use proptest::prelude::*;

use super::*;

fn image(width_px: u32, height_px: u32) -> Arc<Media> {
    Arc::new(Media::new(test_png_header(width_px, height_px)).expect("a PNG header"))
}

fn cell(text: &str) -> TableCell {
    TableCell::new(Paragraph::new(BlockId(0), text))
}

/// A document with one of everything the model carries.
fn rich_document() -> Document {
    let mut heading = Paragraph::new(BlockId(0), "Chapter One").with_props(ParaProps {
        style: StyleId::HEADING_1,
        outline_level: Some(1),
        ..ParaProps::default()
    });
    heading.set_bookmarks(vec![Bookmark {
        name: "chapter_1".to_owned(),
        offset: 0,
    }]);

    let text = "A bold start, a footnote, a picture and a reference to Chapter One.";
    let mut body = Paragraph::new(BlockId(0), text);
    body.set_runs(vec![Run {
        range: 0..4,
        format: CharFormat {
            weight: Some(700),
            ..CharFormat::default()
        },
    }]);
    body.set_notes(vec![Note::rich(
        NoteKind::Footnote,
        8,
        "A note at the bottom.",
        vec![Run {
            range: 2..6,
            format: CharFormat {
                weight: Some(700),
                ..CharFormat::default()
            },
        }],
        vec![libertum_model::Link::new(7..9, "https://example.com/note")],
    )]);
    let mut shown = InlineImage::fitted(12, image(64, 32), 300.0);
    shown.alt = "A checker".to_owned();
    shown.name = "checker.png".to_owned();
    body.set_images(vec![shown]);
    let at = text.find("Chapter One").expect("the reference text");
    body.set_cross_refs(vec![CrossRef {
        range: at..at + "Chapter One".len(),
        target: "chapter_1".to_owned(),
        kind: CrossRefKind::Text,
    }]);

    let (style, borders) = TableStyle::builtin("Banded Rows").expect("a built-in style");
    let mut rows: Vec<TableRow> = (0..3)
        .map(|row| TableRow {
            cells: vec![cell(&format!("Row {row}")), cell(&format!("{row}0"))],
            min_height_pt: 0.0,
            keep_together: false,
        })
        .collect();
    rows[1].cells[0].col_span = 2;
    let table = Table {
        id: BlockId(0),
        widths_pt: vec![140.0, 160.0],
        rows,
        header_rows: 1,
        borders,
        style: Some(style),
    };

    let mut document = Document::from_blocks(vec![
        Block::Paragraph(heading),
        Block::Paragraph(body),
        Block::Table(table),
    ]);
    document.sections = vec![Section {
        headers: HeadersFooters {
            default: Some(HeaderFooter::new("Halfway — {page}")),
            ..HeadersFooters::default()
        },
        ..Section::default()
    }];
    document
}

#[test]
fn a_rich_document_round_trips() {
    let original = rich_document();
    let view = ViewState {
        pageless: true,
        zoom_percent: 125,
        caret: Some(Caret {
            block: 7,
            offset: 3,
        }),
    };
    let native = Native::with_view(original.clone(), view.clone());
    let bytes = native.to_bytes().expect("save");
    let read = Native::parse(&bytes).expect("read");

    assert_eq!(read.document(), &original, "the model comes back unchanged");
    assert_eq!(read.view(), &view, "pageless and zoom are kept");
    // Spelled out, so a change to PartialEq cannot hide a loss.
    let paragraph = read.document().paragraph_at(1).expect("the body paragraph");
    assert_eq!(paragraph.images().len(), 1, "the image is there");
    assert_eq!(paragraph.images()[0].media.bytes(), image(64, 32).bytes());
    assert_eq!(paragraph.images()[0].alt, "A checker");
    assert_eq!(paragraph.notes().len(), 1);
    assert_eq!(
        paragraph.notes()[0].runs.len(),
        1,
        "the note keeps its bold"
    );
    assert_eq!(
        paragraph.notes()[0].links.len(),
        1,
        "the note keeps its link"
    );
    assert_eq!(paragraph.cross_refs().len(), 1);
    assert!(
        read.document()
            .paragraph_at(0)
            .expect("heading")
            .bookmarks()
            .len()
            == 1
    );
    let table = read
        .document()
        .body()
        .iter()
        .find_map(|block| block.as_table())
        .expect("the table");
    assert_eq!(
        table.style.as_ref().map(|style| style.name.as_str()),
        Some("Banded Rows")
    );
    assert_eq!(table.rows[1].cells[0].col_span, 2);
}

#[test]
fn date_time_fields_and_the_save_time_survive_a_round_trip() {
    let text = "Saved on 12 November 2026";
    let start = "Saved on ".len();
    let end = start + "12 November 2026".len();
    let mut paragraph = Paragraph::new(BlockId(1), text);
    paragraph.set_date_fields(vec![
        DateTimeField::new(
            start..end,
            DateTimeSource::Updated,
            DateTimeFormat::DateLong,
        ),
        DateTimeField::new(0..5, DateTimeSource::Inserted, DateTimeFormat::DateIso),
    ]);
    let mut document = Document::from_paragraphs(vec![paragraph]);
    document.set_saved_at(1_760_000_000);
    let bytes = Native::new(document).to_bytes().expect("save");
    let read = Native::parse(&bytes).expect("read");
    let paragraph = read.document().paragraph_at(0).expect("the paragraph");
    assert_eq!(paragraph.date_fields().len(), 2, "both fields are kept");
    // Sorted by where they start.
    assert_eq!(
        paragraph.date_fields()[0],
        DateTimeField::new(0..5, DateTimeSource::Inserted, DateTimeFormat::DateIso)
    );
    assert_eq!(
        paragraph.date_fields()[1],
        DateTimeField::new(
            start..end,
            DateTimeSource::Updated,
            DateTimeFormat::DateLong
        )
    );
    assert_eq!(
        read.document().saved_at(),
        Some(1_760_000_000),
        "the last save time is written"
    );
}

#[test]
fn ruby_survives_a_round_trip() {
    let mut paragraph = Paragraph::new(BlockId(1), "漢字を読む");
    paragraph.set_ruby(vec![libertum_model::Ruby::new(0..6, "かんじ")]);
    let document = Document::from_paragraphs(vec![paragraph.clone()]);
    let bytes = Native::new(document).to_bytes().expect("save");
    let read = Native::parse(&bytes).expect("read");
    let back = read.document().paragraph_at(0).expect("the paragraph");
    assert_eq!(back.ruby(), paragraph.ruby());
}

#[test]
fn links_survive_a_round_trip() {
    let mut paragraph = Paragraph::new(BlockId(1), "read the docs now");
    paragraph.set_links(vec![
        libertum_model::Link::new(5..13, "https://example.org/docs").with_title("Docs"),
    ]);
    let document = Document::from_paragraphs(vec![paragraph.clone()]);
    let bytes = Native::new(document).to_bytes().expect("save");
    let read = Native::parse(&bytes).expect("read");
    let back = read.document().paragraph_at(0).expect("the paragraph");
    assert_eq!(back.links(), paragraph.links());
}

#[test]
fn an_image_is_stored_once_however_often_it_is_used() {
    let media = image(32, 16);
    let first = {
        let mut paragraph = Paragraph::new(BlockId(0), "one");
        paragraph.set_images(vec![InlineImage::fitted(0, media.clone(), 300.0)]);
        paragraph
    };
    let second = {
        let mut paragraph = Paragraph::new(BlockId(0), "two");
        paragraph.set_images(vec![InlineImage::fitted(0, media.clone(), 300.0)]);
        paragraph
    };
    let native = Native::new(Document::from_paragraphs(vec![first, second]));
    let bytes = native.to_bytes().expect("save");

    let mut archive = ZipArchive::new(Cursor::new(bytes.as_slice())).expect("zip");
    let mut names: Vec<String> = Vec::new();
    for index in 0..archive.len() {
        let file = archive.by_index(index).expect("entry");
        names.push(file.name().expect("a name").to_string());
    }
    assert_eq!(
        names
            .iter()
            .filter(|name| name.starts_with("media/"))
            .count(),
        1,
        "one media entry for two uses: {names:?}"
    );
    assert_eq!(
        names.first().map(String::as_str),
        Some("mimetype"),
        "mimetype first"
    );
    assert_eq!(
        names.get(1).map(String::as_str),
        Some("manifest.json"),
        "manifest second"
    );
    drop(archive);

    let read = Native::parse(&bytes).expect("read");
    let widths: Vec<f32> = read
        .document()
        .paragraphs()
        .flat_map(|paragraph| paragraph.images())
        .map(|image| image.width_pt)
        .collect();
    assert_eq!(widths.len(), 2, "both uses come back");
}

#[test]
fn unknown_extensions_survive_a_re_save() {
    let mut native = Native::new(rich_document());
    native.insert_extension("com.example.plugin", b"opaque plugin data".to_vec());
    let first = native.to_bytes().expect("save");

    let mut read = Native::parse(&first).expect("read");
    assert_eq!(
        read.extensions().collect::<Vec<_>>(),
        vec![("com.example.plugin", b"opaque plugin data".as_slice())]
    );
    read.document_mut();
    let second = read.to_bytes().expect("save again");
    let read_again = Native::parse(&second).expect("read again");
    assert_eq!(
        read_again.extensions().count(),
        1,
        "a save keeps what it does not understand"
    );
}

#[test]
fn saving_twice_gives_the_same_bytes() {
    let native = Native::new(rich_document());
    let first = native.to_bytes().expect("save");
    let second = native.to_bytes().expect("save again");
    assert_eq!(first, second, "saves are deterministic");
}

#[test]
fn foreign_and_damaged_files_are_refused() {
    let not_a_zip = Native::parse(b"just some text");
    assert!(matches!(not_a_zip, Err(NativeError::Zip(_))));

    // A ZIP that is not ours, and one whose manifest is newer than this build reads.
    let foreign = zip_with(&[
        ("mimetype", b"application/epub+zip"),
        ("other.txt", b"hello"),
    ]);
    assert!(matches!(
        Native::parse(&foreign),
        Err(NativeError::NotNative)
    ));
    let newer = zip_with(&[
        ("mimetype", MIMETYPE.as_bytes()),
        (
            "manifest.json",
            br#"{"format":"libertum-document","version":99,"generator":"later"}"#,
        ),
        ("document.json", b"{}"),
    ]);
    assert!(matches!(
        Native::parse(&newer),
        Err(NativeError::TooNew { found: 99 })
    ));
}

/// Builds a ZIP from raw entries, for the refusals above.
fn zip_with(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut buffer = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut buffer);
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .last_modified_time(DateTime::default());
        for (name, bytes) in entries {
            zip.start_file(*name, options).expect("entry");
            zip.write_all(bytes).expect("write");
        }
        zip.finish().expect("finish");
    }
    buffer.into_inner()
}

proptest! {
    /// Whatever a document holds, it comes back exactly.
    #[test]
    fn any_document_round_trips(
        texts in proptest::collection::vec("[a-z ]{0,40}", 1..8),
        bold in proptest::collection::vec(proptest::bool::ANY, 1..8),
        pageless in proptest::bool::ANY,
        zoom in 25u16..400,
    ) {
        let paragraphs: Vec<Paragraph> = texts
            .iter()
            .enumerate()
            .map(|(index, text)| {
                let mut paragraph = Paragraph::new(BlockId(index as u64 + 1), text.clone());
                if bold[index % bold.len()] && !text.is_empty() {
                    paragraph.set_runs(vec![Run {
                        range: 0..text.len(),
                        format: CharFormat {
                            weight: Some(700),
                            ..CharFormat::default()
                        },
                    }]);
                }
                paragraph
            })
            .collect();
        let document = Document::from_paragraphs(paragraphs);
        let native = Native::with_view(
            document.clone(),
            ViewState {
                pageless,
                zoom_percent: zoom,
                caret: None,
            },
        );
        let bytes = native.to_bytes().expect("save");
        let read = Native::parse(&bytes).expect("read");
        prop_assert_eq!(read.document(), &document);
        prop_assert_eq!(read.view().pageless, pageless);
        prop_assert_eq!(read.view().zoom_percent, zoom);
    }
}

#[test]
fn a_watermark_round_trips() {
    let mut document = Document::from_paragraphs(vec![Paragraph::new(BlockId(0), "Text")]);
    document.sections[0].watermark = libertum_model::Watermark::new("DRAFT", false);
    let bytes = Native::new(document.clone()).to_bytes().expect("write");
    let back = Native::parse(&bytes).expect("read");
    assert_eq!(
        back.document().sections[0].watermark,
        document.sections[0].watermark
    );
}

#[test]
fn the_page_colour_survives_a_round_trip() {
    let mut document = Document::from_paragraphs(vec![Paragraph::new(BlockId(1), "Body")]);
    document.sections[0].page_colour = Some([0xD9, 0xD9, 0xD9, 0xFF]);
    let bytes = Native::new(document).to_bytes().expect("save");
    let read = Native::parse(&bytes).expect("read");
    assert_eq!(
        read.document().sections[0].page_colour,
        Some([0xD9, 0xD9, 0xD9, 0xFF])
    );
}

#[test]
fn the_language_survives_a_round_trip_and_an_unset_one_stays_unset() {
    let mut document = Document::from_paragraphs(vec![Paragraph::new(BlockId(1), "Colour")]);
    let bytes = Native::new(document.clone()).to_bytes().expect("save");
    let read = Native::parse(&bytes).expect("read");
    assert_eq!(read.document().sections[0].language, None);

    document.sections[0].language = Some("en-GB".into());
    let bytes = Native::new(document).to_bytes().expect("save");
    let read = Native::parse(&bytes).expect("read");
    assert_eq!(
        read.document().sections[0].language.as_deref(),
        Some("en-GB")
    );
}

#[test]
fn vertical_text_survives_a_round_trip_and_horizontal_is_left_out() {
    let mut document = Document::from_paragraphs(vec![Paragraph::new(BlockId(1), "縦書き")]);
    let bytes = Native::new(document.clone()).to_bytes().expect("save");
    assert!(!Native::parse(&bytes).expect("read").document().sections[0].vertical);
    document.sections[0].vertical = true;
    let bytes = Native::new(document).to_bytes().expect("save");
    assert!(Native::parse(&bytes).expect("read").document().sections[0].vertical);
}

#[test]
fn a_second_language_survives_a_round_trip() {
    let mut document = Document::from_paragraphs(vec![Paragraph::new(BlockId(1), "Hi")]);
    for section in &mut document.sections {
        section.language = Some("en-GB".to_owned());
        section.language2 = Some("ja".to_owned());
    }
    let bytes = Native::new(document).to_bytes().expect("save");
    let read = Native::parse(&bytes).expect("read");
    let section = &read.document().sections[0];
    assert_eq!(section.language.as_deref(), Some("en-GB"));
    assert_eq!(section.language2.as_deref(), Some("ja"));
}

#[test]
fn ignored_words_survive_a_round_trip_and_default_empty() {
    let mut document = Document::from_paragraphs(vec![Paragraph::new(BlockId(1), "Hi")]);
    let plain = Native::new(document.clone()).to_bytes().expect("save");
    assert!(
        Native::parse(&plain)
            .expect("read")
            .document()
            .ignored_words()
            .is_empty()
    );
    document.set_ignored_words(
        ["Kael'thas", "lorecraft", "привітт"]
            .into_iter()
            .map(String::from)
            .collect(),
    );
    let bytes = Native::new(document).to_bytes().expect("save");
    let read = Native::parse(&bytes).expect("read");
    let words: Vec<&str> = read
        .document()
        .ignored_words()
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(words, ["kael'thas", "lorecraft", "привітт"]);
}

#[test]
fn saved_characters_survive_a_round_trip_and_are_left_out_when_there_are_none() {
    let mut cast = libertum_model::Characters::default();
    cast.set_fandoms(["Tides".to_owned()]);
    cast.add("Mara Voss (Tides)", "29", "Smuggler", vec![0])
        .expect("a character");
    let mut native = Native::new(Document::new());
    native.set_characters(cast.clone());
    let reopened = Native::parse(&native.to_bytes().expect("bytes")).expect("parse");
    assert_eq!(reopened.characters(), &cast);

    let plain = Native::new(Document::new()).to_bytes().expect("bytes");
    let archive = zip::ZipArchive::new(std::io::Cursor::new(plain)).expect("zip");
    assert!(
        !archive
            .file_names()
            .any(|name| name.as_ref().is_ok_and(|n| n == "characters.json"))
    );

    // A fandom chosen with no characters yet is still kept.
    let mut only_fandom = libertum_model::Characters::default();
    only_fandom.set_fandoms(["Tides".to_owned()]);
    let mut native = Native::new(Document::new());
    native.set_characters(only_fandom.clone());
    let reopened = Native::parse(&native.to_bytes().expect("bytes")).expect("parse");
    assert_eq!(reopened.characters(), &only_fandom);
}

#[test]
fn audio_links_and_kept_copies_survive_a_round_trip_and_are_left_out_when_there_are_none() {
    use libertum_model::{AudioCopy, Soundtrack};
    let mut audio = Soundtrack::default();
    let song = audio
        .upsert("Theme", "https://a.example/theme.mp3", "Ana")
        .expect("a track");
    audio
        .upsert("Other", "https://a.example/two.mp3", "")
        .expect("a track");
    let mut bytes = b"ID3\x04\0\0\0\0\0\0".to_vec();
    bytes.extend_from_slice(&[7; 200]);
    audio.set_copy(song, Some(AudioCopy::new(bytes).expect("audio")));
    let mut native = Native::new(Document::new());
    native.set_audio(audio.clone());
    let saved = native.to_bytes().expect("bytes");
    assert_eq!(
        native.to_bytes().expect("again"),
        saved,
        "saving is deterministic"
    );
    let reopened = Native::parse(&saved).expect("parse");
    assert_eq!(reopened.audio(), &audio);
    assert!(reopened.audio().get(song).expect("track").copy.is_some());

    let plain = Native::new(Document::new()).to_bytes().expect("bytes");
    let archive = zip::ZipArchive::new(std::io::Cursor::new(plain)).expect("zip");
    assert!(!archive.file_names().any(|name| {
        name.as_ref()
            .is_ok_and(|n| n == "audio.json" || n.starts_with("audio/"))
    }));
}

#[test]
fn the_story_checklist_survives_a_round_trip_and_is_left_out_when_empty() {
    let mut list = libertum_model::Checklist::default();
    let id = list.add("Mara hides the ledger").expect("an item");
    list.set_aliases(id, "book".into());
    list.set_done(id, &libertum_model::ChapterRef::new(0, "One"), true);
    let mut native = Native::new(Document::new());
    native.set_checklist(list.clone());
    let reopened = Native::parse(&native.to_bytes().expect("bytes")).expect("parse");
    assert_eq!(reopened.checklist(), &list);

    // A document with no list writes no part, so its bytes carry nothing extra.
    let plain = Native::new(Document::new()).to_bytes().expect("bytes");
    let archive = zip::ZipArchive::new(std::io::Cursor::new(plain)).expect("zip");
    assert!(
        !archive
            .file_names()
            .any(|name| name.as_ref().is_ok_and(|n| n == "checklist.json"))
    );

    // A damaged list is dropped; the document still opens.
    let damaged = Native::new(Document::new()).to_bytes().expect("bytes");
    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(damaged)).expect("zip");
    for index in 0..archive.len() {
        let mut file = archive.by_index(index).expect("entry");
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut file, &mut bytes).expect("read");
        entries.push((file.name().expect("name").to_string(), bytes));
    }
    entries.push(("checklist.json".into(), b"not json".to_vec()));
    let refs: Vec<(&str, &[u8])> = entries
        .iter()
        .map(|(n, b)| (n.as_str(), b.as_slice()))
        .collect();
    let opened = Native::parse(&zip_with(&refs)).expect("still opens");
    assert!(opened.checklist().is_empty());
}

#[test]
fn a_qr_code_keeps_its_text_in_a_libertum_file() {
    let text = "https://example.com/a?b=1&c=<2> \"q\"";
    let mut paragraph = Paragraph::new(BlockId(1), "");
    paragraph.props.format.align = Some(libertum_model::Align::Centre);
    let mut code = InlineImage::fitted(0, image(40, 40), 144.0);
    code.name = InlineImage::qr_name(text);
    paragraph.set_images(vec![code]);
    let document = Document::from_blocks(vec![Block::Paragraph(paragraph)]);
    let bytes = Native::new(document.clone()).to_bytes().expect("save");
    let read = Native::parse(&bytes).expect("read");
    assert_eq!(read.document(), &document);
    let kept = read.document().paragraph_at(0).expect("p0");
    assert_eq!(kept.images()[0].qr_text(), Some(text));
}

#[test]
fn page_numbering_survives_a_round_trip() {
    use libertum_model::{PageNumberHorizontal, PageNumberPos, PageNumberVertical, PageNumbering};
    let mut document =
        Document::from_blocks(vec![Block::Paragraph(Paragraph::new(BlockId(1), "Body"))]);
    let pos = PageNumberPos {
        vertical: PageNumberVertical::Top,
        horizontal: PageNumberHorizontal::Right,
        mirror: true,
    };
    let numbering = PageNumbering {
        show: true,
        position: pos,
        hide_first_page: true,
        start_page: 2,
        start_at: 5,
    };
    document.set_page_numbering(Some(numbering));
    document.sections[0].page_numbers = Some(pos);
    document.sections[0].first_page_number = Some(5);
    document.sections[0].hide_first_page = true;

    let bytes = Native::new(document).to_bytes().expect("save");
    let back = Native::parse(&bytes).expect("open");
    let document = back.document();
    assert_eq!(document.page_numbering(), numbering);
    assert!(document.has_page_numbering());
    let section = &document.sections[0];
    assert_eq!(section.page_numbers, Some(pos));
    assert_eq!(section.first_page_number, Some(5));
    assert!(section.hide_first_page);
}

#[test]
fn recovery_bytes_round_trip_for_large_documents() {
    let paragraphs = (1..=2_600)
        .map(|i| Paragraph::new(BlockId(i), format!("Paragraph {i}")))
        .collect();
    let doc = Document::from_paragraphs(paragraphs);
    let bytes = Native::new(doc.clone())
        .to_recovery_bytes()
        .expect("recovery save");
    let back = Native::parse(&bytes).expect("parse recovery");
    assert_eq!(back.document().paragraph_count(), 2_600);
    assert_eq!(
        back.document().paragraph_at(2_599).map(Paragraph::text),
        Some("Paragraph 2600")
    );
}

#[test]
fn a_new_view_leaves_the_rest_of_the_file_as_it_was() {
    let doc = Document::from_paragraphs(vec![Paragraph::new(BlockId(1), "Text")]);
    let mut native = Native::new(doc);
    native.insert_extension("later/part.bin", vec![1, 2, 3]);
    let before = native.to_bytes().expect("save");
    let view = ViewState {
        zoom_percent: 150,
        caret: Some(Caret {
            block: 1,
            offset: 2,
        }),
        ..ViewState::default()
    };
    let after = Native::replace_view(&before, &view).expect("new view");
    native.set_view(view);
    assert_eq!(after, native.to_bytes().expect("save"), "as a whole save");
    assert!(Native::replace_view(b"not a package", native.view()).is_err());
}
