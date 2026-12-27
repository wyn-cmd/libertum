//! The document tree, its block list and its typed errors (PLAN §4.1).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use thiserror::Error;

use crate::format::{CharFormat, StyleId, StyleSheet};
use crate::header_footer::{HeadersFooters, HfKind};
use crate::media::Media;
use crate::ops::Operation;
use crate::page::PageSetup;
use crate::paragraph::{Block, BlockId, ParaProps, Paragraph, Run, count_words};
use crate::table::{MIN_TABLE_COLUMN_PT, Table, TableBorders, TableCell, TableRow, all_eq};

/// Errors from applying an operation. Nothing in this crate panics on bad input.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ModelError {
    #[error("block {0:?} does not exist")]
    BlockNotFound(BlockId),
    #[error("the image {hash:016x} is missing from the file")]
    MissingMedia { hash: u64 },
    #[error("block {0:?} is not a paragraph")]
    NotParagraph(BlockId),
    #[error("block {0:?} is not a table")]
    NotTable(BlockId),
    #[error("offset {offset} is not a character boundary in block {block:?}")]
    NotCharBoundary { block: BlockId, offset: usize },
    #[error("range {start}..{end} is invalid in block {block:?} (length {len})")]
    RangeOutOfBounds {
        block: BlockId,
        start: usize,
        end: usize,
        len: usize,
    },
    #[error("block index {index} is out of range (length {len})")]
    IndexOutOfBounds { index: usize, len: usize },
    #[error("block id {0:?} is already in use")]
    DuplicateBlockId(BlockId),
    #[error("section {index} does not exist ({len} sections)")]
    SectionNotFound { index: usize, len: usize },
    #[error("paragraph style {0:?} does not exist")]
    StyleNotFound(StyleId),
}

/// A map keyed by block id. Ids are numbers the document hands out itself, so one
/// multiplication spreads them well enough. The default hasher guards against chosen keys.
type IdMap<V> = HashMap<BlockId, V, std::hash::BuildHasherDefault<IdHasher>>;

#[derive(Clone, Copy, Debug, Default)]
struct IdHasher(u64);

impl std::hash::Hasher for IdHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_u64(u64::from(byte));
        }
    }

    fn write_u64(&mut self, id: u64) {
        let mixed = (self.0 ^ id).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        self.0 = mixed ^ (mixed >> 32);
    }
}

/// Ordered top-level blocks with O(1) id lookup.
///
/// The `Vec` is fine up to roughly 20k blocks (PLAN §4.1). The `HashMap` keeps a text edit's
/// block lookup O(1) so the keystroke path is never O(document). Structural edits rebuild the
/// index, which is O(n) but only on split/merge/insert/remove.
#[derive(Clone, Debug, Default, PartialEq, serde::Deserialize)]
#[serde(from = "Vec<Block>")]
pub struct BlockList {
    // Shared between copies of the document, so the copy a save or a snapshot takes costs no
    // text: a block is copied when it is next edited. The pointer also keeps moves cheap.
    blocks: Vec<Arc<Block>>,
    #[serde(skip)]
    positions: IdMap<usize>,
    /// Set while a [`Document`] batch runs: `positions` is then a hint that lookups check, and
    /// is rebuilt once at the end instead of after every block that comes or goes.
    #[serde(skip)]
    loose: bool,
}

impl From<Vec<Block>> for BlockList {
    fn from(blocks: Vec<Block>) -> Self {
        Self::from_blocks(blocks)
    }
}

impl serde::Serialize for BlockList {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.iter())
    }
}

impl BlockList {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_blocks(blocks: Vec<Block>) -> Self {
        let mut list = Self {
            blocks: blocks.into_iter().map(Arc::new).collect(),
            ..Self::default()
        };
        list.rebuild_positions();
        list
    }

    pub fn len(&self) -> usize {
        self.blocks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    pub fn get(&self, id: BlockId) -> Option<&Block> {
        self.index_of(id).map(|i| &*self.blocks[i])
    }

    pub fn get_mut(&mut self, id: BlockId) -> Option<&mut Block> {
        let i = self.index_of(id)?;
        self.at_mut(i)
    }

    pub fn at(&self, index: usize) -> Option<&Block> {
        self.blocks.get(index).map(|b| &**b)
    }

    pub fn at_mut(&mut self, index: usize) -> Option<&mut Block> {
        self.blocks.get_mut(index).map(Arc::make_mut)
    }

    pub fn index_of(&self, id: BlockId) -> Option<usize> {
        let hint = *self.positions.get(&id)?;
        if self.blocks.get(hint).is_some_and(|b| b.id() == id) {
            return Some(hint);
        }
        self.blocks.iter().position(|b| b.id() == id)
    }

    pub fn id_at(&self, index: usize) -> Option<BlockId> {
        self.blocks.get(index).map(|b| b.id())
    }

    pub fn iter(&self) -> impl Iterator<Item = &Block> {
        self.blocks.iter().map(|b| &**b)
    }

    pub fn ids(&self) -> impl Iterator<Item = BlockId> + '_ {
        self.blocks.iter().map(|b| b.id())
    }

    pub fn insert(&mut self, index: usize, block: Block) {
        let index = index.min(self.blocks.len());
        if self.loose {
            self.positions.insert(block.id(), index);
        }
        self.blocks.insert(index, Arc::new(block));
        if !self.loose {
            self.rebuild_positions();
        }
    }

    pub fn push(&mut self, block: Block) {
        self.insert(self.blocks.len(), block);
    }

    pub fn remove(&mut self, index: usize) -> Option<Block> {
        if index >= self.blocks.len() {
            return None;
        }
        let block = self.blocks.remove(index);
        if self.loose {
            self.positions.remove(&block.id());
        } else {
            self.rebuild_positions();
        }
        Some(Arc::unwrap_or_clone(block))
    }

    fn rebuild_positions(&mut self) {
        self.positions.clear();
        self.positions
            .extend(self.blocks.iter().enumerate().map(|(i, b)| (b.id(), i)));
    }
}

/// Which edge of the page the number sits on.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum PageNumberVertical {
    #[default]
    Top,
    Bottom,
}

/// Where along that edge the number sits.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum PageNumberHorizontal {
    Left,
    #[default]
    Centre,
    Right,
}

/// Where a paragraph lives in the document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParaLocation {
    /// Index of the top-level block.
    pub block: usize,
    /// The cell path when the paragraph is inside a table.
    pub table: Option<TableCellLocation>,
    /// Position in the flat paragraph order (cell paragraphs included).
    pub index: usize,
}

/// A paragraph's place inside a table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableCellLocation {
    pub table: BlockId,
    pub row: usize,
    pub cell: usize,
    pub paragraph: usize,
}

/// A page number's place on the page, and whether alternate pages mirror it (book style:
/// outside edge on the first page and every odd page after it).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(default)]
pub struct PageNumberPos {
    pub vertical: PageNumberVertical,
    pub horizontal: PageNumberHorizontal,
    /// Mirror left/right on every second page: the chosen side on pages 1, 3, 5..., the other
    /// side on pages 2, 4, 6...
    pub mirror: bool,
}

impl PageNumberPos {
    /// Header, right-aligned (manuscript convention).
    pub const TOP_RIGHT: Self = Self {
        vertical: PageNumberVertical::Top,
        horizontal: PageNumberHorizontal::Right,
        mirror: false,
    };
    /// Footer, centred (book convention).
    pub const BOTTOM_CENTRE: Self = Self {
        vertical: PageNumberVertical::Bottom,
        horizontal: PageNumberHorizontal::Centre,
        mirror: false,
    };
}

/// Page numbering for the whole document: whether numbers are drawn, where, and where the
/// count begins. It lives on the document rather than on a section, so the controls apply to
/// every page. `None` on the document means "use the first section's settings", which keeps
/// files imported before this existed showing their numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct PageNumbering {
    /// Draw a number in each page's margin.
    pub show: bool,
    pub position: PageNumberPos,
    /// Do not draw a number on page 1.
    pub hide_first_page: bool,
    /// Physical page (1-based) where numbering begins. Pages before it carry no number.
    pub start_page: u32,
    /// Number written on the start page. Later pages count up from it.
    pub start_at: u32,
}

impl Default for PageNumbering {
    fn default() -> Self {
        Self {
            show: false,
            position: PageNumberPos::BOTTOM_CENTRE,
            hide_first_page: false,
            start_page: 1,
            start_at: 1,
        }
    }
}

impl PageNumbering {
    /// The settings an imported or older document's first section carries.
    pub fn from_sections(sections: &[Section]) -> Self {
        let Some(first) = sections.first() else {
            return Self::default();
        };
        let default = Self::default();
        Self {
            show: first.page_numbers.is_some(),
            position: first.page_numbers.unwrap_or(default.position),
            hide_first_page: first.hide_first_page,
            start_at: first.first_page_number.unwrap_or(default.start_at),
            ..default
        }
    }

    /// Clamps the page and number to sensible values (a hand-edited or imported file may
    /// hold anything).
    pub fn clamped(mut self) -> Self {
        self.start_page = self.start_page.max(1);
        self.start_at = self.start_at.min(1_000_000);
        self
    }

    /// The number drawn on physical page `page` (1-based), and whether it is drawn at all.
    pub fn number_on(&self, page: u32) -> (u32, bool) {
        let page = page.max(1);
        if page < self.start_page {
            (page, false)
        } else {
            (self.start_at.saturating_add(page - self.start_page), true)
        }
    }
}

/// A section of the document. Section 0 starts at the first paragraph. Section `n` starts at
/// the `n`-th paragraph with `ParaProps::section_start`.
///
/// Page setup (paper, orientation, margins) is document-wide for now: the editor applies a
/// change to every section, because pagination still uses one geometry for the whole document.
/// Headers and footers are per section, and their text is laid out per page (PLAN §4.1, §4.2),
/// flowing each section at its own page size still waits for columns.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Section {
    /// Section name, for import/export round-tripping later.
    pub name: Option<String>,
    /// Paper size, orientation and margins.
    pub page: PageSetup,
    /// Page numbers shown directly in this section's margin, if any. A header or footer can
    /// also carry the number with the `{page}` field (DOCX `PAGE`, ODT `text:page-number`).
    pub page_numbers: Option<PageNumberPos>,
    /// Restart numbering at this value (DOCX `w:pgNumType w:start`, ODT
    /// `style:page-number`). `None` continues from the previous section. Zero is allowed.
    pub first_page_number: Option<u32>,
    /// Do not show the number on the section's first page (a title page, typically).
    pub hide_first_page: bool,
    /// Headers for every page, the first page and even pages.
    pub headers: HeadersFooters,
    /// Footers for every page, the first page and even pages.
    pub footers: HeadersFooters,
    /// Distance from the top of the page to the top of the header, points (DOCX
    /// `w:pgMar w:header`, ODT `style:header-distance`). Word's default is 0.5 in.
    pub header_distance_pt: f32,
    /// Distance from the bottom of the page to the bottom of the footer, points (DOCX
    /// `w:pgMar w:footer`). Word's default is 0.5 in.
    pub footer_distance_pt: f32,
    /// Number of text columns on this section's pages (DOCX `w:cols w:num`, ODT
    /// `style:columns fo:column-count`). One is a normal page.
    pub columns: u8,
    /// Space between columns, points (DOCX `w:cols w:space`, ODT `style:columns
    /// fo:column-gap`). Word's default is 0.5 in.
    pub column_gutter_pt: f32,
    /// Use the previous section's headers (Word "Link to Previous"). The section's own
    /// headers are ignored while this is on, so switching it back restores them.
    pub link_headers_to_previous: bool,
    /// Use the previous section's footers (Word "Link to Previous").
    pub link_footers_to_previous: bool,
    /// Text drawn large and faint behind the body of every page of this section ("DRAFT",
    /// "CONFIDENTIAL"). The app sets it on every section at once.
    pub watermark: Option<Watermark>,
    /// Background colour of this section's pages, straight RGBA (DOCX `w:background`, ODT
    /// `fo:background-color` on the page layout, HTML `body` background). `None` is plain
    /// white paper. The app sets it on every section at once, like the watermark.
    pub page_colour: Option<[u8; 4]>,
    /// The language the text is written in, as a BCP 47 tag such as `en-GB` (DOCX
    /// `w:lang`, ODT `fo:language` and `fo:country`, HTML `lang`). `None` says nothing about
    /// it. Always a tag [`language_tag`] accepted. The app sets it on every section at once,
    /// like the watermark.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// A second language for a document written in two (a tag like `language`). Spelling
    /// accepts a word either language knows. Hyphenation and the regional font for Chinese,
    /// Japanese and Korean text take what either needs. `None` for one language. The app
    /// sets it on every section at once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language2: Option<String>,
    /// Vertical text, set from right to left (DOCX `w:textDirection tbRl`, ODT
    /// `style:writing-mode tb-rl`): lines run down the page and stack from the right, as in
    /// Chinese, Japanese and Korean books. Latin text turns sideways and ideographs stay
    /// upright. The app sets it on every section at once, like the watermark.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub vertical: bool,
}

/// Normalises a language tag read from a file or typed in: a 2 or 3 letter language, then
/// optional subtags of 2 to 8 letters or digits, joined by `-` or `_`. The language is lower
/// case, a 2 letter region upper case, a 4 letter script title case, the rest lower case.
/// Anything else (empty, too long, odd characters) gives `None`, so a tag that reaches a file
/// writer is always safe to print.
pub fn language_tag(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > 35 {
        return None;
    }
    let mut parts = raw.split(['-', '_']);
    let language = parts.next()?;
    if !(2..=3).contains(&language.len()) || !language.chars().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    let mut out = language.to_ascii_lowercase();
    for part in parts {
        if !(2..=8).contains(&part.len()) || !part.chars().all(|c| c.is_ascii_alphanumeric()) {
            return None;
        }
        out.push('-');
        let alphabetic = part.chars().all(|c| c.is_ascii_alphabetic());
        match part.len() {
            2 if alphabetic => out.push_str(&part.to_ascii_uppercase()),
            4 if alphabetic => {
                out.push_str(&part[..1].to_ascii_uppercase());
                out.push_str(&part[1..].to_ascii_lowercase());
            }
            _ => out.push_str(&part.to_ascii_lowercase()),
        }
    }
    Some(out)
}

/// A text watermark: drawn behind the page's content, centred, in light grey.
#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Watermark {
    pub text: String,
    /// Along the page's diagonal, rising to the right. Otherwise horizontal.
    pub diagonal: bool,
}

impl Default for Watermark {
    fn default() -> Self {
        Self {
            text: String::new(),
            diagonal: true,
        }
    }
}

impl Watermark {
    /// Longest watermark text kept, characters.
    pub const MAX_CHARS: usize = 60;

    /// A watermark for `text`, or `None` when the text is blank. Line breaks become spaces
    /// and the text is cut to [`MAX_CHARS`](Self::MAX_CHARS).
    pub fn new(text: &str, diagonal: bool) -> Option<Self> {
        let text: String = text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(Self::MAX_CHARS)
            .collect();
        (!text.is_empty()).then_some(Self { text, diagonal })
    }
}

/// Most columns a section may use. Word allows up to 45. The inspector caps it at 12, and the
/// layout drops a column narrower than 0.5 in rather than drawing it.
pub const MAX_COLUMNS: u8 = 12;

/// Word's default space between columns: 0.5 in.
pub const DEFAULT_COLUMN_GUTTER_PT: f32 = 36.0;

/// Word's default distance from the page edge to a header or footer: 0.5 in.
pub const DEFAULT_HEADER_FOOTER_DISTANCE_PT: f32 = 36.0;

impl Default for Section {
    fn default() -> Self {
        Self {
            name: None,
            page: PageSetup::default(),
            page_numbers: None,
            first_page_number: None,
            hide_first_page: false,
            headers: HeadersFooters::default(),
            footers: HeadersFooters::default(),
            header_distance_pt: DEFAULT_HEADER_FOOTER_DISTANCE_PT,
            footer_distance_pt: DEFAULT_HEADER_FOOTER_DISTANCE_PT,
            columns: 1,
            column_gutter_pt: DEFAULT_COLUMN_GUTTER_PT,
            link_headers_to_previous: false,
            link_footers_to_previous: false,
            watermark: None,
            page_colour: None,
            language: None,
            language2: None,
            vertical: false,
        }
    }
}

impl Section {
    /// True when this section uses the previous one's headers (or footers).
    pub fn header_footer_linked(&self, kind: HfKind) -> bool {
        match kind {
            HfKind::Header => self.link_headers_to_previous,
            HfKind::Footer => self.link_footers_to_previous,
        }
    }

    /// This section's headers or footers.
    pub fn header_footer(&self, kind: HfKind) -> &HeadersFooters {
        match kind {
            HfKind::Header => &self.headers,
            HfKind::Footer => &self.footers,
        }
    }

    pub fn header_footer_mut(&mut self, kind: HfKind) -> &mut HeadersFooters {
        match kind {
            HfKind::Header => &mut self.headers,
            HfKind::Footer => &mut self.footers,
        }
    }

    /// Distance from the page edge to the header (top) or footer (bottom), points.
    pub fn header_footer_distance(&self, kind: HfKind) -> f32 {
        match kind {
            HfKind::Header => self.header_distance_pt,
            HfKind::Footer => self.footer_distance_pt,
        }
    }

    pub fn set_header_footer_distance(&mut self, kind: HfKind, pt: f32) {
        let pt = pt.max(0.0);
        match kind {
            HfKind::Header => self.header_distance_pt = pt,
            HfKind::Footer => self.footer_distance_pt = pt,
        }
    }

    /// Sets the number of text columns, clamped to 1..=12.
    pub fn set_columns(&mut self, columns: u8) {
        self.columns = columns.clamp(1, MAX_COLUMNS);
    }

    /// Sets the space between columns in points (never negative or NaN).
    pub fn set_column_gutter(&mut self, pt: f32) {
        self.column_gutter_pt = if pt.is_finite() {
            pt.max(0.0)
        } else {
            DEFAULT_COLUMN_GUTTER_PT
        };
    }
}

/// What a change touched, for layout invalidation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChangeSet {
    /// Blocks whose text, runs or props changed.
    pub dirty: Vec<BlockId>,
    /// A block was inserted, removed, split or merged: paragraph indices moved.
    pub structural: bool,
    /// Section settings (page numbering) changed.
    pub sections: bool,
    /// Paragraph styles whose definition changed: every paragraph using them, or a style
    /// based on them, must be re-resolved.
    pub styles: Vec<StyleId>,
    /// The document defaults changed: every paragraph must be re-resolved.
    pub all_styles: bool,
    /// The ids in `dirty`, kept once there are too many to search one by one.
    seen: HashSet<BlockId>,
}

impl ChangeSet {
    pub fn touch(&mut self, id: BlockId) {
        const SEARCHED: usize = 32;
        if self.dirty.len() < SEARCHED {
            if !self.dirty.contains(&id) {
                self.dirty.push(id);
            }
            return;
        }
        if self.seen.is_empty() {
            self.seen.extend(self.dirty.iter().copied());
        }
        if self.seen.insert(id) {
            self.dirty.push(id);
        }
    }

    pub fn merge(&mut self, other: ChangeSet) {
        for id in other.dirty {
            self.touch(id);
        }
        self.structural |= other.structural;
        self.sections |= other.sections;
        self.all_styles |= other.all_styles;
        for id in other.styles {
            if !self.styles.contains(&id) {
                self.styles.push(id);
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// How many operations a document has had applied. It tells caches built from the content
/// (the Find match list) that they are stale. It is bookkeeping, not content, so it never
/// makes two documents unequal and is never written to a file.
#[derive(Clone, Copy, Debug, Default)]
struct Revision(u64);

impl PartialEq for Revision {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

/// The document's last save, unix seconds (UTC). Bookkeeping, not content: it decides what
/// an "updated date and time" field shows, and two documents with different save times are
/// still the same document.
#[derive(Clone, Copy, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct SavedAt(pub Option<i64>);

impl PartialEq for SavedAt {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

/// The document: body blocks plus the bookkeeping needed by the editor.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(from = "Parts")]
pub struct Document {
    #[serde(skip)]
    revision: Revision,
    body: BlockList,
    next_id: u64,
    #[serde(skip)]
    word_count: usize,
    /// Paragraph ids in document order, table cell paragraphs included.
    #[serde(skip)]
    flat: Vec<BlockId>,
    /// Where each paragraph lives: O(1) on the keystroke path.
    #[serde(skip)]
    locations: IdMap<ParaLocation>,
    /// Flat indices of top-level paragraphs after index 0 that open a section.
    #[serde(skip)]
    section_starts: Vec<usize>,
    /// Number of table-of-contents entry paragraphs in the document.
    #[serde(skip)]
    toc_count: usize,
    /// Number of top-level tables in the document.
    #[serde(skip)]
    table_count: usize,
    /// Bumped whenever structure, heading levels, TOC entries or styles change.
    #[serde(skip)]
    outline_epoch: u64,
    /// How many batches are open (see [`begin_batch`](Self::begin_batch)).
    #[serde(skip)]
    batch: u32,
    /// The indices need rebuilding when the outermost batch ends.
    #[serde(skip)]
    stale: bool,
    pub sections: Vec<Section>,
    pub styles: StyleSheet,
    /// Page numbering for the whole document. `None` uses the first section's settings (an
    /// imported or pre-0.1.1 file). The app always sets `Some`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    page_numbering: Option<PageNumbering>,
    /// Lowercased words the writer chose to ignore (keep) in this document.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    ignored_words: BTreeSet<String>,
    /// When the document was last saved, if it ever was.
    saved_at: SavedAt,
}

/// What a file holds of a [`Document`]. Reading one rebuilds its indexes: the caches are derived
/// state and are never written to a file.
#[derive(serde::Deserialize)]
struct Parts {
    body: BlockList,
    next_id: u64,
    #[serde(default)]
    sections: Vec<Section>,
    #[serde(default)]
    styles: StyleSheet,
    #[serde(default)]
    page_numbering: Option<PageNumbering>,
    #[serde(default)]
    ignored_words: BTreeSet<String>,
    #[serde(default)]
    saved_at: SavedAt,
}

impl From<Parts> for Document {
    fn from(parts: Parts) -> Self {
        Self {
            page_numbering: parts.page_numbering.map(PageNumbering::clamped),
            ignored_words: normalise_words(parts.ignored_words),
            saved_at: parts.saved_at,
            ..Self::from_parts(parts.body, parts.next_id, parts.sections, parts.styles)
        }
    }
}

/// Accepted spellings as they are kept: trimmed, in lower case, none of them blank.
fn normalise_words(words: BTreeSet<String>) -> BTreeSet<String> {
    let words = words.into_iter().map(|w| w.trim().to_lowercase());
    words.filter(|w| !w.is_empty()).collect()
}

impl Default for Document {
    fn default() -> Self {
        Self::new()
    }
}

/// `range` widened to the white space on either side. An edit there cannot change the number of
/// words outside it, so only this part of the paragraph is counted again.
fn words_near(text: &str, range: &Range<usize>) -> Range<usize> {
    let start = text[..range.start].rfind(char::is_whitespace);
    let end = text[range.end..].find(char::is_whitespace);
    start.unwrap_or(0)..end.map_or(text.len(), |at| range.end + at)
}

impl Document {
    /// A new document with one empty paragraph.
    pub fn new() -> Self {
        Self::from_blocks(Vec::new())
    }

    /// Page numbering for the whole document (from the first section when the document has
    /// no explicit setting, so imported files keep theirs).
    pub fn page_numbering(&self) -> PageNumbering {
        self.page_numbering
            .unwrap_or_else(|| PageNumbering::from_sections(&self.sections))
            .clamped()
    }

    /// True when the document carries an explicit whole-document numbering setting.
    pub fn has_page_numbering(&self) -> bool {
        self.page_numbering.is_some()
    }

    /// Sets the whole-document numbering (`None` returns to the first section's settings)
    /// and returns the old one. Called through `Operation::SetPageNumbering`.
    pub fn set_page_numbering(
        &mut self,
        numbering: Option<PageNumbering>,
    ) -> Option<PageNumbering> {
        let old = self.page_numbering;
        self.page_numbering = numbering.map(PageNumbering::clamped);
        self.revision.0 = self.revision.0.wrapping_add(1);
        old
    }

    /// Lowercased words saved as accepted spelling in this document.
    pub fn ignored_words(&self) -> &BTreeSet<String> {
        &self.ignored_words
    }

    /// Replaces the document's accepted spelling list (normalised to trimmed lowercase)
    /// and returns the old one.
    pub fn set_ignored_words(&mut self, words: BTreeSet<String>) -> BTreeSet<String> {
        let old = std::mem::replace(&mut self.ignored_words, normalise_words(words));
        self.revision.0 = self.revision.0.wrapping_add(1);
        old
    }

    /// When the document was last saved, unix seconds (UTC).
    pub fn saved_at(&self) -> Option<i64> {
        self.saved_at.0
    }

    /// Records the last save time (an "updated date and time" field shows it). Bookkeeping:
    /// it never counts as a content change and never bumps the revision.
    pub fn set_saved_at(&mut self, seconds: i64) {
        self.saved_at = SavedAt(Some(seconds));
    }

    /// A counter that changes with every operation applied (undo and redo included). Equal
    /// values on the same document mean nothing has changed in between.
    pub fn revision(&self) -> u64 {
        self.revision.0
    }

    /// The next id this document would allocate: stitching shifts a following document's ids
    /// from here so nothing collides.
    pub fn next_free_id(&self) -> u64 {
        self.next_id
    }

    /// The largest list group in use (0 when there are no lists).
    pub fn max_list_group(&self) -> u64 {
        self.paragraphs()
            .filter_map(|paragraph| paragraph.props.list.as_ref().map(|list| list.group))
            .max()
            .unwrap_or(0)
    }

    /// Shifts every paragraph and table id, the TOC targets that point at them, and every list
    /// group. Table cell paragraphs shift with everything else. Used by document stitching.
    pub fn restamp(&mut self, shift: u64, list_shift: u64) {
        for block in &mut self.body.blocks {
            match Arc::make_mut(block) {
                Block::Paragraph(paragraph) => paragraph.restamp(shift, list_shift),
                Block::Table(table) => {
                    table.id = BlockId(table.id.0 + shift);
                    for paragraph in table.paragraphs_mut() {
                        paragraph.restamp(shift, list_shift);
                    }
                }
            }
        }
        self.next_id = self.next_id.saturating_add(shift);
        self.revision.0 = self.revision.0.wrapping_add(1);
        self.reindex();
    }

    /// Appends blocks at the end of the body and rebuilds the index. Used by stitching, where
    /// ids have already been made unique with [`restamp`](Self::restamp).
    pub fn append_blocks(&mut self, blocks: Vec<Block>) {
        if blocks.is_empty() {
            return;
        }
        for block in &blocks {
            self.next_id = self.next_id.max(block.id().0 + 1);
            self.word_count += block.word_count();
        }
        self.body.blocks.extend(blocks.into_iter().map(Arc::new));
        self.revision.0 = self.revision.0.wrapping_add(1);
        self.reindex();
    }

    /// Rebuilds a document from its stored parts without touching the ids, so bookmarks,
    /// references and TOC targets keep pointing at the same paragraphs (the native format's
    /// reader). The indexes and the word count are recomputed here.
    pub fn from_parts(
        body: BlockList,
        next_id: u64,
        mut sections: Vec<Section>,
        styles: StyleSheet,
    ) -> Self {
        if sections.is_empty() {
            sections.push(Section::default());
        }
        let mut doc = Self {
            body,
            next_id: next_id.max(1),
            word_count: 0,
            revision: Revision::default(),
            flat: Vec::new(),
            locations: IdMap::default(),
            section_starts: Vec::new(),
            toc_count: 0,
            table_count: 0,
            outline_epoch: 0,
            batch: 0,
            stale: false,
            sections,
            styles,
            page_numbering: None,
            ignored_words: BTreeSet::new(),
            saved_at: SavedAt::default(),
        };
        doc.reindex();
        doc.word_count = doc.paragraphs().map(Paragraph::word_count).sum();
        doc
    }

    /// Replaces images whose bytes are missing (a native-format read leaves placeholders)
    /// with the images `resolve` returns, and returns how many were filled. A placeholder
    /// the caller cannot resolve is an error rather than an image that would draw nothing.
    pub fn resolve_media(
        &mut self,
        mut resolve: impl FnMut(&Media) -> Option<Arc<Media>>,
    ) -> Result<usize, ModelError> {
        let ids: Vec<BlockId> = self.paragraphs().map(|paragraph| paragraph.id).collect();
        let mut filled = 0usize;
        for id in ids {
            let Ok(paragraph) = self.paragraph_mut(id) else {
                continue;
            };
            let mut images = paragraph.images().to_vec();
            let missing = images.iter_mut().filter(|i| i.media.is_placeholder());
            let before = filled;
            for image in missing {
                let hash = image.media.hash();
                image.media = resolve(&image.media).ok_or(ModelError::MissingMedia { hash })?;
                filled += 1;
            }
            if filled > before {
                paragraph.restore_images(images);
            }
        }
        Ok(filled)
    }

    /// Builds a document from existing paragraphs, reallocating ids from 1. Used by the
    /// generator and by tests/importers.
    pub fn from_paragraphs(paragraphs: Vec<Paragraph>) -> Self {
        Self::from_blocks(paragraphs.into_iter().map(Block::Paragraph).collect())
    }

    /// Builds a document from existing blocks (paragraphs and tables), reallocating every id
    /// that is zero or already used. Tables keep their structure and cell text.
    pub fn from_blocks(blocks: Vec<Block>) -> Self {
        let mut next_id = 1u64;
        let mut taken: HashSet<u64> = HashSet::new();
        let mut list = Vec::with_capacity(blocks.len().max(1));
        for mut block in blocks {
            reassign_ids(&mut block, &mut next_id, &mut taken);
            list.push(block);
        }
        if list.is_empty() {
            list.push(Block::Paragraph(Paragraph::new(BlockId(1), "")));
            next_id = 2;
        }
        let body = BlockList::from_blocks(list);
        Self::from_parts(body, next_id, Vec::new(), StyleSheet::default())
    }

    /// Starts a run of operations that rebuilds the indices once, when the last open batch
    /// ends, instead of after each operation. Until then paragraphs and blocks are found by id
    /// as usual, but the flat order (`paragraph_at`, `index_of`, `section_of`) is out of date.
    pub fn begin_batch(&mut self) {
        self.batch += 1;
        self.body.loose = true;
    }

    /// Ends a batch. Must be called for every [`begin_batch`](Self::begin_batch), also when an
    /// operation in between failed.
    pub fn end_batch(&mut self) {
        self.batch = self.batch.saturating_sub(1);
        if self.batch == 0 {
            self.body.loose = false;
            if std::mem::take(&mut self.stale) {
                self.body.rebuild_positions();
                self.reindex();
            }
        }
    }

    /// Notes that top-level paragraph `id` now sits at block `at`, or is gone.
    fn paragraph_moved(&mut self, id: BlockId, at: Option<usize>) {
        if self.batch == 0 {
            return self.reindex();
        }
        self.stale = true;
        match at {
            Some(block) => {
                let location = ParaLocation {
                    block,
                    table: None,
                    index: block,
                };
                self.locations.insert(id, location);
            }
            None => {
                self.locations.remove(&id);
            }
        }
    }

    /// Rebuilds every index now, also inside a batch: for tables, whose cells hold many
    /// paragraphs.
    fn restructured(&mut self) {
        if self.batch > 0 {
            self.body.rebuild_positions();
        }
        self.reindex();
    }

    /// Rebuilds the flat paragraph order and the id-to-location map. O(paragraphs). Called
    /// on structural edits only, never on typing.
    fn reindex(&mut self) {
        self.flat.clear();
        self.locations.clear();
        self.section_starts.clear();
        self.toc_count = 0;
        self.table_count = 0;
        self.outline_epoch = self.outline_epoch.wrapping_add(1);
        let mut add = |p: &Paragraph, block: usize, table: Option<TableCellLocation>| {
            let index = self.flat.len();
            if index > 0 && table.is_none() && p.props.section_start {
                self.section_starts.push(index);
            }
            if p.props.toc_target.is_some() {
                self.toc_count += 1;
            }
            self.flat.push(p.id);
            let location = ParaLocation {
                block,
                table,
                index,
            };
            self.locations.insert(p.id, location);
        };
        for (index, block) in self.body.iter().enumerate() {
            match block {
                Block::Paragraph(p) => add(p, index, None),
                Block::Table(t) => {
                    self.table_count += 1;
                    for (row, r) in t.rows.iter().enumerate() {
                        for (cell, c) in r.cells.iter().enumerate() {
                            for (paragraph, p) in c.paragraphs.iter().enumerate() {
                                let location = TableCellLocation {
                                    table: t.id,
                                    row,
                                    cell,
                                    paragraph,
                                };
                                add(p, index, Some(location));
                            }
                        }
                    }
                }
            }
        }
    }

    /// A fresh table with `rows` rows and `columns` columns, each cell holding one empty
    /// paragraph. Ids are allocated. Insert it with [`Operation::InsertTable`].
    pub fn new_table(&mut self, rows: usize, columns: usize, width_pt: f32) -> Table {
        let columns = columns.max(1);
        let rows = rows.max(1);
        let id = self.alloc_id();
        let width = (width_pt / columns as f32).max(MIN_TABLE_COLUMN_PT);
        let mut table = Table {
            style: None,
            id,
            widths_pt: vec![width; columns],
            rows: Vec::with_capacity(rows),
            header_rows: 0,
            borders: TableBorders::default(),
        };
        for _ in 0..rows {
            let cells = (0..columns).map(|_| Paragraph::new(self.alloc_id(), ""));
            table.rows.push(TableRow {
                cells: cells.map(TableCell::new).collect(),
                ..TableRow::default()
            });
        }
        table
    }

    /// A new text box or chapter item, `width_pt` wide: one column, a bold title row (for a
    /// chapter item) over an empty body. It is a table carrying the style of its kind.
    pub fn new_box(&mut self, kind: crate::BoxKind, width_pt: f32) -> Table {
        let id = self.alloc_id();
        let (style, borders) = crate::TableStyle::box_style(kind);
        let mut rows = Vec::with_capacity(2);
        if kind.has_title() {
            let title = kind.default_title();
            let mut paragraph = Paragraph::new(self.alloc_id(), title);
            paragraph.set_runs(vec![Run {
                range: 0..title.len(),
                format: CharFormat::bold(),
            }]);
            rows.push(TableRow {
                cells: vec![TableCell::new(paragraph)],
                keep_together: true,
                ..TableRow::default()
            });
        }
        rows.push(TableRow {
            cells: vec![TableCell::new(Paragraph::new(self.alloc_id(), ""))],
            ..TableRow::default()
        });
        Table {
            id,
            widths_pt: vec![width_pt.max(MIN_TABLE_COLUMN_PT)],
            rows,
            header_rows: u8::from(kind.has_title()),
            borders,
            style: Some(style),
        }
    }

    /// Allocates a stable block id.
    pub fn alloc_id(&mut self) -> BlockId {
        let id = BlockId(self.next_id);
        self.next_id += 1;
        id
    }

    pub fn body(&self) -> &BlockList {
        &self.body
    }

    pub fn len(&self) -> usize {
        self.body.len()
    }

    pub fn is_empty(&self) -> bool {
        self.body.is_empty()
    }

    /// True when the document contains at least one generated table-of-contents entry.
    pub fn has_toc(&self) -> bool {
        self.toc_count > 0
    }

    /// True when the document contains at least one table.
    pub fn has_tables(&self) -> bool {
        self.table_count > 0
    }

    /// Monotonic counter bumped when paragraph structure, outline levels or TOC links change.
    pub fn outline_epoch(&self) -> u64 {
        self.outline_epoch
    }

    pub fn word_count(&self) -> usize {
        self.word_count
    }

    pub fn block(&self, id: BlockId) -> Option<&Block> {
        self.body.get(id)
    }

    pub fn paragraph(&self, id: BlockId) -> Option<&Paragraph> {
        let location = *self.locations.get(&id)?;
        let holder = location.table.map_or(id, |cell| cell.table);
        let block = match self.body.at(location.block) {
            Some(block) if block.id() == holder => block,
            _ => self.body.get(holder)?,
        };
        match location.table {
            None => block.as_paragraph(),
            Some(cell) => block
                .as_table()?
                .cell(cell.row, cell.cell)?
                .paragraphs
                .get(cell.paragraph),
        }
    }

    pub fn paragraph_at(&self, index: usize) -> Option<&Paragraph> {
        self.paragraph(*self.flat.get(index)?)
    }

    /// Flat paragraph index (table cell paragraphs included), not the top-level block index.
    pub fn index_of(&self, id: BlockId) -> Option<usize> {
        self.locations.get(&id).map(|location| location.index)
    }

    /// Where `id` lives, if it is a paragraph.
    pub fn location_of(&self, id: BlockId) -> Option<ParaLocation> {
        self.locations.get(&id).copied()
    }

    /// Number of paragraphs in document order, table cells included.
    pub fn paragraph_count(&self) -> usize {
        self.flat.len()
    }

    /// Paragraph ids in document order, table cells included.
    pub fn paragraph_ids(
        &self,
    ) -> impl DoubleEndedIterator<Item = BlockId> + ExactSizeIterator + '_ {
        self.flat.iter().copied()
    }

    /// Paragraphs in document order, table cells included.
    pub fn paragraphs(&self) -> impl Iterator<Item = &Paragraph> + '_ {
        self.flat.iter().filter_map(|id| self.paragraph(*id))
    }

    pub fn table(&self, id: BlockId) -> Option<&Table> {
        self.body.get(id)?.as_table()
    }

    pub fn table_mut(&mut self, id: BlockId) -> Option<&mut Table> {
        self.body.get_mut(id)?.as_table_mut()
    }

    pub fn first_id(&self) -> Option<BlockId> {
        self.flat.first().copied()
    }

    pub fn last_id(&self) -> Option<BlockId> {
        self.flat.last().copied()
    }

    /// Applies one operation and returns its inverse. The document is unchanged when this
    /// returns an error.
    pub fn apply(&mut self, op: Operation) -> Result<Operation, ModelError> {
        self.revision.0 = self.revision.0.wrapping_add(1);
        match op {
            Operation::InsertText {
                block,
                offset,
                text,
                format,
            } => {
                let p = self.paragraph_mut(block)?;
                if !p.text().is_char_boundary(offset) || offset > p.len() {
                    return Err(ModelError::NotCharBoundary { block, offset });
                }
                let near = words_near(p.text(), &(offset..offset));
                let before = count_words(&p.text()[near.clone()]);
                match &format {
                    Some(runs) => p.insert_text_formatted(offset, &text, runs),
                    None => p.insert_text(offset, &text),
                }
                let after = count_words(&p.text()[near.start..near.end + text.len()]);
                self.word_count = self.word_count - before + after;
                Ok(Operation::DeleteRange {
                    block,
                    range: offset..offset + text.len(),
                })
            }
            Operation::DeleteRange { block, range } => {
                let p = self.paragraph_mut(block)?;
                if range.start > range.end || range.end > p.len() {
                    return Err(ModelError::RangeOutOfBounds {
                        block,
                        start: range.start,
                        end: range.end,
                        len: p.len(),
                    });
                }
                let near = words_near(p.text(), &range);
                let before = count_words(&p.text()[near.clone()]);
                let offset = range.start;
                let (text, runs) = p.delete_range_with_runs(range);
                let after = count_words(&p.text()[near.start..near.end - text.len()]);
                self.word_count = self.word_count - before + after;
                Ok(Operation::InsertText {
                    block,
                    offset,
                    text,
                    format: Some(runs),
                })
            }
            Operation::SplitBlock {
                block,
                offset,
                new_id,
                props,
            } => {
                if self.body.get(new_id).is_some() || self.locations.contains_key(&new_id) {
                    return Err(ModelError::DuplicateBlockId(new_id));
                }
                let location = self
                    .location_of(block)
                    .ok_or(ModelError::BlockNotFound(block))?;
                let p = self
                    .paragraph_mut(block)
                    .map_err(|_| ModelError::NotParagraph(block))?;
                if !p.text().is_char_boundary(offset) || offset > p.len() {
                    return Err(ModelError::NotCharBoundary { block, offset });
                }
                let before = p.word_count();
                let tail = p.split_off(offset, new_id, props);
                let after = p.word_count() + tail.word_count();
                self.word_count = self.word_count - before + after;
                if let Some(cell) = location.table {
                    let paragraphs = self.cell_paragraphs_mut(block, cell)?;
                    paragraphs.insert(cell.paragraph + 1, tail);
                    self.restructured();
                } else {
                    let index = self.position(block)?;
                    self.body.insert(index + 1, Block::Paragraph(tail));
                    self.paragraph_moved(new_id, Some(index + 1));
                }
                Ok(Operation::MergeBlocks { first: block })
            }
            Operation::MergeBlocks { first } => {
                let location = self
                    .location_of(first)
                    .ok_or(ModelError::BlockNotFound(first))?;
                let (next, props, next_words) = if let Some(cell) = location.table {
                    let paragraphs = self.cell_paragraphs_mut(first, cell)?;
                    if cell.paragraph + 1 >= paragraphs.len() {
                        // A cell's last paragraph cannot merge into the next cell.
                        return Err(ModelError::NotParagraph(first));
                    }
                    let next = paragraphs.remove(cell.paragraph + 1);
                    let (props, words) = (next.props, next.word_count());
                    (next, props, words)
                } else {
                    let at = self.position(first)? + 1;
                    let next_id = self.body.id_at(at);
                    let next_id = next_id.ok_or(ModelError::BlockNotFound(first))?;
                    // Both are looked up before the removal, so an error leaves the document
                    // unchanged.
                    let next = self.paragraph(next_id);
                    let next = next.ok_or(ModelError::NotParagraph(next_id))?;
                    let (props, words) = (next.props, next.word_count());
                    if self.paragraph(first).is_none() {
                        return Err(ModelError::NotParagraph(first));
                    }
                    let Some(Block::Paragraph(next)) = self.body.remove(at) else {
                        return Err(ModelError::NotParagraph(next_id));
                    };
                    (next, props, words)
                };
                let new_id = next.id;
                let p = self.paragraph_mut(first)?;
                // The split that undoes the merge lands at the end of the original first
                // paragraph, not at the length of the second one.
                let offset = p.len();
                let before = p.word_count() + next_words;
                p.append(next);
                let after = p.word_count();
                self.word_count = self.word_count - before + after;
                if location.table.is_some() {
                    self.restructured();
                } else {
                    self.paragraph_moved(new_id, None);
                }
                Ok(Operation::SplitBlock {
                    block: first,
                    offset,
                    new_id,
                    props: Some(props),
                })
            }
            Operation::InsertBlock { index, block } => {
                let len = self.body.len();
                if index > len {
                    return Err(ModelError::IndexOutOfBounds { index, len });
                }
                self.word_count += block.word_count();
                let id = block.id();
                let table = block.as_table().is_some();
                self.body.insert(index, block);
                if table {
                    self.restructured();
                } else {
                    self.paragraph_moved(id, Some(index));
                }
                Ok(Operation::RemoveBlock { block: id })
            }
            Operation::RemoveBlock { block: id } => {
                let index = self.position(id)?;
                let Some(block) = self.body.remove(index) else {
                    return Err(ModelError::BlockNotFound(id));
                };
                self.word_count = self.word_count.saturating_sub(block.word_count());
                if block.as_table().is_some() {
                    self.restructured();
                } else {
                    self.paragraph_moved(id, None);
                }
                Ok(Operation::InsertBlock { index, block })
            }
            Operation::InsertTable { index, mut table } => {
                let len = self.body.len();
                if index > len {
                    return Err(ModelError::IndexOutOfBounds { index, len });
                }
                if self.body.get(table.id).is_some() {
                    return Err(ModelError::DuplicateBlockId(table.id));
                }
                table.normalise();
                let id = table.id;
                self.word_count += table.word_count();
                self.body.insert(index, Block::Table(table));
                self.restructured();
                Ok(Operation::RemoveTable { table: id })
            }
            Operation::RemoveTable { table: id } => {
                let index = self.position(id)?;
                let Some(Block::Table(table)) = self.body.remove(index) else {
                    return Err(ModelError::NotTable(id));
                };
                self.word_count = self.word_count.saturating_sub(table.word_count());
                self.restructured();
                Ok(Operation::InsertTable { index, table })
            }
            Operation::ReplaceTable { table, mut new } => {
                let index = self.position(table)?;
                let slot = self.body.at_mut(index).and_then(Block::as_table_mut);
                let Some(slot) = slot.filter(|_| new.id == table) else {
                    return Err(ModelError::NotTable(table));
                };
                new.normalise();
                let after = new.word_count();
                let old = std::mem::replace(slot, new);
                self.word_count = self.word_count - old.word_count() + after;
                self.restructured();
                Ok(Operation::ReplaceTable { table, new: old })
            }
            // The rest replace one value: the inverse is the same operation with the old one.
            Operation::SetRuns { block, runs } => {
                let runs = self.paragraph_mut(block)?.set_runs(runs);
                Ok(Operation::SetRuns { block, runs })
            }
            Operation::SetParaProps { block, props } => {
                let old = self.paragraph_mut(block)?.set_props(props);
                if old.outline_level != props.outline_level
                    || old.toc_target != props.toc_target
                    || old.style != props.style
                {
                    self.outline_epoch = self.outline_epoch.wrapping_add(1);
                }
                match (old.toc_target.is_some(), props.toc_target.is_some()) {
                    (false, true) => self.toc_count += 1,
                    (true, false) => self.toc_count = self.toc_count.saturating_sub(1),
                    _ => {}
                }
                if old.section_start != props.section_start
                    && let Some(loc) = self.location_of(block)
                    && loc.table.is_none()
                    && loc.index > 0
                {
                    let known = self.section_starts.binary_search(&loc.index);
                    match (known, props.section_start) {
                        (Err(pos), true) => self.section_starts.insert(pos, loc.index),
                        (Ok(pos), false) => {
                            self.section_starts.remove(pos);
                        }
                        _ => {}
                    }
                }
                Ok(Operation::SetParaProps { block, props: old })
            }
            Operation::SetFootnote { block, note } => {
                let note = self.paragraph_mut(block)?.set_note(note);
                Ok(Operation::SetFootnote { block, note })
            }
            Operation::SetNotes { block, notes } => {
                let notes = self.paragraph_mut(block)?.set_notes(notes);
                Ok(Operation::SetNotes { block, notes })
            }
            Operation::SetBookmarks { block, bookmarks } => {
                let bookmarks = self.paragraph_mut(block)?.set_bookmarks(bookmarks);
                Ok(Operation::SetBookmarks { block, bookmarks })
            }
            Operation::SetImages { block, images } => {
                let images = self.paragraph_mut(block)?.set_images(images);
                Ok(Operation::SetImages { block, images })
            }
            Operation::SetPageNumbering { numbering } => {
                let numbering = self.set_page_numbering(numbering);
                Ok(Operation::SetPageNumbering { numbering })
            }
            Operation::SetIgnoredWords { words } => {
                let words = self.set_ignored_words(words);
                Ok(Operation::SetIgnoredWords { words })
            }
            Operation::SetCrossRefs { block, cross_refs } => {
                let cross_refs = self.paragraph_mut(block)?.set_cross_refs(cross_refs);
                Ok(Operation::SetCrossRefs { block, cross_refs })
            }
            Operation::SetDateTimeFields { block, date_fields } => {
                let date_fields = self.paragraph_mut(block)?.set_date_fields(date_fields);
                Ok(Operation::SetDateTimeFields { block, date_fields })
            }
            Operation::SetRuby { block, ruby } => {
                let ruby = self.paragraph_mut(block)?.set_ruby(ruby);
                Ok(Operation::SetRuby { block, ruby })
            }
            Operation::SetLinks { block, links } => {
                let links = self.paragraph_mut(block)?.set_links(links);
                Ok(Operation::SetLinks { block, links })
            }
            Operation::AddSection { index, section } => {
                let len = self.sections.len();
                if index > len {
                    return Err(ModelError::SectionNotFound { index, len });
                }
                self.sections.insert(index, section);
                Ok(Operation::RemoveSection { index })
            }
            Operation::RemoveSection { index } => {
                let len = self.sections.len();
                if index >= len {
                    return Err(ModelError::SectionNotFound { index, len });
                }
                let section = self.sections.remove(index);
                Ok(Operation::AddSection { index, section })
            }
            Operation::SetSection { index, section } => {
                let len = self.sections.len();
                let Some(slot) = self.sections.get_mut(index) else {
                    return Err(ModelError::SectionNotFound { index, len });
                };
                let section = std::mem::replace(slot, section);
                Ok(Operation::SetSection { index, section })
            }
            Operation::SetParaDefaults { para } => {
                let para = std::mem::replace(&mut self.styles.para_defaults, para);
                Ok(Operation::SetParaDefaults { para })
            }
            Operation::SetCharDefaults { char } => {
                let char = std::mem::replace(&mut self.styles.defaults, char);
                Ok(Operation::SetCharDefaults { char })
            }
            Operation::SetStyle { id, mut style } => {
                let Some(slot) = self.styles.paragraph.get_mut(id.0 as usize) else {
                    return Err(ModelError::StyleNotFound(id));
                };
                std::mem::swap(slot, &mut *style);
                Ok(Operation::SetStyle { id, style })
            }
        }
    }

    /// Position of a top-level block.
    fn position(&self, id: BlockId) -> Result<usize, ModelError> {
        self.body.index_of(id).ok_or(ModelError::BlockNotFound(id))
    }

    /// The paragraphs of the table cell that holds paragraph `id`.
    fn cell_paragraphs_mut(
        &mut self,
        id: BlockId,
        cell: TableCellLocation,
    ) -> Result<&mut Vec<Paragraph>, ModelError> {
        self.table_mut(cell.table)
            .ok_or(ModelError::BlockNotFound(cell.table))?
            .cell_mut(cell.row, cell.cell)
            .map(|cell| &mut cell.paragraphs)
            .ok_or(ModelError::BlockNotFound(id))
    }

    /// The bullet or number of every paragraph in order (`None` for non-list paragraphs).
    /// One O(paragraphs) pass. Run only when the structure or list settings change.
    pub fn list_labels(&self) -> Vec<Option<String>> {
        crate::lists::number_items(self.paragraphs().map(|p| p.props.list.as_ref()))
    }

    /// Index of the section paragraph `index` belongs to: the number of section starts at or
    /// before it, not counting paragraph 0, clamped to the sections that exist. O(log sections).
    pub fn section_of(&self, index: usize) -> usize {
        // One section (the usual document): nothing to count, so skip the lookup entirely.
        if self.sections.len() <= 1 || self.section_starts.is_empty() {
            return 0;
        }
        let capped = index.min(self.flat.len().saturating_sub(1));
        self.section_starts
            .partition_point(|&start| start <= capped)
            .min(self.sections.len().saturating_sub(1))
    }

    /// The document's page setup: section 0's, which every section shares until per-section
    /// geometry arrives (see [`Section`]).
    pub fn page_setup(&self) -> PageSetup {
        self.sections.first().map(|s| s.page).unwrap_or_default()
    }

    /// The props of paragraph `id`, if it is one.
    pub fn para_props(&self, id: BlockId) -> Option<ParaProps> {
        self.paragraph(id).map(|p| p.props)
    }

    fn paragraph_mut(&mut self, id: BlockId) -> Result<&mut Paragraph, ModelError> {
        let location = *self
            .locations
            .get(&id)
            .ok_or(ModelError::BlockNotFound(id))?;
        let holder = location.table.map_or(id, |cell| cell.table);
        let at = match self.body.id_at(location.block) {
            Some(found) if found == holder => Some(location.block),
            _ => self.body.index_of(holder),
        };
        let block = at
            .and_then(|at| self.body.at_mut(at))
            .ok_or(ModelError::BlockNotFound(id))?;
        match location.table {
            None => block.as_paragraph_mut().ok_or(ModelError::NotParagraph(id)),
            Some(cell) => block
                .as_table_mut()
                .ok_or(ModelError::NotParagraph(id))?
                .cell_mut(cell.row, cell.cell)
                .and_then(|c| c.paragraphs.get_mut(cell.paragraph))
                .ok_or(ModelError::BlockNotFound(id)),
        }
    }

    /// Applies a sequence in order, returning the inverses in the same order. Applying those
    /// inverses in reverse restores the original document.
    pub fn apply_transaction(&mut self, ops: Vec<Operation>) -> Result<Vec<Operation>, ModelError> {
        let mut inverses = Vec::with_capacity(ops.len());
        for op in ops {
            inverses.push(self.apply(op)?);
        }
        Ok(inverses)
    }

    /// Structural equality, ignoring paragraph edit versions and the id allocator.
    ///
    /// Undo increments versions again (they are cache keys, not content), so this is the
    /// right comparison for "apply then invert restores the original".
    pub fn content_eq(&self, other: &Self) -> bool {
        self.word_count == other.word_count
            && self.sections == other.sections
            && self.styles == other.styles
            && all_eq(&self.body.blocks, &other.body.blocks, |a, b| {
                a.content_eq(b)
            })
    }
}

impl ChangeSet {
    /// Derives the set of blocks an operation touched.
    pub fn from_operation(op: &Operation) -> Self {
        let mut set = ChangeSet::default();
        match op {
            Operation::InsertText { .. }
            | Operation::DeleteRange { .. }
            | Operation::SetParaProps { .. }
            | Operation::SetRuns { .. }
            | Operation::SetFootnote { .. }
            | Operation::SetNotes { .. }
            | Operation::SetBookmarks { .. }
            | Operation::SetImages { .. }
            | Operation::SetCrossRefs { .. }
            | Operation::SetDateTimeFields { .. }
            | Operation::SetRuby { .. }
            | Operation::SetLinks { .. } => set.touch(op.block()),
            Operation::SplitBlock { block, new_id, .. } => {
                set.touch(*block);
                set.touch(*new_id);
                set.structural = true;
            }
            Operation::MergeBlocks { .. }
            | Operation::InsertBlock { .. }
            | Operation::RemoveBlock { .. }
            | Operation::InsertTable { .. }
            | Operation::RemoveTable { .. }
            | Operation::ReplaceTable { .. } => {
                set.touch(op.block());
                set.structural = true;
            }
            // Page numbers are drawn on every page, so every page's hash changes.
            Operation::SetPageNumbering { .. }
            | Operation::AddSection { .. }
            | Operation::RemoveSection { .. }
            | Operation::SetSection { .. } => set.sections = true,
            // Spelling underlines live outside the layout cache.
            Operation::SetIgnoredWords { .. } => {}
            Operation::SetStyle { id, .. } => set.styles.push(*id),
            // Every paragraph resolves through the defaults.
            Operation::SetParaDefaults { .. } | Operation::SetCharDefaults { .. } => {
                set.all_styles = true
            }
        }
        set
    }
}

/// Gives every block and cell paragraph in `block` a unique id, reusing the existing one
/// when it is free (DOCX/ODT import and tests may supply ids).
fn reassign_ids(block: &mut Block, next_id: &mut u64, taken: &mut HashSet<u64>) {
    match block {
        Block::Paragraph(p) => p.id = unique_id(p.id, next_id, taken),
        Block::Table(t) => {
            t.id = unique_id(t.id, next_id, taken);
            for p in t.paragraphs_mut() {
                p.id = unique_id(p.id, next_id, taken);
            }
        }
    }
}

fn unique_id(candidate: BlockId, next_id: &mut u64, taken: &mut HashSet<u64>) -> BlockId {
    if candidate.0 != 0 && taken.insert(candidate.0) {
        *next_id = (*next_id).max(candidate.0 + 1);
        return candidate;
    }
    while !taken.insert(*next_id) {
        *next_id += 1;
    }
    let id = BlockId(*next_id);
    *next_id += 1;
    id
}
