//! Writing the model as an ODT package (PLAN §6.3).
//!
//! Only `content.xml` and `styles.xml` are rewritten. Every other package part the importer
//! kept (pictures, meta data, settings, custom parts) stays in the package unchanged, and the
//! `mimetype` entry is written first and stored by [`crate::Odt::to_bytes`].
//!
//! Common paragraph styles come from the model's style sheet. Direct formatting (a
//! paragraph's `ParaFormat`, a run's `CharFormat`) is written as automatic styles, generated
//! once per distinct property set and reused, as PLAN §6.3 asks.

use std::collections::{HashMap, HashSet};
use std::fmt::Display;
use std::ops::Range;
use std::sync::Arc;

use libertum_formats_common::package::ZipPackage;
use libertum_formats_common::toc::LIBERTUM_TOC_TAG;
use libertum_formats_common::xml::{escape_attr, escape_text};
use libertum_formats_common::{colour, units};
use libertum_model::{
    Align, Block, BlockId, BorderSides, Borders, CharFormat, CrossRef, CrossRefKind, Document,
    HeaderFooter, HfKind, HfVariant, InlineImage, LIST_HANGING_PT, LIST_INDENT_PT, LineSpacing,
    Link, ListItem, ListStyle, MIN_TABLE_COLUMN_PT, Media, NoteKind, Orientation,
    PageNumberHorizontal, PageNumberVertical, ParaFormat, Paragraph, Ruby, Section, StyleId,
    TabStopKind, Table, VerticalAlign, Watermark,
};

use crate::style::{WATERMARK_MARKER, encode_name, opposite_side};
use crate::{MIME_TEXT, ODF_VERSION};

/// The automatic graphic style every inline picture uses.
const GRAPHIC_STYLE: &str = "LibertumPicture";

const XML_DECL: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n";

const NS: &str = concat!(
    "xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" ",
    "xmlns:style=\"urn:oasis:names:tc:opendocument:xmlns:style:1.0\" ",
    "xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\" ",
    "xmlns:table=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\" ",
    "xmlns:fo=\"urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0\" ",
    "xmlns:svg=\"urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0\" ",
    "xmlns:draw=\"urn:oasis:names:tc:opendocument:xmlns:drawing:1.0\" ",
    "xmlns:xlink=\"http://www.w3.org/1999/xlink\""
);

pub(crate) fn build(
    document: &Document,
    origin: Option<&ZipPackage>,
    toc_pages: &HashMap<BlockId, u32>,
) -> ZipPackage {
    let mut writer = Writer::new(document, origin, toc_pages);
    let body = writer.write_body(document);
    let content = writer.content_xml(body);
    let styles = writer.styles_xml(document);
    let pictures = writer.pictures;

    let mut package = origin.cloned().unwrap_or_default();
    let dropped = unreferenced_pictures(&package, &pictures);
    for name in &dropped {
        package.remove(name);
    }
    for (path, media) in &pictures {
        package.set(path, media.bytes().to_vec());
    }
    package.set_text("content.xml", content);
    package.set_text("styles.xml", styles);
    package.set_text("mimetype", MIME_TEXT.to_owned());
    if !package.contains("meta.xml") {
        package.set_text("meta.xml", meta_xml());
    }
    // ODF's three language slots are Western, Asian and Complex, which cannot hold two
    // languages of one script, so the second language is a property of our own.
    let first_section = document.sections.first();
    set_user_property(
        &mut package,
        LANGUAGE2_PROPERTY,
        first_section.and_then(|section| section.language2.as_deref()),
    );
    let words: Vec<&str> = document
        .ignored_words()
        .iter()
        .map(String::as_str)
        .collect();
    set_user_property(
        &mut package,
        IGNORED_WORDS_PROPERTY,
        (!words.is_empty()).then_some(words.join(" ").as_str()),
    );
    if !package.contains("settings.xml") {
        package.set_text("settings.xml", settings_xml());
    }
    ensure_manifest(&mut package);
    sync_picture_entries(&mut package, &pictures, &dropped);
    package
}

/// The attribute ` name="value"`, or nothing without a value.
fn attr(name: &str, value: Option<impl Display>) -> String {
    value.map_or_else(String::new, |value| format!(" {name}=\"{value}\""))
}

// ------------------------------------------------------------------ package plumbing

/// Pictures the package's old `content.xml` showed that the new one no longer does (an image
/// deleted in the editor, or a GIF that is now stored as PNG). Pictures the old content did
/// not name are kept: something else (a header, a background) may use them.
fn unreferenced_pictures(package: &ZipPackage, pictures: &[(String, Arc<Media>)]) -> Vec<String> {
    let Some(old) = package.text("content.xml") else {
        return Vec::new();
    };
    let kept: HashSet<&str> = pictures.iter().map(|(path, _)| path.as_str()).collect();
    package
        .names()
        .filter(|name| name.starts_with("Pictures/") && !kept.contains(name))
        .filter(|name| old.contains(&format!("xlink:href=\"{name}\"")))
        .map(str::to_owned)
        .collect()
}

/// Lists new pictures in the manifest and removes the entries of dropped ones. A manifest
/// that does not exist yet is written in full by [`ensure_manifest`] from the package.
fn sync_picture_entries(
    package: &mut ZipPackage,
    pictures: &[(String, Arc<Media>)],
    dropped: &[String],
) {
    let Some(mut manifest) = package.text("META-INF/manifest.xml") else {
        return;
    };
    for name in dropped {
        let needle = format!("manifest:full-path=\"{}\"", escape_attr(name));
        if let Some(at) = manifest.find(&needle)
            && let Some(start) = manifest[..at].rfind("<manifest:file-entry")
            && let Some(length) = manifest[at..].find('>')
            && manifest[at..at + length].ends_with('/')
        {
            manifest.replace_range(start..at + length + 1, "");
        }
    }
    let entries: String = pictures
        .iter()
        .filter(|(path, _)| {
            !manifest.contains(&format!("manifest:full-path=\"{}\"", escape_attr(path)))
        })
        .map(|(path, media)| manifest_entry(path, media.format().mime()))
        .collect();
    if !entries.is_empty()
        && let Some(at) = manifest.rfind("</manifest:manifest>")
    {
        manifest.insert_str(at, &entries);
    }
    package.set_text("META-INF/manifest.xml", manifest);
}

fn manifest_entry(path: &str, media_type: &str) -> String {
    format!(
        "<manifest:file-entry manifest:full-path=\"{}\" manifest:media-type=\"{media_type}\"/>",
        escape_attr(path)
    )
}

/// Writes the manifest from the package's parts, unless it already lists the ones every
/// document has.
fn ensure_manifest(package: &mut ZipPackage) {
    let complete = package.text("META-INF/manifest.xml").is_some_and(|text| {
        ["content.xml", "styles.xml", "meta.xml", "settings.xml"]
            .iter()
            .all(|part| text.contains(&format!("full-path=\"{part}\"")))
    });
    if complete {
        return;
    }
    let mut out = format!(
        "{XML_DECL}<manifest:manifest xmlns:manifest=\"urn:oasis:names:tc:opendocument:xmlns:manifest:1.0\" manifest:version=\"{ODF_VERSION}\">\
         <manifest:file-entry manifest:full-path=\"/\" manifest:version=\"{ODF_VERSION}\" manifest:media-type=\"{MIME_TEXT}\"/>"
    );
    for name in package.names() {
        if name != "mimetype" && name != "META-INF/manifest.xml" {
            out.push_str(&manifest_entry(name, media_type(name)));
        }
    }
    out.push_str("</manifest:manifest>");
    package.set_text("META-INF/manifest.xml", out);
}

fn media_type(name: &str) -> &'static str {
    let lower = name.to_ascii_lowercase();
    match lower.rsplit_once('.').map(|(_, extension)| extension) {
        Some("xml") => "text/xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("svg") => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

/// The name of the user-defined property that holds a document's second language.
pub(crate) const LANGUAGE2_PROPERTY: &str = "LibertumLanguage2";

/// The name of the user-defined property that holds words saved as accepted spelling in this
/// document.
pub(crate) const IGNORED_WORDS_PROPERTY: &str = "LibertumIgnoredWords";

/// Writes (or, with `None`, removes) a user-defined property in `meta.xml`.
fn set_user_property(package: &mut ZipPackage, prop_name: &str, value: Option<&str>) {
    let Some(mut text) = package.text("meta.xml") else {
        return;
    };
    let open = format!("<meta:user-defined meta:name=\"{prop_name}\">");
    if let Some(at) = text.find(&open)
        && let Some(end) = text[at..].find("</meta:user-defined>")
    {
        text.replace_range(at..at + end + "</meta:user-defined>".len(), "");
    }
    if let Some(value) = value
        && let Some(close) = text.find("</office:meta>")
    {
        text.insert_str(
            close,
            &format!("{open}{}</meta:user-defined>", escape_text(value)),
        );
    }
    package.set_text("meta.xml", text);
}

fn meta_xml() -> String {
    format!(
        "{XML_DECL}<office:document-meta xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
         xmlns:meta=\"urn:oasis:names:tc:opendocument:xmlns:meta:1.0\" \
         xmlns:dc=\"http://purl.org/dc/elements/1.1/\" office:version=\"{ODF_VERSION}\">\
         <office:meta><meta:generator>Libertum</meta:generator></office:meta>\
         </office:document-meta>"
    )
}

fn settings_xml() -> String {
    format!(
        "{XML_DECL}<office:document-settings xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
         xmlns:config=\"urn:oasis:names:tc:opendocument:xmlns:config:1.0\" office:version=\"{ODF_VERSION}\">\
         <office:settings/></office:document-settings>"
    )
}

// ------------------------------------------------------------------ the writer

/// Automatic styles of one part of the document, each written once per distinct property set.
#[derive(Default)]
struct AutoStyles {
    names: HashMap<String, String>,
    /// How many styles each name prefix has.
    counts: HashMap<&'static str, u32>,
    xml: String,
}

impl AutoStyles {
    /// The name of the style for `key`. A new one is `prefix` with the next number, and
    /// `definition` writes it.
    fn name(
        &mut self,
        prefix: &'static str,
        key: String,
        definition: impl FnOnce(&str) -> String,
    ) -> String {
        if let Some(name) = self.names.get(&key) {
            return name.clone();
        }
        let count = self.counts.entry(prefix).or_default();
        *count += 1;
        let name = format!("{prefix}{count}");
        self.xml.push_str(&definition(&name));
        self.names.insert(key, name.clone());
        name
    }
}

#[derive(Default)]
struct Writer<'a> {
    /// The package the document was read from, whose pictures are reused.
    origin: Option<&'a ZipPackage>,
    /// Pictures written so far: package path and media, in first-use order.
    pictures: Vec<(String, Arc<Media>)>,
    /// ODT name per model paragraph style, in style-id order.
    style_names: Vec<String>,
    auto_para: AutoStyles,
    auto_text: AutoStyles,
    /// Table, column, row and cell styles, in first-use order.
    auto_table: AutoStyles,
    used_lists: Vec<ListStyle>,
    section: usize,
    written: usize,
    /// Note numbers, in document order.
    note_number: u32,
    endnote_number: u32,
    /// List groups already started, so a later run continues their numbering.
    groups_written: HashSet<u64>,
    /// The headings the table of contents points at: each gets a `_Toc` bookmark.
    toc_targets: HashSet<BlockId>,
    /// Page number of each of those headings, as the layout resolved them.
    toc_pages: HashMap<BlockId, u32>,
    /// Width of the text area in points, where the entries put their page numbers.
    toc_width_pt: f32,
    has_toc: bool,
}

/// The ODT name of each model paragraph style, in style-id order and all different.
fn style_names(document: &Document) -> Vec<String> {
    let mut used = HashSet::new();
    let mut names = Vec::with_capacity(document.styles.paragraph.len());
    for (index, style) in document.styles.paragraph.iter().enumerate() {
        let mut name = match StyleId(index as u32) {
            StyleId::BODY => "Standard".to_owned(),
            StyleId::TITLE => "Title".to_owned(),
            StyleId::HEADING_1 => "Heading_20_1".to_owned(),
            StyleId::HEADING_2 => "Heading_20_2".to_owned(),
            StyleId::HEADING_3 => "Heading_20_3".to_owned(),
            StyleId::HEADING_4 => "Heading_20_4".to_owned(),
            StyleId::QUOTE => "Quote".to_owned(),
            _ => encode_name(&style.name, &format!("LibertumStyle{index}")),
        };
        let mut suffix = 2;
        while !used.insert(name.clone()) {
            let base = encode_name(&style.name, &format!("Style{index}"));
            name = format!("{base}_{suffix}");
            suffix += 1;
        }
        names.push(name);
    }
    names
}

impl<'a> Writer<'a> {
    fn new(
        document: &Document,
        origin: Option<&'a ZipPackage>,
        toc_pages: &HashMap<BlockId, u32>,
    ) -> Self {
        let toc_targets = || document.paragraphs().filter_map(|p| p.props.toc_target);
        Self {
            origin,
            style_names: style_names(document),
            toc_targets: toc_targets().filter(|target| target.0 != 0).collect(),
            toc_pages: toc_pages.clone(),
            toc_width_pt: document.sections.first().map_or(451.0, |section| {
                let margins = section.page.margins;
                (section.page.width_pt() - margins.left - margins.right).max(72.0)
            }),
            has_toc: toc_targets().next().is_some(),
            ..Self::default()
        }
    }

    fn common_name(&self, id: StyleId) -> &str {
        self.style_names
            .get(id.0 as usize)
            .map_or("Standard", String::as_str)
    }

    // -------------------------------------------------------------- body

    fn write_body(&mut self, document: &Document) -> String {
        let blocks: Vec<&Block> = document.body().iter().collect();
        let mut out = String::with_capacity(blocks.len() * 160);
        let mut index = 0usize;
        while let Some(block) = blocks.get(index) {
            match block {
                // A table of contents: its title (the paragraph above the entries) and the
                // entries go inside one `text:table-of-content`.
                Block::Paragraph(_)
                    if is_entry(block) || blocks.get(index + 1).is_some_and(|b| is_entry(b)) =>
                {
                    index = self.write_toc(&blocks, index, &mut out);
                }
                Block::Paragraph(paragraph) => {
                    if let Some(item) = paragraph.props.list {
                        let rest = blocks[index..].iter();
                        let run = list_run(item, rest.map_while(|block| block.as_paragraph()));
                        index += run.len();
                        self.write_list_run(&run, item, &mut out, true);
                    } else {
                        self.write_paragraph(paragraph, &mut out);
                        index += 1;
                    }
                }
                Block::Table(table) => {
                    self.write_table(table, &mut out);
                    self.written += 1;
                    index += 1;
                }
            }
        }
        out
    }

    /// Writes a table of contents as `text:table-of-content`, the way LibreOffice does: a
    /// description of how to build it from the headings (so Update Index rebuilds it) and the
    /// entries as they stand, each a link to the heading's bookmark with its page number.
    /// `start` is the title paragraph if there is one, else the first entry. Returns the index
    /// of the first block after the table of contents.
    fn write_toc(&mut self, blocks: &[&Block], start: usize, out: &mut String) -> usize {
        out.push_str(&format!(
            "<text:table-of-content text:name=\"{LIBERTUM_TOC_TAG}\"><text:table-of-content-source text:outline-level=\"9\" text:use-outline-level=\"true\">"
        ));
        for level in 1..=9 {
            out.push_str(&format!(
                "<text:table-of-content-entry-template text:outline-level=\"{level}\" text:style-name=\"Contents_20_{level}\"><text:index-entry-link-start/><text:index-entry-text/><text:index-entry-tab-stop style:type=\"right\" style:leader-char=\".\"/><text:index-entry-page-number/><text:index-entry-link-end/></text:table-of-content-entry-template>"
            ));
        }
        out.push_str("</text:table-of-content-source><text:index-body>");
        let mut index = start;
        if !is_entry(blocks[start])
            && let Some(title) = blocks[start].as_paragraph()
        {
            index += 1;
            out.push_str(&format!(
                "<text:index-title text:name=\"{LIBERTUM_TOC_TAG}_Head\">"
            ));
            self.write_paragraph(title, out);
            out.push_str("</text:index-title>");
        }
        while let Some(block) = blocks.get(index).filter(|block| is_entry(block)) {
            if let Some(entry) = block.as_paragraph() {
                out.push_str(&self.toc_entry(entry));
            }
            self.written += 1;
            index += 1;
        }
        out.push_str("</text:index-body></text:table-of-content>");
        index
    }

    /// One entry paragraph: the heading's text as a link to its bookmark, then the page number
    /// after a tab (the style's right tab stop, dotted, puts it at the margin).
    fn toc_entry(&self, entry: &Paragraph) -> String {
        let level = toc_level(entry);
        let text = escape_text(entry.text());
        let body = match entry.props.toc_target.filter(|target| target.0 != 0) {
            Some(heading) => {
                let page = self
                    .toc_pages
                    .get(&heading)
                    .map(|page| format!("<text:tab/>{page}"))
                    .unwrap_or_default();
                format!(
                    "<text:a xlink:type=\"simple\" xlink:href=\"#{}\">{text}{page}</text:a>",
                    toc_bookmark_name(heading)
                )
            }
            None => text,
        };
        format!("<text:p text:style-name=\"Contents_20_{level}\">{body}</text:p>")
    }

    /// The `Contents 1` to `Contents 9` paragraph styles the entries use: indented a level at
    /// a time, with a dotted right tab stop at the margin for the page number.
    fn toc_styles_xml(&self) -> String {
        let position = units::number(self.toc_width_pt);
        (1..=9)
            .map(|level| {
                format!(
                    "<style:style style:name=\"Contents_20_{level}\" style:display-name=\"Contents {level}\" style:family=\"paragraph\" style:parent-style-name=\"Standard\" style:class=\"index\"><style:paragraph-properties fo:margin-left=\"{}pt\"><style:tab-stops><style:tab-stop style:position=\"{position}pt\" style:type=\"right\" style:leader-style=\"dotted\" style:leader-text=\".\"/></style:tab-stops></style:paragraph-properties></style:style>",
                    (level - 1) * 18
                )
            })
            .collect()
    }

    fn write_paragraph(&mut self, paragraph: &Paragraph, out: &mut String) {
        let starts_section = paragraph.props.section_start;
        if starts_section && self.written > 0 {
            self.section += 1;
        }
        self.written += 1;
        let master = (starts_section && self.section > 0).then(|| master_name(self.section));
        self.render_paragraph(paragraph, master.as_deref(), out);
    }

    /// Writes a paragraph whose section is already decided (a table cell's text).
    fn render_paragraph(&mut self, paragraph: &Paragraph, master: Option<&str>, out: &mut String) {
        let style = self.paragraph_style(paragraph, master);
        let level = paragraph.props.outline_level;
        let tag = if level.is_some() { "h" } else { "p" };
        out.push_str(&format!(
            "<text:{tag} text:style-name=\"{}\"{}>",
            escape_attr(&style),
            attr("text:outline-level", level.map(|level| level.clamp(1, 9)))
        ));
        // A heading the table of contents points at carries the bookmark its entry links to.
        let toc_bookmark = self
            .toc_targets
            .contains(&paragraph.id)
            .then(|| toc_bookmark_name(paragraph.id));
        if let Some(name) = &toc_bookmark {
            out.push_str(&format!("<text:bookmark-start text:name=\"{name}\"/>"));
        }
        self.write_runs(paragraph, out);
        if let Some(name) = &toc_bookmark {
            out.push_str(&format!("<text:bookmark-end text:name=\"{name}\"/>"));
        }
        for note in paragraph.notes() {
            let (class, number) = match note.kind {
                NoteKind::Footnote => {
                    self.note_number += 1;
                    ("footnote", self.note_number)
                }
                NoteKind::Endnote => {
                    self.endnote_number += 1;
                    ("endnote", self.endnote_number)
                }
            };
            out.push_str(&format!(
                "<text:note text:note-class=\"{class}\" text:id=\"ftn{number}\">\
                 <text:note-citation>{number}</text:note-citation>\
                 <text:note-body><text:p>"
            ));
            if note.is_rich() {
                // The body is written like a paragraph's text: spans, links and all.
                let mut body =
                    Paragraph::with_runs(BlockId(0), note.text.clone(), note.runs.clone());
                body.set_links(note.links.clone());
                self.write_runs(&body, out);
            } else {
                out.push_str(&escape_text(&note.text));
            }
            out.push_str("</text:p></text:note-body></text:note>");
        }
        out.push_str(&format!("</text:{tag}>"));
    }

    fn write_runs(&mut self, paragraph: &Paragraph, out: &mut String) {
        let text = paragraph.text();
        // Zero-width anchors (bookmarks, then pictures), in text order.
        let bookmarks = paragraph.bookmarks().iter().map(|bookmark| {
            let offset = text.floor_char_boundary(bookmark.offset);
            (offset, Anchor::Bookmark(&bookmark.name))
        });
        let images = paragraph
            .images()
            .iter()
            .map(|image| (text.floor_char_boundary(image.offset), Anchor::Image(image)));
        let mut anchors: Vec<(usize, Anchor<'_>)> = bookmarks.chain(images).collect();
        anchors.sort_by_key(|(offset, _)| *offset);
        let marks = Marks {
            text,
            refs: clamped(text, paragraph.cross_refs(), |cross_ref| &cross_ref.range),
            rubies: clamped(text, paragraph.ruby(), |ruby| &ruby.range),
            links: clamped(text, paragraph.links(), |link| &link.range),
        };
        // Every offset where the text has to be cut: an anchor, or either end of a reference,
        // a link or a ruby's base.
        let ranges = (marks.links.iter().map(|(range, _)| range))
            .chain(marks.rubies.iter().map(|(range, _)| range))
            .chain(marks.refs.iter().map(|(range, _)| range));
        let mut cuts: Vec<usize> = (anchors.iter().map(|(offset, _)| *offset))
            .chain(ranges.flat_map(|range| [range.start, range.end]))
            .collect();
        cuts.sort_unstable();
        cuts.dedup();

        let mut next_anchor = 0usize;
        let mut position = 0usize;
        let mut pieces: Vec<(usize, usize, Option<String>)> = Vec::new();
        for run in paragraph.runs() {
            let start = text.floor_char_boundary(run.range.start);
            let end = text.floor_char_boundary(run.range.end).max(start);
            if start > position {
                pieces.push((position, start, None));
            }
            if end > start {
                let style = self.text_style(&run.format);
                pieces.push((start, end, style));
            }
            position = position.max(end);
        }
        if position < text.len() {
            pieces.push((position, text.len(), None));
        }
        for (start, end, style) in pieces {
            self.emit_anchors(out, &anchors, &mut next_anchor, start);
            let mut at = start;
            let first_cut = cuts.partition_point(|cut| *cut <= start);
            for cut in cuts[first_cut..]
                .iter()
                .copied()
                .take_while(|cut| *cut < end)
            {
                marks.write(out, at..cut, style.as_deref());
                self.emit_anchors(out, &anchors, &mut next_anchor, cut);
                at = cut;
            }
            marks.write(out, at..end, style.as_deref());
        }
        self.emit_anchors(out, &anchors, &mut next_anchor, text.len());
    }

    /// Writes every anchor at or before `upto` that has not been written yet.
    fn emit_anchors(
        &mut self,
        out: &mut String,
        anchors: &[(usize, Anchor<'_>)],
        next: &mut usize,
        upto: usize,
    ) {
        while let Some((_, anchor)) = anchors.get(*next).filter(|(offset, _)| *offset <= upto) {
            match anchor {
                Anchor::Bookmark(name) => out.push_str(&format!(
                    "<text:bookmark text:name=\"{}\"/>",
                    escape_attr(name)
                )),
                Anchor::Image(image) => self.write_image(image, out),
            }
            *next += 1;
        }
    }

    /// Writes a picture as a `draw:frame` anchored as a character, and records its bytes for
    /// the package.
    fn write_image(&mut self, image: &InlineImage, out: &mut String) {
        let path = self.picture_path(&image.media);
        let name = Some(&image.name).filter(|name| !name.is_empty());
        let name = attr("draw:name", name.map(|name| escape_attr(name)));
        out.push_str(&format!(
            "<draw:frame draw:style-name=\"{GRAPHIC_STYLE}\"{name} text:anchor-type=\"as-char\" \
             svg:width=\"{}\" svg:height=\"{}\">\
             <draw:image xlink:href=\"{}\" xlink:type=\"simple\" xlink:show=\"embed\" \
             xlink:actuate=\"onLoad\"/>",
            units::format(image.width_pt),
            units::format(image.height_pt),
            escape_attr(&path)
        ));
        if !image.alt.is_empty() {
            out.push_str(&format!("<svg:desc>{}</svg:desc>", escape_text(&image.alt)));
        }
        out.push_str("</draw:frame>");
    }

    /// The package path of a picture: the entry the package already holds for these bytes, or
    /// a new `Pictures/` entry named after the bytes' hash. One entry per distinct picture.
    fn picture_path(&mut self, media: &Arc<Media>) -> String {
        let written = self
            .pictures
            .iter()
            .find(|(_, known)| Arc::ptr_eq(known, media) || known == media);
        if let Some((path, _)) = written {
            return path.clone();
        }
        let existing = self.origin.and_then(|package| {
            package
                .names()
                .filter(|name| name.starts_with("Pictures/"))
                .find(|name| package.get(name) == Some(media.bytes()))
                .map(str::to_owned)
        });
        let path = existing.unwrap_or_else(|| {
            let extension = media.format().extension();
            let mut path = format!("Pictures/{:016x}.{extension}", media.hash());
            // Two different pictures with one hash would need distinct names.
            let mut suffix = 2;
            while self.pictures.iter().any(|(taken, _)| *taken == path)
                || self.origin.is_some_and(|package| package.contains(&path))
            {
                path = format!("Pictures/{:016x}_{suffix}.{extension}", media.hash());
                suffix += 1;
            }
            path
        });
        self.pictures.push((path.clone(), Arc::clone(media)));
        path
    }

    fn paragraph_style(&mut self, paragraph: &Paragraph, master: Option<&str>) -> String {
        let props =
            paragraph_properties(&paragraph.props.format, paragraph.props.page_break_before);
        let master = attr("style:master-page-name", master.map(escape_attr));
        let common = self.common_name(paragraph.props.style);
        if props.is_empty() && master.is_empty() {
            return common.to_owned();
        }
        let parent = escape_attr(common);
        self.auto_para.name("P", format!("{props}|{master}"), |name| {
            format!(
                "<style:style style:name=\"{name}\" style:family=\"paragraph\" style:parent-style-name=\"{parent}\"{master}>{props}</style:style>"
            )
        })
    }

    fn text_style(&mut self, format: &CharFormat) -> Option<String> {
        let props = text_props_xml(format);
        if props.is_empty() {
            return None;
        }
        let definition = |name: &str| {
            format!(
                "<style:style style:name=\"{name}\" style:family=\"text\"><style:text-properties{props}/></style:style>"
            )
        };
        Some(self.auto_text.name("T", props.clone(), definition))
    }

    // -------------------------------------------------------------- lists

    /// Writes the paragraphs of one list, which stand together.
    fn write_list_run(&mut self, run: &[&Paragraph], item: ListItem, out: &mut String, body: bool) {
        if !self.used_lists.contains(&item.style) {
            self.used_lists.push(item.style);
        }
        let continued = !self.groups_written.insert(item.group);
        self.write_level(&build_level(run, 0), item.style, out, body, continued);
    }

    fn write_level(
        &mut self,
        level: &ListLevel<'_>,
        style: ListStyle,
        out: &mut String,
        body: bool,
        continued: bool,
    ) {
        out.push_str(&format!(
            "<text:list text:style-name=\"{}\"{}>",
            list_name(style),
            attr("text:continue-numbering", continued.then_some(true))
        ));
        for item in &level.items {
            out.push_str("<text:list-item>");
            match item.paragraph {
                Some(paragraph) if body => self.write_paragraph(paragraph, out),
                Some(paragraph) => self.render_paragraph(paragraph, None, out),
                None => {}
            }
            if let Some(children) = &item.children {
                self.write_level(children, style, out, body, false);
            }
            out.push_str("</text:list-item>");
        }
        out.push_str("</text:list>");
    }

    fn list_style_definitions(&self) -> String {
        let mut out = String::new();
        for style in &self.used_lists {
            out.push_str(&format!(
                "<text:list-style style:name=\"{}\">",
                list_name(*style)
            ));
            for level in 0..9u8 {
                let number = level + 1;
                let properties = format!(
                    "<style:list-level-properties text:space-before=\"{}\" text:min-label-width=\"{}\"/>",
                    units::format(LIST_INDENT_PT * f32::from(number)),
                    units::format(LIST_HANGING_PT)
                );
                out.push_str(&match list_level(*style, level) {
                    ListLevelKind::Bullet(glyph) => format!(
                        "<text:list-level-style-bullet text:level=\"{number}\" text:bullet-char=\"{glyph}\">{properties}</text:list-level-style-bullet>"
                    ),
                    ListLevelKind::Number {
                        format,
                        prefix,
                        suffix,
                    } => format!(
                        "<text:list-level-style-number text:level=\"{number}\" style:num-format=\"{format}\"{} style:num-suffix=\"{suffix}\">{properties}</text:list-level-style-number>",
                        attr("style:num-prefix", prefix)
                    ),
                });
            }
            out.push_str("</text:list-style>");
        }
        out
    }

    // -------------------------------------------------------------- tables

    fn write_table(&mut self, table: &Table, out: &mut String) {
        let style = self.table_style(table);
        let template = table.style.as_ref().map(|style| &style.name);
        let template = template.filter(|name| !name.is_empty());
        out.push_str(&format!(
            "<table:table table:name=\"Table{}\" table:style-name=\"{style}\"{}>",
            table.id.0,
            attr(
                "table:template-name",
                template.map(|name| escape_attr(name))
            )
        ));
        for width in &table.widths_pt {
            let column = self.column_style(*width);
            out.push_str(&format!(
                "<table:table-column table:style-name=\"{column}\"/>"
            ));
        }
        let header = usize::from(table.header_rows).min(table.rows.len());
        if header > 0 {
            out.push_str("<table:table-header-rows>");
            for row in 0..header {
                self.write_row(table, row, out);
            }
            out.push_str("</table:table-header-rows>");
        }
        for row in header..table.rows.len() {
            self.write_row(table, row, out);
        }
        out.push_str("</table:table>");
    }

    fn write_row(&mut self, table: &Table, row: usize, out: &mut String) {
        let table_row = &table.rows[row];
        let height = table_row.min_height_pt;
        let style = (height > 0.0).then(|| self.row_style(height));
        out.push_str(&format!(
            "<table:table-row{}>",
            attr("table:style-name", style)
        ));
        for (cell_index, cell) in table_row.cells.iter().enumerate() {
            let spanned = |count: usize| (count > 1).then_some(count);
            let columns = attr(
                "table:number-columns-spanned",
                spanned(usize::from(cell.col_span)),
            );
            if cell.merged_into_above {
                out.push_str(&format!("<table:covered-table-cell{columns}/>"));
                continue;
            }
            let rows = attr(
                "table:number-rows-spanned",
                spanned(vertical_span(table, row, cell_index)),
            );
            // The resolved fill, so the table looks right in programs that ignore the
            // style name written on the table.
            let style = self.cell_style(table, table.resolved_fill(row, cell));
            out.push_str(&format!(
                "<table:table-cell table:style-name=\"{style}\"{columns}{rows}>"
            ));
            self.write_cell_paragraphs(&cell.paragraphs, out);
            out.push_str("</table:table-cell>");
        }
        out.push_str("</table:table-row>");
    }

    fn write_cell_paragraphs(&mut self, paragraphs: &[Paragraph], out: &mut String) {
        let mut index = 0usize;
        while let Some(paragraph) = paragraphs.get(index) {
            if let Some(item) = paragraph.props.list {
                let run = list_run(item, paragraphs[index..].iter());
                index += run.len();
                self.write_list_run(&run, item, out, false);
            } else {
                self.render_paragraph(paragraph, None, out);
                index += 1;
            }
        }
    }

    fn table_style(&mut self, table: &Table) -> String {
        // ODF draws table lines per cell; the table properties only choose the collapsing
        // model. Libertum's one outer/inner line is written on every cell style below.
        let key = format!("table|{:?}", table.borders);
        self.auto_table.name("Table", key, |name| {
            format!(
                "<style:style style:name=\"{name}\" style:family=\"table\"><style:table-properties table:border-model=\"collapsing\"/></style:style>"
            )
        })
    }

    fn cell_style(&mut self, table: &Table, fill: Option<[u8; 4]>) -> String {
        let borders = table.borders;
        let fill = attr("fo:background-color", fill.map(colour::hex));
        let key = format!("cell|{borders:?}|{fill}");
        self.auto_table.name("TCell", key, |name| {
            let border = if borders.is_visible() {
                line_value(borders.width_pt, borders.colour)
            } else {
                "none".to_owned()
            };
            format!(
                "<style:style style:name=\"{name}\" style:family=\"table-cell\"><style:table-cell-properties{fill} fo:border=\"{border}\"/></style:style>"
            )
        })
    }

    fn column_style(&mut self, width_pt: f32) -> String {
        let width = units::format(width_pt.max(MIN_TABLE_COLUMN_PT));
        self.auto_table.name("TCol", format!("column|{width_pt}"), |name| {
            format!(
                "<style:style style:name=\"{name}\" style:family=\"table-column\"><style:table-column-properties style:column-width=\"{width}\"/></style:style>"
            )
        })
    }

    fn row_style(&mut self, min_height_pt: f32) -> String {
        let height = units::format(min_height_pt.max(0.0));
        self.auto_table.name("TRow", format!("row|{min_height_pt}"), |name| {
            format!(
                "<style:style style:name=\"{name}\" style:family=\"table-row\"><style:table-row-properties style:row-height=\"{height}\" style:use-optimal-row-height=\"false\"/></style:style>"
            )
        })
    }

    // -------------------------------------------------------------- parts

    fn content_xml(&self, body: String) -> String {
        let mut out = String::with_capacity(body.len() + 4096);
        out.push_str(&format!(
            "{XML_DECL}<office:document-content {NS} office:version=\"{ODF_VERSION}\"><office:automatic-styles>"
        ));
        for styles in [&self.auto_para, &self.auto_text, &self.auto_table] {
            out.push_str(&styles.xml);
        }
        if !self.pictures.is_empty() {
            out.push_str(&format!(
                "<style:style style:name=\"{GRAPHIC_STYLE}\" style:family=\"graphic\">\n                 <style:graphic-properties text:anchor-type=\"as-char\" style:wrap=\"none\" \n                 style:vertical-pos=\"top\" style:vertical-rel=\"baseline\" \n                 fo:margin-top=\"0pt\" fo:margin-bottom=\"0pt\" fo:border=\"none\"/>\n                 </style:style>"
            ));
        }
        out.push_str(&self.list_style_definitions());
        out.push_str("</office:automatic-styles><office:body><office:text>");
        out.push_str(&body);
        out.push_str("</office:text></office:body></office:document-content>");
        out
    }

    fn styles_xml(&self, document: &Document) -> String {
        let mut out = String::with_capacity(8192);
        out.push_str(&format!(
            "{XML_DECL}<office:document-styles {NS} office:version=\"{ODF_VERSION}\"><office:styles>"
        ));
        out.push_str(&self.default_style(document));
        for id in 0..document.styles.paragraph.len() {
            out.push_str(&self.common_style(document, StyleId(id as u32)));
        }
        // Styles used by header, footer and page-number paragraphs. The alignment variants
        // live in the automatic styles below.
        for name in ["Header", "Footer", "Page_20_Number"] {
            out.push_str(&format!(
                "<style:style style:name=\"{name}\" style:family=\"paragraph\" style:parent-style-name=\"Standard\" style:class=\"extra\"/>"
            ));
        }
        if self.has_toc {
            out.push_str(&self.toc_styles_xml());
        }
        out.push_str("</office:styles><office:automatic-styles>");
        for (name, parent, align) in [
            ("HFHeaderCentre", "Header", "center"),
            ("HFHeaderRight", "Header", "end"),
            ("HFFooterCentre", "Footer", "center"),
            ("HFFooterRight", "Footer", "end"),
            ("HFPageNumberCentre", "Page_20_Number", "center"),
            ("HFPageNumberRight", "Page_20_Number", "end"),
        ] {
            out.push_str(&format!(
                "<style:style style:name=\"{name}\" style:family=\"paragraph\" style:parent-style-name=\"{parent}\"><style:paragraph-properties fo:text-align=\"{align}\"/></style:style>"
            ));
        }
        if document
            .sections
            .iter()
            .any(|section| section.watermark.is_some())
        {
            out.push_str(WATERMARK_STYLES);
        }
        let sections = (self.section + 1).max(document.sections.len());
        for index in 0..sections {
            out.push_str(&self.page_layout(document, index));
        }
        out.push_str("</office:automatic-styles><office:master-styles>");
        for index in 0..sections {
            out.push_str(&self.master_page(document, index));
        }
        out.push_str("</office:master-styles></office:document-styles>");
        out
    }

    fn section(&self, document: &Document, index: usize) -> Section {
        document
            .sections
            .get(index)
            .or_else(|| document.sections.first())
            .cloned()
            .unwrap_or_default()
    }

    fn default_style(&self, document: &Document) -> String {
        let char = &document.styles.defaults;
        let char = CharFormat {
            family: Some(char.family.clone()),
            size_pt: Some(char.size_pt),
            weight: Some(char.weight),
            italic: Some(char.italic),
            underline: Some(char.underline),
            strikethrough: Some(char.strikethrough),
            colour: Some(char.colour),
            highlight: char.highlight.map(Some),
            vertical: Some(char.vertical),
            letter_spacing_pt: Some(char.letter_spacing_pt),
            ligatures: None,
        };
        let para = &document.styles.para_defaults;
        let para = ParaFormat {
            align: Some(para.align),
            indent_left_pt: Some(para.indent_left_pt),
            indent_right_pt: Some(para.indent_right_pt),
            indent_first_pt: Some(para.indent_first_pt),
            space_before_pt: Some(para.space_before_pt),
            space_after_pt: Some(para.space_after_pt),
            line_spacing: Some(para.line_spacing),
            keep_with_next: Some(para.keep_with_next),
            keep_together: Some(para.keep_together),
            widow_control: Some(para.widow_control),
            hyphenate: Some(para.hyphenate),
            borders: None,
            tab_stops: para.tab_stops,
        };
        let first_section = document.sections.first();
        format!(
            "<style:default-style style:family=\"paragraph\">{}<style:text-properties{}{}/></style:default-style>",
            paragraph_properties(&para, false),
            text_props_xml(&char),
            language_attrs(first_section.and_then(|section| section.language.as_deref()))
        )
    }

    fn common_style(&self, document: &Document, id: StyleId) -> String {
        let Some(style) = document.styles.get(id) else {
            return String::new();
        };
        let name_of = |id: StyleId| escape_attr(self.common_name(id));
        let char = text_props_xml(&style.char);
        let char = if char.is_empty() {
            char
        } else {
            format!("<style:text-properties{char}/>")
        };
        format!(
            "<style:style style:name=\"{}\" style:display-name=\"{}\" style:family=\"paragraph\" style:class=\"text\"{}{}{}>{}{char}</style:style>",
            name_of(id),
            escape_attr(&style.name),
            attr("style:parent-style-name", style.base.map(name_of)),
            attr("style:next-style-name", style.next.map(name_of)),
            attr("style:default-outline-level", style.outline_level),
            paragraph_properties(&style.para, false)
        )
    }

    fn page_layout(&self, document: &Document, index: usize) -> String {
        let section = self.section(document, index);
        let page = section.page;
        let orientation = match page.orientation {
            Orientation::Landscape => "landscape",
            Orientation::Portrait => "portrait",
        };
        let mut out = format!(
            "<style:page-layout style:name=\"{}\"><style:page-layout-properties",
            layout_name(index)
        );
        for (name, value) in [
            ("fo:page-width", units::format(page.width_pt())),
            ("fo:page-height", units::format(page.height_pt())),
            ("style:print-orientation", orientation.to_owned()),
            ("fo:margin-top", units::format(page.margins.top)),
            ("fo:margin-right", units::format(page.margins.right)),
            ("fo:margin-bottom", units::format(page.margins.bottom)),
            ("fo:margin-left", units::format(page.margins.left)),
        ] {
            out.push_str(&attr(name, Some(value)));
        }
        let background = section.page_colour.map(colour::hex);
        out.push_str(&attr("style:first-page-number", section.first_page_number));
        out.push_str(&attr("fo:background-color", background));
        out.push_str(&attr(
            "style:writing-mode",
            section.vertical.then_some("tb-rl"),
        ));
        out.push('>');
        if section.columns > 1 {
            out.push_str(&format!(
                "<style:columns fo:column-count=\"{}\" fo:column-gap=\"{}\"/>",
                section.columns,
                units::format(section.column_gutter_pt)
            ));
        }
        out.push_str(&format!(
            "</style:page-layout-properties>\
             <style:header-style><style:header-footer-properties fo:margin-top=\"{}\"/></style:header-style>\
             <style:footer-style><style:header-footer-properties fo:margin-bottom=\"{}\"/></style:footer-style>\
             </style:page-layout>",
            units::format(section.header_distance_pt),
            units::format(section.footer_distance_pt)
        ));
        out
    }

    fn master_page(&self, document: &Document, index: usize) -> String {
        let section = self.section(document, index);
        let mut out = format!(
            "<style:master-page style:name=\"{}\" style:page-layout-name=\"{}\">",
            master_name(index),
            layout_name(index)
        );
        for (kind, element) in [(HfKind::Header, "header"), (HfKind::Footer, "footer")] {
            for (number, variant) in HfVariant::ALL.into_iter().enumerate() {
                let mut block = hf_block(&section, kind, variant);
                // The watermark is a shape anchored in each header the master page has. The
                // default header always exists when there is a watermark, so every page
                // carries it.
                if let Some(watermark) = &section.watermark
                    && kind == HfKind::Header
                    && (block.is_some() || variant == HfVariant::Default)
                {
                    let shape = watermark_shape(watermark, &section, index * 4 + number);
                    block = Some(with_shape(&block.unwrap_or_default(), &shape));
                }
                let suffix = match variant {
                    HfVariant::Default => "",
                    HfVariant::First => "-first",
                    HfVariant::Even => "-left",
                };
                if let Some(block) = block {
                    out.push_str(&format!(
                        "<style:{element}{suffix}>{block}</style:{element}{suffix}>"
                    ));
                }
            }
        }
        out.push_str("</style:master-page>");
        out
    }
}

/// The paragraphs of one header or footer block, or `None` when the block is absent.
fn hf_block(section: &Section, kind: HfKind, variant: HfVariant) -> Option<String> {
    let (base, edge) = match kind {
        HfKind::Header => ("Header", PageNumberVertical::Top),
        HfKind::Footer => ("Footer", PageNumberVertical::Bottom),
    };
    let page_number = section.page_numbers.filter(|pos| pos.vertical == edge);
    let set = section.header_footer(kind);
    let filled = |text: &Option<HeaderFooter>| text.clone().filter(|text| !text.is_empty());
    // A variant the model switches on but leaves empty falls back to the default text, so
    // no separate ODF block is needed; only real content gets one.
    let hides_number = variant == HfVariant::First && section.hide_first_page;
    let mut side = page_number.map(|pos| pos.horizontal);
    let text = match variant {
        HfVariant::Default => filled(&set.default),
        HfVariant::First => {
            let first = filled(&set.first).filter(|_| set.different_first);
            if first.is_none() && !hides_number {
                return None;
            }
            // Page numbers hidden on the first page must not take the header text with them.
            first.or_else(|| filled(&set.default))
        }
        HfVariant::Even => {
            let even = filled(&set.even);
            // Mirrored page numbers need a left-page block of their own, with the number on
            // the other side.
            if page_number.is_some_and(|pos| pos.mirror) {
                side = side.map(opposite_side);
            } else if even.is_none() || !set.different_even_odd {
                return None;
            }
            even.or_else(|| filled(&set.default))
        }
    };

    let mut out = String::new();
    if let Some(side) = side.filter(|_| !hides_number) {
        let style = match side {
            PageNumberHorizontal::Left => "Page_20_Number",
            PageNumberHorizontal::Centre => "HFPageNumberCentre",
            PageNumberHorizontal::Right => "HFPageNumberRight",
        };
        out.push_str(&format!(
            "<text:p text:style-name=\"{style}\"><text:page-number/></text:p>"
        ));
    }
    if let Some(text) = text {
        let style = match text.align {
            Align::Centre => format!("HF{base}Centre"),
            Align::End => format!("HF{base}Right"),
            _ => base.to_owned(),
        };
        out.push_str(&format!("<text:p text:style-name=\"{style}\">"));
        write_header_text(&mut out, &text.text);
        out.push_str("</text:p>");
    }
    // An empty first-page block suppresses the page number there (`hide_first_page`).
    let suppresses = hides_number && page_number.is_some();
    (suppresses || !out.is_empty()).then_some(out)
}

// ------------------------------------------------------------------ watermark

/// The graphic style of a watermark shape (light grey, half transparent, behind the text, no
/// outline, placed by its own coordinates on the page) and the paragraph style of its text.
const WATERMARK_STYLES: &str = concat!(
    "<style:style style:name=\"LbtWatermark\" style:family=\"graphic\">",
    "<style:graphic-properties draw:stroke=\"none\" draw:fill=\"solid\" ",
    "draw:fill-color=\"#808080\" draw:opacity=\"31%\" ",
    "style:run-through=\"background\" style:wrap=\"run-through\" ",
    "style:number-wrapped-paragraphs=\"no-limit\" ",
    "style:vertical-pos=\"from-top\" style:vertical-rel=\"page\" ",
    "style:horizontal-pos=\"from-left\" style:horizontal-rel=\"page\" ",
    "draw:textarea-horizontal-align=\"center\" draw:textarea-vertical-align=\"middle\" ",
    "draw:auto-grow-height=\"false\" draw:auto-grow-width=\"false\" ",
    "fo:wrap-option=\"no-wrap\"/></style:style>",
    "<style:style style:name=\"LbtWatermarkText\" style:family=\"paragraph\">",
    "<style:paragraph-properties fo:text-align=\"center\"/>",
    "<style:text-properties fo:font-size=\"96pt\" fo:font-weight=\"bold\"/></style:style>",
);

/// The watermark as a Fontwork custom shape, as LibreOffice writes one. The text is stretched
/// to the shape, so the shape has the text's proportions. Its centre is the page's centre.
fn watermark_shape(watermark: &Watermark, section: &Section, salt: usize) -> String {
    let (page_width, page_height) = (section.page.width_pt(), section.page.height_pt());
    let chars = watermark.text.chars().count().max(1) as f32;
    let (span, angle) = if watermark.diagonal {
        (
            (page_width * page_width + page_height * page_height).sqrt() * 0.62,
            page_height.atan2(page_width),
        )
    } else {
        (page_width * 0.8, 0.0)
    };
    let width = span.min(chars * 0.8 * 160.0).max(24.0);
    let height = (width / (chars * 0.8)).max(6.0);
    let (centre_x, centre_y) = (page_width * 0.5, page_height * 0.5);
    // `rotate` turns counter-clockwise about the shape's top-left corner, then `translate`
    // moves it; the translation puts the shape's middle on the page's middle.
    let placement = if angle == 0.0 {
        format!(
            "svg:x=\"{}\" svg:y=\"{}\"",
            units::format(centre_x - width * 0.5),
            units::format(centre_y - height * 0.5)
        )
    } else {
        let (sin, cos) = angle.sin_cos();
        let turned_x = width * 0.5 * cos + height * 0.5 * sin;
        let turned_y = -width * 0.5 * sin + height * 0.5 * cos;
        format!(
            "draw:transform=\"rotate ({angle}) translate ({}pt {}pt)\"",
            centre_x - turned_x,
            centre_y - turned_y
        )
    };
    format!(
        concat!(
            "<draw:custom-shape text:anchor-type=\"paragraph\" draw:z-index=\"0\" ",
            "draw:name=\"{marker}{salt}\" draw:style-name=\"LbtWatermark\" ",
            "draw:text-style-name=\"LbtWatermarkText\" svg:width=\"{width}\" ",
            "svg:height=\"{height}\" {placement}>",
            "<text:p text:style-name=\"LbtWatermarkText\">{text}</text:p>",
            "<draw:enhanced-geometry svg:viewBox=\"0 0 21600 21600\" ",
            "draw:text-areas=\"0 0 21600 21600\" draw:text-path=\"true\" ",
            "draw:text-path-mode=\"normal\" draw:text-path-scale=\"shape\" ",
            "draw:text-path-same-letter-heights=\"false\" draw:type=\"fontwork-plain-text\" ",
            "draw:enhanced-path=\"M 0 0 L 21600 0 21600 21600 0 21600 0 0 Z N\"/>",
            "</draw:custom-shape>",
        ),
        marker = WATERMARK_MARKER,
        salt = salt,
        placement = placement,
        width = units::format(width),
        height = units::format(height),
        text = escape_text(&watermark.text),
    )
}

/// A header block with the watermark shape anchored in its first paragraph (or in a new one
/// when the block has none).
fn with_shape(block: &str, shape: &str) -> String {
    if let Some(start) = block.find("<text:p")
        && let Some(close) = block[start..].find('>').map(|offset| start + offset)
        && !block[..close].ends_with('/')
    {
        return format!("{}{shape}{}", &block[..=close], &block[close + 1..]);
    }
    format!("{block}<text:p text:style-name=\"Header\">{shape}</text:p>")
}

// ------------------------------------------------------------------ lists

struct ListLevel<'a> {
    items: Vec<ListItemNode<'a>>,
}

struct ListItemNode<'a> {
    paragraph: Option<&'a Paragraph>,
    children: Option<Box<ListLevel<'a>>>,
}

/// The paragraphs at the start of `paragraphs` that belong to the same list as `item`.
fn list_run<'p>(
    item: ListItem,
    paragraphs: impl Iterator<Item = &'p Paragraph>,
) -> Vec<&'p Paragraph> {
    let same = |next: ListItem| next.group == item.group && next.style == item.style;
    paragraphs
        .take_while(|paragraph| paragraph.props.list.is_some_and(same))
        .collect()
}

fn build_level<'a>(items: &[&'a Paragraph], depth: u8) -> ListLevel<'a> {
    let mut level = ListLevel { items: Vec::new() };
    let level_of = |paragraph: &Paragraph| paragraph.props.list.map(|item| item.level);
    let mut index = 0usize;
    while index < items.len() {
        let Some(found) = level_of(items[index]).filter(|found| *found >= depth) else {
            index += 1;
            continue;
        };
        // When a level was skipped, the deeper run goes in an item with no text of its own.
        let paragraph = (found == depth).then_some(items[index]);
        let start = index + usize::from(paragraph.is_some());
        let deeper = items[start..]
            .iter()
            .take_while(|next| level_of(next).is_some_and(|next| next > depth));
        let end = start + deeper.count();
        let children = (end > start).then(|| Box::new(build_level(&items[start..end], depth + 1)));
        level.items.push(ListItemNode {
            paragraph,
            children,
        });
        index = end;
    }
    level
}

fn list_name(style: ListStyle) -> &'static str {
    match style {
        ListStyle::Bullet => "LBullet",
        ListStyle::Numbered => "LNumbered",
        ListStyle::Lettered => "LLettered",
        ListStyle::Harvard => "LHarvard",
    }
}

#[derive(Clone, Copy)]
enum ListLevelKind {
    Bullet(&'static str),
    Number {
        format: &'static str,
        prefix: Option<&'static str>,
        suffix: &'static str,
    },
}

/// The marker a model list style draws at `level`, as ODF list-level attributes.
fn list_level(style: ListStyle, level: u8) -> ListLevelKind {
    let level = usize::from(level % 9);
    let dotted = |format| ListLevelKind::Number {
        format,
        prefix: None,
        suffix: ".",
    };
    let bracketed = |format| ListLevelKind::Number {
        format,
        prefix: Some("("),
        suffix: ")",
    };
    match style {
        ListStyle::Bullet => ListLevelKind::Bullet(["•", "◦", "▪"][level % 3]),
        ListStyle::Numbered => dotted(["1", "a", "i"][level % 3]),
        ListStyle::Lettered => dotted(["A", "a", "i"][level % 3]),
        ListStyle::Harvard => match level % 7 {
            4 => bracketed("1"),
            5 => bracketed("a"),
            other => dotted(["I", "A", "1", "a", "", "", "i"][other]),
        },
    }
}

// ------------------------------------------------------------------ text

/// Writes header or footer text, its `{page}` and `{pages}` as fields.
fn write_header_text(out: &mut String, text: &str) {
    const FIELDS: [(&str, &str); 2] = [
        ("{page}", "<text:page-number/>"),
        ("{pages}", "<text:page-count/>"),
    ];
    let mut rest = text;
    while let Some((at, token, field)) = FIELDS
        .iter()
        .filter_map(|(token, field)| Some((rest.find(token)?, token, field)))
        .min()
    {
        write_text_strict(out, &rest[..at]);
        out.push_str(field);
        rest = &rest[at + token.len()..];
    }
    write_text_strict(out, rest);
}

/// Writes body text. A single space stays literal (the common case, and much smaller than
/// one `text:s` element per word). A run of several spaces becomes one literal space plus a
/// `text:s` for the rest, and spaces at the very start or end of the paragraph are always
/// explicit because ODF ignores literal ones there.
fn write_text(out: &mut String, text: &str, first: bool, last: bool) {
    let from_start = if first {
        text.trim_start_matches(' ')
    } else {
        text
    };
    let body = if last {
        from_start.trim_end_matches(' ')
    } else {
        from_start
    };
    write_spaces(out, text.len() - from_start.len());
    write_text_inner(out, body, false);
    write_spaces(out, from_start.len() - body.len());
}

fn write_text_inner(out: &mut String, text: &str, strict: bool) {
    let escaped = escape_text(text);
    let mut chars = escaped.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            ' ' => {
                let mut count = 1usize;
                while chars.next_if_eq(&' ').is_some() {
                    count += 1;
                }
                if !strict {
                    out.push(' ');
                    count -= 1;
                }
                write_spaces(out, count);
            }
            '\t' => out.push_str("<text:tab/>"),
            '\n' => out.push_str("<text:line-break/>"),
            other => out.push(other),
        }
    }
}

fn write_spaces(out: &mut String, count: usize) {
    if count == 1 {
        out.push_str("<text:s/>");
    } else if count > 1 {
        out.push_str(&format!("<text:s text:c=\"{count}\"/>"));
    }
}

/// Header and footer text is short, so every space is explicit. That also keeps a space next
/// to a `{page}` field unambiguous.
fn write_text_strict(out: &mut String, text: &str) {
    write_text_inner(out, text, true);
}

/// A zero-width thing anchored at a byte offset of a paragraph.
enum Anchor<'a> {
    Bookmark(&'a str),
    Image(&'a InlineImage),
}

/// The annotated ranges of `items`, held to the text and its character boundaries. Ranges left
/// empty are dropped.
fn clamped<'p, T>(
    text: &str,
    items: &'p [T],
    range: impl Fn(&T) -> &Range<usize>,
) -> Vec<(Range<usize>, &'p T)> {
    let clamp = |range: &Range<usize>| {
        text.floor_char_boundary(range.start)..text.floor_char_boundary(range.end)
    };
    items
        .iter()
        .map(|item| (clamp(range(item)), item))
        .filter(|(range, _)| !range.is_empty())
        .collect()
}

/// The item whose range covers all of `piece`.
fn covering<'p, T>(items: &[(Range<usize>, &'p T)], piece: &Range<usize>) -> Option<&'p T> {
    items
        .iter()
        .find(|(range, _)| range.start <= piece.start && piece.end <= range.end)
        .map(|(_, item)| *item)
}

/// A paragraph's text and what is marked on it.
struct Marks<'p> {
    text: &'p str,
    refs: Vec<(Range<usize>, &'p CrossRef)>,
    rubies: Vec<(Range<usize>, &'p Ruby)>,
    links: Vec<(Range<usize>, &'p Link)>,
}

impl Marks<'_> {
    /// Writes a piece of the text in which no mark starts or ends, inside the elements of the
    /// marks that cover it. From the outside in:
    ///
    /// - `text:a` for a link. One that crosses a formatting change is written as one element
    ///   per piece. The reader joins them again.
    /// - `text:ruby`, opened and closed only where its base starts and ends. The reading comes
    ///   after the base text, in `text:ruby-text`.
    /// - `text:span` for direct formatting. It stays outside the reference, which is how
    ///   LibreOffice styles one.
    /// - `text:bookmark-ref` for a cross-reference. The reader joins the pieces of a split one.
    fn write(&self, out: &mut String, piece: Range<usize>, style: Option<&str>) {
        if piece.is_empty() {
            return;
        }
        let link = covering(&self.links, &piece);
        if let Some(link) = link {
            let title = Some(&link.title).filter(|title| !title.is_empty());
            out.push_str(&format!(
                "<text:a xlink:type=\"simple\" xlink:href=\"{}\"{}>",
                escape_attr(&link.url),
                attr("office:title", title.map(|title| escape_attr(title)))
            ));
        }
        for (range, _) in &self.rubies {
            if range.start == piece.start {
                out.push_str("<text:ruby><text:ruby-base>");
            }
        }
        if let Some(style) = style {
            out.push_str(&format!(
                "<text:span text:style-name=\"{}\">",
                escape_attr(style)
            ));
        }
        let cross_ref = covering(&self.refs, &piece);
        if let Some(cross_ref) = cross_ref {
            let format = match cross_ref.kind {
                CrossRefKind::Text => "text",
                CrossRefKind::Page => "page",
            };
            out.push_str(&format!(
                "<text:bookmark-ref text:reference-format=\"{format}\" text:ref-name=\"{}\">",
                escape_attr(&cross_ref.target)
            ));
        }
        let (first, last) = (piece.start == 0, piece.end == self.text.len());
        write_text(out, &self.text[piece.clone()], first, last);
        if cross_ref.is_some() {
            out.push_str("</text:bookmark-ref>");
        }
        if style.is_some() {
            out.push_str("</text:span>");
        }
        for (range, ruby) in &self.rubies {
            if range.end == piece.end {
                out.push_str(&format!(
                    "</text:ruby-base><text:ruby-text>{}</text:ruby-text></text:ruby>",
                    escape_text(&ruby.text)
                ));
            }
        }
        if link.is_some() {
            out.push_str("</text:a>");
        }
    }
}

// ------------------------------------------------------------------ formatting

/// A paragraph's `style:paragraph-properties` element, or the empty string when it sets
/// nothing.
fn paragraph_properties(format: &ParaFormat, page_break: bool) -> String {
    let align = format.align.map(|align| match align {
        Align::Start => "start",
        Align::Centre => "center",
        Align::End => "end",
        Align::Justify => "justify",
    });
    let mut out = attr("fo:break-before", page_break.then_some("page"));
    out.push_str(&attr("fo:text-align", align));
    for (name, length) in [
        ("fo:margin-left", format.indent_left_pt),
        ("fo:margin-right", format.indent_right_pt),
        ("fo:text-indent", format.indent_first_pt),
        ("fo:margin-top", format.space_before_pt),
        ("fo:margin-bottom", format.space_after_pt),
    ] {
        out.push_str(&attr(name, length.map(units::format)));
    }
    if let Some(spacing) = format.line_spacing {
        let (name, value) = match spacing {
            LineSpacing::Multiple(multiple) => {
                ("fo:line-height", units::number(multiple * 100.0) + "%")
            }
            LineSpacing::Exactly(points) => ("fo:line-height", units::format(points)),
            LineSpacing::AtLeast(points) => ("style:line-height-at-least", units::format(points)),
            LineSpacing::Leading(points) => ("style:line-spacing", units::format(points)),
        };
        out.push_str(&attr(name, Some(value)));
    }
    let keep = |keep: bool| if keep { "always" } else { "auto" };
    let lines = format.widow_control.map(|widow| if widow { 2 } else { 0 });
    out.push_str(&attr("fo:keep-together", format.keep_together.map(keep)));
    out.push_str(&attr("fo:keep-with-next", format.keep_with_next.map(keep)));
    out.push_str(&attr("fo:widows", lines));
    out.push_str(&attr("fo:orphans", lines));
    out.push_str(&attr("fo:hyphenate", format.hyphenate));
    if let Some(borders) = format.borders {
        out.push_str(&borders_xml(borders));
    }
    let Some(tabs) = format.tab_stops else {
        if out.is_empty() {
            return out;
        }
        return format!("<style:paragraph-properties{out}/>");
    };
    out.push_str("><style:tab-stops>");
    for stop in tabs.iter() {
        let kind = match stop.kind {
            TabStopKind::Left => "left",
            TabStopKind::Centre => "center",
            TabStopKind::Right => "right",
            TabStopKind::Decimal => "char",
        };
        out.push_str(&format!(
            "<style:tab-stop style:position=\"{}\" style:type=\"{kind}\" style:char=\".\"/>",
            units::format(stop.position_pt)
        ));
    }
    format!("<style:paragraph-properties{out}</style:tab-stops></style:paragraph-properties>")
}

/// A border line as `fo:border` writes it.
fn line_value(width_pt: f32, line_colour: [u8; 4]) -> String {
    let width = units::format(width_pt);
    format!("{width} solid {}", colour::hex(line_colour))
}

/// Border attributes of a paragraph.
fn borders_xml(borders: Borders) -> String {
    if !borders.is_visible() {
        return attr("fo:border", Some("none"));
    }
    let line = line_value(borders.width_pt, borders.colour);
    let sides = borders.sides;
    let mut out = String::new();
    if sides == BorderSides::ALL {
        out.push_str(&attr("fo:border", Some(line)));
    } else {
        for (name, present) in [
            ("fo:border-top", sides.top),
            ("fo:border-right", sides.right),
            ("fo:border-bottom", sides.bottom),
            ("fo:border-left", sides.left),
        ] {
            let value = if present { line.as_str() } else { "none" };
            out.push_str(&attr(name, Some(value)));
        }
    }
    let padding = Some(borders.space_pt).filter(|space| *space > 0.0);
    out.push_str(&attr("fo:padding", padding.map(units::format)));
    out
}

/// The attributes that name a document's language on the default text properties:
/// `fo:language`, `fo:country` for a plain language-region tag (as LibreOffice writes it), and
/// `style:rfc-language-tag` as well when the tag says more. The tag came through
/// `libertum_model::language_tag`, so it holds only letters, digits and hyphens.
fn language_attrs(tag: Option<&str>) -> String {
    let Some(tag) = tag else {
        return String::new();
    };
    let mut parts = tag.split('-');
    let language = parts.next().unwrap_or_default();
    let rest: Vec<&str> = parts.collect();
    let mut out = format!(" fo:language=\"{language}\"");
    match rest.as_slice() {
        [] => {}
        [region] if region.len() == 2 || region.chars().all(|c| c.is_ascii_digit()) => {
            out.push_str(&format!(" fo:country=\"{region}\""));
        }
        _ => out.push_str(&format!(" style:rfc-language-tag=\"{tag}\"")),
    }
    out
}

/// Attribute list for `style:text-properties`.
fn text_props_xml(format: &CharFormat) -> String {
    let line = |on: bool| if on { "solid" } else { "none" };
    let weight = |weight: u16| if weight >= 600 { "bold" } else { "normal" };
    let slant = |italic: bool| if italic { "italic" } else { "normal" };
    // An explicitly removed highlight is written as transparent.
    let highlight = |value: Option<[u8; 4]>| value.map_or("transparent".to_owned(), colour::hex);
    let position = |vertical: VerticalAlign| match vertical {
        VerticalAlign::Superscript => "super 58%",
        VerticalAlign::Subscript => "sub 58%",
        VerticalAlign::Baseline => "0% 100%",
    };
    [
        attr("fo:font-family", format.family.as_deref().map(escape_attr)),
        attr("fo:font-size", format.size_pt.map(units::format)),
        attr("fo:font-weight", format.weight.map(weight)),
        attr("fo:font-style", format.italic.map(slant)),
        attr("style:text-underline-style", format.underline.map(line)),
        attr(
            "style:text-line-through-style",
            format.strikethrough.map(line),
        ),
        attr("fo:color", format.colour.map(colour::hex)),
        attr("fo:background-color", format.highlight.map(highlight)),
        attr("style:text-position", format.vertical.map(position)),
        attr(
            "fo:letter-spacing",
            format.letter_spacing_pt.map(units::format),
        ),
    ]
    .concat()
}

// ------------------------------------------------------------------ helpers

/// True when `block` is a paragraph that is an entry of the table of contents.
fn is_entry(block: &Block) -> bool {
    block
        .as_paragraph()
        .is_some_and(|paragraph| paragraph.props.toc_target.is_some())
}

/// The name of the bookmark on the heading an entry points at. The leading underscore is what
/// the reader takes for an anchor of the program's own, so it is not read back as a bookmark.
fn toc_bookmark_name(heading: BlockId) -> String {
    format!("_Toc{}", heading.0)
}

/// How deep an entry sits, 1 to 9: Libertum indents each level by 18 pt.
fn toc_level(paragraph: &Paragraph) -> usize {
    let indent = paragraph
        .props
        .format
        .indent_left_pt
        .unwrap_or(0.0)
        .max(0.0);
    ((indent / 18.0).round() as usize + 1).clamp(1, 9)
}

fn master_name(index: usize) -> String {
    if index == 0 {
        "Standard".to_owned()
    } else {
        format!("LibertumSection{index}")
    }
}

fn layout_name(index: usize) -> String {
    format!("pm{index}")
}

/// How many rows a cell covers: its own and the merged ones below it.
fn vertical_span(table: &Table, row: usize, cell: usize) -> usize {
    let Some(column) = table.column_of(row, cell) else {
        return 1;
    };
    let width = table.rows[row].cells[cell].col_span;
    let merged = (row + 1..table.rows.len()).take_while(|below| {
        table
            .cell_at_column(*below, column)
            .is_some_and(|(_, cell)| cell.merged_into_above && cell.col_span == width)
    });
    1 + merged.count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spaces_and_tabs_are_encoded() {
        let mut out = String::new();
        write_text(&mut out, "a b  c\td", false, false);
        assert_eq!(out, "a b <text:s/>c<text:tab/>d");
        let mut out = String::new();
        write_text(&mut out, " leading", true, false);
        assert_eq!(out, "<text:s/>leading");
        let mut out = String::new();
        write_text(&mut out, "trailing ", false, true);
        assert_eq!(out, "trailing<text:s/>");
    }

    #[test]
    fn header_tokens_become_fields() {
        let mut out = String::new();
        write_header_text(&mut out, "Page {page} of {pages}");
        assert!(out.contains("<text:page-number/>"));
        assert!(out.contains("<text:page-count/>"));
        assert!(out.contains("Page<text:s/>"));
        assert!(out.contains("of<text:s/>"));
    }

    #[test]
    fn list_levels_match_the_model() {
        match list_level(ListStyle::Harvard, 0) {
            ListLevelKind::Number { format, .. } => assert_eq!(format, "I"),
            _ => panic!("expected a number"),
        }
        match list_level(ListStyle::Numbered, 1) {
            ListLevelKind::Number { format, .. } => assert_eq!(format, "a"),
            _ => panic!("expected a number"),
        }
        assert!(matches!(
            list_level(ListStyle::Bullet, 1),
            ListLevelKind::Bullet("◦")
        ));
    }

    #[test]
    fn list_tree_nests_levels_and_skips() {
        use libertum_model::{BlockId, ListItem, ParaProps};
        let paragraph = |level: u8| {
            let props = ParaProps {
                list: Some(ListItem {
                    style: ListStyle::Numbered,
                    level,
                    group: 1,
                }),
                ..ParaProps::default()
            };
            Paragraph::with_runs(BlockId(level as u64), "x", Vec::new()).with_props(props)
        };
        let items = [
            paragraph(0),
            paragraph(1),
            paragraph(1),
            paragraph(0),
            paragraph(2),
        ];
        let refs: Vec<&Paragraph> = items.iter().collect();
        let level = build_level(&refs, 0);
        assert_eq!(level.items.len(), 2, "two top-level items");
        assert_eq!(
            level.items[0]
                .children
                .as_ref()
                .map(|child| child.items.len()),
            Some(2)
        );
        assert!(level.items[1].children.is_some(), "level 2 is wrapped");
    }

    #[test]
    fn paragraph_borders_write_shorthand_and_sides() {
        use libertum_model::BorderSides;
        let all = ParaFormat {
            borders: Some(Borders::line(1.0)),
            ..ParaFormat::default()
        };
        assert!(paragraph_properties(&all, false).contains("fo:border=\"1pt solid #000000\""));
        let one = ParaFormat {
            borders: Some(Borders {
                sides: BorderSides {
                    top: true,
                    ..BorderSides::NONE
                },
                ..Borders::line(1.0)
            }),
            ..ParaFormat::default()
        };
        let xml = paragraph_properties(&one, false);
        assert!(xml.contains("fo:border-top=\"1pt solid #000000\""));
        assert!(xml.contains("fo:border-left=\"none\""));
    }
}
