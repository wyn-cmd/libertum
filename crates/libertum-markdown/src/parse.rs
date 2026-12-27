//! Parsing Markdown into the model, and recording the source of every top-level block.

use std::collections::HashMap;
use std::mem::discriminant;
use std::path::Path;
use std::sync::Arc;

use comrak::nodes::{
    AstNode, ListDelimType, ListType, NodeList, NodeTaskItem, NodeValue, TableAlignment,
};
use comrak::{Arena, Options, parse_document};
use libertum_formats_common::{colour, media::media_from_bytes, percent_decode};
use libertum_model::{
    Align, Block, BlockId, BorderSides, Borders, CharFormat, Document, InlineImage, Link, ListItem,
    ListStyle, MAX_LIST_LEVEL, Media, ParaFormat, ParaProps, Paragraph, ParagraphStyle, Run,
    StyleId, StyleSheet, Table, TableBorders, TableCell, TableRow, VerticalAlign,
};

use crate::MarkdownError;
use crate::write::fingerprint_document;

/// Display width an image opened from Markdown is fitted to, points (about 5.8 inches).
pub(crate) const IMAGE_READING_WIDTH_PT: f32 = 420.0;

/// Largest image file read from disk, bytes. A larger file is left as text with a warning.
const MAX_IMAGE_BYTES: u64 = 32 * 1024 * 1024;

/// A fenced code block as it was written, for re-serialising an edited one.
#[derive(Clone, Debug)]
pub(crate) struct CodeMeta {
    pub fence_char: char,
    pub fence_len: usize,
    pub info: String,
    /// The block's lines, exactly as they were.
    pub literal: String,
    /// The paragraph text the block was shown as (lines joined by spaces, trimmed).
    pub shown: String,
}

/// Per-block facts that the model cannot hold but an edited block needs to be written back
/// faithfully. Keyed by paragraph id or list group.
#[derive(Clone, Debug, Default)]
pub(crate) struct Hints {
    /// First number of each ordered list, by `(list group, level)`.
    pub list_starts: HashMap<(u64, u8), usize>,
    pub code: HashMap<BlockId, CodeMeta>,
    /// The title of an image, by the target it was written with. An image's title has no
    /// place in the model, and an edited block must write it back.
    pub image_titles: HashMap<String, String>,
    /// The address of a link wrapped around an image, by the image's target. Such a link has
    /// no text of its own, so it cannot be a [`Link`].
    pub image_links: HashMap<String, String>,
}

/// The source of one top-level Markdown block, and the model blocks it produced.
#[derive(Clone, Debug)]
pub(crate) struct GroupSource {
    pub ids: Vec<BlockId>,
    /// The original source, including the blank lines after the block.
    pub source: String,
    pub fingerprint: u64,
}

/// What the file looked like when it was opened.
#[derive(Clone, Debug)]
pub(crate) struct Origin {
    /// Bytes before the first top-level block (byte-order mark, front matter).
    pub prefix: String,
    pub groups: Vec<GroupSource>,
    pub conventions: Conventions,
    pub hints: Hints,
    pub document_fingerprint: u64,
}

/// Writing conventions taken from the file, used when an edited block must be regenerated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Conventions {
    pub emphasis: char,
    pub bullet: char,
    pub fence: char,
    pub ordered_delim: char,
    pub setext: bool,
}

impl Default for Conventions {
    fn default() -> Self {
        Self {
            emphasis: '*',
            bullet: '-',
            fence: '`',
            ordered_delim: '.',
            setext: false,
        }
    }
}

pub(crate) fn parse(
    bytes: &[u8],
    base_dir: Option<&Path>,
) -> Result<(Document, Origin, Vec<String>), MarkdownError> {
    let (text, bom) = match bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        Some(rest) => (rest, "\u{feff}"),
        None => (bytes, ""),
    };
    let source =
        std::str::from_utf8(text).map_err(|error| MarkdownError::Encoding(error.to_string()))?;

    let mut options = Options::default();
    options.extension.strikethrough = true;
    options.extension.table = true;
    options.extension.autolink = true;
    options.extension.tasklist = true;
    options.extension.footnotes = true;
    options.extension.front_matter_delimiter = Some("---".to_owned());

    let arena = Arena::new();
    let root = parse_document(&arena, source, &options);

    let mut builder = Builder::new(base_dir);
    let mut groups = Vec::new();
    let top: Vec<&AstNode> = root.children().collect();
    let starts: Vec<usize> = top
        .iter()
        .map(|node| line_offset(source, node.data().sourcepos.start.line))
        .collect();

    for (index, node) in top.iter().enumerate() {
        let before = builder.blocks.len();
        let blocks = builder.build_block(node, 0);
        builder.blocks.extend(blocks);
        if builder.blocks.len() == before {
            // Every top-level node keeps one model block, so source slices stay aligned.
            let paragraph = builder.raw_paragraph("");
            builder.blocks.push(Block::Paragraph(paragraph));
        }
        let end = starts.get(index + 1).copied().unwrap_or(source.len());
        let start = starts[index].min(end);
        let ids = builder.blocks[before..]
            .iter()
            .map(|block| block.id())
            .collect();
        let fingerprint = crate::write::fingerprint_blocks(&builder.blocks[before..]);
        groups.push(GroupSource {
            ids,
            source: source[start..end].to_owned(),
            fingerprint,
        });
    }

    let prefix = match starts.first() {
        Some(&start) if start <= source.len() => format!("{bom}{}", &source[..start]),
        _ => format!("{bom}{source}"),
    };
    let conventions = Conventions {
        emphasis: detect_emphasis(source),
        bullet: builder.first_bullet.unwrap_or('-'),
        fence: builder.first_fence.unwrap_or('`'),
        ordered_delim: builder.first_delim.unwrap_or('.'),
        setext: builder.first_setext.unwrap_or(false),
    };

    let mut document = Document::from_blocks(builder.blocks);
    document.styles = builder.styles;
    let origin = Origin {
        prefix,
        groups,
        conventions,
        hints: builder.hints,
        document_fingerprint: fingerprint_document(&document),
    };
    Ok((document, origin, builder.warnings))
}

fn line_offset(source: &str, line: usize) -> usize {
    if line <= 1 {
        return 0;
    }
    let mut breaks = source.match_indices('\n');
    breaks
        .nth(line - 2)
        .map_or(source.len(), |(index, _)| index + 1)
}

struct Builder<'b> {
    blocks: Vec<Block>,
    styles: StyleSheet,
    next_id: u64,
    next_group: u64,
    warnings: Vec<String>,
    /// Where relative image targets are resolved from (`None` when the source has no folder,
    /// so no image is loaded).
    base_dir: Option<&'b Path>,
    hints: Hints,
    first_setext: Option<bool>,
    first_bullet: Option<char>,
    first_delim: Option<char>,
    first_fence: Option<char>,
    code_style: StyleId,
    raw_style: StyleId,
    rule_style: StyleId,
}

impl<'b> Builder<'b> {
    fn new(base_dir: Option<&'b Path>) -> Self {
        let mut styles = StyleSheet::default();
        let code_style = add_style(
            &mut styles,
            "Markdown Code",
            CharFormat {
                family: Some(Arc::from("Courier New")),
                size_pt: Some(10.0),
                ..CharFormat::default()
            },
            ParaFormat {
                space_before_pt: Some(0.0),
                space_after_pt: Some(6.0),
                ..ParaFormat::default()
            },
        );
        let raw_style = add_style(
            &mut styles,
            "Markdown Raw",
            CharFormat {
                colour: Some([90, 90, 90, 255]),
                ..CharFormat::default()
            },
            ParaFormat {
                space_after_pt: Some(6.0),
                ..ParaFormat::default()
            },
        );
        let rule_style = add_style(
            &mut styles,
            "Markdown Rule",
            CharFormat::default(),
            ParaFormat {
                space_before_pt: Some(2.0),
                space_after_pt: Some(10.0),
                borders: Some(Borders {
                    sides: BorderSides {
                        bottom: true,
                        ..BorderSides::NONE
                    },
                    width_pt: 0.75,
                    colour: [150, 150, 150, 255],
                    space_pt: 1.0,
                }),
                ..ParaFormat::default()
            },
        );
        Self {
            blocks: Vec::new(),
            styles,
            next_id: 1,
            next_group: 1,
            warnings: Vec::new(),
            base_dir,
            hints: Hints::default(),
            first_setext: None,
            first_bullet: None,
            first_delim: None,
            first_fence: None,
            code_style,
            raw_style,
            rule_style,
        }
    }

    fn alloc(&mut self) -> BlockId {
        let id = BlockId(self.next_id);
        self.next_id += 1;
        id
    }

    fn warn(&mut self, message: impl Into<String>) {
        if self.warnings.len() < 100 {
            self.warnings.push(message.into());
        }
    }

    fn paragraph(&mut self, text: String, runs: Vec<Run>, mut props: ParaProps) -> Paragraph {
        if props.format.space_after_pt.is_none() {
            props.format.space_after_pt = Some(6.0);
        }
        Paragraph::with_runs(self.alloc(), text, runs).with_props(props)
    }

    fn raw_paragraph(&mut self, text: &str) -> Paragraph {
        let props = ParaProps {
            style: self.raw_style,
            ..ParaProps::default()
        };
        self.paragraph(text.to_owned(), Vec::new(), props)
    }

    fn build_block<'a>(&mut self, node: &'a AstNode<'a>, quote_depth: u8) -> Vec<Block> {
        let value = node.data().value.clone();
        match value {
            NodeValue::Paragraph => {
                let props = body_props(quote_depth);
                vec![Block::Paragraph(self.inline_paragraph(node, props, None))]
            }
            NodeValue::Heading(heading) => {
                self.first_setext.get_or_insert(heading.setext);
                let level = heading.level.clamp(1, 9);
                let style = match level {
                    1 => StyleId::HEADING_1,
                    2 => StyleId::HEADING_2,
                    _ => StyleId::HEADING_3,
                };
                let props = ParaProps {
                    style,
                    outline_level: Some(level),
                    ..ParaProps::default()
                };
                vec![Block::Paragraph(self.inline_paragraph(node, props, None))]
            }
            NodeValue::ThematicBreak => {
                let props = ParaProps {
                    style: self.rule_style,
                    ..ParaProps::default()
                };
                let rule = self.paragraph(String::new(), Vec::new(), props);
                vec![Block::Paragraph(rule)]
            }
            NodeValue::BlockQuote | NodeValue::MultilineBlockQuote(_) => node
                .children()
                .flat_map(|child| self.build_block(child, quote_depth.saturating_add(1)))
                .collect(),
            NodeValue::List(list) => self.build_list(node, &list, 0, quote_depth, None),
            NodeValue::Item(_) | NodeValue::TaskItem(_) => {
                let list = NodeList {
                    bullet_char: b'-',
                    ..NodeList::default()
                };
                self.build_list(node, &list, 0, quote_depth, None)
            }
            NodeValue::Table(_) => vec![Block::Table(self.build_table(node))],
            NodeValue::CodeBlock(code) => {
                let first_fence = *self.first_fence.get_or_insert(code.fence_char as char);
                self.warn("a code block is shown as a single paragraph; its original fences are kept until it is edited");
                let text = one_line(&code.literal);
                let props = ParaProps {
                    style: self.code_style,
                    ..ParaProps::default()
                };
                let paragraph = self.paragraph(text.clone(), Vec::new(), props);
                let (fence_char, fence_len) = if code.fenced {
                    (code.fence_char as char, code.fence_length.max(3))
                } else {
                    (first_fence, 3)
                };
                self.hints.code.insert(
                    paragraph.id,
                    CodeMeta {
                        fence_char,
                        fence_len,
                        info: code.info,
                        literal: code.literal,
                        shown: text,
                    },
                );
                vec![Block::Paragraph(paragraph)]
            }
            NodeValue::HtmlBlock(html) => {
                vec![Block::Paragraph(
                    self.raw_paragraph(&one_line(&html.literal)),
                )]
            }
            NodeValue::FrontMatter(front) => {
                vec![Block::Paragraph(self.raw_paragraph(&one_line(&front)))]
            }
            NodeValue::FootnoteDefinition(footnote) => {
                let mut out = Vec::new();
                let mut prefix = Some(format!("[^{}]: ", footnote.name));
                for child in node.children() {
                    for mut block in self.build_block(child, quote_depth) {
                        if let (Some(prefix), Block::Paragraph(paragraph)) =
                            (prefix.take(), &mut block)
                        {
                            paragraph.insert_text(0, &prefix);
                        }
                        out.push(block);
                    }
                }
                if out.is_empty() {
                    out.push(Block::Paragraph(
                        self.raw_paragraph(&format!("[^{}]:", footnote.name)),
                    ));
                }
                out
            }
            _ => {
                self.warn("an unsupported Markdown block is kept as raw text");
                vec![Block::Paragraph(self.raw_paragraph(""))]
            }
        }
    }

    fn inline_paragraph<'a>(
        &mut self,
        node: &'a AstNode<'a>,
        props: ParaProps,
        prefix: Option<&str>,
    ) -> Paragraph {
        let mut text = TextBuf::default();
        if let Some(prefix) = prefix {
            text.push(prefix, &CharFormat::default());
        }
        self.inline_text(node, &CharFormat::default(), &mut text);
        self.finish(text, props)
    }

    /// Builds the paragraph for read inline content: text, runs, images, and the links
    /// remembered for writing an edited paragraph back.
    fn finish(&mut self, buffer: TextBuf, props: ParaProps) -> Paragraph {
        let TextBuf {
            text,
            runs,
            images,
            links,
        } = buffer;
        let mut paragraph = self.paragraph(text, runs, props);
        if !images.is_empty() {
            paragraph.set_images(images);
        }
        if !links.is_empty() {
            paragraph.set_links(links);
        }
        paragraph
    }

    fn build_list<'a>(
        &mut self,
        node: &'a AstNode<'a>,
        list: &NodeList,
        level: u8,
        quote_depth: u8,
        group: Option<u64>,
    ) -> Vec<Block> {
        let group = group.unwrap_or_else(|| {
            let group = self.next_group;
            self.next_group += 1;
            group
        });
        let level = level.min(MAX_LIST_LEVEL);
        let style = if list.list_type == ListType::Ordered {
            self.first_delim.get_or_insert(match list.delimiter {
                ListDelimType::Paren => ')',
                ListDelimType::Period => '.',
            });
            self.hints
                .list_starts
                .entry((group, level))
                .or_insert(list.start);
            ListStyle::Numbered
        } else {
            self.first_bullet.get_or_insert(list.bullet_char as char);
            ListStyle::Bullet
        };
        let item = ListItem {
            style,
            level,
            group,
        };
        let mut out = Vec::new();

        // `build_block` can be called on an Item when it appears outside a List; in that case
        // treat the item as a one-item list.
        let children: Vec<&AstNode> = if matches!(node.data().value, NodeValue::List(_)) {
            node.children().collect()
        } else {
            vec![node]
        };

        for item_node in children {
            // The tick box goes in front of the item's first paragraph.
            let mut prefix = match &item_node.data().value {
                NodeValue::TaskItem(task) => Some(tick_box(task)),
                _ => None,
            };
            let mut made = false;
            for child in item_node.children() {
                match &child.data().value {
                    NodeValue::Paragraph => {
                        let props = ParaProps {
                            list: Some(item),
                            ..body_props(quote_depth)
                        };
                        let paragraph = self.inline_paragraph(child, props, prefix.take());
                        out.push(Block::Paragraph(paragraph));
                        made = true;
                    }
                    NodeValue::List(nested) => {
                        out.extend(self.build_list(
                            child,
                            nested,
                            level + 1,
                            quote_depth,
                            Some(group),
                        ));
                    }
                    NodeValue::TaskItem(task) => {
                        let props = ParaProps {
                            list: Some(item),
                            ..ParaProps::default()
                        };
                        let paragraph = self.inline_paragraph(child, props, Some(tick_box(task)));
                        out.push(Block::Paragraph(paragraph));
                        made = true;
                    }
                    NodeValue::BlockQuote | NodeValue::MultilineBlockQuote(_) => {
                        out.extend(self.build_block(child, quote_depth.saturating_add(1)));
                    }
                    _ => out.extend(self.build_block(child, quote_depth)),
                }
            }
            if !made {
                // An empty item still needs a paragraph so it can be edited.
                let props = ParaProps {
                    list: Some(item),
                    ..ParaProps::default()
                };
                let text = prefix.unwrap_or_default().to_owned();
                out.push(Block::Paragraph(self.paragraph(text, Vec::new(), props)));
            }
        }
        out
    }

    fn build_table<'a>(&mut self, node: &'a AstNode<'a>) -> Table {
        let (alignments, columns) = match &node.data().value {
            NodeValue::Table(table) => (table.alignments.clone(), table.num_columns.max(1)),
            _ => (Vec::new(), 1),
        };
        let width = 468.0 / columns as f32;
        let widths = vec![width.max(36.0); columns];
        let mut rows = Vec::new();
        let mut header_rows = 0u8;
        for child in node.children() {
            let NodeValue::TableRow(header) = child.data().value else {
                continue;
            };
            if header && rows.len() == usize::from(header_rows) {
                header_rows = header_rows.saturating_add(1);
            }
            let mut cells = Vec::new();
            for (index, cell) in child.children().enumerate() {
                let align = match alignments.get(index) {
                    Some(TableAlignment::Center) => Some(Align::Centre),
                    Some(TableAlignment::Right) => Some(Align::End),
                    Some(TableAlignment::Left) => Some(Align::Start),
                    Some(TableAlignment::None) | None => None,
                };
                let props = ParaProps {
                    format: ParaFormat {
                        align,
                        ..ParaFormat::default()
                    },
                    ..ParaProps::default()
                };
                cells.push(TableCell::new(self.inline_paragraph(cell, props, None)));
            }
            rows.push(self.table_row(cells, columns));
        }
        if rows.is_empty() {
            rows.push(self.table_row(Vec::new(), columns));
        }
        Table {
            style: None,
            id: self.alloc(),
            widths_pt: widths,
            rows,
            header_rows: header_rows.min(1),
            borders: TableBorders::default(),
        }
    }

    /// A row of `cells`, filled up with empty ones to `columns`.
    fn table_row(&mut self, mut cells: Vec<TableCell>, columns: usize) -> TableRow {
        for _ in cells.len()..columns {
            let paragraph = self.paragraph(String::new(), Vec::new(), ParaProps::default());
            cells.push(TableCell::new(paragraph));
        }
        TableRow {
            cells,
            min_height_pt: 0.0,
            keep_together: true,
        }
    }

    /// Maps inline Markdown to text and direct character formatting. An image that can be loaded
    /// becomes an anchored image. One that cannot is flattened to its alt text with a warning.
    /// A link is shown as its text, and its address is remembered for writing the paragraph back.
    /// The inline HTML that `write.rs` emits for underline, superscript, subscript and colour is
    /// read back as that formatting. Other raw HTML stays text.
    fn inline_text<'a>(&mut self, node: &'a AstNode<'a>, format: &CharFormat, out: &mut TextBuf) {
        // Open HTML tags, innermost last. `current` is always `format` with the stack applied.
        let mut stack: Vec<HtmlKind> = Vec::new();
        let mut current = format.clone();
        for child in node.children() {
            let value = child.data().value.clone();
            match value {
                NodeValue::Text(text) => out.push(&text, &current),
                NodeValue::SoftBreak | NodeValue::LineBreak => out.push(" ", &current),
                NodeValue::Code(code) => {
                    let code_format = CharFormat {
                        family: Some(Arc::from("Courier New")),
                        ..current.clone()
                    };
                    out.push(&code.literal, &code_format);
                }
                NodeValue::Strong => {
                    let bold = current.overlay(&CharFormat::bold());
                    self.inline_text(child, &bold, out);
                }
                NodeValue::Emph => {
                    let italic = CharFormat {
                        italic: Some(true),
                        ..current.clone()
                    };
                    self.inline_text(child, &italic, out);
                }
                NodeValue::Strikethrough => {
                    let strike = CharFormat {
                        strikethrough: Some(true),
                        ..current.clone()
                    };
                    self.inline_text(child, &strike, out);
                }
                NodeValue::Link(link) => {
                    let images_before = out.images.len();
                    let start = out.text.len();
                    self.inline_text(child, &current, out);
                    let end = out.text.len();
                    if end > start {
                        out.links
                            .push(Link::new(start..end, &link.url).with_title(&link.title));
                    }
                    // A link around an image alone adds no text, so it has no `Link`; keep
                    // the address on the image instead, by its target.
                    for image in &out.images[images_before..] {
                        if !image.name.is_empty() {
                            self.hints
                                .image_links
                                .entry(image.name.clone())
                                .or_insert_with(|| link.url.clone());
                        }
                    }
                }
                NodeValue::Image(link) => {
                    let Some(base_dir) = self.base_dir else {
                        self.warn("an image was flattened to its alt text");
                        self.inline_text(child, &current, out);
                        continue;
                    };
                    match load_image(base_dir, &link.url) {
                        Ok(media) => {
                            let mut alt = String::new();
                            plain_text(child, &mut alt);
                            let mut image =
                                InlineImage::fitted(out.text.len(), media, IMAGE_READING_WIDTH_PT);
                            image.alt = alt;
                            image.name = link.url.clone();
                            out.images.push(image);
                            if !link.title.is_empty() {
                                self.hints
                                    .image_titles
                                    .entry(link.url.clone())
                                    .or_insert_with(|| link.title.clone());
                            }
                        }
                        Err(reason) => {
                            let shown: String = link.url.chars().take(80).collect();
                            self.warn(format!(
                                "the image \"{shown}\" was not loaded ({reason}); its alt text is shown instead"
                            ));
                            self.inline_text(child, &current, out);
                        }
                    }
                }
                NodeValue::HtmlInline(html) => match html_tag(&html) {
                    Some((false, kind)) => {
                        stack.push(kind);
                        current = apply_html(format, &stack);
                    }
                    Some((true, kind)) => {
                        if let Some(position) = stack
                            .iter()
                            .rposition(|open| discriminant(open) == discriminant(&kind))
                        {
                            stack.truncate(position);
                            current = apply_html(format, &stack);
                        } else {
                            // A closing tag with nothing open is not formatting: show it.
                            out.push(&html, &current);
                        }
                    }
                    None => out.push(&html, &current),
                },
                NodeValue::FootnoteReference(reference) => {
                    out.push(&format!("[^{}]", reference.name), &current);
                }
                NodeValue::Math(math) => out.push(&math.literal, &current),
                _ => self.inline_text(child, &current, out),
            }
        }
    }
}

/// The style and indent of a paragraph `quote_depth` block quotes deep.
fn body_props(quote_depth: u8) -> ParaProps {
    if quote_depth == 0 {
        return ParaProps::default();
    }
    ParaProps {
        style: StyleId::QUOTE,
        format: ParaFormat {
            indent_left_pt: Some(36.0 + f32::from(quote_depth - 1) * 18.0),
            ..ParaFormat::default()
        },
        ..ParaProps::default()
    }
}

fn tick_box(task: &NodeTaskItem) -> &'static str {
    if task.symbol.is_some() {
        "[x] "
    } else {
        "[ ] "
    }
}

/// A block's text as one line, which is how a paragraph shows it.
fn one_line(text: &str) -> String {
    text.replace(['\n', '\r'], " ").trim().to_owned()
}

fn add_style(styles: &mut StyleSheet, name: &str, char: CharFormat, para: ParaFormat) -> StyleId {
    styles.paragraph.push(ParagraphStyle {
        name: name.to_owned(),
        base: Some(StyleId::BODY),
        char,
        para,
        next: Some(StyleId::BODY),
        outline_level: None,
    });
    StyleId(styles.paragraph.len() as u32 - 1)
}

#[derive(Default)]
struct TextBuf {
    text: String,
    runs: Vec<Run>,
    images: Vec<InlineImage>,
    links: Vec<Link>,
}

impl TextBuf {
    fn push(&mut self, text: &str, format: &CharFormat) {
        if text.is_empty() {
            return;
        }
        let start = self.text.len();
        self.text.push_str(text);
        self.runs.push(Run {
            range: start..self.text.len(),
            format: format.clone(),
        });
    }
}

/// True for a target that is a URL rather than a file path (`https:`, `data:`, `file:`,
/// `//host/..`). A single letter before the colon is a Windows drive, not a scheme.
fn is_remote_target(target: &str) -> bool {
    if target.starts_with("//") {
        return true;
    }
    let Some((scheme, _)) = target.split_once(':') else {
        return false;
    };
    scheme.len() >= 2
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// Loads the image a Markdown target names. Never touches the network: a URL is refused.
fn load_image(base_dir: &Path, target: &str) -> Result<Arc<Media>, String> {
    if target.trim().is_empty() {
        return Err("it has no target".to_owned());
    }
    if is_remote_target(target) {
        return Err("remote images are not downloaded".to_owned());
    }
    let decoded = percent_decode(target);
    // Joining an absolute path gives that path.
    let path = [target, &decoded]
        .into_iter()
        .map(|candidate| base_dir.join(candidate))
        .find(|path| path.is_file())
        .ok_or("the file was not found")?;
    let unreadable = |error| format!("the file could not be read ({error})");
    if std::fs::metadata(&path).map_err(unreadable)?.len() > MAX_IMAGE_BYTES {
        return Err("the file is larger than 32 MiB".to_owned());
    }
    let bytes = std::fs::read(&path).map_err(unreadable)?;
    media_from_bytes(bytes).map_err(|error| error.to_string())
}

/// The plain text inside an inline node (an image's alt text).
fn plain_text<'a>(node: &'a AstNode<'a>, out: &mut String) {
    for child in node.children() {
        match &child.data().value {
            NodeValue::Text(text) => out.push_str(text),
            NodeValue::Code(code) => out.push_str(&code.literal),
            NodeValue::SoftBreak | NodeValue::LineBreak => out.push(' '),
            _ => plain_text(child, out),
        }
    }
}

/// Inline HTML that Markdown has no syntax for, read back as formatting. Anything else
/// written as raw HTML is still shown as text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HtmlKind {
    Underline,
    Superscript,
    Subscript,
    /// The colour from `<span style="color:#rrggbb">`.
    Colour([u8; 4]),
}

/// Reads `<u>`, `<sup>`, `<sub>`, `<span style="color:#rrggbb">` and their closing tags.
/// `true` marks a closing tag, which carries no attributes.
fn html_tag(literal: &str) -> Option<(bool, HtmlKind)> {
    let tag = literal.trim();
    let (closing, rest) = match tag.strip_prefix("</") {
        Some(rest) => (true, rest),
        None => (false, tag.strip_prefix('<')?),
    };
    let rest = rest.strip_suffix('>')?.trim();
    let name = rest.split_whitespace().next().unwrap_or("");
    let kind = match name.to_ascii_lowercase().as_str() {
        "u" => HtmlKind::Underline,
        "sup" => HtmlKind::Superscript,
        "sub" => HtmlKind::Subscript,
        // `</span>` has no attributes: the stack decides which colour it closes.
        "span" if closing => HtmlKind::Colour([0, 0, 0, 255]),
        "span" => HtmlKind::Colour(style_colour(rest)?),
        _ => return None,
    };
    Some((closing, kind))
}

/// The colour in a `style` attribute (`color:#rrggbb` or `color: #rgb`), or `None` when the
/// span is there for something else. A named colour is left as raw HTML rather than guessed.
fn style_colour(attributes: &str) -> Option<[u8; 4]> {
    let lower = attributes.to_ascii_lowercase();
    let start = lower.find("color")?;
    let rest = attributes.get(start + "color".len()..)?;
    let rest = rest.trim_start().strip_prefix(':')?;
    let value: String = rest
        .trim_start()
        .chars()
        .take_while(|character| *character == '#' || character.is_ascii_hexdigit())
        .collect();
    let hex = value.trim_start_matches('#');
    if hex.len() != 3 {
        return colour::parse(hex);
    }
    let mut rgba = [255; 4];
    for (channel, digit) in rgba.iter_mut().zip(hex.chars()) {
        *channel = digit.to_digit(16)? as u8 * 17;
    }
    Some(rgba)
}

/// The formatting in force with `stack` applied on top of `base`.
fn apply_html(base: &CharFormat, stack: &[HtmlKind]) -> CharFormat {
    let mut format = base.clone();
    for kind in stack {
        match kind {
            HtmlKind::Underline => format.underline = Some(true),
            HtmlKind::Superscript => format.vertical = Some(VerticalAlign::Superscript),
            HtmlKind::Subscript => format.vertical = Some(VerticalAlign::Subscript),
            HtmlKind::Colour(colour) => format.colour = Some(*colour),
        }
    }
    format
}

fn detect_emphasis(source: &str) -> char {
    // Bold is the better witness: a lone `*` or `_` need not be a marker.
    let (star, under) = match (source.find("**"), source.find("__")) {
        (None, None) => (source.find('*'), source.find('_')),
        found => found,
    };
    if under.is_some_and(|under| star.is_none_or(|star| under < star)) {
        '_'
    } else {
        '*'
    }
}
