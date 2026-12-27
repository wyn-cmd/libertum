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

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;

use libertum_model::{
    Align, Block, BoxKind, Document, InlineImage, ListItem, ListStyle, MediaKind, MediaLink,
    Paragraph, ResolvedChar, StyleId, Table, VerticalAlign,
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
    ao3_fragment_qr(document, chapter, QrOutput::default())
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
    ao3_fragment_qr(
        document,
        chapter,
        service.map_or_else(QrOutput::default, QrOutput::Picture),
    )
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
            let has_text = |block: &Block| {
                block
                    .as_paragraph()
                    .is_some_and(|paragraph| !paragraph.text().trim().is_empty())
            };
            if !body.iter().any(has_text) {
                return None;
            }
            let mut renderer = Renderer::new(document, None, true, qr);
            let mut html = String::new();
            renderer.blocks(&body.iter().collect::<Vec<_>>(), &mut html);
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
    let mut renderer = Renderer::new(document, image_prefix, align_attr, qr);
    let mut body = String::new();
    let mut rest = blocks[skip.min(blocks.len())..].to_vec();
    if align_attr {
        // The AO3 form: the summary and the notes have fields of their own on AO3, so the
        // chapter items come out of the chapter text (see [`ao3_chapter_items`]).
        rest.retain(|block| !is_chapter_item(block));
    }
    renderer.blocks(&rest, &mut body);
    ChapterHtml {
        body,
        images: renderer.images,
    }
}

/// File extensions a browser plays in a `video` element.
const VIDEO_FILES: [&str; 5] = [".mp4", ".webm", ".ogv", ".ogg", ".m4v"];

/// A linked picture as `img`. A linked video file as `video` with controls. Any other video
/// address (a streaming site's page) as a link, since AO3 does not embed other sites' players.
fn linked_media(link: &MediaLink, alt: &str, out: &mut String) {
    match link.kind {
        MediaKind::Image => img(&link.url, alt, out),
        // The file is the writer's own link; AO3 plays it with the browser's own controls.
        MediaKind::Audio => {
            out.push_str("<audio controls");
            attr("src", &link.url, out);
            out.push_str("></audio>");
        }
        MediaKind::Video => {
            let path = link.url.split(['?', '#']).next().unwrap_or("");
            let path = path.to_ascii_lowercase();
            if VIDEO_FILES.iter().any(|ext| path.ends_with(ext)) {
                out.push_str("<video controls");
                attr("src", &link.url, out);
                out.push_str("></video>");
            } else {
                out.push_str("<a");
                attr("href", &link.url, out);
                out.push('>');
                escape_into(if alt.is_empty() { &link.url } else { alt }, out);
                out.push_str("</a>");
            }
        }
    }
}

/// An `img` element, with its description when it has one.
fn img(src: &str, alt: &str, out: &mut String) {
    out.push_str("<img");
    attr("src", src, out);
    if !alt.is_empty() {
        attr("alt", alt, out);
    }
    out.push_str(" />");
}

/// One attribute, with the space before it and its value escaped.
fn attr(name: &str, value: &str, out: &mut String) {
    out.push_str(&format!(" {name}=\"{}\"", escape_attr(value)));
}

/// Whether a paragraph holds a QR code.
fn holds_qr(p: &Paragraph) -> bool {
    p.images().iter().any(|image| image.qr_text().is_some())
}

/// A list item and how many levels of its list lie above it.
struct RankedItem<'a> {
    paragraph: &'a Paragraph,
    style: ListStyle,
    rank: usize,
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

impl<'a> Renderer<'a> {
    fn new(
        document: &'a Document,
        image_prefix: Option<&'a str>,
        align_attr: bool,
        qr: QrOutput<'a>,
    ) -> Self {
        Self {
            document,
            image_prefix,
            align_attr,
            skip_qr: false,
            qr,
            images: Vec::new(),
            image_names: HashMap::new(),
        }
    }

    /// `<tag>`, or `<tag align="...">` when the paragraph is aligned and the output takes it.
    fn open(&self, tag: &str, p: &Paragraph) -> String {
        let align = self.document.styles.resolve_props(&p.props).align;
        match align.html_value().filter(|_| self.align_attr) {
            Some(value) => format!("<{tag} align=\"{value}\">"),
            None => format!("<{tag}>"),
        }
    }

    /// One paragraph as a whole element, after `open` (its start tag).
    fn element(&mut self, open: &str, tag: &str, p: &Paragraph, out: &mut String) {
        out.push_str(open);
        out.push_str(&self.paragraph_inner(p));
        out.push_str(&format!("</{tag}>\n"));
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
                    let quotes = blocks[i..]
                        .iter()
                        .map_while(|block| block.as_paragraph())
                        .take_while(|q| {
                            q.props.style == StyleId::QUOTE && q.props.toc_target.is_none()
                        });
                    for q in quotes {
                        self.element(&self.open("p", q), "p", q, out);
                        i += 1;
                    }
                    out.push_str("</blockquote>\n");
                    wrote_anything = true;
                }
                Block::Paragraph(p) if p.props.list.is_some() => {
                    let group = p.props.list.map(|list| list.group);
                    let items: Vec<(&Paragraph, ListItem)> = blocks[i..]
                        .iter()
                        .map_while(|block| block.as_paragraph())
                        .map_while(|item| Some((item, item.props.list?)))
                        .take_while(|(_, item)| Some(item.group) == group)
                        .collect();
                    self.list(&items, out);
                    i += items.len();
                    wrote_anything = true;
                }
                Block::Paragraph(p) => {
                    if wrote_anything && (p.props.page_break_before || p.props.section_start) {
                        out.push_str("<hr />\n");
                    }
                    if let Some(level) = p.props.outline_level {
                        let tag = format!("h{}", level.clamp(1, 6));
                        self.element(&self.open(&tag, p), &tag, p, out);
                    } else if self.align_attr && holds_qr(p) {
                        // QR codes are blocks of text, which cannot sit inside a paragraph:
                        // what else the line holds is a paragraph first, then each code.
                        self.skip_qr = true;
                        let inner = self.paragraph_inner(p);
                        self.skip_qr = false;
                        if !inner.trim().is_empty() {
                            out.push_str(&format!("{}{inner}</p>\n", self.open("p", p)));
                        }
                        let align = self.block_align(p);
                        for text in p.images().iter().filter_map(InlineImage::qr_text) {
                            self.qr_block(text, align, out);
                        }
                    } else if p.text().is_empty() && p.images().is_empty() {
                        out.push_str("<p><br /></p>\n");
                    } else {
                        // Plain HTML and EPUB have no `align` attribute to lean on, so a line
                        // holding a QR code carries its alignment (centred by default) as style.
                        let open = match self.block_align_of_qr(p) {
                            Some(value) => format!("<p style=\"text-align:{value}\">"),
                            None => self.open("p", p),
                        };
                        self.element(&open, "p", p, out);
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
        for image in &images[image_index..] {
            self.image(image, &mut out);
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
    /// link covers it. Only web and mail addresses are written. A link to a bookmark or to
    /// anything else is left as plain text, since a chapter fragment has no such targets.
    fn write_piece(
        &self,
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
                    out.push_str("<a");
                    attr("href", link.url.trim(), out);
                    if !link.title.is_empty() {
                        attr("title", &link.title, out);
                    }
                    out.push('>');
                    self.write_text(&text[pair[0]..pair[1]], format, out);
                    out.push_str("</a>");
                }
                None => self.write_text(&text[pair[0]..pair[1]], format, out),
            }
        }
    }

    fn write_text(&self, text: &str, format: &ResolvedChar, out: &mut String) {
        let tags = [
            (format.is_bold(), "strong"),
            (format.italic, "em"),
            (format.underline, "u"),
            (format.strikethrough, "s"),
            (format.vertical == VerticalAlign::Superscript, "sup"),
            (format.vertical == VerticalAlign::Subscript, "sub"),
        ];
        let used = tags.iter().filter(|(on, _)| *on).map(|(_, tag)| tag);
        for tag in used.clone() {
            out.push_str(&format!("<{tag}>"));
        }
        escape_into(text, out);
        for tag in used.rev() {
            out.push_str(&format!("</{tag}>"));
        }
    }

    /// The `align` value for a block of QR text: centre for a justified paragraph (a code is
    /// never justified), nothing for the default left.
    fn block_align(&self, p: &Paragraph) -> Option<&'static str> {
        match self.document.styles.resolve_props(&p.props).align {
            Align::Justify | Align::Centre => Some("center"),
            Align::End => Some("right"),
            Align::Start => None,
        }
    }

    /// The alignment a paragraph holding a QR code is written with outside AO3, or `None` for
    /// a paragraph without one (and for left alignment, the default).
    fn block_align_of_qr(&self, p: &Paragraph) -> Option<&'static str> {
        if self.align_attr || !holds_qr(p) {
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

    fn image(&mut self, image: &InlineImage, out: &mut String) {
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
            && (link.kind != MediaKind::Image || self.image_prefix.is_none())
        {
            linked_media(&link, &image.alt, out);
            return;
        }
        let Some(prefix) = self.image_prefix else {
            return;
        };
        let media = &image.media;
        let name = self.image_names.entry(media.hash()).or_insert_with(|| {
            let name = format!("image-{:016x}.{}", media.hash(), media.format().extension());
            self.images.push(ImageAsset {
                name: name.clone(),
                bytes: media.bytes().to_vec(),
                mime: media.format().mime(),
            });
            name
        });
        img(&format!("{prefix}{name}"), &image.alt, out);
    }

    /// A run of consecutive list items. Levels are ranked (0, 1, 2...) so a jump from level
    /// 0 to level 2 still nests one list inside the other.
    fn list(&mut self, items: &[(&Paragraph, ListItem)], out: &mut String) {
        let levels: BTreeSet<u8> = items.iter().map(|(_, item)| item.level).collect();
        let ranked: Vec<RankedItem> = items
            .iter()
            .map(|(paragraph, item)| RankedItem {
                paragraph,
                style: item.style,
                rank: levels.range(..item.level).count(),
            })
            .collect();
        self.list_level(&ranked, 0, out);
    }

    fn list_level(&mut self, items: &[RankedItem], rank: usize, out: &mut String) {
        let mut i = 0;
        while i < items.len() && items[i].rank >= rank {
            let style = items[i].style;
            let tag = if style == ListStyle::Bullet {
                "ul"
            } else {
                "ol"
            };
            out.push_str(&format!("<{tag}>\n"));
            while i < items.len() && items[i].rank >= rank {
                if items[i].rank > rank {
                    // A jump with no item at this rank: the nested list starts here.
                    i += self.nested_list(&items[i..], rank, out);
                    break;
                }
                if items[i].style != style {
                    break;
                }
                out.push_str("<li>");
                out.push_str(&self.paragraph_inner(items[i].paragraph));
                i += 1;
                i += self.nested_list(&items[i..], rank, out);
                out.push_str("</li>\n");
            }
            out.push_str(&format!("</{tag}>\n"));
        }
    }

    /// Writes the items `items` starts with that are nested deeper than `rank`, if any, as a
    /// list of their own. Returns how many there were.
    fn nested_list(&mut self, items: &[RankedItem], rank: usize, out: &mut String) -> usize {
        let deeper = items.iter().take_while(|item| item.rank > rank).count();
        self.list_level(&items[..deeper], rank + 1, out);
        deeper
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
                    if paragraph.props.toc_target.is_none() {
                        out.push_str(&format!("<p>{}</p>", self.paragraph_inner(paragraph)));
                    }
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
pub(crate) fn escape_attr(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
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
    out
}
