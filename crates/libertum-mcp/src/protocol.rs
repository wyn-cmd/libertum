//! The questions the MCP server can ask the application, and the answers it gets back.
//!
//! These are plain data. The server never sees the editor or the document model: the
//! application implements [`crate::Host`] and answers from its own thread, so a request
//! costs nothing until a client actually asks for something.

use serde::Serialize;

/// A position in the document: a paragraph (counted from 0) and a UTF-8 byte offset into
/// that paragraph's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Position {
    pub paragraph: usize,
    pub offset: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DocumentInfo {
    /// Stable for as long as the document stays open.
    pub id: u64,
    pub title: String,
    pub path: Option<String>,
    pub format: String,
    pub paragraphs: usize,
    pub dirty: bool,
    /// The document the writer is looking at.
    pub active: bool,
}

/// A run of whole paragraphs.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TextSlice {
    pub document: u64,
    pub start_paragraph: usize,
    pub paragraphs: Vec<String>,
    pub total_paragraphs: usize,
    /// More paragraphs follow the ones returned (the request or a size limit stopped here).
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Heading {
    pub paragraph: usize,
    pub level: u8,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StyleInfo {
    pub id: String,
    pub name: String,
    /// The style this one inherits from, if any.
    pub base: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SelectionInfo {
    pub document: u64,
    pub anchor: Position,
    pub head: Position,
    pub is_empty: bool,
    /// The selected text, cut at a size limit (see `truncated`).
    pub text: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SearchMatch {
    pub paragraph: usize,
    pub offset: usize,
    /// The paragraph's text around the match, for orientation.
    pub context: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SearchResults {
    pub document: u64,
    pub matches: Vec<SearchMatch>,
    /// There were more matches than `limit`.
    pub truncated: bool,
}

/// Who is asking, as the client announced itself when it connected. The name is the client's own
/// claim, not proof of identity: the bearer token is what keeps strangers out.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct ClientInfo {
    pub name: String,
    pub version: String,
}

impl ClientInfo {
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            version: version.into(),
        }
    }

    /// For a client that sent no usable name.
    pub fn unknown() -> Self {
        Self::new("unknown client", "")
    }
}

/// Superscript, subscript or neither.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Vertical {
    Normal,
    Superscript,
    Subscript,
}

/// Character formatting an edit lays over a range. `None` leaves a property as it is.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FormatPatch {
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub strikethrough: Option<bool>,
    pub font_family: Option<String>,
    pub font_size_pt: Option<f32>,
    /// Text colour, red green blue.
    pub colour: Option<[u8; 3]>,
    /// `Some(None)` removes a highlight.
    pub highlight: Option<Option<[u8; 3]>>,
    pub vertical: Option<Vertical>,
    pub letter_spacing_pt: Option<f32>,
}

impl FormatPatch {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Paragraph alignment as a writer names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParaAlign {
    Left,
    Centre,
    Right,
    Justify,
}

/// Paragraph formatting an edit lays over whole paragraphs. `None` leaves a property alone.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParaPatch {
    pub align: Option<ParaAlign>,
    pub indent_left_pt: Option<f32>,
    pub indent_right_pt: Option<f32>,
    /// Extra indent of the first line; negative hangs it.
    pub first_line_indent_pt: Option<f32>,
    pub space_before_pt: Option<f32>,
    pub space_after_pt: Option<f32>,
    /// A multiple of the font's line height (1.0 single, 1.5, 2.0 double).
    pub line_spacing: Option<f32>,
    pub keep_with_next: Option<bool>,
    pub keep_together: Option<bool>,
    pub page_break_before: Option<bool>,
}

impl ParaPatch {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// The kind of list a paragraph belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListKind {
    /// Not a list item.
    None,
    Bullet,
    /// 1. a. i.
    Numbered,
    /// A. a. i.
    Lettered,
    /// I. A. 1. a. (outline)
    Outline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HfPart {
    Header,
    Footer,
}

/// Which pages a header or footer is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HfWhich {
    /// Ordinary pages.
    Default,
    /// The section's first page.
    First,
    /// Even pages.
    Even,
}

/// What an edit changes in a header or footer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HeaderFooterPatch {
    /// `{page}` and `{pages}` in the text are the page number and the page count.
    pub text: Option<String>,
    pub align: Option<ParaAlign>,
    /// Show or hide the section's header (or footer) on ordinary pages.
    pub enabled: Option<bool>,
    /// Give the first page its own header and footer.
    pub different_first: Option<bool>,
    /// Give even pages their own header and footer.
    pub different_even_odd: Option<bool>,
}

impl HeaderFooterPatch {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Paper {
    A4,
    Letter,
    A5,
    Legal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Orient {
    Portrait,
    Landscape,
}

/// What an edit changes about the page: paper, orientation and margins.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PagePatch {
    pub paper: Option<Paper>,
    pub orientation: Option<Orient>,
    pub margin_top_pt: Option<f32>,
    pub margin_right_pt: Option<f32>,
    pub margin_bottom_pt: Option<f32>,
    pub margin_left_pt: Option<f32>,
}

impl PagePatch {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// What the server asks. `document: None` means the active document.
#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    ListDocuments,
    ReadText {
        document: Option<u64>,
        start_paragraph: usize,
        count: usize,
    },
    Outline {
        document: Option<u64>,
    },
    Styles {
        document: Option<u64>,
    },
    Selection {
        document: Option<u64>,
    },
    Search {
        document: Option<u64>,
        query: String,
        case_sensitive: bool,
        limit: usize,
    },
    /// Replace `start..end` with `text`; an empty `text` deletes, an empty range inserts.
    ReplaceRange {
        document: Option<u64>,
        start: Position,
        end: Position,
        text: String,
    },
    FormatRange {
        document: Option<u64>,
        start: Position,
        end: Position,
        format: FormatPatch,
    },
    /// `style` is a style's id or its name (see `get_styles`).
    SetParagraphStyle {
        document: Option<u64>,
        paragraph: usize,
        style: String,
    },
    /// Paragraph formatting over `first_paragraph..=last_paragraph`.
    FormatParagraphs {
        document: Option<u64>,
        first_paragraph: usize,
        last_paragraph: usize,
        patch: ParaPatch,
    },
    /// Make `first_paragraph..=last_paragraph` a list of `list`, or take them out of lists.
    SetList {
        document: Option<u64>,
        first_paragraph: usize,
        last_paragraph: usize,
        list: ListKind,
    },
    /// Change one section's header or footer.
    SetHeaderFooter {
        document: Option<u64>,
        section: usize,
        part: HfPart,
        which: HfWhich,
        patch: HeaderFooterPatch,
    },
    SetPageSetup {
        document: Option<u64>,
        patch: PagePatch,
    },
    /// Make the text from `start` to `end` (one paragraph) a link; an empty `url` removes it.
    SetLink {
        document: Option<u64>,
        start: Position,
        end: Position,
        url: String,
    },
    /// How paragraphs are formatted: style, alignment, list, spacing and each run's formatting.
    GetFormat {
        document: Option<u64>,
        start_paragraph: usize,
        count: usize,
    },
    /// The page setup and each section's headers and footers.
    GetPageLayout {
        document: Option<u64>,
    },
}

impl Request {
    /// Whether this changes a document (so it needs the Allow edits switch and approval).
    pub fn is_edit(&self) -> bool {
        matches!(
            self,
            Self::ReplaceRange { .. }
                | Self::FormatRange { .. }
                | Self::SetParagraphStyle { .. }
                | Self::FormatParagraphs { .. }
                | Self::SetList { .. }
                | Self::SetHeaderFooter { .. }
                | Self::SetPageSetup { .. }
                | Self::SetLink { .. }
        )
    }

    /// The document the request names (`None` means the active one, or no document at all).
    pub fn document(&self) -> Option<u64> {
        match self {
            Self::ListDocuments => None,
            Self::ReadText { document, .. }
            | Self::Outline { document }
            | Self::Styles { document }
            | Self::Selection { document }
            | Self::Search { document, .. }
            | Self::ReplaceRange { document, .. }
            | Self::FormatRange { document, .. }
            | Self::SetParagraphStyle { document, .. }
            | Self::FormatParagraphs { document, .. }
            | Self::SetList { document, .. }
            | Self::SetHeaderFooter { document, .. }
            | Self::SetPageSetup { document, .. }
            | Self::SetLink { document, .. }
            | Self::GetFormat { document, .. }
            | Self::GetPageLayout { document } => *document,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Documents(Vec<DocumentInfo>),
    Text(TextSlice),
    Outline {
        document: u64,
        headings: Vec<Heading>,
    },
    Styles {
        document: u64,
        styles: Vec<StyleInfo>,
    },
    Selection(SelectionInfo),
    Search(SearchResults),
    /// Formatting or layout details, already shaped as JSON by the application.
    Details(serde_json::Value),
    /// An edit was made (as one undo step).
    Edited {
        document: u64,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HostError {
    #[error("no document is open")]
    NoDocument,
    #[error("no open document has id {0}")]
    UnknownDocument(u64),
    /// The application did not answer: it is busy, closing, or MCP was switched off.
    #[error("Libertum did not answer: {0}")]
    Unavailable(String),
    /// The writer has not switched on Allow edits.
    #[error(
        "editing through MCP is switched off. Ask the writer to turn on Allow edits in Settings"
    )]
    EditsDisabled,
    /// The writer refused this edit (or this client).
    #[error("the writer did not allow this edit")]
    Denied,
    #[error("{0}")]
    Other(String),
}

pub type HostResult = Result<Reply, HostError>;
