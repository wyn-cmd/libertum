//! HTML for AO3 chapters and EPUB chapters.
//!
//! Only the markup AO3 accepts is emitted: paragraphs, headings, `em`, `strong`, `u`, `s`,
//! `sup`, `sub`, `blockquote`, `ul`/`ol`/`li`, `table`/`tr`/`td` and `br`. No classes, ids,
//! styles or page furniture. Everything else (fonts, colours, spacing) is dropped, because
//! AO3 would strip it anyway.
//!
//! The one paragraph property kept in the AO3 fragment is alignment, written as the `align`
//! attribute (`<p align="center">`), which AO3 is understood to accept where it strips
//! `style`. The EPUB chapters leave it out: `align` is not valid in EPUB's XHTML.

use std::collections::HashMap;
use std::ops::Range;

use libertum_model::{
    Block, BoxKind, Document, ListStyle, Paragraph, ResolvedChar, StyleId, Table, VerticalAlign,
};

use crate::{Chapter, chapter_blocks};

/// The tags this export emits, kept in one place so a future AO3 whitelist change has one
/// place to look.
pub const AO3_WHITELIST: &str = "p, h1-h6, em, strong, u, s, sup, sub, blockquote, ul, ol, li, table, tbody, tr, td, br, hr, img, video, a, div, pre";

/// An image copied beside an EPUB chapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageAsset {
    /// File name inside `OEBPS/images/`.
    pub name: String,
    pub bytes: Vec<u8>,
    pub mime: &'static str,
}

/// A chapter rendered to HTML, with the images it referenced.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChapterHtml {
    pub body: String,
    pub images: Vec<ImageAsset>,
}

/// The AO3 fragment for one chapter: its body only, with the chapter heading left out (AO3
/// has a separate title field). Pastes into AO3's HTML editor as-is.
pub fn ao3_fragment(document: &Document, chapter: &Chapter) -> String {
    render(document, chapter, None, true, QrOutput::default()).body
}

/// [`ao3_fragment`] with QR codes written as a picture from `service`, when there is one.
///
/// The caller passes a service **only after the writer chose and acknowledged it**: its
/// address, with the text of each code in it, is written into the fragment, and it is the
/// only service address this ever writes. `None` keeps the codes as text blocks.
pub fn ao3_fragment_with(
    document: &Document,
    chapter: &Chapter,
    service: Option<libertum_qr::Service>,
) -> String {
    let qr = service.map_or(QrOutput::default(), QrOutput::Picture);
    render(document, chapter, None, true, qr).body
}

/// What an AO3 fragment holds where a QR code is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QrOutput<'a> {
    /// A picture from the web service the writer chose and acknowledged.
    Picture(libertum_qr::Service),
    /// Text instead: AO3 cannot host a picture, so without a service there is no code.
    /// `link` makes the text a link to that address (the beta reader uses it).
    Placeholder {
        text: &'a str,
        link: Option<&'a str>,
    },
}

/// What an exported chapter says where a QR code would be when no service is chosen.
pub const QR_PLACEHOLDER: &str = "[QR Code]";

impl Default for QrOutput<'_> {
    fn default() -> Self {
        QrOutput::Placeholder {
            text: QR_PLACEHOLDER,
            link: None,
        }
    }
}

/// [`ao3_fragment`] with the QR codes written as `qr` says.
pub fn ao3_fragment_qr(document: &Document, chapter: &Chapter, qr: QrOutput<'_>) -> String {
    render(document, chapter, None, true, qr).body
}

/// The words in the chapter text the AO3 fragment carries: the same blocks, so the chapter's
/// own heading and generated contents entries are left out, and counted the way the status
/// bar counts.
pub fn ao3_word_count(document: &Document, chapter: &Chapter) -> usize {
    let blocks = chapter_blocks(document, chapter);
    let skip = usize::from(chapter.level.is_some());
    blocks[skip.min(blocks.len())..]
        .iter()
        .filter(|block| !matches!(block, Block::Paragraph(p) if p.props.toc_target.is_some()))
        .filter(|block| !is_chapter_item(block))
        .map(|block| block.word_count())
        .sum()
}

/// Whether `block` is a chapter summary or a chapter's notes, which AO3 takes in fields of
/// their own.
pub(crate) fn is_chapter_item(block: &Block) -> bool {
    matches!(block, Block::Table(table) if table.box_kind().is_some_and(BoxKind::is_chapter_item))
}

/// One chapter item (a summary, notes or end notes) ready for AO3's field of that name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChapterItem {
    pub kind: BoxKind,
    /// The body of every box of this kind in the chapter, as an AO3 fragment. The box's
    /// title is only a label in the document and is not part of it.
    pub html: String,
    pub words: usize,
}

/// The chapter's summary, notes and end notes, in that order, each with its own fragment. A
/// kind the chapter has no (or only empty) box of is left out. When a chapter has several
/// boxes of a kind, their bodies follow each other in document order.
pub fn ao3_chapter_items(
    document: &Document,
    chapter: &Chapter,
    qr: QrOutput<'_>,
) -> Vec<ChapterItem> {
    let blocks = chapter_blocks(document, chapter);
    BoxKind::CHAPTER_ITEMS
        .into_iter()
        .filter_map(|kind| {
            let body: Vec<Block> = blocks
                .iter()
                .filter_map(|block| block.as_table())
                .filter(|table| table.box_kind() == Some(kind))
                .flat_map(|table| table.box_body())
                .map(|paragraph| Block::Paragraph(paragraph.clone()))
                .collect();
            if body.iter().all(|block| {
                block
                    .as_paragraph()
                    .is_none_or(|paragraph| paragraph.text().trim().is_empty())
            }) {
                return None;
            }
            let mut renderer = Renderer {
                document,
                image_prefix: None,
                align_attr: true,
                qr,
                skip_qr: false,
                images: Vec::new(),
                image_names: HashMap::new(),
            };
            let refs: Vec<&Block> = body.iter().collect();
            let mut html = String::new();
            renderer.blocks(&refs, &mut html);
            let words = body.iter().map(Block::word_count).sum();
            Some(ChapterItem { kind, html, words })
        })
        .collect()
}

/// Renders `chapter` as a fragment. `image_prefix` is the URL prefix an `<img>` needs, or
/// `None` to leave images out (AO3 chapters cannot host local files).
pub fn chapter_html(
    document: &Document,
    chapter: &Chapter,
    image_prefix: Option<&str>,
) -> ChapterHtml {
    render(document, chapter, image_prefix, false, QrOutput::default())
}

fn render<'a>(
    document: &Document,
    chapter: &Chapter,
    image_prefix: Option<&str>,
    align_attr: bool,
    qr: QrOutput<'a>,
) -> ChapterHtml {
    let blocks = chapter_blocks(document, chapter);
    // The chapter's own heading is its title: AO3 shows the title separately and EPUB
    // writes its own `<h1>` from it.
    let skip = usize::from(chapter.level.is_some());
    let mut renderer = Renderer {
        document,
        image_prefix,
        align_attr,
        qr,
        skip_qr: false,
        images: Vec::new(),
        image_names: HashMap::new(),
    };
    let mut body = String::new();
    let rest = &blocks[skip.min(blocks.len())..];
    if align_attr {
        // The AO3 form: the summary and the notes have fields of their own on AO3, so the
        // chapter items come out of the chapter text (see [`ao3_chapter_items`]).
        let kept: Vec<&Block> = rest
            .iter()
            .copied()
            .filter(|block| !is_chapter_item(block))
            .collect();
        renderer.blocks(&kept, &mut body);
    } else {
        renderer.blocks(rest, &mut body);
    }
    ChapterHtml {
        body,
        images: renderer.images,
    }
}

/// File extensions a browser plays in a `video` element.
const VIDEO_FILES: [&str; 5] = [".mp4", ".webm", ".ogv", ".ogg", ".m4v"];

/// A linked picture as `img`; a linked video file as `video` with controls; any other video
/// address (a streaming site's page) as a link, since AO3 does not embed other sites' players.
fn linked_media(link: &libertum_model::MediaLink, alt: &str, out: &mut String) {
    match link.kind {
        libertum_model::MediaKind::Image => {
            out.push_str("<img src=\"");
            escape_attr_into(&link.url, out);
            out.push('"');
            if !alt.is_empty() {
                out.push_str(" alt=\"");
                escape_attr_into(alt, out);
                out.push('"');
            }
            out.push_str(" />");
        }
        // The file is the writer's own link; AO3 plays it with the browser's own controls.
        libertum_model::MediaKind::Audio => {
            out.push_str("<audio controls src=\"");
            escape_attr_into(&link.url, out);
            out.push_str("\"></audio>");
        }
        libertum_model::MediaKind::Video => {
            let path = link
                .url
                .split(['?', '#'])
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            if VIDEO_FILES.iter().any(|ext| path.ends_with(ext)) {
                out.push_str("<video controls src=\"");
                escape_attr_into(&link.url, out);
                out.push_str("\"></video>");
            } else {
                out.push_str("<a href=\"");
                escape_attr_into(&link.url, out);
                out.push_str("\">");
                escape_into(if alt.is_empty() { &link.url } else { alt }, out);
                out.push_str("</a>");
            }
        }
    }
}

struct Renderer<'a> {
    document: &'a Document,
    image_prefix: Option<&'a str>,
    /// Write `align="..."` on paragraphs and headings (AO3 only).
    align_attr: bool,
    /// Leave QR codes out of the paragraph being written: the caller puts them after it.
    skip_qr: bool,
    /// What an AO3 fragment holds where a QR code is.
    qr: QrOutput<'a>,
    images: Vec<ImageAsset>,
    image_names: HashMap<u64, String>,
}

impl Renderer<'_> {
    /// `<tag>`, or `<tag align="...">` when the paragraph is aligned and the output takes it.
    fn open(&self, tag: &str, p: &Paragraph) -> String {
        let align = self
            .align_attr
            .then(|| {
                self.document
                    .styles
                    .resolve_props(&p.props)
                    .align
                    .html_value()
            })
            .flatten();
        match align {
            Some(value) => format!("<{tag} align=\"{value}\">"),
            None => format!("<{tag}>"),
        }
    }

    fn blocks(&mut self, blocks: &[&Block], out: &mut String) {
        let mut i = 0;
        let mut wrote_anything = false;
        while i < blocks.len() {
            match blocks[i] {
                Block::Table(table) => {
                    self.table(table, out);
                    wrote_anything = true;
                    i += 1;
                }
                Block::Paragraph(p) if p.props.toc_target.is_some() => {
                    // Generated contents entries are not part of the chapter text.
                    i += 1;
                }
                Block::Paragraph(p) if p.props.style == StyleId::QUOTE => {
                    out.push_str("<blockquote>\n");
                    while i < blocks.len() {
                        let Some(q) = blocks[i].as_paragraph() else {
                            break;
                        };
                        if q.props.style != StyleId::QUOTE || q.props.toc_target.is_some() {
                            break;
                        }
                        out.push_str(&self.open("p", q));
                        let inner = self.paragraph_inner(q);
                        out.push_str(&inner);
                        out.push_str("</p>\n");
                        i += 1;
                    }
                    out.push_str("</blockquote>\n");
                    wrote_anything = true;
                }
                Block::Paragraph(p) if p.props.list.is_some() => {
                    let group = p.props.list.map(|list| list.group);
                    let start = i;
                    while i < blocks.len() {
                        let Some(item) = blocks[i].as_paragraph() else {
                            break;
                        };
                        let Some(list) = item.props.list else {
                            break;
                        };
                        if Some(list.group) != group {
                            break;
                        }
                        i += 1;
                    }
                    let items: Vec<&Paragraph> = blocks[start..i]
                        .iter()
                        .filter_map(|block| block.as_paragraph())
                        .collect();
                    self.list(&items, out);
                    wrote_anything = true;
                }
                Block::Paragraph(p) => {
                    if wrote_anything && (p.props.page_break_before || p.props.section_start) {
                        out.push_str("<hr />\n");
                    }
                    let heading = p.props.outline_level;
                    if let Some(level) = heading {
                        let tag = level.clamp(1, 6);
                        out.push_str(&self.open(&format!("h{tag}"), p));
                        let inner = self.paragraph_inner(p);
                        out.push_str(&inner);
                        out.push_str(&format!("</h{tag}>\n"));
                    } else if self.align_attr && p.images().iter().any(|i| i.qr_text().is_some()) {
                        // QR codes are blocks of text, which cannot sit inside a paragraph:
                        // what else the line holds is a paragraph first, then each code.
                        self.skip_qr = true;
                        let inner = self.paragraph_inner(p);
                        self.skip_qr = false;
                        if !inner.trim().is_empty() {
                            out.push_str(&self.open("p", p));
                            out.push_str(&inner);
                            out.push_str("</p>\n");
                        }
                        let align = self.block_align(p);
                        for image in p.images() {
                            if let Some(text) = image.qr_text() {
                                self.qr_block(text, align, out);
                            }
                        }
                    } else if p.text().is_empty() && p.images().is_empty() {
                        out.push_str("<p><br /></p>\n");
                    } else {
                        // Plain HTML and EPUB have no `align` attribute to lean on, so a line
                        // holding a QR code carries its alignment (centred by default) as style.
                        match self.block_align_of_qr(p) {
                            Some(value) => {
                                out.push_str(&format!("<p style=\"text-align:{value}\">"));
                            }
                            None => out.push_str(&self.open("p", p)),
                        }
                        let inner = self.paragraph_inner(p);
                        out.push_str(&inner);
                        out.push_str("</p>\n");
                    }
                    wrote_anything = true;
                    i += 1;
                }
            }
        }
    }

    /// One paragraph's runs, emphasis and inline images, without the enclosing `<p>`.
    fn paragraph_inner(&mut self, paragraph: &Paragraph) -> String {
        let text = paragraph.text();
        let base = self.document.styles.resolve_char(paragraph.props.style);
        let runs = self.runs(paragraph, &base);
        let images = paragraph.images();
        let mut out = String::new();
        let mut cursor = 0;
        let mut image_index = 0;
        for (range, format) in runs {
            if cursor < range.start {
                self.write_piece(paragraph, cursor, range.start, &base, &mut out);
            }
            let start = range.start.max(cursor);
            let mut position = start;
            while image_index < images.len() && images[image_index].offset <= range.end {
                let offset = images[image_index].offset.max(position).min(range.end);
                if offset > position {
                    self.write_piece(paragraph, position, offset, &format, &mut out);
                }
                self.image(&images[image_index], &mut out);
                image_index += 1;
                position = offset;
            }
            if position < range.end {
                self.write_piece(paragraph, position, range.end, &format, &mut out);
            }
            cursor = range.end;
        }
        if cursor < text.len() {
            self.write_piece(paragraph, cursor, text.len(), &base, &mut out);
        }
        while image_index < images.len() {
            self.image(&images[image_index], &mut out);
            image_index += 1;
        }
        out
    }

    /// A paragraph's runs with their effective character formatting. A paragraph stored
    /// without runs (plain imported text) is one run in its style's own formatting.
    fn runs(
        &self,
        paragraph: &Paragraph,
        base: &ResolvedChar,
    ) -> Vec<(Range<usize>, ResolvedChar)> {
        if paragraph.runs().is_empty() {
            return vec![(0..paragraph.text().len(), base.clone())];
        }
        paragraph
            .runs()
            .iter()
            .map(|run| (run.range.clone(), base.apply(&run.format)))
            .collect()
    }

    /// `paragraph.text()[start..end]` with its character formatting, inside `<a href>` where a
    /// link covers it. Only web and mail addresses are written; a link to a bookmark or to
    /// anything else is left as plain text, since a chapter fragment has no such targets.
    fn write_piece(
        &mut self,
        paragraph: &Paragraph,
        start: usize,
        end: usize,
        format: &ResolvedChar,
        out: &mut String,
    ) {
        let text = paragraph.text();
        if start >= end {
            return;
        }
        let mut cuts = vec![start, end];
        for link in paragraph.links() {
            for cut in [link.range.start, link.range.end] {
                if cut > start && cut < end && text.is_char_boundary(cut) {
                    cuts.push(cut);
                }
            }
        }
        cuts.sort_unstable();
        cuts.dedup();
        for pair in cuts.windows(2) {
            let link = paragraph
                .links()
                .iter()
                .find(|l| l.range.start <= pair[0] && pair[1] <= l.range.end && l.is_openable());
            match link {
                Some(link) => {
                    out.push_str("<a href=\"");
                    escape_attr_into(link.url.trim(), out);
                    out.push('"');
                    if !link.title.is_empty() {
                        out.push_str(" title=\"");
                        escape_attr_into(&link.title, out);
                        out.push('"');
                    }
                    out.push('>');
                    self.write_text(&text[pair[0]..pair[1]], format, out);
                    out.push_str("</a>");
                }
                None => self.write_text(&text[pair[0]..pair[1]], format, out),
            }
        }
    }

    fn write_text(&mut self, text: &str, format: &ResolvedChar, out: &mut String) {
        let mut tags: Vec<(&str, &str)> = Vec::new();
        if format.is_bold() {
            tags.push(("<strong>", "</strong>"));
        }
        if format.italic {
            tags.push(("<em>", "</em>"));
        }
        if format.underline {
            tags.push(("<u>", "</u>"));
        }
        if format.strikethrough {
            tags.push(("<s>", "</s>"));
        }
        match format.vertical {
            VerticalAlign::Superscript => tags.push(("<sup>", "</sup>")),
            VerticalAlign::Subscript => tags.push(("<sub>", "</sub>")),
            VerticalAlign::Baseline => {}
        }
        for (open, _) in &tags {
            out.push_str(open);
        }
        escape_into(text, out);
        for (_, close) in tags.iter().rev() {
            out.push_str(close);
        }
    }

    /// The `align` value for a block of QR text: centre for a justified paragraph (a code is
    /// never justified), nothing for the default left.
    fn block_align(&self, p: &Paragraph) -> Option<&'static str> {
        match self.document.styles.resolve_props(&p.props).align {
            libertum_model::Align::Justify | libertum_model::Align::Centre => Some("center"),
            libertum_model::Align::End => Some("right"),
            libertum_model::Align::Start => None,
        }
    }

    /// The alignment a paragraph holding a QR code is written with outside AO3, or `None` for
    /// a paragraph without one (and for left alignment, the default).
    fn block_align_of_qr(&self, p: &Paragraph) -> Option<&'static str> {
        if self.align_attr || !p.images().iter().any(|i| i.qr_text().is_some()) {
            return None;
        }
        self.block_align(p)
    }

    /// A QR code in its own block: a `div` that carries its alignment.
    fn qr_block(&self, text: &str, align: Option<&str>, out: &mut String) {
        let block = self.qr_markup(text);
        match align {
            Some(value) => out.push_str(&format!("<div align=\"{value}\">{block}</div>\n")),
            None => out.push_str(&format!("<div>{block}</div>\n")),
        }
    }

    /// A QR code as AO3 takes it: a picture from the chosen web service, else the text block.
    fn qr_markup(&self, text: &str) -> String {
        match self.qr {
            QrOutput::Picture(service) => {
                if let Some(url) = service.url(text)
                    && let Ok(px) = libertum_qr::Service::pixels(text)
                {
                    return format!(
                        "<img src=\"{}\" alt=\"{}\" width=\"{px}\" height=\"{px}\">",
                        escape_attr(&url),
                        escape_attr(&format!("QR code: {text}")),
                    );
                }
                // Text the service cannot take (too long): the same note as no service.
                QR_PLACEHOLDER.to_string()
            }
            QrOutput::Placeholder { text, link } => {
                let mut label = String::new();
                escape_into(text, &mut label);
                match link {
                    Some(link) => format!("<a href=\"{}\">{label}</a>", escape_attr(link)),
                    None => label,
                }
            }
        }
    }

    fn image(&mut self, image: &libertum_model::InlineImage, out: &mut String) {
        // A code in a paragraph is written after it as its own block (`skip_qr`); this is
        // for one in a list item or a table cell, where it has to go where the code is.
        if self.align_attr
            && let Some(text) = image.qr_text()
        {
            if !self.skip_qr {
                out.push_str(&self.qr_markup(text));
            }
            return;
        }
        // A linked video is always a link to it; a linked picture points at its address in
        // an AO3 chapter, which cannot host files (an EPUB keeps the preview it holds).
        if let Some(link) = image.link()
            && (link.kind != libertum_model::MediaKind::Image || self.image_prefix.is_none())
        {
            linked_media(&link, &image.alt, out);
            return;
        }
        let Some(prefix) = self.image_prefix else {
            return;
        };
        let name = match self.image_names.get(&image.media.hash()) {
            Some(name) => name.clone(),
            None => {
                let name = format!(
                    "image-{:016x}.{}",
                    image.media.hash(),
                    image.media.format().extension()
                );
                self.image_names.insert(image.media.hash(), name.clone());
                self.images.push(ImageAsset {
                    name: name.clone(),
                    bytes: image.media.bytes().to_vec(),
                    mime: image.media.format().mime(),
                });
                name
            }
        };
        out.push_str("<img src=\"");
        escape_attr_into(&format!("{prefix}{name}"), out);
        out.push('"');
        if !image.alt.is_empty() {
            out.push_str(" alt=\"");
            escape_attr_into(&image.alt, out);
            out.push('"');
        }
        out.push_str(" />");
    }

    /// A run of consecutive list items. Levels are ranked (0, 1, 2...) so a jump from level
    /// 0 to level 2 still nests one list inside the other.
    fn list(&mut self, items: &[&Paragraph], out: &mut String) {
        let mut ranks: Vec<u8> = items
            .iter()
            .filter_map(|p| p.props.list.map(|list| list.level))
            .collect();
        ranks.sort_unstable();
        ranks.dedup();
        if ranks.is_empty() {
            return;
        }
        self.list_level(items, &ranks, 0, out);
    }

    fn list_level(&mut self, items: &[&Paragraph], ranks: &[u8], rank: usize, out: &mut String) {
        let rank_of = |level: u8| ranks.iter().position(|r| *r == level).unwrap_or(0);
        let mut i = 0;
        while i < items.len() {
            let Some(first) = items[i].props.list else {
                i += 1;
                continue;
            };
            let first_rank = rank_of(first.level);
            if first_rank < rank {
                return;
            }
            let style = first.style;
            out.push_str(if style == ListStyle::Bullet {
                "<ul>\n"
            } else {
                "<ol>\n"
            });
            while i < items.len() {
                let Some(item) = items[i].props.list else {
                    break;
                };
                let item_rank = rank_of(item.level);
                if item_rank < rank {
                    break;
                }
                if item_rank > rank {
                    // A jump with no item at this rank: the nested list belongs to the
                    // previous item, or starts here.
                    let start = i;
                    while i < items.len()
                        && rank_of(items[i].props.list.map_or(item.level, |l| l.level)) > rank
                    {
                        i += 1;
                    }
                    self.list_level(&items[start..i], ranks, rank + 1, out);
                    break;
                }
                if item.style != style {
                    break;
                }
                out.push_str("<li>");
                let inner = self.paragraph_inner(items[i]);
                out.push_str(&inner);
                i += 1;
                if i < items.len()
                    && rank_of(items[i].props.list.map_or(item.level, |l| l.level)) > rank
                {
                    let start = i;
                    while i < items.len()
                        && rank_of(items[i].props.list.map_or(item.level, |l| l.level)) > rank
                    {
                        i += 1;
                    }
                    self.list_level(&items[start..i], ranks, rank + 1, out);
                }
                out.push_str("</li>\n");
            }
            out.push_str(if style == ListStyle::Bullet {
                "</ul>\n"
            } else {
                "</ol>\n"
            });
            if i >= items.len() {
                break;
            }
            let Some(next) = items[i].props.list else {
                break;
            };
            if rank_of(next.level) < rank {
                break;
            }
        }
    }

    fn table(&mut self, table: &Table, out: &mut String) {
        out.push_str("<table>\n<tbody>\n");
        for row in &table.rows {
            out.push_str("<tr>\n");
            for cell in &row.cells {
                if cell.merged_into_above {
                    continue;
                }
                out.push_str("<td");
                if cell.col_span > 1 {
                    out.push_str(&format!(" colspan=\"{}\"", cell.col_span));
                }
                out.push('>');
                for paragraph in &cell.paragraphs {
                    if paragraph.props.toc_target.is_some() {
                        continue;
                    }
                    out.push_str("<p>");
                    let inner = self.paragraph_inner(paragraph);
                    out.push_str(&inner);
                    out.push_str("</p>");
                }
                out.push_str("</td>\n");
            }
            out.push_str("</tr>\n");
        }
        out.push_str("</tbody>\n</table>\n");
    }
}

/// Escapes text for an HTML text node, and turns line breaks into `<br />`.
fn escape_into(text: &str, out: &mut String) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\n' => out.push_str("<br />"),
            _ => out.push(ch),
        }
    }
}

/// Escapes a value for a double-quoted HTML attribute.
fn escape_attr(text: &str) -> String {
    let mut out = String::new();
    escape_attr_into(text, &mut out);
    out
}

fn escape_attr_into(text: &str, out: &mut String) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
}
