use std::io::Read;

use libertum_model::{
    BOLD, Block, CharFormat, Document, ListItem, ListStyle, ParaProps, Paragraph, Run, StyleId,
};

use crate::{ChapterLevels, WHOLE_DOCUMENT, ao3_fragment, build_epub, chapters, document_text};

fn make_paragraph(document: &mut Document, text: &str, style: StyleId, level: Option<u8>) -> Block {
    let mut paragraph = Paragraph::new(document.alloc_id(), text);
    paragraph.props = ParaProps {
        style,
        outline_level: level,
        ..ParaProps::default()
    };
    Block::Paragraph(paragraph)
}

fn push_paragraph(document: &mut Document, text: &str, style: StyleId, level: Option<u8>) {
    let block = make_paragraph(document, text, style, level);
    document.append_blocks(vec![block]);
}

fn push_styled(document: &mut Document, text: &str, bold: bool, italic: bool) {
    let format = CharFormat {
        weight: bold.then_some(BOLD),
        italic: italic.then_some(true),
        ..CharFormat::default()
    };
    let id = document.alloc_id();
    let mut paragraph = Paragraph::with_runs(
        id,
        text,
        vec![Run {
            range: 0..text.len(),
            format,
        }],
    );
    paragraph.props = ParaProps::default();
    document.append_blocks(vec![Block::Paragraph(paragraph)]);
}

fn push_list(document: &mut Document, text: &str, level: u8, group: u64) {
    let mut paragraph = Paragraph::new(document.alloc_id(), text);
    paragraph.props = ParaProps {
        list: Some(ListItem {
            style: ListStyle::Bullet,
            level,
            group,
        }),
        ..ParaProps::default()
    };
    document.append_blocks(vec![Block::Paragraph(paragraph)]);
}

fn book() -> Document {
    let mut document = Document::new();
    push_paragraph(&mut document, "Chapter One", StyleId::HEADING_1, Some(1));
    push_styled(&mut document, "Bold & <tag>", true, false);
    push_paragraph(&mut document, "Quoted line", StyleId::QUOTE, None);
    push_list(&mut document, "First", 0, 1);
    push_list(&mut document, "Nested", 1, 1);
    push_list(&mut document, "Second", 0, 1);
    push_paragraph(&mut document, "Scene", StyleId::HEADING_2, Some(2));
    push_paragraph(&mut document, "After the scene.", StyleId::BODY, None);
    push_paragraph(&mut document, "Chapter Two", StyleId::HEADING_1, Some(1));
    push_paragraph(&mut document, "Second chapter.", StyleId::BODY, None);
    document
}

#[test]
fn chapters_follow_the_selected_heading_levels() {
    let document = book();
    let h1 = ChapterLevels {
        h1: true,
        h2: false,
        h3: false,
        h4: false,
    };
    let both = ChapterLevels::default();
    let titles = |levels| {
        chapters(&document, levels)
            .into_iter()
            .map(|chapter| chapter.title)
            .collect::<Vec<_>>()
    };
    assert_eq!(titles(h1), ["Chapter One", "Chapter Two"]);
    assert_eq!(titles(both), ["Chapter One", "Scene", "Chapter Two"]);
}

#[test]
fn a_document_without_matching_headings_is_one_chapter() {
    let mut document = Document::new();
    push_paragraph(&mut document, "Only prose.", StyleId::BODY, None);
    let chapters = chapters(&document, ChapterLevels::default());
    assert_eq!(chapters.len(), 1);
    assert_eq!(chapters[0].title, WHOLE_DOCUMENT);
    assert_eq!(chapters[0].start, 0);
    assert_eq!(chapters[0].end, document.body().iter().count());
}

#[test]
fn ao3_fragment_keeps_emphasis_lists_and_quotes() {
    let document = book();
    let levels = ChapterLevels {
        h1: true,
        h2: false,
        h3: false,
        h4: false,
    };
    let chapter = &chapters(&document, levels)[0];
    let html = ao3_fragment(&document, chapter);
    assert!(
        !html.contains("Chapter One"),
        "the title is separate from the body"
    );
    assert!(
        html.contains("<strong>Bold &amp; &lt;tag&gt;</strong>"),
        "{html}"
    );
    assert!(html.contains("<blockquote>"));
    assert!(html.contains("<ul>"));
    assert!(html.contains("<li>First"), "{html}");
    assert!(html.contains("<ul>\n<li>Nested</li>"), "{html}");
    assert!(html.contains("<li>Second</li>"));
    assert!(html.contains("<h2>") && html.contains("Scene"), "{html}");
}

#[test]
fn ao3_fragment_leaves_generated_contents_out() {
    let mut document = Document::new();
    push_paragraph(&mut document, "Chapter", StyleId::HEADING_1, Some(1));
    let target = document.body().iter().next().map(Block::id);
    let mut entry = Paragraph::new(document.alloc_id(), "Generated entry");
    entry.props.toc_target = target;
    document.append_blocks(vec![Block::Paragraph(entry)]);
    push_paragraph(&mut document, "Body", StyleId::BODY, None);
    let chapter = &chapters(&document, ChapterLevels::default())[0];
    let html = ao3_fragment(&document, chapter);
    assert!(!html.contains("Generated entry"), "{html}");
    assert!(html.contains("<p>Body</p>"), "{html}");
}

#[test]
fn plain_text_separates_paragraphs_and_collects_tables() {
    let mut document = Document::new();
    push_paragraph(&mut document, "One", StyleId::BODY, None);
    push_paragraph(&mut document, "Two", StyleId::BODY, None);
    let mut table = document.new_table(1, 2, 400.0);
    let first = document.alloc_id();
    let second = document.alloc_id();
    table.rows[0].cells[0].paragraphs[0] = Paragraph::new(first, "A");
    table.rows[0].cells[1].paragraphs[0] = Paragraph::new(second, "B");
    document.append_blocks(vec![Block::Table(table)]);
    let text = document_text(&document);
    assert!(text.contains("One\n\nTwo\n\n"), "{text}");
    assert!(text.contains("A\tB"), "{text}");
}

#[test]
fn epub_has_the_required_package_layout() {
    let document = book();
    let bytes = build_epub(&document, ChapterLevels::default(), "A Book", "en-GB").expect("epub");
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("zip");
    {
        let first = archive.by_index(0).expect("first entry");
        assert_eq!(first.name().expect("name"), "mimetype");
        assert_eq!(first.compression(), zip::CompressionMethod::Stored);
    }
    let mut names: Vec<String> = (0..archive.len())
        .filter_map(|index| {
            archive
                .by_index(index)
                .ok()
                .and_then(|file| file.name().ok().map(|name| name.to_string()))
        })
        .collect();
    names.sort();
    assert!(
        names.contains(&"META-INF/container.xml".to_owned()),
        "{names:?}"
    );
    assert!(names.contains(&"OEBPS/content.opf".to_owned()), "{names:?}");
    assert!(names.contains(&"OEBPS/nav.xhtml".to_owned()), "{names:?}");
    assert!(
        names.contains(&"OEBPS/text/chapter-0001.xhtml".to_owned()),
        "{names:?}"
    );
    assert!(
        names.contains(&"OEBPS/text/chapter-0002.xhtml".to_owned()),
        "{names:?}"
    );

    let mut package = String::new();
    archive
        .by_name("OEBPS/content.opf")
        .expect("content.opf")
        .read_to_string(&mut package)
        .expect("read");
    assert!(package.contains("<dc:title>A Book</dc:title>"), "{package}");
    assert!(
        package.contains("<dc:language>en-GB</dc:language>"),
        "{package}"
    );
    assert!(package.contains("dcterms:modified"), "{package}");

    let mut chapter = String::new();
    archive
        .by_name("OEBPS/text/chapter-0001.xhtml")
        .expect("chapter")
        .read_to_string(&mut chapter)
        .expect("read");
    assert!(chapter.contains("<h1>Chapter One</h1>"), "{chapter}");
    assert!(chapter.contains("<strong>Bold"), "{chapter}");
}

#[test]
fn the_generated_contents_title_is_not_a_chapter() {
    let mut document = Document::new();
    push_paragraph(&mut document, "Contents", StyleId::HEADING_1, Some(1));
    let target = document.body().iter().next().map(Block::id);
    let mut entry = Paragraph::new(document.alloc_id(), "Chapter One");
    entry.props.toc_target = target;
    document.append_blocks(vec![Block::Paragraph(entry)]);
    push_paragraph(&mut document, "Chapter One", StyleId::HEADING_1, Some(1));
    push_paragraph(&mut document, "The body.", StyleId::BODY, None);
    let chapters = chapters(&document, ChapterLevels::default());
    assert_eq!(chapters.len(), 1, "{chapters:?}");
    assert_eq!(chapters[0].title, "Chapter One");
}

fn epub_file(bytes: Vec<u8>, name: &str) -> String {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("zip");
    let mut text = String::new();
    archive
        .by_name(name)
        .expect("the file is in the package")
        .read_to_string(&mut text)
        .expect("read");
    text
}

#[test]
fn the_epub_contents_list_nests_sections_under_their_chapters() {
    let mut document = Document::new();
    push_paragraph(&mut document, "Chapter One", StyleId::HEADING_1, Some(1));
    push_paragraph(&mut document, "Body.", StyleId::BODY, None);
    push_paragraph(&mut document, "A Section", StyleId::HEADING_2, Some(2));
    push_paragraph(&mut document, "More.", StyleId::BODY, None);
    push_paragraph(&mut document, "Chapter Two", StyleId::HEADING_1, Some(1));
    push_paragraph(&mut document, "End.", StyleId::BODY, None);
    let levels = ChapterLevels {
        h2: true,
        ..ChapterLevels::default()
    };
    let bytes = build_epub(&document, levels, "Nested", "en-GB").expect("epub");
    let nav = epub_file(bytes, "OEBPS/nav.xhtml");
    let one = nav.find("Chapter One").expect("chapter one");
    let section = nav.find("A Section").expect("the section");
    let two = nav.find("Chapter Two").expect("chapter two");
    assert!(one < section && section < two, "{nav}");
    // The section's list opens after chapter one and closes before chapter two.
    assert_eq!(nav.matches("<ol>").count(), 2, "{nav}");
    assert_eq!(nav.matches("</ol>").count(), 2, "{nav}");
    assert!(nav[one..section].contains("<ol>"), "{nav}");
    assert!(nav[section..two].contains("</ol>"), "{nav}");
}

#[test]
fn the_epub_keeps_what_comes_before_the_first_chapter() {
    let mut document = Document::new();
    push_paragraph(&mut document, "A Title Page", StyleId::BODY, None);
    push_paragraph(&mut document, "Chapter One", StyleId::HEADING_1, Some(1));
    push_paragraph(&mut document, "Body.", StyleId::BODY, None);
    let bytes = build_epub(&document, ChapterLevels::default(), "Front", "en-GB").expect("epub");
    let front = epub_file(bytes.clone(), "OEBPS/text/chapter-0001.xhtml");
    assert!(front.contains("A Title Page"), "{front}");
    let nav = epub_file(bytes, "OEBPS/nav.xhtml");
    assert!(
        nav.contains("Front matter") && nav.contains("Chapter One"),
        "{nav}"
    );
}

#[test]
fn ao3_fragment_points_linked_pictures_and_videos_at_their_addresses() {
    use libertum_model::{InlineImage, MediaKind, MediaLink, test_png_header};
    let mut document = Document::default();
    let png = libertum_model::Media::new(test_png_header(4, 4)).expect("png");
    let mut paragraph = Paragraph::new(document.alloc_id(), "See: ");
    let image = |offset: usize, link: MediaLink, alt: &str| {
        let mut image = InlineImage::fitted(offset, std::sync::Arc::new(png.clone()), 100.0);
        image.name = link.name();
        image.alt = alt.to_owned();
        image
    };
    let link = |url: &str, kind| MediaLink {
        url: url.to_owned(),
        kind,
    };
    paragraph.set_images(vec![
        image(
            5,
            link("https://a.example/p.png?x=1&y=2", MediaKind::Image),
            "A \"pic\"",
        ),
        image(5, link("https://a.example/clip.MP4", MediaKind::Video), ""),
        image(
            5,
            link("https://a.example/t.mp3?a=1&b=2", MediaKind::Audio),
            "Theme",
        ),
        image(
            5,
            link("https://www.youtube.com/watch?v=abc", MediaKind::Video),
            "Trailer",
        ),
        // An ordinary picture is left out of an AO3 chapter, as before.
        InlineImage::fitted(5, std::sync::Arc::new(png), 100.0),
    ]);
    document.append_blocks(vec![Block::Paragraph(paragraph)]);
    let levels = ChapterLevels {
        h1: false,
        h2: false,
        h3: false,
        h4: false,
    };
    let chapter = &chapters(&document, levels)[0];
    let html = ao3_fragment(&document, chapter);
    assert!(
        html.contains(
            "<img src=\"https://a.example/p.png?x=1&amp;y=2\" alt=\"A &quot;pic&quot;\" />"
        ),
        "{html}"
    );
    assert!(
        html.contains("<video controls src=\"https://a.example/clip.MP4\"></video>"),
        "{html}"
    );
    assert!(
        html.contains("<a href=\"https://www.youtube.com/watch?v=abc\">Trailer</a>"),
        "{html}"
    );
    assert!(
        html.contains("<audio controls src=\"https://a.example/t.mp3?a=1&amp;b=2\"></audio>"),
        "{html}"
    );
    assert_eq!(html.matches("<img").count(), 1, "{html}");
}

#[test]
fn ao3_fragment_writes_alignment_as_the_align_attribute() {
    use libertum_model::{Align, ParaFormat};
    let mut document = Document::new();
    let aligned = |document: &mut Document, text: &str, align: Option<Align>, level| {
        let mut paragraph = Paragraph::new(document.alloc_id(), text);
        paragraph.props = ParaProps {
            outline_level: level,
            format: ParaFormat {
                align,
                ..ParaFormat::default()
            },
            ..ParaProps::default()
        };
        document.append_blocks(vec![Block::Paragraph(paragraph)]);
    };
    aligned(&mut document, "Title", None, Some(1));
    aligned(&mut document, "~~~", Some(Align::Centre), None);
    aligned(&mut document, "Justified", Some(Align::Justify), None);
    aligned(&mut document, "Right", Some(Align::End), None);
    aligned(&mut document, "Left", None, None);
    aligned(&mut document, "Heading", Some(Align::Centre), Some(2));
    let levels = ChapterLevels {
        h1: true,
        h2: false,
        h3: false,
        h4: false,
    };
    let chapter = &chapters(&document, levels)[0];
    let html = ao3_fragment(&document, chapter);
    assert!(html.contains("<p align=\"center\">~~~</p>"), "{html}");
    assert!(
        html.contains("<p align=\"justify\">Justified</p>"),
        "{html}"
    );
    assert!(html.contains("<p align=\"right\">Right</p>"), "{html}");
    assert!(html.contains("<p>Left</p>"), "{html}");
    assert!(html.contains("<h2 align=\"center\">Heading</h2>"), "{html}");
    assert!(!html.contains("style="), "{html}");
}

#[test]
fn ao3_word_count_counts_the_chapter_text_without_its_heading() {
    use crate::ao3_word_count;
    let document = book();
    let h1 = ChapterLevels {
        h1: true,
        h2: false,
        h3: false,
        h4: false,
    };
    let all = chapters(&document, h1);
    // "Chapter Two" is the title; "Second chapter." is the text.
    assert_eq!(ao3_word_count(&document, &all[1]), 2);
    // Chapter One holds its own sub-heading and text, but not its own title.
    let one = ao3_word_count(&document, &all[0]);
    assert!((6..30).contains(&one), "{one}");
    let mut plain = Document::new();
    push_paragraph(&mut plain, "Only prose.", StyleId::BODY, None);
    let whole = &chapters(&plain, ChapterLevels::default())[0];
    assert_eq!(ao3_word_count(&plain, whole), 2, "no heading to leave out");
}

#[test]
fn ao3_fragment_writes_web_links_and_leaves_other_addresses_as_text() {
    use libertum_model::Link;
    let mut document = Document::default();
    let id = document.alloc_id();
    let mut paragraph = Paragraph::new(id, "see the docs, a bookmark and a script link");
    paragraph.set_links(vec![
        Link::new(4..12, "https://example.org/a?x=1&y=2").with_title("Docs"),
        Link::new(16..24, "#bookmark"),
        Link::new(31..42, "javascript:alert(1)"),
    ]);
    document.append_blocks(vec![Block::Paragraph(paragraph)]);
    let chapter = &chapters(&document, ChapterLevels::default())[0];
    let html = ao3_fragment(&document, chapter);
    assert!(
        html.contains("<a href=\"https://example.org/a?x=1&amp;y=2\" title=\"Docs\">the docs</a>"),
        "{html}"
    );
    assert!(html.contains("a bookmark"), "{html}");
    assert!(!html.contains("#bookmark"), "{html}");
    assert!(!html.contains("javascript"), "{html}");
}

/// A document with one chapter holding a paragraph of `text` and QR codes for `codes`.
fn qr_document(text: &str, codes: &[&str], align: Option<libertum_model::Align>) -> Document {
    use libertum_model::{InlineImage, Media};
    let mut paragraph = Paragraph::new(libertum_model::BlockId(1), text);
    let images = codes
        .iter()
        .map(|code| {
            let qr = libertum_qr::Qr::new(code, libertum_qr::Level::Medium).expect("qr");
            let media = Media::new(qr.png(4)).expect("png");
            let mut image = InlineImage::fitted(text.len(), std::sync::Arc::new(media), 100.0);
            image.name = InlineImage::qr_name(code);
            image.alt = format!("QR code: {code}");
            image
        })
        .collect();
    paragraph.set_images(images);
    paragraph.props.format.align = align;
    Document::from_paragraphs(vec![paragraph])
}

fn first_chapter_fragment(document: &Document) -> String {
    let levels = ChapterLevels {
        h1: false,
        h2: false,
        h3: false,
        h4: false,
    };
    ao3_fragment(document, &chapters(document, levels)[0])
}

const QR_URL: &str = "https://github.com/wyn-cmd/";

#[test]
fn without_a_provider_a_qr_code_goes_to_ao3_as_a_placeholder_in_its_alignment() {
    use libertum_model::Align;
    for (align, open) in [
        (Align::Centre, "<div align=\"center\">"),
        (Align::Start, "<div>"),
        (Align::End, "<div align=\"right\">"),
        (Align::Justify, "<div align=\"center\">"),
    ] {
        let html = first_chapter_fragment(&qr_document("", &[QR_URL], Some(align)));
        assert_eq!(html, format!("{open}[QR Code]</div>\n"), "{align:?}");
    }
}

#[test]
fn two_qr_codes_on_a_line_are_two_placeholders_and_text_beside_one_keeps_its_paragraph() {
    use libertum_model::Align;
    let html = first_chapter_fragment(&qr_document("", &[QR_URL, "Second"], Some(Align::Centre)));
    assert_eq!(html.matches("[QR Code]").count(), 2, "{html}");
    assert!(!html.contains("<pre>") && !html.contains("<img"), "{html}");

    let html = first_chapter_fragment(&qr_document("Scan this: ", &[QR_URL], None));
    assert_eq!(html, "<p>Scan this: </p>\n<div>[QR Code]</div>\n");
}

#[test]
fn a_chosen_qr_service_writes_a_picture_address_and_no_other_service_appears() {
    use crate::ao3_fragment_with;
    use libertum_model::Align;
    use libertum_qr::Service;
    let document = qr_document("", &[QR_URL], Some(Align::Centre));
    let chapter = &chapters(&document, ChapterLevels::default())[0];
    let none = ao3_fragment(&document, chapter);
    assert!(
        none.contains("[QR Code]") && !none.contains("http"),
        "{none}"
    );
    assert_eq!(ao3_fragment_with(&document, chapter, None), none);
    for chosen in Service::ALL {
        let html = ao3_fragment_with(&document, chapter, Some(chosen));
        let url = chosen.url(QR_URL).expect("url").replace('&', "&amp;");
        assert!(
            html.contains(&format!("<div align=\"center\"><img src=\"{url}\"")),
            "{html}"
        );
        assert!(html.contains("alt=\"QR code: "), "{html}");
        assert!(
            !html.contains("[QR Code]") && !html.contains("<pre>"),
            "{html}"
        );
        for other in Service::ALL.into_iter().filter(|s| *s != chosen) {
            assert!(!html.contains(other.host()), "{html}");
        }
    }
}

#[test]
fn a_chosen_qr_service_falls_back_to_the_placeholder_for_text_it_cannot_take() {
    use crate::ao3_fragment_with;
    use libertum_model::Align;
    let long = "x".repeat(libertum_qr::SERVICE_MAX_BYTES + 1);
    let document = qr_document("", &[long.as_str()], Some(Align::Centre));
    let chapter = &chapters(&document, ChapterLevels::default())[0];
    let html = ao3_fragment_with(&document, chapter, Some(libertum_qr::Service::GoQr));
    assert!(
        html.contains("[QR Code]") && !html.contains("qrserver"),
        "{html}"
    );
}

#[test]
fn a_placeholder_can_be_a_link_for_the_beta_reader() {
    use crate::{QrOutput, ao3_fragment_qr};
    use libertum_model::Align;
    let document = qr_document("", &[QR_URL], Some(Align::Centre));
    let chapter = &chapters(&document, ChapterLevels::default())[0];
    let html = ao3_fragment_qr(
        &document,
        chapter,
        QrOutput::Placeholder {
            text: "No <provider>",
            link: Some("libertum:qr-provider"),
        },
    );
    assert_eq!(
        html,
        "<div align=\"center\"><a href=\"libertum:qr-provider\">No &lt;provider&gt;</a></div>\n"
    );
}

#[test]
fn plain_html_writes_a_qr_code_as_its_picture_with_the_text_as_alt_and_keeps_its_alignment() {
    use libertum_model::Align;
    let document = qr_document("", &[QR_URL], Some(Align::Centre));
    let levels = ChapterLevels {
        h1: false,
        h2: false,
        h3: false,
        h4: false,
    };
    let chapter = &chapters(&document, levels)[0];
    let html = crate::chapter_html(&document, chapter, Some("images/"));
    assert!(html.body.contains("<img src=\"images/"), "{}", html.body);
    assert!(html.body.contains("alt=\"QR code: "), "{}", html.body);
    assert!(
        html.body.contains("<p style=\"text-align:center\">"),
        "{}",
        html.body
    );
    assert!(!html.body.contains("<pre>"));
}

#[test]
fn the_epub_keeps_a_qr_code_as_its_picture() {
    use libertum_model::Align;
    let document = qr_document("", &[QR_URL], Some(Align::Centre));
    let levels = ChapterLevels {
        h1: false,
        h2: false,
        h3: false,
        h4: false,
    };
    let chapter = &chapters(&document, levels)[0];
    let html = crate::chapter_html(&document, chapter, Some("../images/"));
    assert!(html.body.contains("<img src=\"../images/"), "{}", html.body);
    assert!(!html.body.contains("<pre>"));
    assert_eq!(html.images.len(), 1);
}

/// A document with two H1 chapters; chapter one holds a summary, notes before its text and
/// end notes after it, as the Insert > Chapter items boxes make them.
fn document_with_chapter_items() -> Document {
    use libertum_model::BoxKind;
    let mut document = Document::new();
    let mut blocks = vec![make_paragraph(
        &mut document,
        "One",
        StyleId::HEADING_1,
        Some(1),
    )];
    let item = |document: &mut Document, kind: BoxKind, text: &str| {
        let mut table = document.new_box(kind, 400.0);
        let body = table.rows.last_mut().unwrap().cells.first_mut().unwrap();
        body.paragraphs = vec![Paragraph::new(document.alloc_id(), text)];
        Block::Table(table)
    };
    blocks.push(item(
        &mut document,
        BoxKind::ChapterSummary,
        "A summary of one",
    ));
    blocks.push(item(
        &mut document,
        BoxKind::ChapterNotes,
        "Notes before one",
    ));
    blocks.push(make_paragraph(
        &mut document,
        "The story of chapter one.",
        StyleId::BODY,
        None,
    ));
    blocks.push(item(
        &mut document,
        BoxKind::ChapterEndNotes,
        "Thanks for reading one",
    ));
    blocks.push(item(&mut document, BoxKind::Plain, "A plain text box"));
    blocks.push(make_paragraph(
        &mut document,
        "Two",
        StyleId::HEADING_1,
        Some(1),
    ));
    blocks.push(make_paragraph(
        &mut document,
        "The story of chapter two.",
        StyleId::BODY,
        None,
    ));
    document.append_blocks(blocks);
    document
}

#[test]
fn chapter_items_come_out_of_the_ao3_chapter_and_have_fragments_of_their_own() {
    use crate::{QrOutput, ao3_chapter_items, ao3_word_count};
    use libertum_model::BoxKind;
    let document = document_with_chapter_items();
    let chapter = &chapters(&document, ChapterLevels::default())[0];
    let body = ao3_fragment(&document, chapter);
    assert!(body.contains("The story of chapter one."), "{body}");
    assert!(
        body.contains("A plain text box"),
        "a plain text box is chapter text: {body}"
    );
    for gone in [
        "A summary of one",
        "Notes before one",
        "Thanks for reading one",
        "Chapter Summary",
    ] {
        assert!(!body.contains(gone), "{gone} left in the body: {body}");
    }
    // Words: the story (5) and the plain box (4); the items are not counted.
    assert_eq!(ao3_word_count(&document, chapter), 5 + 4);

    let items = ao3_chapter_items(&document, chapter, QrOutput::default());
    let kinds: Vec<_> = items.iter().map(|item| item.kind).collect();
    assert_eq!(
        kinds,
        [
            BoxKind::ChapterSummary,
            BoxKind::ChapterNotes,
            BoxKind::ChapterEndNotes
        ]
    );
    assert_eq!(items[0].html, "<p>A summary of one</p>\n");
    assert_eq!(items[1].html, "<p>Notes before one</p>\n");
    assert_eq!(items[2].html, "<p>Thanks for reading one</p>\n");
    assert_eq!(items[0].words, 4);
}

#[test]
fn an_item_belongs_to_the_chapter_it_sits_in_and_empty_ones_are_left_out() {
    use crate::{QrOutput, ao3_chapter_items};
    let mut document = document_with_chapter_items();
    let all = chapters(&document, ChapterLevels::default());
    assert!(ao3_chapter_items(&document, &all[1], QrOutput::default()).is_empty());
    // An empty box has nothing to copy.
    let table = document.new_box(libertum_model::BoxKind::ChapterSummary, 400.0);
    document.append_blocks(vec![Block::Table(table)]);
    let all = chapters(&document, ChapterLevels::default());
    assert!(ao3_chapter_items(&document, &all[1], QrOutput::default()).is_empty());
}

#[test]
fn other_exports_keep_the_boxes_as_ordinary_content() {
    let document = document_with_chapter_items();
    let chapter = &chapters(&document, ChapterLevels::default())[0];
    let epub_html = crate::chapter_html(&document, chapter, None).body;
    assert!(epub_html.contains("A summary of one"), "{epub_html}");
    assert!(epub_html.contains("Thanks for reading one"), "{epub_html}");
    let text = crate::document_text(&document);
    assert!(text.contains("Notes before one"), "{text}");
    // But tag suggestions are drawn from the chapter's own text.
    let own = crate::chapter_text(&document, chapter);
    assert!(own.contains("The story of chapter one."));
    assert!(!own.contains("Notes before one"), "{own}");
}
