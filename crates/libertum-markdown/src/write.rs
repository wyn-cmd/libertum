//! Serialising the model as Markdown, and the fingerprints that decide which blocks are
//! still untouched.

use std::borrow::Borrow;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use libertum_model::{
    Align, Block, CharFormat, Document, InlineImage, Link, ListStyle, Media, Paragraph, Table,
    TableCell, VerticalAlign,
};

use crate::parse::{CodeMeta, Conventions, Hints};
use crate::{MarkdownAsset, folder_of};

/// A hash of the model content of a group of blocks, including every paragraph version.
///
/// Image bytes are hashed through their cached hash rather than formatted, so a large image
/// costs nothing here.
pub(crate) fn fingerprint_blocks<B: Borrow<Block>>(blocks: &[B]) -> u64 {
    let mut hasher = DefaultHasher::new();
    for block in blocks {
        let mut block = block.borrow().clone();
        let mut digests: Vec<(usize, u64, u32, u32, String, String)> = Vec::new();
        match &mut block {
            Block::Paragraph(paragraph) => strip_images(paragraph, &mut digests),
            Block::Table(table) => {
                let cells = table.rows.iter_mut().flat_map(|row| &mut row.cells);
                for paragraph in cells.flat_map(|cell| &mut cell.paragraphs) {
                    strip_images(paragraph, &mut digests);
                }
            }
        }
        format!("{block:?}").hash(&mut hasher);
        digests.hash(&mut hasher);
    }
    hasher.finish()
}

fn strip_images(
    paragraph: &mut Paragraph,
    digests: &mut Vec<(usize, u64, u32, u32, String, String)>,
) {
    if paragraph.images().is_empty() {
        return;
    }
    for image in paragraph.images() {
        digests.push((
            image.offset,
            image.media.hash(),
            image.width_pt.to_bits(),
            image.height_pt.to_bits(),
            image.alt.clone(),
            image.name.clone(),
        ));
    }
    paragraph.set_images(Vec::new());
}

pub(crate) fn fingerprint_document(document: &Document) -> u64 {
    let blocks: Vec<&Block> = document.body().iter().collect();
    fingerprint_blocks(&blocks)
}

/// Collects what writing needs to put beside the Markdown text: image files for images that
/// have no file of their own yet, and warnings about things that could not be written.
pub(crate) struct Sink {
    stem: Option<String>,
    dir: Option<PathBuf>,
    counter: u32,
    names: HashMap<u64, String>,
    pub assets: Vec<MarkdownAsset>,
    pub warnings: Vec<String>,
}

impl Sink {
    /// `document_path` is where the Markdown will be written, if known. Without it an image
    /// that has no file name cannot be saved.
    pub fn new(document_path: Option<&Path>) -> Self {
        let stem = document_path
            .and_then(|path| path.file_stem())
            .map(|stem| stem.to_string_lossy().into_owned());
        Self {
            stem,
            dir: document_path.map(|path| folder_of(path).to_path_buf()),
            counter: 0,
            names: HashMap::new(),
            assets: Vec::new(),
            warnings: Vec::new(),
        }
    }

    fn warn(&mut self, message: &str) {
        if self.warnings.len() < 100 && !self.warnings.iter().any(|seen| seen == message) {
            self.warnings.push(message.to_owned());
        }
    }

    /// The file name an unnamed image is saved under, `<stem>-image-<n>.<ext>`, picking the
    /// next free `n`. A file already there with the same bytes (the previous save) is reused,
    /// one with different bytes is never overwritten.
    fn image_file(&mut self, media: &Media) -> Option<String> {
        let stem = self.stem.clone()?;
        if let Some(name) = self.names.get(&media.hash()) {
            return Some(name.clone());
        }
        for _ in 0..10_000 {
            self.counter += 1;
            let name = format!(
                "{stem}-image-{}.{}",
                self.counter,
                media.format().extension()
            );
            let existing = self.dir.as_ref().map(|dir| std::fs::read(dir.join(&name)));
            match existing {
                Some(Ok(bytes)) if bytes != media.bytes() => continue,
                Some(Ok(_)) => {}
                _ => self.assets.push(MarkdownAsset {
                    file_name: name.clone(),
                    bytes: media.bytes().to_vec(),
                }),
            }
            self.names.insert(media.hash(), name.clone());
            return Some(name);
        }
        None
    }
}

/// Serialises a whole document.
pub(crate) fn serialise_document(
    document: &Document,
    hints: &Hints,
    conventions: Conventions,
    sink: &mut Sink,
) -> String {
    let blocks: Vec<&Block> = document.body().iter().collect();
    serialise_blocks(document, &blocks, hints, conventions, sink)
}

/// Serialises `blocks`, which is the whole document or one imported top-level block.
pub(crate) fn serialise_blocks(
    document: &Document,
    blocks: &[&Block],
    hints: &Hints,
    conventions: Conventions,
    sink: &mut Sink,
) -> String {
    let mut writer = Writer {
        document,
        hints,
        conventions,
        sink,
    };
    let mut out = String::new();
    let mut index = 0usize;
    while index < blocks.len() {
        match blocks[index] {
            Block::Paragraph(paragraph) if paragraph.props.list.is_some() => {
                let list = |p: &Paragraph| p.props.list.map(|item| (item.group, item.style));
                let run: Vec<&Paragraph> = blocks[index..]
                    .iter()
                    .map_while(|block| block.as_paragraph())
                    .take_while(|next| list(next) == list(paragraph))
                    .collect();
                out.push_str(&writer.list(&run));
                index += run.len();
            }
            Block::Paragraph(paragraph) => {
                out.push_str(&writer.paragraph(paragraph));
                index += 1;
            }
            Block::Table(table) => {
                out.push_str(&writer.table(table));
                index += 1;
            }
        }
    }
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

struct Writer<'a> {
    document: &'a Document,
    hints: &'a Hints,
    conventions: Conventions,
    sink: &'a mut Sink,
}

impl Writer<'_> {
    fn style_name(&self, paragraph: &Paragraph) -> &str {
        self.document
            .styles
            .get(paragraph.props.style)
            .map_or("", |style| &style.name)
    }

    fn paragraph(&mut self, paragraph: &Paragraph) -> String {
        let style = self.style_name(paragraph).to_owned();
        if style == "Markdown Code" {
            return self.code_block(paragraph);
        }
        if style == "Markdown Rule" {
            return "---\n\n".to_owned();
        }
        if style == "Markdown Raw" {
            return format!("{}\n\n", paragraph.text());
        }
        if style == "Quote" {
            let prefix = "> ".repeat(quote_depth(paragraph));
            return format!("{prefix}{}\n\n", self.inline(paragraph));
        }
        if let Some(level) = paragraph.props.outline_level {
            let text = self.inline(paragraph);
            let level = level.clamp(1, 6);
            if self.conventions.setext && level <= 2 && !text.is_empty() {
                let underline = if level == 1 { '=' } else { '-' };
                let count = text.chars().count().max(3);
                return format!("{text}\n{}\n\n", underline.to_string().repeat(count));
            }
            return format!("{} {text}\n\n", "#".repeat(usize::from(level)));
        }
        let text = self.inline(paragraph);
        if text.is_empty() {
            return "\n".to_owned();
        }
        format!("{text}\n\n")
    }

    /// A code block. A block that came from a file is written with its own fence, info string
    /// and line breaks: the model shows it as one paragraph, so an edit is mapped back onto
    /// the original lines (the unchanged start and end keep their line breaks).
    fn code_block(&self, paragraph: &Paragraph) -> String {
        let text = paragraph.text();
        let (content, fence_char, wanted, info) = match self.hints.code.get(&paragraph.id) {
            Some(meta) => (
                reflow_code(meta, text),
                meta.fence_char,
                meta.fence_len,
                meta.info.as_str(),
            ),
            None => (text.to_owned(), self.conventions.fence, 3, ""),
        };
        let length = wanted.max(longest_run(&content, fence_char) + 1).max(3);
        let fence = fence_char.to_string().repeat(length);
        let mut out = format!("{fence}{info}\n{content}");
        if !content.is_empty() && !content.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&fence);
        out.push_str("\n\n");
        out
    }

    /// The paragraph's text with its character formatting, links and images as Markdown.
    fn inline(&mut self, paragraph: &Paragraph) -> String {
        let text = paragraph.text();
        let length = text.len();
        let links = paragraph.links();
        let images = paragraph.images();

        let runs = paragraph.runs().iter().map(|run| &run.range);
        let ranges = runs.chain(links.iter().map(|link| &link.range));
        let mut cuts: Vec<usize> = vec![0, length];
        cuts.extend(ranges.flat_map(|range| [range.start, range.end]));
        cuts.extend(images.iter().map(|image| image.offset));
        for cut in &mut cuts {
            *cut = length.min(*cut);
        }
        cuts.retain(|cut| text.is_char_boundary(*cut));
        cuts.sort_unstable();
        cuts.dedup();

        let mut out = String::with_capacity(length + 8);
        let mut next_image = 0usize;
        let mut open: Option<&Link> = None;
        let mut skip_until = 0usize;
        for (index, &position) in cuts.iter().enumerate() {
            if let Some(link) = open
                && link.range.end <= position
            {
                out.push_str(&link_close(link));
                open = None;
            }
            while next_image < images.len() && images[next_image].offset.min(length) <= position {
                out.push_str(&self.image(&images[next_image], open.is_none()));
                next_image += 1;
            }
            if open.is_none()
                && position >= skip_until
                && let Some(link) = links
                    .iter()
                    .find(|link| link.range.start == position && link.range.end > link.range.start)
            {
                let end = link.range.end.min(length);
                let inside_image = images
                    .iter()
                    .any(|image| image.offset > position && image.offset < end);
                if text.get(position..end) == Some(link.url.as_str()) && !inside_image {
                    // A link whose text is its address was an autolink: write it as one.
                    out.push_str(&format!("<{}>", link.url));
                    skip_until = end;
                } else {
                    out.push('[');
                    open = Some(link);
                }
            }
            if let Some(&end) = cuts.get(index + 1)
                && end > position
                && position >= skip_until
            {
                let format = paragraph
                    .runs()
                    .iter()
                    .find(|run| run.range.start <= position && position < run.range.end)
                    .map(|run| run.format.clone())
                    .unwrap_or_default();
                out.push_str(&mark_text(&text[position..end], &format, self.conventions));
            }
        }
        if let Some(link) = open {
            out.push_str(&link_close(link));
        }
        out
    }

    /// `wrap_link` is false while a link's own brackets are open around this position (an
    /// image inside a link is not given a second link).
    fn image(&mut self, image: &InlineImage, wrap_link: bool) -> String {
        // A linked video has no Markdown form of its own: a link to it.
        if let Some(link) = image.link()
            && link.kind != libertum_model::MediaKind::Image
        {
            let label = if image.alt.is_empty() {
                link.url.clone()
            } else {
                image.alt.clone()
            };
            return format!("[{}]({})", escape_alt(&label), destination(&link.url));
        }
        let name = if image.name.trim().is_empty() {
            match self.sink.image_file(&image.media) {
                Some(name) => name,
                None => {
                    self.sink.warn(
                        "an image without a file name was not saved because the document has no path to save it beside; its alt text was written instead",
                    );
                    return escape_text(&image.alt);
                }
            }
        } else {
            image.name.clone()
        };
        let mut out = format!("![{}]({}", escape_alt(&image.alt), destination(&name));
        if let Some(title) = self.hints.image_titles.get(&image.name) {
            out.push_str(&format!(" \"{}\"", escape_title(title)));
        }
        out.push(')');
        if wrap_link && let Some(url) = self.hints.image_links.get(&image.name) {
            out = format!("[{}]({})", out, destination(url));
        }
        out
    }

    fn list(&mut self, paragraphs: &[&Paragraph]) -> String {
        let mut out = String::new();
        let mut counters = [0usize; 9];
        for paragraph in paragraphs {
            let Some(item) = paragraph.props.list else {
                continue;
            };
            let level = usize::from(item.level.min(8));
            counters[level] = counters[level].saturating_add(1);
            counters[level + 1..].fill(0);
            let indent = "    ".repeat(level);
            let marker = match item.style {
                ListStyle::Bullet => self.conventions.bullet.to_string(),
                _ => {
                    let start = self
                        .hints
                        .list_starts
                        .get(&(item.group, item.level.min(8)))
                        .copied()
                        .unwrap_or(1);
                    format!(
                        "{}{}",
                        start.saturating_add(counters[level] - 1),
                        self.conventions.ordered_delim
                    )
                }
            };
            out.push_str(&format!("{indent}{marker} {}\n", self.inline(paragraph)));
        }
        out.push('\n');
        out
    }

    fn cell_text(&mut self, cell: &TableCell) -> String {
        if cell.merged_into_above {
            return String::new();
        }
        let parts: Vec<String> = cell.paragraphs.iter().map(|p| self.inline(p)).collect();
        parts
            .join(" ")
            .replace('|', "\\|")
            .replace(['\n', '\r'], " ")
    }

    /// One row as grid columns: a cell that spans several columns is followed by empty ones.
    fn row_texts(&mut self, cells: &[TableCell]) -> Vec<String> {
        let mut out = Vec::new();
        for cell in cells {
            out.push(self.cell_text(cell));
            out.extend((1..cell.col_span).map(|_| String::new()));
        }
        out
    }

    fn table(&mut self, table: &Table) -> String {
        let columns = table.widths_pt.len().max(1);
        let row_line = |cells: &[String]| {
            let cell = |index| cells.get(index).map_or("", String::as_str);
            let cells: Vec<&str> = (0..columns).map(cell).collect();
            format!("| {} |\n", cells.join(" | "))
        };

        let header_row = table.rows.first().filter(|_| table.header_rows > 0);
        let header_cells = header_row.map_or(Vec::new(), |row| self.row_texts(&row.cells));
        let mut out = row_line(&header_cells);

        let aligns = column_aligns(table);
        out.push('|');
        for index in 0..columns {
            out.push_str(match aligns.get(index).copied().flatten() {
                Some(Align::Centre) => " :---: |",
                Some(Align::End) => " ---: |",
                Some(Align::Start) => " :--- |",
                _ => " --- |",
            });
        }
        out.push('\n');

        for row in table.rows.iter().skip(usize::from(table.header_rows)) {
            let cells = self.row_texts(&row.cells);
            out.push_str(&row_line(&cells));
        }
        out.push('\n');
        out
    }
}

/// The alignment of each grid column, read from the first row, where Markdown keeps it.
pub(crate) fn column_aligns(table: &Table) -> Vec<Option<Align>> {
    let mut aligns = Vec::new();
    for cell in table.rows.first().map_or(&[][..], |row| &row.cells) {
        let first = cell.paragraphs.first();
        aligns.push(first.and_then(|paragraph| paragraph.props.format.align));
        aligns.extend((1..cell.col_span).map(|_| None));
    }
    aligns
}

/// How deeply a quote paragraph is nested, from its left indent (36 pt, then 18 pt more per
/// level. See the importer).
fn quote_depth(paragraph: &Paragraph) -> usize {
    match paragraph.props.format.indent_left_pt {
        Some(indent) if indent.is_finite() => {
            (((indent - 36.0) / 18.0).round().max(0.0) as usize + 1).min(6)
        }
        _ => 1,
    }
}

/// Bytes that two texts, read from the same end, have in common before they differ.
fn common_length(a: impl Iterator<Item = char>, b: impl Iterator<Item = char>) -> usize {
    a.zip(b)
        .take_while(|(x, y)| x == y)
        .map(|(x, _)| x.len_utf8())
        .sum()
}

fn longest_run(text: &str, character: char) -> usize {
    text.split(|c| c != character)
        .map(|run| run.chars().count())
        .max()
        .unwrap_or(0)
}

/// Maps the edited one-line text of a code block back onto the original lines. The text the
/// model holds is the code with its line breaks turned into spaces. Whatever is unchanged at
/// the start and end of it keeps its original line breaks and indentation, and only the
/// changed stretch in the middle loses its line breaks.
fn reflow_code(meta: &CodeMeta, now: &str) -> String {
    if now == meta.shown {
        return meta.literal.clone();
    }
    let shown = meta.shown.as_str();
    let prefix = common_length(shown.chars(), now.chars());
    let suffix = common_length(shown[prefix..].chars().rev(), now[prefix..].chars().rev());
    // `shown` is `literal` with each line break replaced by a space (same byte length) and
    // trimmed, so it starts `lead` bytes into the literal.
    let spaced = meta.literal.replace(['\n', '\r'], " ");
    let lead = spaced.len() - spaced.trim_start().len();
    let Some(head) = meta.literal.get(..lead + prefix) else {
        return now.to_owned();
    };
    let Some(tail) = meta.literal.get(lead + shown.len() - suffix..) else {
        return now.to_owned();
    };
    format!("{head}{}{tail}", &now[prefix..now.len() - suffix])
}

fn link_close(link: &Link) -> String {
    let title = if link.title.is_empty() {
        String::new()
    } else {
        format!(" \"{}\"", escape_title(&link.title))
    };
    format!("]({}{title})", destination(&link.url))
}

/// A link or image destination, in angle brackets when it holds anything that would end a
/// bare destination.
fn destination(target: &str) -> String {
    let ends_early = |c: char| c.is_whitespace() || matches!(c, '(' | ')' | '<' | '>');
    if !target.is_empty() && !target.contains(ends_early) {
        return target.to_owned();
    }
    let inner = target
        .replace('<', "%3C")
        .replace('>', "%3E")
        .replace(['\n', '\r'], "");
    format!("<{inner}>")
}

pub(crate) fn is_monospace(family: &str) -> bool {
    let family = family.to_ascii_lowercase();
    family.contains("courier") || family.contains("mono")
}

fn mark_text(text: &str, format: &CharFormat, conventions: Conventions) -> String {
    if text.is_empty() {
        return String::new();
    }
    let mut out = if format.family.as_deref().is_some_and(is_monospace) {
        if text.contains("``") {
            format!("``` {text} ```")
        } else if text.contains('`') {
            format!("`` {text} ``")
        } else {
            format!("`{text}`")
        }
    } else {
        escape_text(text)
    };
    if format.strikethrough == Some(true) {
        out = format!("~~{out}~~");
    }
    if format.italic == Some(true) {
        out = format!("{}{out}{}", conventions.emphasis, conventions.emphasis);
    }
    if format.weight.is_some_and(|weight| weight >= 600) {
        out = format!("**{out}**");
    }
    // Markdown has no syntax for these three, so they are written as inline HTML, which the
    // reader turns back into formatting (parse.rs `html_tag`).
    if format.underline == Some(true) {
        out = format!("<u>{out}</u>");
    }
    match format.vertical {
        Some(VerticalAlign::Superscript) => out = format!("<sup>{out}</sup>"),
        Some(VerticalAlign::Subscript) => out = format!("<sub>{out}</sub>"),
        _ => {}
    }
    if let Some([red, green, blue, _alpha]) = format.colour {
        out = format!(r#"<span style="color:#{red:02x}{green:02x}{blue:02x}">{out}</span>"#);
    }
    out
}

/// Puts a backslash before each of `markers`. Line breaks become spaces.
fn escape(text: &str, markers: &str) -> String {
    let mut out = String::with_capacity(text.len() + 4);
    for character in text.chars() {
        if markers.contains(character) {
            out.push('\\');
        }
        out.push(match character {
            '\n' | '\r' => ' ',
            other => other,
        });
    }
    out
}

fn escape_text(text: &str) -> String {
    let escaped = escape(text, r"\`*_[]<");
    // These mark a heading, a list or a quote, but only at the start.
    if text.starts_with(['#', '-', '+', '>']) {
        return format!("\\{escaped}");
    }
    escaped
}

/// An image title goes inside the link's double quotes.
fn escape_title(title: &str) -> String {
    escape(title, r#"\""#)
}

/// Alt text goes between `![` and `]`: brackets, backslashes and the inline markers that would
/// change how the text reads back are escaped, and line breaks become spaces.
fn escape_alt(alt: &str) -> String {
    escape(alt, r"\`*_[]<!")
}

#[cfg(test)]
mod tests {
    use super::*;
    use libertum_model::{BlockId, ParaProps};

    #[test]
    fn escapes_inline_markers() {
        let text = mark_text(
            "a * b _ c [d] `e`",
            &CharFormat::default(),
            Conventions::default(),
        );
        assert_eq!(text, "a \\* b \\_ c \\[d\\] \\`e\\`");
    }

    #[test]
    fn code_spans_choose_a_safe_delimiter() {
        assert_eq!(
            mark_text(
                "x",
                &CharFormat {
                    family: Some("Courier New".into()),
                    ..CharFormat::default()
                },
                Conventions::default()
            ),
            "`x`"
        );
        assert_eq!(
            mark_text(
                "a`b",
                &CharFormat {
                    family: Some("Courier New".into()),
                    ..CharFormat::default()
                },
                Conventions::default()
            ),
            "`` a`b ``"
        );
    }

    #[test]
    fn emphasis_wraps_a_code_span() {
        let format = CharFormat {
            family: Some("Courier New".into()),
            italic: Some(true),
            ..CharFormat::bold()
        };
        assert_eq!(mark_text("x", &format, Conventions::default()), "***`x`***");
    }

    #[test]
    fn alt_text_escapes_brackets_and_markers() {
        assert_eq!(escape_alt("a [b] *c*\nd"), "a \\[b\\] \\*c\\* d");
    }

    #[test]
    fn destinations_with_spaces_use_angle_brackets() {
        assert_eq!(destination("pics/cat.png"), "pics/cat.png");
        assert_eq!(destination("my pics/cat (1).png"), "<my pics/cat (1).png>");
    }

    #[test]
    fn code_reflow_keeps_the_unchanged_lines() {
        let meta = CodeMeta {
            fence_char: '`',
            fence_len: 3,
            info: String::new(),
            literal: "fn a() {\n    one();\n    two();\n}\n".to_owned(),
            shown: "fn a() {     one();     two(); }".to_owned(),
        };
        assert_eq!(
            reflow_code(&meta, "fn a() {     one();     three(); }"),
            "fn a() {\n    one();\n    three();\n}\n"
        );
        assert_eq!(reflow_code(&meta, &meta.shown), meta.literal);
    }

    #[test]
    fn serialises_headings_and_paragraphs() {
        let paragraph =
            Paragraph::with_runs(BlockId(1), "Heading", Vec::new()).with_props(ParaProps {
                outline_level: Some(2),
                ..ParaProps::default()
            });
        let block = Block::Paragraph(paragraph);
        let document = Document::from_blocks(vec![block]);
        let text = serialise_document(
            &document,
            &Hints::default(),
            Conventions::default(),
            &mut Sink::new(None),
        );
        assert!(text.starts_with("## Heading"), "{text}");
    }
}
