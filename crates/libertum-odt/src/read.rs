//! Reading an ODT package into the model (PLAN §6.3).
//!
//! `content.xml` is read as a stream: the style blocks before `office:body` are read into
//! [`Styles`], then each paragraph, list, table and section is parsed as it arrives, so a
//! 500-page document never needs a tree for the whole part. Unknown *package* parts are kept
//! by [`ZipPackage`]. Body content the model cannot carry (footnotes, text sections, comments,
//! tracked changes, drawings) is refused with [`OdtError::Unsupported`], because saving would
//! silently lose it.
//!
//! A picture in a `draw:frame` anchored as a character becomes an inline image whose bytes
//! are read from the package. Any other frame or drawing is refused. A `text:bookmark-ref`
//! showing a bookmark's text or page becomes a cross-reference over its cached text.
//!
//! Page sections are ODF master pages: a paragraph whose style names a different
//! `style:master-page-name` starts a new section (and a new page). Headers, footers, page
//! numbers and page setup travel with the master page.

use std::collections::HashMap;
use std::sync::Arc;

use libertum_formats_common::media::media_from_bytes;
use libertum_formats_common::package::ZipPackage;
use libertum_formats_common::percent_decode;
use libertum_formats_common::toc::{LIBERTUM_TOC_TAG, TOC_REBUILT_WARNING};
use libertum_formats_common::xml::{self, XmlNode};
use libertum_model::{
    Align, Block, BlockId, Document, HfKind, InlineImage, ListItem, ListStyle, MAX_LIST_LEVEL,
    Media, PageNumberHorizontal, PageNumberPos, PageNumberVertical, ParaProps, Paragraph, Section,
    StyleId, Table, TableCell, TableRow, TableStyle, language_tag,
};
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use crate::style::{
    self, FrameRef, HeaderFooterRead, MasterPage, PART_CONTENT, PART_STYLES, ParagraphRef, Styles,
    is_paragraph, unsupported,
};
use crate::write::{IGNORED_WORDS_PROPERTY, LANGUAGE2_PROPERTY};
use crate::{MIME_TEXT, Odt, OdtError};

pub(crate) fn read(bytes: &[u8]) -> Result<Odt, OdtError> {
    let package = ZipPackage::read(bytes)?;
    let mimetype = package.text("mimetype").unwrap_or_default();
    if mimetype.trim() != MIME_TEXT {
        return Err(OdtError::NotOdt);
    }
    let content = package.text(PART_CONTENT).ok_or(OdtError::NoContent)?;
    let mut body = BodyReader::new(&package);
    if let Some(styles) = package.text(PART_STYLES) {
        body.styles.read_styles_part(&styles, &mut body.warnings)?;
    }
    body.read_content(&content)?;

    let mut document = Document::from_blocks(body.blocks);
    document.styles = body.styles.sheet;
    document.sections = body.sections;
    let meta = package
        .text("meta.xml")
        .and_then(|meta| xml::parse(&meta, "meta.xml").ok());
    let user_property = |name: &str| {
        let mut properties = meta.as_ref()?.child("meta")?.children_named("user-defined");
        properties.find(|property| property.attr("name") == Some(name))
    };
    let language2 = user_property(LANGUAGE2_PROPERTY).and_then(|tag| language_tag(&tag.text()));
    for section in &mut document.sections {
        section.language = body.styles.language.clone();
        section.language2 = language2.clone();
    }
    if let Some(words) = user_property(IGNORED_WORDS_PROPERTY) {
        let words = words.text();
        if !words.trim().is_empty() {
            document.set_ignored_words(words.split_whitespace().map(str::to_owned).collect());
        }
    }
    let warnings = body.warnings;
    Ok(Odt {
        document,
        origin: Some(package),
        warnings,
        toc_pages: HashMap::new(),
    })
}

/// Reads the body, and everything it has to carry between blocks.
struct BodyReader<'a> {
    /// The package being read, for the pictures the body refers to.
    package: &'a ZipPackage,
    styles: Styles,
    warnings: Vec<String>,
    /// Pictures already loaded, by package path, so a picture used twice is read once.
    media: HashMap<String, Arc<Media>>,
    blocks: Vec<Block>,
    sections: Vec<Section>,
    current_master: String,
    next_id: u64,
    next_group: u64,
    /// Last list group per list style, for `text:continue-numbering`.
    last_group: HashMap<String, u64>,
}

impl<'a> BodyReader<'a> {
    fn new(package: &'a ZipPackage) -> Self {
        Self {
            package,
            styles: Styles::default(),
            warnings: Vec::new(),
            media: HashMap::new(),
            blocks: Vec::new(),
            sections: vec![Section::default()],
            current_master: String::new(),
            next_id: 1,
            next_group: 1,
            last_group: HashMap::new(),
        }
    }

    fn alloc_id(&mut self) -> BlockId {
        let id = BlockId(self.next_id);
        self.next_id += 1;
        id
    }

    /// Reads `content.xml` as a stream.
    fn read_content(&mut self, text: &str) -> Result<(), OdtError> {
        let mut reader = Reader::from_str(text);
        loop {
            match next_event(&mut reader)? {
                Event::Start(start) => match start.local_name().as_ref() {
                    "document-content" => {}
                    "body" => {
                        self.styles.prepare();
                        // The body's own master page is whichever master the first paragraph
                        // names; until then the default one stands in.
                        let master = self.styles.default_master_name();
                        self.sections = vec![self.build_section(&master)?];
                        self.current_master = master;
                        self.read_body(&mut reader)?;
                    }
                    _ => {
                        let node = xml::read_node(&mut reader, &start, PART_CONTENT)?;
                        self.styles.read_content_styles(&node, &mut self.warnings);
                    }
                },
                Event::Eof => break,
                _ => {}
            }
        }
        // A file with no body still has styles worth keeping.
        self.styles.prepare();
        Ok(())
    }

    /// Reads `office:body/office:text`, whose children are the document's blocks.
    fn read_body(&mut self, reader: &mut Reader<&[u8]>) -> Result<(), OdtError> {
        let mut in_text = false;
        loop {
            match next_event(reader)? {
                Event::Start(start) if start.local_name().as_ref() == "text" => in_text = true,
                Event::Start(start) if in_text => self.read_text_child(reader, &start)?,
                Event::Start(start) => {
                    xml::read_node(reader, &start, PART_CONTENT)?;
                }
                Event::End(end) if end.local_name().as_ref() == "body" => return Ok(()),
                Event::End(end) if end.local_name().as_ref() == "text" => in_text = false,
                Event::Eof => return Ok(()),
                _ => {}
            }
        }
    }

    fn read_text_child(
        &mut self,
        reader: &mut Reader<&[u8]>,
        start: &BytesStart<'_>,
    ) -> Result<(), OdtError> {
        let name = start.local_name();
        let refused = match name.as_ref() {
            "section" => "a text section",
            "illustration-index" | "table-index" | "object-index" | "user-index"
            | "alphabetical-index" | "bibliography" | "index-title" | "index-body" => {
                "a table of contents or index"
            }
            "tracked-changes" | "change" | "change-start" | "change-end" => "tracked changes",
            "annotation" | "annotation-end" => "comments",
            // A frame or shape between paragraphs is anchored to the page: nothing in the model
            // can hold it, and skipping it would lose it on the next save.
            name if style::is_drawing(name) => "a picture or drawing anchored to the page",
            _ => "",
        };
        if !refused.is_empty() {
            return Err(unsupported(refused));
        }
        let node = xml::read_node(reader, start, PART_CONTENT)?;
        match name.as_ref() {
            "p" | "h" => {
                let paragraph = self.parse_paragraph(&node, None, true)?;
                self.blocks.push(Block::Paragraph(paragraph));
            }
            "list" => {
                let paragraphs = self.parse_list(&node, 0, None, true)?;
                self.blocks
                    .extend(paragraphs.into_iter().map(Block::Paragraph));
            }
            "table" => {
                let table = self.parse_table(&node)?;
                self.blocks.push(Block::Table(table));
            }
            "table-of-content" => self.read_toc(&node)?,
            _ => {}
        }
        Ok(())
    }

    /// The entries of a table of contents are generated text, so they are not kept: the title
    /// is, and a placeholder marks the place for the editor to rebuild them from the headings.
    fn read_toc(&mut self, node: &XmlNode) -> Result<(), OdtError> {
        let title = node
            .child("index-body")
            .and_then(|body| body.child("index-title"))
            .and_then(|title| title.elements().find(|element| is_paragraph(element)));
        let title = match title {
            Some(title) => self.parse_paragraph(title, None, true)?,
            None => Paragraph::new(self.alloc_id(), "").with_props(ParaProps {
                style: StyleId::TITLE,
                ..ParaProps::default()
            }),
        };
        let entries = Paragraph::new(self.alloc_id(), "").with_props(ParaProps {
            toc_target: Some(BlockId(0)),
            ..ParaProps::default()
        });
        self.blocks.extend([title, entries].map(Block::Paragraph));
        if node.attr("name") != Some(LIBERTUM_TOC_TAG) {
            self.warnings.push(TOC_REBUILT_WARNING.to_owned());
        }
        Ok(())
    }

    /// Loads the picture an inline frame shows and gives it the frame's size.
    fn image(&mut self, frame: FrameRef) -> Result<InlineImage, OdtError> {
        let mut found = None;
        let mut missing = None;
        for href in &frame.hrefs {
            let Some((path, bytes)) = self.picture_bytes(href) else {
                missing = missing.or(Some(href));
                continue;
            };
            // GIF and BMP are converted to PNG; vector and metafile pictures cannot be read.
            let known = self.media.get(&path).cloned();
            found = known.or_else(|| media_from_bytes(bytes.to_vec()).ok());
            if let Some(media) = &found {
                self.media.insert(path, Arc::clone(media));
                break;
            }
        }
        let Some(media) = found else {
            return Err(match missing {
                Some(href) => OdtError::Content {
                    part: PART_CONTENT.to_owned(),
                    message: format!("the picture {href} is not in the package"),
                },
                None => unsupported(&format!(
                    "a picture in a format Libertum cannot read ({})",
                    frame.hrefs.join(", ")
                )),
            });
        };
        if frame.hrefs.len() > 1 {
            self.warnings.push(
                "a picture stored in several encodings kept only the one Libertum can read"
                    .to_owned(),
            );
        }
        let (natural_width, natural_height) = media.natural_size_pt();
        let (width_pt, height_pt) = match (frame.width_pt, frame.height_pt) {
            (Some(width), Some(height)) => (width, height),
            (Some(width), None) => (width, width * natural_height / natural_width.max(0.01)),
            (None, Some(height)) => (height * natural_width / natural_height.max(0.01), height),
            (None, None) => (natural_width, natural_height),
        };
        Ok(InlineImage {
            offset: frame.offset,
            media,
            width_pt,
            height_pt,
            alt: frame.alt,
            name: frame.name,
        })
    }

    /// The package entry an `xlink:href` names, with its path. The reference is tried as
    /// written and with its percent escapes decoded.
    fn picture_bytes(&self, href: &str) -> Option<(String, &'a [u8])> {
        let path = href.strip_prefix("./").unwrap_or(href);
        [path.to_owned(), percent_decode(path)]
            .into_iter()
            .find_map(|path| self.package.get(&path).map(|bytes| (path, bytes)))
    }

    /// Starts a new section when this paragraph's style names a different master page.
    fn ensure_section(
        &mut self,
        paragraph: ParagraphRef,
        props: &mut ParaProps,
    ) -> Result<(), OdtError> {
        let Some(master) = paragraph
            .master_page
            .filter(|master| *master != self.current_master)
        else {
            return Ok(());
        };
        let section = self.build_section(&master)?;
        if self.blocks.is_empty() {
            // The first block decides which master page section 0 uses.
            self.sections.clear();
        } else {
            props.section_start = true;
        }
        self.sections.push(section);
        self.current_master = master;
        Ok(())
    }

    /// Reads the header and the footer block of one variant (`""`, `"-first"` or `"-left"`),
    /// `None` for a block the master page does not have.
    fn read_header_footer(
        &mut self,
        master: &MasterPage,
        variant: &str,
    ) -> Result<[Option<HeaderFooterRead>; 2], OdtError> {
        let mut read = |name: &str| {
            let block = master.blocks.get(&format!("{name}{variant}"));
            block
                .map(|block| style::read_header_footer(block, &self.styles, &mut self.warnings))
                .transpose()
        };
        Ok([read("header")?, read("footer")?])
    }

    /// Builds a model section from a master page: page setup, columns, page numbers, headers and
    /// footers.
    fn build_section(&mut self, master_name: &str) -> Result<Section, OdtError> {
        const KINDS: [(HfKind, &str); 2] = [(HfKind::Header, "header"), (HfKind::Footer, "footer")];
        let mut section = self.styles.section_for(master_name);
        let Some(master) = self.styles.masters.get(master_name) else {
            return Ok(section);
        };
        // A watermark is a shape anchored in a header; take it out so its text is not read as
        // header text.
        let (master, watermark) = style::split_watermark(master);
        section.watermark = watermark;

        let default = self
            .read_header_footer(&master, "")?
            .map(Option::unwrap_or_default);
        for ((kind, _), read) in KINDS.into_iter().zip(&default) {
            if !read.content.is_empty() {
                section.header_footer_mut(kind).default = Some(read.content.clone());
            }
        }
        let edges = [PageNumberVertical::Top, PageNumberVertical::Bottom];
        section.page_numbers = edges
            .into_iter()
            .zip(&default)
            .find_map(|(vertical, read)| {
                Some(PageNumberPos {
                    vertical,
                    horizontal: horizontal(read.page_number?),
                    mirror: false,
                })
            });

        let first = self.read_header_footer(&master, "-first")?;
        let default_number = section.page_numbers.is_some();
        // A first-page block without the page-number field is how Libertum writes
        // `hide_first_page`; it also hides a header or footer the model cannot suppress, which is
        // reported rather than silently dropped.
        section.hide_first_page = default_number
            && first.iter().any(Option::is_some)
            && !first
                .iter()
                .flatten()
                .any(|read| read.page_number.is_some());
        for (((kind, name), first), default) in KINDS.into_iter().zip(first).zip(&default) {
            let Some(first) = first else {
                continue;
            };
            if first.content.is_empty() {
                if !default_number && !default.content.is_empty() {
                    self.warnings.push(format!(
                        "an empty first-page {name} cannot be represented; the {name} shows on the first page"
                    ));
                }
            } else if first.content.text != default.content.text {
                let set = section.header_footer_mut(kind);
                set.different_first = true;
                set.first = Some(first.content);
            }
        }

        let even = self.read_header_footer(&master, "-left")?;
        // A left-page block with the number on the opposite side is how mirrored numbers are
        // written: the number sits on the outer edge of every page.
        if let Some(pos) = &mut section.page_numbers {
            let [header, footer] = &even;
            let even = match pos.vertical {
                PageNumberVertical::Top => header,
                PageNumberVertical::Bottom => footer,
            };
            let number = even.as_ref().and_then(|read| read.page_number);
            pos.mirror = pos.horizontal != PageNumberHorizontal::Centre
                && number.map(horizontal) == Some(style::opposite_side(pos.horizontal));
        }
        for ((kind, name), even) in KINDS.into_iter().zip(even) {
            let Some(even) = even else {
                continue;
            };
            if !even.content.is_empty() {
                let set = section.header_footer_mut(kind);
                set.different_even_odd = true;
                set.even = Some(even.content);
            } else if even.page_number.is_none() {
                self.warnings.push(format!(
                    "an empty even-page {name} cannot suppress the {name} on even pages; ignored"
                ));
            }
        }
        Ok(section)
    }

    fn parse_paragraph(
        &mut self,
        node: &XmlNode,
        list: Option<ListItem>,
        body: bool,
    ) -> Result<Paragraph, OdtError> {
        let (style, inline) = style::read_paragraph(node, &self.styles, &mut self.warnings)?;
        if inline.has_page_number {
            self.warnings
                .push("a page-number field in body text became the text {page}".to_owned());
        }
        let mut props = ParaProps {
            style: style.style,
            format: style.format,
            page_break_before: style.page_break_before,
            outline_level: node
                .attr_u32("outline-level")
                .map(|level| (level as u8).clamp(1, 9))
                .or(style.outline)
                .or_else(|| (node.name == "h").then_some(1)),
            list,
            ..ParaProps::default()
        };
        if list.is_some() {
            // The model derives a list item's indents from its level.
            props.format.indent_left_pt = None;
            props.format.indent_first_pt = None;
        }
        if body {
            self.ensure_section(style, &mut props)?;
        }
        let id = self.alloc_id();
        let mut paragraph = Paragraph::with_runs(id, inline.text, inline.runs).with_props(props);
        if !inline.notes.is_empty() {
            paragraph.set_notes(inline.notes);
        }
        if !inline.bookmarks.is_empty() {
            paragraph.set_bookmarks(inline.bookmarks);
        }
        if !inline.frames.is_empty() {
            let images: Result<Vec<_>, _> = inline
                .frames
                .into_iter()
                .map(|frame| self.image(frame))
                .collect();
            paragraph.set_images(images?);
        }
        if !inline.cross_refs.is_empty() {
            paragraph.set_cross_refs(inline.cross_refs);
        }
        if !inline.ruby.is_empty() {
            paragraph.set_ruby(inline.ruby);
        }
        if !inline.links.is_empty() {
            paragraph.set_links(inline.links);
        }
        Ok(paragraph)
    }

    /// Parses a `text:list` (nested lists included). `group` is fixed for nested lists and
    /// `None` at the top level, where `text:continue-numbering` decides whether the previous
    /// list continues.
    fn parse_list(
        &mut self,
        node: &XmlNode,
        level: u8,
        group: Option<u64>,
        body: bool,
    ) -> Result<Vec<Paragraph>, OdtError> {
        let style_name = node.attr("style-name");
        let style = self
            .styles
            .list_style(style_name)
            .unwrap_or(ListStyle::Bullet);
        let continues =
            node.flag("continue-numbering") == Some(true) || node.attr("continue-list").is_some();
        let group = group
            .or_else(|| {
                let name = style_name.filter(|_| continues)?;
                self.last_group.get(name).copied()
            })
            .unwrap_or_else(|| {
                self.next_group += 1;
                self.next_group - 1
            });
        if let Some(name) = style_name {
            self.last_group.insert(name.to_owned(), group);
        }
        let level = level.min(MAX_LIST_LEVEL);
        let mut paragraphs = Vec::new();
        for child in node.elements() {
            match child.name.as_str() {
                "list-item" => {
                    // Only the first paragraph of an item carries its marker.
                    let mut marker = Some(ListItem {
                        style,
                        level,
                        group,
                    });
                    for item in child.elements() {
                        match item.name.as_str() {
                            "p" | "h" => {
                                paragraphs.push(self.parse_paragraph(item, marker.take(), body)?);
                            }
                            "list" => paragraphs.extend(self.parse_list(
                                item,
                                level + 1,
                                Some(group),
                                body,
                            )?),
                            "list-header" => self.list_header(item, body, &mut paragraphs)?,
                            _ => {}
                        }
                    }
                }
                "list-header" => self.list_header(child, body, &mut paragraphs)?,
                _ => {}
            }
        }
        Ok(paragraphs)
    }

    /// Reads the paragraphs of a `text:list-header`, which have no marker.
    fn list_header(
        &mut self,
        node: &XmlNode,
        body: bool,
        paragraphs: &mut Vec<Paragraph>,
    ) -> Result<(), OdtError> {
        for paragraph in node.children_named("p") {
            paragraphs.push(self.parse_paragraph(paragraph, None, body)?);
        }
        Ok(())
    }

    fn parse_table(&mut self, node: &XmlNode) -> Result<Table, OdtError> {
        let mut widths_pt = Vec::new();
        read_columns(node, &self.styles, &mut widths_pt);

        let mut row_nodes = Vec::new();
        collect_rows(node, false, &mut row_nodes);
        let mut rows: Vec<TableRow> = Vec::new();
        let mut header_rows = 0u8;
        for &(row_node, in_header) in &row_nodes {
            let row = self.parse_row(row_node)?;
            for _ in 0..repeat_count(row_node, "number-rows-repeated") {
                if in_header && usize::from(header_rows) == rows.len() {
                    header_rows = header_rows.saturating_add(1);
                }
                rows.push(row.clone());
            }
        }
        // A missing width gets a default, and widths past the last column are dropped.
        let Some(columns) = rows.iter().map(TableRow::span).max() else {
            return Err(unsupported("an empty table"));
        };
        widths_pt.resize(columns, DEFAULT_COLUMN_PT);

        let cell_style = row_nodes
            .iter()
            .flat_map(|(row, _)| row.elements())
            .find(|element| is_cell(element))
            .and_then(|cell| cell.attr("style-name"));
        let mut table = Table {
            id: self.alloc_id(),
            widths_pt,
            rows,
            header_rows,
            borders: self
                .styles
                .table_borders(node.attr("style-name"), cell_style),
            style: None,
        };
        table.normalise();
        if let Some(name) = node.attr("template-name").filter(|name| !name.is_empty()) {
            adopt_table_style(&mut table, name, &mut self.warnings);
        }
        Ok(table)
    }

    fn parse_row(&mut self, node: &XmlNode) -> Result<TableRow, OdtError> {
        let mut cells = Vec::new();
        for child in node.elements().filter(|element| is_cell(element)) {
            let covered = child.name == "covered-table-cell";
            let mut paragraphs = Vec::new();
            for item in child.elements().filter(|_| !covered) {
                match item.name.as_str() {
                    "p" | "h" => paragraphs.push(self.parse_paragraph(item, None, false)?),
                    "list" => paragraphs.extend(self.parse_list(item, 0, None, false)?),
                    "table" => return Err(unsupported("a nested table")),
                    _ => {}
                }
            }
            if paragraphs.is_empty() {
                paragraphs.push(Paragraph::new(self.alloc_id(), ""));
            }
            let cell = TableCell {
                col_span: child
                    .attr_u32("number-columns-spanned")
                    .map_or(1, |span| span.clamp(1, 63) as u8),
                merged_into_above: covered,
                paragraphs,
                fill: self.styles.cell_fill(child.attr("style-name")),
            };
            let repeat = repeat_count(child, "number-columns-repeated");
            cells.extend(std::iter::repeat_n(cell, repeat));
        }
        if cells.is_empty() {
            cells.push(TableCell::new(Paragraph::new(self.alloc_id(), "")));
        }
        Ok(TableRow {
            cells,
            min_height_pt: self
                .styles
                .row_height(node.attr("style-name"))
                .unwrap_or(0.0),
            keep_together: true,
        })
    }
}

/// The width of a table column that has none.
const DEFAULT_COLUMN_PT: f32 = 72.0;

fn next_event<'a>(reader: &mut Reader<&'a [u8]>) -> Result<Event<'a>, OdtError> {
    let event = reader.read_event();
    Ok(event.map_err(|error| xml::xml_error(PART_CONTENT, error))?)
}

fn horizontal(align: Align) -> PageNumberHorizontal {
    match align {
        Align::Centre => PageNumberHorizontal::Centre,
        Align::End => PageNumberHorizontal::Right,
        _ => PageNumberHorizontal::Left,
    }
}

/// Maps `table:template-name` back to a built-in table style.
///
/// The writer stores each cell's resolved fill in its cell style, so the table looks right
/// in programs that know nothing of the template. Here the fills the style would give are
/// taken off the cells again, leaving only those the user set. A cell whose own fill equals
/// the style's fill for its row therefore comes back without one. It draws the same.
///
/// The style is adopted only when the file's fills agree with it (every cell of a header or
/// banded row is filled). Otherwise, and for a template name that is not a built-in, the
/// fills stay on the cells and the table has no style.
fn adopt_table_style(table: &mut Table, name: &str, warnings: &mut Vec<String>) {
    let Some((style, _)) = TableStyle::builtin(name) else {
        warnings.push(format!(
            "the table style {name:?} is not one of Libertum's; its fills were kept on the cells"
        ));
        return;
    };
    table.style = Some(style);
    let agrees = table.rows.iter().enumerate().all(|(row, table_row)| {
        table.style_fill(row).is_none()
            || table_row
                .cells
                .iter()
                .all(|cell| cell.merged_into_above || cell.fill.is_some())
    });
    if !agrees {
        table.style = None;
        warnings.push(format!(
            "the table style {name:?} does not match the table's fills; the fills were kept on the cells"
        ));
        return;
    }
    for row in 0..table.rows.len() {
        let fill = table.style_fill(row);
        for cell in &mut table.rows[row].cells {
            if cell.fill == fill {
                cell.fill = None;
            }
        }
    }
}

/// How often a row, column or cell is repeated.
fn repeat_count(node: &XmlNode, attribute: &str) -> usize {
    node.attr_u32(attribute).unwrap_or(1).clamp(1, 256) as usize
}

fn is_cell(node: &XmlNode) -> bool {
    matches!(node.name.as_str(), "table-cell" | "covered-table-cell")
}

/// Reads `table:table-column` children, including those wrapped in `table:table-columns`.
fn read_columns(node: &XmlNode, styles: &Styles, widths: &mut Vec<f32>) {
    for child in node.elements() {
        match child.name.as_str() {
            "table-column" => {
                let width = styles.column_width(child.attr("style-name"));
                let repeat = repeat_count(child, "number-columns-repeated");
                widths.extend(std::iter::repeat_n(
                    width.unwrap_or(DEFAULT_COLUMN_PT),
                    repeat,
                ));
            }
            "table-columns" => read_columns(child, styles, widths),
            _ => {}
        }
    }
}

/// Collects the `table:table-row` elements of a table, each with whether it is a header row,
/// looking into the groups that hold rows. Column definitions and captions are handled
/// elsewhere or not modelled.
fn collect_rows<'n>(node: &'n XmlNode, in_header: bool, rows: &mut Vec<(&'n XmlNode, bool)>) {
    for child in node.elements() {
        match child.name.as_str() {
            "table-row" => rows.push((child, in_header)),
            "table-header-rows" => collect_rows(child, true, rows),
            "table-row-group" | "table-rows" | "table-body" => collect_rows(child, in_header, rows),
            _ => {}
        }
    }
}
