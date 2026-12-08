//! The AO3 beta reader: every chapter exported the way AO3 takes it, then drawn the way AO3's
//! own stylesheet draws a chapter, in one pageless column, so a writer can proofread what
//! readers will see. The values below are copied from AO3's live `site/2.0` screen and
//! handheld stylesheets (saved 2026-12-07); see docs/decisions.md.
//!
//! The text is read back out of the AO3 HTML (`libertum_html::parse_fragment`), not taken
//! from the model, so anything AO3 would strip or change shows here as it will there.

use std::collections::HashMap;
use std::sync::Arc;

use libertum_export::{ChapterLevels, QrOutput, ao3_fragment_qr, chapters};
use libertum_model::{Align, BlockId, Borders, Document, LineSpacing, StyleId};
use serde::{Deserialize, Serialize};

/// A browser whose rendering of an AO3 chapter the reader imitates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Browser {
    #[default]
    Firefox,
    Chrome,
    Safari,
}

impl Browser {
    pub const ALL: [Browser; 3] = [Browser::Firefox, Browser::Chrome, Browser::Safari];

    pub fn label(self) -> &'static str {
        match self {
            Browser::Firefox => crate::strings::BETA_FIREFOX,
            Browser::Chrome => crate::strings::BETA_CHROME,
            Browser::Safari => crate::strings::BETA_SAFARI,
        }
    }

    /// The families the browser falls back to for `sans-serif`, in the order tried. AO3's own
    /// stack comes first; these matter on a computer that has none of it. Typical desktop
    /// defaults, not read from a real browser.
    fn generic_sans(self) -> &'static [&'static str] {
        match self {
            Browser::Firefox => &["Arial", "Liberation Sans", "DejaVu Sans", "Noto Sans"],
            Browser::Chrome => &["Arial", "Liberation Sans", "Noto Sans", "DejaVu Sans"],
            Browser::Safari => &["Helvetica", "Helvetica Neue", "Arial", "Liberation Sans"],
        }
    }

    /// The same for `serif` (the headings: AO3 asks for Georgia first).
    fn generic_serif(self) -> &'static [&'static str] {
        match self {
            Browser::Firefox | Browser::Chrome => &[
                "Times New Roman",
                "Liberation Serif",
                "DejaVu Serif",
                "Noto Serif",
            ],
            Browser::Safari => &["Times", "Times New Roman", "Liberation Serif"],
        }
    }

    /// What is known not to work (or to differ) in this browser, shown in the reader.
    pub fn known_issues(self) -> Vec<&'static str> {
        vec![crate::strings::BETA_ISSUE_PRE]
    }
}

/// How wide the reader's column is: a computer, a tablet or a phone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReaderWidth {
    #[default]
    Desktop,
    Tablet,
    Phone,
}

impl ReaderWidth {
    pub const ALL: [ReaderWidth; 3] = [
        ReaderWidth::Desktop,
        ReaderWidth::Tablet,
        ReaderWidth::Phone,
    ];

    /// The text column in points. Desktop is AO3's `#workskin` limit (72em of 15.12 px);
    /// the others are what its handheld sheets leave on a 768 and a 360 px screen
    /// (3.5% padding and 1.5% margin each side).
    pub fn points(self) -> f32 {
        match self {
            ReaderWidth::Desktop => 816.0,
            ReaderWidth::Tablet => 520.0,
            ReaderWidth::Phone => 243.0,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ReaderWidth::Desktop => crate::strings::BETA_WIDTH_DESKTOP,
            ReaderWidth::Tablet => crate::strings::BETA_WIDTH_TABLET,
            ReaderWidth::Phone => crate::strings::BETA_WIDTH_PHONE,
        }
    }
}

/// `#main` is 0.875em of a 16 px body and `#workskin` 1.08em of that: 15.12 px.
const BODY_PX: f32 = 14.0 * 1.08;
const PX_TO_PT: f32 = 0.75;
fn em(multiple: f32) -> f32 {
    BODY_PX * PX_TO_PT * multiple
}
/// `.userstuff` text colour (`body`'s #2a2a2a).
const TEXT: [u8; 4] = [0x2a, 0x2a, 0x2a, 0xff];
/// `.userstuff { line-height: 1.5 }`.
const LINE_HEIGHT: f32 = 1.5;

/// AO3's body font stack (`body { font: 100%/1.125 'Lucida Grande', ... }`).
const BODY_STACK: [&str; 4] = [
    "Lucida Grande",
    "Lucida Sans Unicode",
    "Verdana",
    "Helvetica",
];
/// Headings: `Georgia, serif`.
const HEADING_STACK: [&str; 1] = ["Georgia"];

/// What the reader shows, and how its paragraphs answer to the document's.
pub struct Reader {
    pub document: Document,
    /// Each reader paragraph's twin in the writer's document, where the text matches.
    pub links: HashMap<BlockId, BlockId>,
    /// Known problems this chapter text runs into in the chosen browser.
    pub notices: Vec<String>,
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The first family of `stack` that is installed, then the browser's own default.
fn pick_family(stack: &[&str], generic: &[&str], fonts: &[Arc<str>]) -> Option<Arc<str>> {
    let find = |name: &str| fonts.iter().find(|f| f.eq_ignore_ascii_case(name)).cloned();
    stack
        .iter()
        .chain(generic.iter())
        .find_map(|name| find(name))
}

/// AO3's `pre` is the page's sans-serif face with wrapping, not a monospace one, and its
/// `font` shorthand resets the line height to normal (it does not inherit `.userstuff`'s
/// 1.5): write it as a wrapping single-spaced paragraph so the importer does not pick Courier.
fn pre_as_wrapping_paragraph(html: &str) -> String {
    html.replace("<pre>", "<p style=\"white-space:pre-wrap;line-height:1\">")
        .replace("</pre>", "</p>")
}

/// Swaps each picture from `service` for a line saying where it would come from. The reader
/// never loads anything from the web.
fn replace_service_pictures(html: &str, service: libertum_qr::Service) -> String {
    let start = format!("<img src=\"{}", service.base().replace('&', "&amp;"));
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(at) = rest.find(&start) {
        out.push_str(&rest[..at]);
        let after = &rest[at..];
        let end = after.find('>').map_or(after.len(), |i| i + 1);
        out.push_str(&format!(
            "[{} {}]",
            crate::strings::BETA_QR_PICTURE,
            service.host()
        ));
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

/// The address the "no provider" placeholder links to; clicking it opens the QR provider
/// setting (see `App`'s pointer handling).
pub const QR_PROVIDER_LINK: &str = "libertum:qr-provider";

/// Exports every chapter of `source` and draws it as AO3 would in `browser`.
pub fn build(
    source: &Document,
    levels: ChapterLevels,
    browser: Browser,
    width: ReaderWidth,
    fonts: &[Arc<str>],
    qr_service: Option<libertum_qr::Service>,
) -> Reader {
    let mut html = String::new();
    for (index, chapter) in chapters(source, levels).iter().enumerate() {
        if index > 0 {
            html.push_str("<hr />");
        }
        html.push_str(&format!("<h3>{}</h3>", escape(&chapter.title)));
        let qr = match qr_service {
            Some(service) => QrOutput::Picture(service),
            // The writer's export says "[QR Code]" here; the reader says why and links to the
            // setting that fixes it.
            None => QrOutput::Placeholder {
                text: crate::strings::BETA_QR_UNAVAILABLE,
                link: Some(QR_PROVIDER_LINK),
            },
        };
        let mut fragment = ao3_fragment_qr(source, chapter, qr);
        if let Some(service) = qr_service {
            // The reader draws nothing from the web, so a service picture is a placeholder.
            fragment = replace_service_pictures(&fragment, service);
        }
        html.push_str(&pre_as_wrapping_paragraph(&fragment));
    }
    let mut document = libertum_html::parse_fragment(&html);
    style(&mut document, browser, width, fonts);
    let links = link(source, &document);
    Reader {
        document,
        links,
        notices: Vec::new(),
    }
}

/// Gives the document AO3's look: its fonts, sizes, line height and paragraph spacing.
fn style(document: &mut Document, browser: Browser, width: ReaderWidth, fonts: &[Arc<str>]) {
    let _ = width;
    let body = pick_family(&BODY_STACK, browser.generic_sans(), fonts);
    let heading = pick_family(&HEADING_STACK, browser.generic_serif(), fonts);
    let sheet = &mut document.styles;
    if let Some(family) = &body {
        sheet.defaults.family = family.clone();
    }
    sheet.defaults.size_pt = em(1.0);
    sheet.defaults.colour = TEXT;
    sheet.defaults.weight = 400;
    let para = &mut sheet.para_defaults;
    para.align = Align::Start;
    para.indent_left_pt = 0.0;
    para.indent_right_pt = 0.0;
    para.indent_first_pt = 0.0;
    para.space_before_pt = 0.0;
    // `.userstuff p { margin: 1.286em auto }`: neighbours' margins share, so one below each.
    para.space_after_pt = em(1.286);
    para.line_spacing = LineSpacing::Exactly(em(LINE_HEIGHT));
    para.widow_control = false;
    para.hyphenate = false;
    let sizes = [
        (StyleId::TITLE, 2.5),
        (StyleId::HEADING_1, 2.5),
        (StyleId::HEADING_2, 2.143),
        (StyleId::HEADING_3, 1.286),
        (StyleId::HEADING_4, 1.143),
    ];
    for (id, size) in sizes {
        if let Some(style) = sheet.paragraph.get_mut(id.0 as usize) {
            style.char.family = heading.clone().or(style.char.family.take());
            style.char.size_pt = Some(em(size));
            style.char.weight = Some(if id == StyleId::HEADING_4 { 700 } else { 400 });
            style.para.space_before_pt = Some(em(size * 0.5));
            style.para.space_after_pt = Some(em(size * 0.5));
            style.para.line_spacing = Some(LineSpacing::Multiple(1.1));
            style.para.keep_with_next = Some(true);
            style.para.borders = Some(Borders::none());
        }
    }
    // `.userstuff blockquote`: 1.5em in, 0.75em padding, a 2 px grey rule on the left.
    if let Some(quote) = sheet.paragraph.get_mut(StyleId::QUOTE.0 as usize) {
        quote.para.indent_left_pt = Some(em(2.25));
        quote.para.space_before_pt = Some(0.0);
        quote.para.space_after_pt = Some(em(0.643));
        quote.char.italic = Some(false);
    }
}

/// Pairs each reader paragraph with the writer's paragraph it came from: the same text, in
/// the same order.
fn link(source: &Document, reader: &Document) -> HashMap<BlockId, BlockId> {
    let originals: Vec<(BlockId, &str)> = source.paragraphs().map(|p| (p.id, p.text())).collect();
    let mut links = HashMap::new();
    let mut next = 0;
    for paragraph in reader.paragraphs() {
        let text = paragraph.text();
        if text.trim().is_empty() {
            continue;
        }
        let window = originals.len().min(next + 200);
        if let Some(found) = (next..window).find(|&i| originals[i].1.trim() == text.trim()) {
            links.insert(paragraph.id, originals[found].0);
            next = found + 1;
        }
    }
    links
}

/// Where the text selected in the reader sits in the writer's paragraph: the same offsets
/// when the paragraph's text is unchanged, else where the selected words are found nearest
/// to them. `None` when they cannot be found.
pub fn locate(original: &str, reader: &str, start: usize, end: usize) -> Option<(usize, usize)> {
    let selected = reader.get(start..end)?;
    if selected.is_empty() {
        return None;
    }
    if original == reader {
        return Some((start, end));
    }
    let mut best: Option<usize> = None;
    for (at, _) in original.match_indices(selected) {
        if best.is_none_or(|b| at.abs_diff(start) < b.abs_diff(start)) {
            best = Some(at);
        }
    }
    best.map(|at| (at, at + selected.len()))
}

#[cfg(test)]
mod tests;
