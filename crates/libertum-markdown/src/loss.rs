//! The "what will be lost" report: formatting a document holds that Markdown cannot express,
//! so saving as Markdown would drop it.
//!
//! The report is checked against what `write.rs` really emits. It counts only things that are
//! *set* (direct formatting, a paragraph style, a non-default section setting), never inherited
//! defaults, and what the Markdown importer itself sets (the 6 pt gap after a paragraph, a
//! quote's indent, a table column's alignment) is not counted, so a document opened from
//! Markdown and not edited reports nothing.
//!
//! Not reported, because it is not formatting Markdown has a place for either way: space
//! before and after paragraphs, the keep-together and widow settings, hyphenation, section
//! names, and the distance of headers from the page edge.

use std::collections::BTreeMap;
use std::fmt;

use libertum_model::{
    Align, Block, CharFormat, Document, HfKind, InlineImage, Ligatures, ListStyle, PageSetup,
    Paragraph, StyleId, Table, TableBorders, VerticalAlign,
};

use crate::parse::IMAGE_READING_WIDTH_PT;
use crate::write::{column_aligns, is_monospace};

/// One kind of formatting a Markdown save drops. The variants are stable. Match on them to
/// pick wording or an icon, or use the [`Display`](fmt::Display) text as it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum LossKind {
    /// Font families other than a monospace one (which becomes a code span). Counted per run.
    FontFamily,
    /// Text sizes. Per run.
    FontSize,
    /// Weights other than regular and bold (600 and over is written as bold). Per run.
    FontWeight,
    /// Text colour. Per run: written as an inline `span`, so only an alpha channel (or a run
    /// inside a code block or raw HTML) is a loss.
    TextColour,
    /// Highlighting. Per run.
    Highlight,
    /// Underlining. Per run: written as `<u>`, so only a run inside a code block or raw HTML
    /// is a loss.
    Underline,
    /// Superscript and subscript. Per run: written as `<sup>`/`<sub>`, so only a run inside a
    /// code block or raw HTML is a loss.
    SuperSubscript,
    /// Letter spacing. Per run.
    LetterSpacing,
    /// Ligature settings. Per run.
    Ligatures,
    /// Bold, italic or strikethrough on text inside a code block, a raw HTML block or a
    /// rule, which Markdown writes as it is. Per run.
    Emphasis,
    /// Alignment other than start (Markdown keeps only table column alignment). Per
    /// paragraph.
    Alignment,
    /// Left, right or first-line indents (a quote's indent is written as `>`). Per paragraph.
    Indent,
    /// Line spacing. Per paragraph.
    LineSpacing,
    /// Paragraph borders. Per paragraph.
    ParagraphBorders,
    /// Tab stops. Per paragraph.
    TabStops,
    /// Paragraph styles Markdown has no name for (anything but body, headings and quotes).
    /// Per paragraph.
    ParagraphStyle,
    /// Lettered and outline list numbering, written as 1. 2. 3. Per list paragraph.
    ListStyle,
    /// A page break before a paragraph.
    PageBreak,
    /// A section break.
    SectionBreak,
    /// Paper size, orientation or margins that differ from the default. Per section.
    PageSetup,
    /// More than one text column. Per section.
    Columns,
    /// Headers and footers. Per header or footer text.
    HeadersFooters,
    /// Page numbers shown in the margin, restarted or hidden on the first page. Per section.
    PageNumbers,
    /// Footnotes and endnotes. Per note.
    Footnotes,
    /// Bookmarks. Per bookmark.
    Bookmarks,
    /// Cross-references: the text stays, the live reference does not. Per reference.
    CrossReferences,
    /// Ruby (readings over text). Per ruby: the base text stays, the reading does not.
    Ruby,
    /// Displayed image size (Markdown has no size). Per image.
    ImageSize,
    /// Merged table cells (spans across columns or rows). Per cell.
    TableSpans,
    /// Table cell shading. Per cell.
    TableFills,
    /// A named table style. Per table.
    TableStyle,
    /// Table borders other than the default. Per table.
    TableBorders,
    /// Column widths that differ from one another. Per table.
    TableColumnWidths,
    /// Minimum row heights. Per row.
    TableRowHeights,
    /// A cell with more than one paragraph (written joined on one line). Per cell.
    TableMultiParagraph,
    /// A second or later header row (only the first stays a header). Per table.
    TableHeaderRows,
}

impl LossKind {
    /// A short British-English noun phrase for the kind.
    pub fn label(self) -> &'static str {
        match self {
            LossKind::FontFamily => "Font changes",
            LossKind::FontSize => "Text sizes",
            LossKind::FontWeight => "Font weights other than regular and bold",
            LossKind::TextColour => "Text colour",
            LossKind::Highlight => "Highlighting",
            LossKind::Underline => "Underlining",
            LossKind::SuperSubscript => "Superscript and subscript",
            LossKind::LetterSpacing => "Letter spacing",
            LossKind::Ligatures => "Ligature settings",
            LossKind::Emphasis => "Bold, italic and strikethrough inside code blocks",
            LossKind::Alignment => "Paragraph alignment",
            LossKind::Indent => "Indents",
            LossKind::LineSpacing => "Line spacing",
            LossKind::ParagraphBorders => "Paragraph borders",
            LossKind::TabStops => "Tab stops",
            LossKind::ParagraphStyle => {
                "Paragraph styles other than body text, headings and quotes"
            }
            LossKind::ListStyle => "Lettered and outline list numbering (written as 1, 2, 3)",
            LossKind::PageBreak => "Page breaks",
            LossKind::SectionBreak => "Section breaks",
            LossKind::PageSetup => "Paper size, orientation and margins",
            LossKind::Columns => "Text columns",
            LossKind::HeadersFooters => "Headers and footers",
            LossKind::PageNumbers => "Page number settings",
            LossKind::Footnotes => "Footnotes and endnotes",
            LossKind::Bookmarks => "Bookmarks",
            LossKind::CrossReferences => "Cross-references (the text stays, the link does not)",
            LossKind::Ruby => "Ruby readings (the text stays, the reading does not)",
            LossKind::ImageSize => "Image sizes",
            LossKind::TableSpans => "Merged table cells",
            LossKind::TableFills => "Table cell shading",
            LossKind::TableStyle => "Table styles",
            LossKind::TableBorders => "Table borders",
            LossKind::TableColumnWidths => "Table column widths",
            LossKind::TableRowHeights => "Table row heights",
            LossKind::TableMultiParagraph => {
                "Table cells with more than one paragraph (joined into one line)"
            }
            LossKind::TableHeaderRows => "Extra table header rows (only the first stays a header)",
        }
    }
}

impl fmt::Display for LossKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Something a Markdown save would drop, and how many times it occurs. What is counted (a
/// run, a paragraph, a cell, a table, a section) is stated on each [`LossKind`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Loss {
    pub kind: LossKind,
    pub count: usize,
}

impl fmt::Display for Loss {
    /// For example `Text colour: 3 places`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let places = if self.count == 1 { "place" } else { "places" };
        write!(f, "{}: {} {places}", self.kind, self.count)
    }
}

/// Lists the formatting in `document` that saving it as Markdown would drop, in the order of
/// [`LossKind`]. Empty when nothing would be lost. Pure: it reads the document only.
pub fn loss_report(document: &Document) -> Vec<Loss> {
    let mut losses = Losses::default();
    for block in document.body().iter() {
        match block {
            Block::Paragraph(paragraph) => {
                scan_paragraph(document, paragraph, Place::Body, &mut losses);
            }
            Block::Table(table) => scan_table(document, table, &mut losses),
        }
    }

    for section in &document.sections {
        losses.add_if(LossKind::PageSetup, section.page != PageSetup::default());
        losses.add_if(LossKind::Columns, section.columns > 1);
        for kind in [HfKind::Header, HfKind::Footer] {
            let texts = section.header_footer(kind).non_empty().count();
            losses.add(LossKind::HeadersFooters, texts);
        }
        let numbered = section.page_numbers.is_some()
            || section.first_page_number.is_some()
            || section.hide_first_page;
        losses.add_if(LossKind::PageNumbers, numbered);
    }

    losses
        .0
        .into_iter()
        .map(|(kind, count)| Loss { kind, count })
        .collect()
}

/// The losses counted so far.
#[derive(Default)]
struct Losses(BTreeMap<LossKind, usize>);

impl Losses {
    fn add(&mut self, kind: LossKind, n: usize) {
        if n > 0 {
            *self.0.entry(kind).or_default() += n;
        }
    }

    /// Counts one `kind` when `lost`.
    fn add_if(&mut self, kind: LossKind, lost: bool) {
        self.add(kind, usize::from(lost));
    }
}

/// Where a paragraph sits, which decides what Markdown can say about it.
#[derive(Clone, Copy)]
enum Place {
    Body,
    /// A table cell. The column's alignment as the first row gives it.
    Cell(Option<Align>),
}

fn scan_table(document: &Document, table: &Table, losses: &mut Losses) {
    losses.add_if(LossKind::TableStyle, table.style.is_some());
    losses.add_if(
        LossKind::TableBorders,
        table.borders != TableBorders::default(),
    );
    losses.add_if(LossKind::TableHeaderRows, table.header_rows > 1);
    let widths = &table.widths_pt;
    let uneven = widths.iter().any(|width| (width - widths[0]).abs() > 0.5);
    losses.add_if(LossKind::TableColumnWidths, uneven);

    let column_aligns = column_aligns(table);
    for row in &table.rows {
        losses.add_if(LossKind::TableRowHeights, row.min_height_pt > 0.0);
        let mut column = 0usize;
        for cell in &row.cells {
            let spans = cell.col_span > 1 || cell.merged_into_above;
            losses.add_if(LossKind::TableSpans, spans);
            losses.add_if(LossKind::TableFills, cell.fill.is_some());
            losses.add_if(LossKind::TableMultiParagraph, cell.paragraphs.len() > 1);
            let align = column_aligns.get(column).copied().flatten();
            for paragraph in &cell.paragraphs {
                scan_paragraph(document, paragraph, Place::Cell(align), losses);
            }
            column += usize::from(cell.col_span.max(1));
        }
    }
}

fn scan_paragraph(document: &Document, paragraph: &Paragraph, place: Place, losses: &mut Losses) {
    let props = &paragraph.props;
    let style = document.styles.get(props.style);
    let style_name = style.map_or("", |style| &style.name);
    let plain = matches!(
        style_name,
        "Markdown Code" | "Markdown Raw" | "Markdown Rule"
    );

    // Character formatting, per run and kind.
    for run in paragraph.runs() {
        scan_char(&run.format, plain, losses);
    }

    // Paragraph formatting.
    let format = &props.format;
    let kept = matches!(place, Place::Cell(column) if column == format.align);
    let moved = match format.align {
        None | Some(Align::Start) => false,
        Some(Align::Centre | Align::End) => !kept,
        Some(Align::Justify) => true,
    };
    losses.add_if(LossKind::Alignment, moved);
    let quote = style_name == "Quote";
    let nonzero = |value: Option<f32>| value.is_some_and(|v| v != 0.0);
    let indented = (!quote && nonzero(format.indent_left_pt))
        || nonzero(format.indent_right_pt)
        || nonzero(format.indent_first_pt);
    losses.add_if(LossKind::Indent, indented);
    losses.add_if(LossKind::LineSpacing, format.line_spacing.is_some());
    let bordered = format.borders.is_some_and(|borders| borders.sides.any());
    losses.add_if(LossKind::ParagraphBorders, bordered);
    let tab_stops = format.tab_stops.is_some_and(|stops| !stops.is_empty());
    losses.add_if(LossKind::TabStops, tab_stops);
    losses.add_if(LossKind::PageBreak, props.page_break_before);
    losses.add_if(LossKind::SectionBreak, props.section_start);

    if matches!(place, Place::Body) {
        let lettered = props
            .list
            .is_some_and(|item| matches!(item.style, ListStyle::Lettered | ListStyle::Harvard));
        losses.add_if(LossKind::ListStyle, lettered);
        let expressible = props.style == StyleId::BODY
            || props.outline_level.is_some()
            || props.list.is_some()
            || quote
            || plain;
        losses.add_if(LossKind::ParagraphStyle, !expressible);
    }

    losses.add(LossKind::Footnotes, paragraph.notes().len());
    losses.add(LossKind::Bookmarks, paragraph.bookmarks().len());
    losses.add(LossKind::CrossReferences, paragraph.cross_refs().len());
    losses.add(LossKind::Ruby, paragraph.ruby().len());
    let images = paragraph.images().iter();
    let resized = images.filter(|image| image_size_differs(image)).count();
    losses.add(LossKind::ImageSize, resized);
}

/// Markdown has no image size, so an image comes back at its natural size fitted to the
/// reading width. A size that is already that is not a loss.
fn image_size_differs(image: &InlineImage) -> bool {
    let fitted = InlineImage::fitted(0, image.media.clone(), IMAGE_READING_WIDTH_PT);
    (image.width_pt - fitted.width_pt).abs() > 0.5
        || (image.height_pt - fitted.height_pt).abs() > 0.5
}

fn scan_char(format: &CharFormat, plain: bool, losses: &mut Losses) {
    if plain {
        // Inside a code block, raw text or rule the runs are not written at all.
        let emphasis = format.weight.is_some_and(|w| w >= 600)
            || format.italic == Some(true)
            || format.strikethrough == Some(true);
        losses.add_if(LossKind::Emphasis, emphasis);
    } else {
        let family = format.family.as_deref();
        losses.add_if(
            LossKind::FontFamily,
            family.is_some_and(|family| !is_monospace(family)),
        );
        let weight = format.weight.is_some_and(|w| w < 600 && w != 400);
        losses.add_if(LossKind::FontWeight, weight);
    }
    losses.add_if(LossKind::FontSize, format.size_pt.is_some());
    // Underline, superscript/subscript and colour are written as inline HTML in an edited
    // block, so they survive a save from the editor. Only a block written as it is (a code
    // block or raw HTML) loses them, and only an alpha channel has no CSS colour to carry it.
    losses.add_if(LossKind::Underline, plain && format.underline == Some(true));
    let colour = format
        .colour
        .is_some_and(|colour| plain || colour[3] != 255);
    losses.add_if(LossKind::TextColour, colour);
    let highlight = matches!(format.highlight, Some(Some(_)));
    losses.add_if(LossKind::Highlight, highlight);
    let raised = matches!(
        format.vertical,
        Some(VerticalAlign::Superscript | VerticalAlign::Subscript)
    );
    losses.add_if(LossKind::SuperSubscript, plain && raised);
    let spacing = format.letter_spacing_pt.is_some_and(|pt| pt != 0.0);
    losses.add_if(LossKind::LetterSpacing, spacing);
    let ligatures = matches!(format.ligatures, Some(Ligatures::None | Ligatures::All));
    losses.add_if(LossKind::Ligatures, ligatures);
}
