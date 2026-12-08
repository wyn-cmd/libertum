use super::*;
use libertum_model::{InlineImage, Media, Paragraph};

fn heading(id: u64, text: &str) -> Paragraph {
    let mut p = Paragraph::new(BlockId(id), text);
    p.props.outline_level = Some(1);
    p
}

fn qr_paragraph(id: u64) -> Paragraph {
    let qr = libertum_qr::Qr::new("https://example.com/a", libertum_qr::Level::Medium).expect("qr");
    let media = Media::new(qr.png(4)).expect("png");
    let mut image = InlineImage::fitted(0, Arc::new(media), 100.0);
    image.name = InlineImage::qr_name("https://example.com/a");
    let mut p = Paragraph::new(BlockId(id), "");
    p.set_images(vec![image]);
    p.props.format.align = Some(Align::Centre);
    p
}

fn story() -> Document {
    Document::from_paragraphs(vec![
        heading(1, "One"),
        Paragraph::new(BlockId(2), "Mara walked the harbour road."),
        qr_paragraph(3),
        heading(4, "Two"),
        Paragraph::new(BlockId(5), "The tide came in."),
    ])
}

fn fonts() -> Vec<Arc<str>> {
    vec![
        Arc::from("Verdana"),
        Arc::from("Georgia"),
        Arc::from("Arial"),
    ]
}

fn text_of(reader: &Reader) -> Vec<String> {
    reader
        .document
        .paragraphs()
        .map(|p| p.text().to_owned())
        .collect()
}

#[test]
fn every_chapter_is_read_back_from_the_ao3_html() {
    let reader = build(
        &story(),
        ChapterLevels::default(),
        Browser::Firefox,
        ReaderWidth::Desktop,
        &fonts(),
        None,
    );
    let text = text_of(&reader);
    assert!(text.iter().any(|t| t == "One"), "{text:?}");
    assert!(
        text.iter().any(|t| t == "Mara walked the harbour road."),
        "{text:?}"
    );
    assert!(text.iter().any(|t| t == "The tide came in."), "{text:?}");
}

#[test]
fn the_page_font_comes_from_aos_stack_and_headings_from_georgia() {
    let reader = build(
        &story(),
        ChapterLevels::default(),
        Browser::Firefox,
        ReaderWidth::Desktop,
        &fonts(),
        None,
    );
    let sheet = &reader.document.styles;
    assert_eq!(&*sheet.defaults.family, "Verdana");
    assert!((sheet.defaults.size_pt - 11.34).abs() < 0.01);
    let heading = &sheet.paragraph[StyleId::HEADING_3.0 as usize];
    assert_eq!(heading.char.family.as_deref(), Some("Georgia"));
    // Nothing from the stack installed: the browser's own default.
    let bare = vec![Arc::<str>::from("Helvetica")];
    let reader = build(
        &story(),
        ChapterLevels::default(),
        Browser::Safari,
        ReaderWidth::Desktop,
        &bare,
        None,
    );
    assert_eq!(&*reader.document.styles.defaults.family, "Helvetica");
}

#[test]
fn without_a_provider_a_qr_code_shows_a_notice_that_links_to_the_setting() {
    for browser in [Browser::Firefox, Browser::Chrome, Browser::Safari] {
        let reader = build(
            &story(),
            ChapterLevels::default(),
            browser,
            ReaderWidth::Desktop,
            &fonts(),
            None,
        );
        let text = text_of(&reader);
        assert!(
            text.iter()
                .any(|t| t.contains(crate::strings::BETA_QR_UNAVAILABLE)),
            "{browser:?}: {text:?}"
        );
        assert!(!text.iter().any(|t| t.contains('\u{2588}')));
        let linked = reader.document.paragraphs().any(|p| {
            let at = p
                .text()
                .find(crate::strings::BETA_QR_UNAVAILABLE)
                .unwrap_or(usize::MAX);
            p.link_at(at).is_some_and(|l| l.url == QR_PROVIDER_LINK)
        });
        assert!(linked, "{browser:?}: the notice is a link");
    }
}

#[test]
fn text_in_the_reader_is_linked_to_its_paragraph_in_the_document() {
    let document = story();
    let reader = build(
        &document,
        ChapterLevels::default(),
        Browser::Firefox,
        ReaderWidth::Desktop,
        &fonts(),
        None,
    );
    let linked = |text: &str| {
        let beta = reader
            .document
            .paragraphs()
            .find(|p| p.text() == text)
            .expect("paragraph");
        reader.links.get(&beta.id).copied()
    };
    assert_eq!(linked("Mara walked the harbour road."), Some(BlockId(2)));
    assert_eq!(linked("The tide came in."), Some(BlockId(5)));
}

#[test]
fn a_selection_is_found_again_when_the_texts_differ() {
    assert_eq!(locate("abc def", "abc def", 4, 7), Some((4, 7)));
    assert_eq!(locate("x abc def", "abc def", 4, 7), Some((6, 9)));
    assert_eq!(locate("nothing", "abc def", 4, 7), None);
    assert_eq!(locate("abc", "abc", 2, 2), None);
}

#[test]
fn the_reader_opens_as_a_read_only_view() {
    let reader = build(
        &story(),
        ChapterLevels::default(),
        Browser::Firefox,
        ReaderWidth::Desktop,
        &fonts(),
        None,
    );
    let (view, _events) =
        crate::docview::DocView::open_reader(reader.document, ReaderWidth::Desktop.points());
    assert!(view.read_only);
    assert!(view.pageless);
}

#[test]
fn the_column_is_narrower_on_a_phone() {
    assert!(ReaderWidth::Phone.points() < ReaderWidth::Tablet.points());
    assert!(ReaderWidth::Tablet.points() < ReaderWidth::Desktop.points());
}

#[test]
fn a_chosen_qr_service_shows_a_placeholder_and_the_reader_loads_nothing() {
    let reader = build(
        &story(),
        ChapterLevels::default(),
        Browser::Safari,
        ReaderWidth::Desktop,
        &fonts(),
        Some(libertum_qr::Service::GoQr),
    );
    let text = text_of(&reader).join("\n");
    assert!(text.contains(crate::strings::BETA_QR_PICTURE), "{text}");
    assert!(text.contains("api.qrserver.com"), "{text}");
    assert!(!text.contains("https://"), "{text}");
    // A picture from a service works in every browser: no WebKit notice.
    assert!(reader.notices.is_empty(), "{:?}", reader.notices);
}
