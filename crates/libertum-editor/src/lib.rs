//! `libertum-editor` handles selection, movement, typing, deletion and plain-text clipboard
//! (PLAN §4.3). UI-agnostic: it can be tested without a window.
//!
//! The editor owns the [`Document`] and derives every mutation from a [`DocPosition`], never
//! from an absolute document offset. Visual-line movement and hit-testing need layout and are
//! wired in the app through [`Editor::set_caret`]. Paragraph-level movement lives here.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;

use libertum_model::{
    Align, BOLD, Block, BlockId, Bookmark, Borders, BoxKind, ChangeSet, CharFormat, Document,
    EditKind, HeaderFooter, HeadersFooters, HfKind, HfVariant, History, HistoryEntry, Ligatures,
    LineSpacing, ListItem, ListStyle, MAX_LIST_LEVEL, MIN_TABLE_COLUMN_PT, ModelError, Note,
    NoteKind, Operation, PageNumbering, PageSetup, ParaFormat, ParaProps, Paragraph, REGULAR,
    ResolvedChar, ResolvedPara, Run, Section, StyleId, Table, TableCell, TableCellLocation,
    TableRow, VerticalAlign, floor_char_boundary,
};
use thiserror::Error;

mod clip;
pub use clip::Clip;
mod objects;
pub use objects::{UNKNOWN_PAGE, format_date_time};
mod search;
pub use search::{SearchMatch, SearchOptions, matches_in};
use unicode_segmentation::UnicodeSegmentation;

/// A position in the document: a block plus a byte offset on a grapheme boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DocPosition {
    pub block: BlockId,
    pub offset: usize,
}

impl DocPosition {
    pub fn new(block: BlockId, offset: usize) -> Self {
        Self { block, offset }
    }
}

/// A selection: an anchor that stays put and a moving head. `anchor == head` is a caret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub anchor: DocPosition,
    pub head: DocPosition,
}

impl Selection {
    pub fn new(anchor: DocPosition, head: DocPosition) -> Self {
        Self { anchor, head }
    }

    pub fn caret(at: DocPosition) -> Self {
        Self::new(at, at)
    }

    pub fn is_collapsed(&self) -> bool {
        self.anchor == self.head
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum EditorError {
    #[error(transparent)]
    Model(#[from] ModelError),
    #[error("the document has no blocks")]
    EmptyDocument,
    /// Table-of-contents entries are generated from the headings.
    #[error("table of contents entries are generated from the headings and cannot be edited")]
    ReadOnly,
    /// Merging across a section start would renumber every later section.
    #[error("a section boundary cannot be merged away")]
    SectionBoundary,
    /// A position or range given from outside (not the writer's own selection) is not valid.
    #[error("invalid range: {0}")]
    InvalidRange(&'static str),
}

/// What [`Editor::edit_header_footer`] changes. `None` leaves a property as it is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HeaderFooterEdit {
    pub text: Option<String>,
    pub align: Option<Align>,
    /// Show or hide the header (or footer) on ordinary pages.
    pub enabled: Option<bool>,
    pub different_first: Option<bool>,
    pub different_even_odd: Option<bool>,
}

/// The selection's character formatting, property by property: `Some` when uniform across
/// the selection, `None` when mixed. For a caret, the formatting text typed there would get.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CharSummary {
    pub family: Option<Arc<str>>,
    pub size_pt: Option<f32>,
    pub weight: Option<u16>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub strikethrough: Option<bool>,
    pub colour: Option<[u8; 4]>,
    pub highlight: Option<Option<[u8; 4]>>,
    pub vertical: Option<VerticalAlign>,
    pub letter_spacing_pt: Option<f32>,
    pub ligatures: Option<Ligatures>,
}

/// The selected paragraphs' formatting, property by property: `Some` when uniform, `None`
/// when mixed (as [`CharSummary`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParaSummary {
    pub style: Option<StyleId>,
    pub align: Option<Align>,
    pub indent_left_pt: Option<f32>,
    pub indent_right_pt: Option<f32>,
    pub indent_first_pt: Option<f32>,
    pub space_before_pt: Option<f32>,
    pub space_after_pt: Option<f32>,
    pub line_spacing: Option<LineSpacing>,
    pub keep_with_next: Option<bool>,
    pub keep_together: Option<bool>,
    pub widow_control: Option<bool>,
    pub page_break_before: Option<bool>,
    pub hyphenate: Option<bool>,
    /// List style (`Some(None)`: not a list).
    pub list: Option<Option<ListStyle>>,
    /// List level of the list items (`None` when mixed or not a list).
    pub list_level: Option<u8>,
    /// Border box (`Some(None)`: no borders).
    pub borders: Option<Option<Borders>>,
    /// The first selected paragraph has formatting of its own on top of its style, so
    /// "Update style to match" would change something.
    pub differs_from_style: bool,
}

/// The formats met across a selection: the first, and each other one once. A caret or a uniform
/// selection needs no allocation.
struct Met<T> {
    first: T,
    others: Vec<T>,
}

impl<T: PartialEq> Met<T> {
    fn new(mut formats: impl Iterator<Item = T>) -> Option<Self> {
        let first = formats.next()?;
        let mut others = Vec::new();
        for format in formats {
            if format != first && !others.contains(&format) {
                others.push(format);
            }
        }
        Some(Self { first, others })
    }

    /// The value of a property, if it is the same in every format.
    fn shared<V: PartialEq>(&self, value: impl Fn(&T) -> V) -> Option<V> {
        let first = value(&self.first);
        let same = self.others.iter().all(|format| value(format) == first);
        same.then_some(first)
    }
}

impl ParaSummary {
    fn of(met: &Met<(ParaProps, ResolvedPara)>, differs_from_style: bool) -> Self {
        Self {
            style: met.shared(|(props, _)| props.style),
            align: met.shared(|(_, r)| r.align),
            indent_left_pt: met.shared(|(_, r)| r.indent_left_pt),
            indent_right_pt: met.shared(|(_, r)| r.indent_right_pt),
            indent_first_pt: met.shared(|(_, r)| r.indent_first_pt),
            space_before_pt: met.shared(|(_, r)| r.space_before_pt),
            space_after_pt: met.shared(|(_, r)| r.space_after_pt),
            line_spacing: met.shared(|(_, r)| r.line_spacing),
            keep_with_next: met.shared(|(_, r)| r.keep_with_next),
            keep_together: met.shared(|(_, r)| r.keep_together),
            widow_control: met.shared(|(_, r)| r.widow_control),
            page_break_before: met.shared(|(props, _)| props.page_break_before),
            hyphenate: met.shared(|(_, r)| r.hyphenate),
            list: met.shared(|(props, _)| props.list.map(|l| l.style)),
            list_level: met
                .shared(|(props, _)| props.list.map(|l| l.level))
                .flatten(),
            borders: met.shared(|(_, r)| r.borders),
            differs_from_style,
        }
    }
}

/// One indent step (the inspector's indent buttons and Tab-style indenting): half an inch,
/// as in Word and Pages.
pub const INDENT_STEP_PT: f32 = 36.0;

impl CharSummary {
    fn of(met: &Met<ResolvedChar>) -> Self {
        Self {
            family: met.shared(|r| r.family.clone()),
            size_pt: met.shared(|r| r.size_pt),
            weight: met.shared(|r| r.weight),
            italic: met.shared(|r| r.italic),
            underline: met.shared(|r| r.underline),
            strikethrough: met.shared(|r| r.strikethrough),
            colour: met.shared(|r| r.colour),
            highlight: met.shared(|r| r.highlight),
            vertical: met.shared(|r| r.vertical),
            letter_spacing_pt: met.shared(|r| r.letter_spacing_pt),
            ligatures: met.shared(|r| r.ligatures),
        }
    }

    pub fn is_bold(&self) -> Option<bool> {
        self.weight.map(|w| w >= 600)
    }
}

/// The document plus cursor, selection and undo history.
pub struct Editor {
    doc: Document,
    selection: Selection,
    history: History,
    preferred_x: Option<f32>,
    /// Formatting chosen with a caret (no selection), for the next text typed *at that
    /// position*. Moving the caret drops it, as in Word and Pages.
    pending: Option<(DocPosition, CharFormat)>,
    /// Every match of the query searched last, for the document revision it was built
    /// from (see `search.rs`). Behind a mutex so searching stays a `&self` operation.
    search_cache: std::sync::Mutex<Option<search::MatchCache>>,
    /// The formatting summaries worked out last. The app asks for them on every redraw, and
    /// with a long document selected each one reads every paragraph.
    char_cache: std::sync::Mutex<Option<(SummaryKey, CharSummary)>>,
    para_cache: std::sync::Mutex<Option<(SummaryKey, ParaSummary)>>,
}

/// What a formatting summary depends on: the document's revision, the selection and the
/// formatting chosen for the next typed text.
type SummaryKey = (u64, Selection, Option<(DocPosition, CharFormat)>);

/// The summary kept for `key`, or a fresh one, which is then kept.
fn remembered<T: Clone>(
    cache: &std::sync::Mutex<Option<(SummaryKey, T)>>,
    key: SummaryKey,
    work_out: impl FnOnce() -> T,
) -> T {
    let mut kept = cache.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((of, summary)) = kept.as_ref()
        && *of == key
    {
        return summary.clone();
    }
    let summary = work_out();
    *kept = Some((key, summary.clone()));
    summary
}

impl Editor {
    pub fn new(doc: Document) -> Self {
        let at = first_position(&doc);
        Self {
            doc,
            selection: Selection::caret(at),
            history: History::default(),
            preferred_x: None,
            pending: None,
            search_cache: std::sync::Mutex::new(None),
            char_cache: std::sync::Mutex::default(),
            para_cache: std::sync::Mutex::default(),
        }
    }

    /// Records the document's last save time (unix seconds), which is what an "updated date
    /// and time" field shows. Bookkeeping: it is not an edit and does not enter undo.
    pub fn mark_saved_at(&mut self, seconds: i64) {
        self.doc.set_saved_at(seconds);
    }

    pub fn document(&self) -> &Document {
        &self.doc
    }

    /// Mutable access for the app to load or replace a document. Clears history and moves the
    /// caret to the first block.
    pub fn replace_document(&mut self, doc: Document) {
        self.doc = doc;
        // Another document can have the same revision.
        self.char_cache = std::sync::Mutex::default();
        self.para_cache = std::sync::Mutex::default();
        // Another document may carry the same revision number: the match list is not its.
        *self.search_cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.history = History::default();
        self.preferred_x = None;
        self.selection = Selection::caret(first_position(&self.doc));
    }

    pub fn selection(&self) -> Selection {
        self.selection
    }

    pub fn caret(&self) -> DocPosition {
        self.selection.head
    }

    pub fn has_selection(&self) -> bool {
        !self.selection.is_collapsed()
    }

    pub fn history(&self) -> &History {
        &self.history
    }

    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    /// Joins the last `count` undo steps into one (see [`History::merge_last`]).
    pub fn merge_last_undo_steps(&mut self, count: usize) -> bool {
        self.history.merge_last(count)
    }

    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    /// Set the caret, extending the selection if `extend`.
    pub fn set_caret(&mut self, pos: DocPosition, extend: bool) {
        let pos = self.clamp(pos);
        self.preferred_x = None;
        // A table cell bounds a selection: extending into another cell would make typing and
        // deleting across cells undefined.
        if !extend {
            self.selection = Selection::caret(pos);
        } else if self.same_cell(self.selection.anchor, pos) {
            self.selection.head = pos;
        }
    }

    /// Puts the caret at `at`, a place an edit has just made or left there.
    fn place_caret(&mut self, at: DocPosition) {
        self.selection = Selection::caret(at);
        self.preferred_x = None;
    }

    /// Moves the caret for Up/Down: like [`set_caret`](Self::set_caret), but remembers `x`
    /// as the preferred column for the next vertical move.
    pub fn set_caret_vertical(&mut self, pos: DocPosition, extend: bool, x: f32) {
        self.set_caret(pos, extend);
        self.preferred_x = Some(x);
    }

    /// Set both ends (also used by tests and hit-testing with shift-click).
    pub fn set_selection(&mut self, anchor: DocPosition, head: DocPosition) {
        let anchor = self.clamp(anchor);
        let head = self.clamp(head);
        self.selection = if self.same_cell(anchor, head) {
            Selection::new(anchor, head)
        } else {
            // Cross-cell selections are not editable; keep the caret where the pointer is.
            Selection::caret(head)
        };
        self.preferred_x = None;
    }

    pub fn select_all(&mut self) {
        // Inside a table, Ctrl/Cmd+A selects the caret's cell, not the whole document.
        let cell = self
            .caret_cell()
            .and_then(|at| self.doc.table(at.table)?.cell(at.row, at.cell));
        let ends = cell
            .and_then(|cell| Some((cell.paragraphs.first()?.id, cell.paragraphs.last()?.id)))
            .or_else(|| Some((self.doc.first_id()?, self.doc.last_id()?)));
        if let Some((first, last)) = ends {
            self.selection = Selection::new(DocPosition::new(first, 0), self.end_of(last));
            self.preferred_x = None;
        }
    }

    /// The selection in document order.
    pub fn ordered_selection(&self) -> Option<(DocPosition, DocPosition)> {
        let Selection { anchor, head } = self.selection;
        Some(match self.compare(anchor, head)? {
            Ordering::Greater => (head, anchor),
            _ => (anchor, head),
        })
    }

    /// The selection in document order. `None` for a caret.
    fn selected_range(&self) -> Option<(DocPosition, DocPosition)> {
        self.ordered_selection().filter(|(start, end)| start != end)
    }

    /// The paragraphs from `start` to `end`, each with the part of it between the two.
    fn pieces(
        &self,
        start: DocPosition,
        end: DocPosition,
    ) -> impl Iterator<Item = (&Paragraph, Range<usize>)> {
        let ends = self
            .doc
            .index_of(start.block)
            .zip(self.doc.index_of(end.block));
        ends.into_iter()
            .flat_map(|(first, last)| first..=last)
            .filter_map(|index| self.doc.paragraph_at(index))
            .map(move |p| (p, part_between(p, start, end)))
    }

    /// The selected text, with blocks joined by `\n`. `None` for a collapsed selection.
    pub fn selected_text(&self) -> Option<String> {
        let (start, end) = self.selected_range()?;
        let mut out = String::new();
        for (p, range) in self.pieces(start, end) {
            if p.id != start.block {
                out.push('\n');
            }
            let to = range.end.min(p.len());
            if range.start < to {
                out.push_str(&p.text()[range.start..to]);
            }
        }
        Some(out)
    }

    // ------------------------------------------------------------ editing

    /// Inserts text at the caret (or replaces the selection). `\n` splits a paragraph.
    pub fn insert_text(&mut self, text: &str) -> Result<ChangeSet, EditorError> {
        self.insert_text_at(Instant::now(), text)
    }

    /// Same as [`insert_text`](Self::insert_text), with an explicit clock for coalescing tests.
    pub fn insert_text_at(&mut self, now: Instant, text: &str) -> Result<ChangeSet, EditorError> {
        self.insert_text_impl(now, text, false)
    }

    /// Inserts text that did not come from the writer's keyboard, for example a tool's output:
    /// always its own undo step, never joined to typing, and the writer's pending formatting is
    /// neither applied nor used up.
    pub fn insert_text_separately(&mut self, text: &str) -> Result<ChangeSet, EditorError> {
        self.insert_text_impl(Instant::now(), text, true)
    }

    /// The body of [`insert_text_at`](Self::insert_text_at). `external` marks an edit made on
    /// someone else's behalf: it is always its own undo step, Return on an empty list item
    /// inserts a paragraph break instead of ending the list, and the writer's pending
    /// formatting is neither applied nor used up.
    fn insert_text_impl(
        &mut self,
        now: Instant,
        text: &str,
        external: bool,
    ) -> Result<ChangeSet, EditorError> {
        let text = normalise_newlines(text);
        if text.is_empty() {
            return Ok(ChangeSet::default());
        }
        self.guard_caret()?;
        if !external && text == "\n" && !self.has_selection() && self.caret_in_empty_list_item() {
            // Return on an empty list item ends the list there (Word, Pages).
            return self.set_list(None);
        }
        let pending = if external { None } else { self.take_pending() };
        let mut b = EditBuilder::default();
        let mut caret = self.delete_selection_into(&mut b)?;
        let mut inserted: Vec<(BlockId, Range<usize>)> = Vec::new();

        self.batched(|ed| {
            for (i, piece) in text.split('\n').enumerate() {
                if i > 0 {
                    let props = ed.split_tail_props(caret);
                    caret = ed.split_block(&mut b, caret, props)?;
                }
                if !piece.is_empty() {
                    b.insert(&mut ed.doc, caret, piece, None)?;
                    inserted.push((caret.block, caret.offset..caret.offset + piece.len()));
                    caret.offset += piece.len();
                }
            }
            Ok::<_, EditorError>(())
        })?;
        if let Some(patch) = pending {
            for (block, range) in inserted {
                if let Some(p) = self.doc.paragraph(block) {
                    let runs = p.runs_with(range, &patch);
                    b.apply(&mut self.doc, Operation::SetRuns { block, runs })?;
                }
            }
        }
        self.sync_toc(&mut b)?;

        let typed = !external
            && b.forward.len() == 1
            && text != "\n"
            && text.chars().count() == 1
            && self.selection.is_collapsed();
        let kind = if typed {
            EditKind::Typing
        } else {
            EditKind::Other
        };
        self.place_caret(caret);
        Ok(self.record(b, kind, now))
    }

    /// Backspace: delete the selection, the previous grapheme, or merge with the block above.
    pub fn delete_backward(&mut self) -> Result<ChangeSet, EditorError> {
        self.delete_backward_at(Instant::now())
    }

    pub fn delete_backward_at(&mut self, now: Instant) -> Result<ChangeSet, EditorError> {
        if self.has_selection() {
            return self.delete_selection_transaction(now);
        }
        self.guard_caret()?;
        let Some((caret, p)) = self.caret_paragraph() else {
            return Ok(ChangeSet::default());
        };
        let props = p.props;
        let mut b = EditBuilder::default();
        let mut kind = EditKind::Other;
        if caret.offset > 0 {
            let start = prev_grapheme(p.text(), caret.offset);
            b.delete(&mut self.doc, caret.block, start..caret.offset)?;
            self.selection = Selection::caret(DocPosition::new(caret.block, start));
            kind = EditKind::Typing;
        } else if props.list.is_some() || (props.page_break_before && !props.section_start) {
            // Backspace at the start of a list item removes its bullet or number first; at the
            // start of a page-broken paragraph it removes the break, the way it deletes the
            // break character in Word.
            let mut props = props;
            if props.list.is_some() {
                props.list = None;
            } else {
                props.page_break_before = false;
            }
            let block = caret.block;
            b.apply(&mut self.doc, Operation::SetParaProps { block, props })?;
        } else if let Some((table, row, index)) = self.previous_cell_target() {
            // At the start of a cell, Backspace moves to the previous cell rather than
            // merging across the cell boundary (which v1 does not model).
            self.move_to_cell(table, row, index, true);
        } else if let Some(prev) = self.previous_block(caret.block) {
            self.guard_merge(prev, caret.block)?;
            let end = self.end_of(prev);
            b.apply(&mut self.doc, Operation::MergeBlocks { first: prev })?;
            self.selection = Selection::caret(end);
        }
        self.preferred_x = None;
        self.commit_at(b, kind, now)
    }

    /// Delete: remove the selection, the next grapheme, or merge with the block below.
    pub fn delete_forward(&mut self) -> Result<ChangeSet, EditorError> {
        self.delete_forward_at(Instant::now())
    }

    pub fn delete_forward_at(&mut self, now: Instant) -> Result<ChangeSet, EditorError> {
        if self.has_selection() {
            return self.delete_selection_transaction(now);
        }
        self.guard_caret()?;
        let Some((caret, p)) = self.caret_paragraph() else {
            return Ok(ChangeSet::default());
        };
        let mut b = EditBuilder::default();
        let mut kind = EditKind::Other;
        if caret.offset < p.len() {
            let end = next_grapheme(p.text(), caret.offset);
            b.delete(&mut self.doc, caret.block, caret.offset..end)?;
            kind = EditKind::Typing;
        } else if let Some((table, row, index)) = self.next_cell_target() {
            // At the end of a cell, Delete moves to the next cell rather than merging
            // across the cell boundary.
            self.move_to_cell(table, row, index, false);
        } else if let Some(next) = self.next_block(caret.block) {
            self.guard_merge(caret.block, next)?;
            b.apply(&mut self.doc, Operation::MergeBlocks { first: caret.block })?;
        }
        self.preferred_x = None;
        self.commit_at(b, kind, now)
    }

    /// Ctrl+Backspace removes the selection, or back to the start of the word, along with any
    /// space between it and the caret. At the start of a
    /// paragraph it does what Backspace does.
    pub fn delete_word_backward(&mut self) -> Result<ChangeSet, EditorError> {
        if self.has_selection() {
            return self.delete_selection_transaction(Instant::now());
        }
        self.guard_caret()?;
        let Some((caret, p)) = self.caret_paragraph() else {
            return Ok(ChangeSet::default());
        };
        let text = p.text();
        let mut start = prev_word_boundary(text, caret.offset);
        if text[start..caret.offset].chars().all(char::is_whitespace) {
            // After a space: the word before it goes too.
            start = prev_word_boundary(text, start);
        }
        if start == caret.offset {
            return self.delete_backward();
        }
        let mut b = EditBuilder::default();
        b.delete(&mut self.doc, caret.block, start..caret.offset)?;
        self.place_caret(DocPosition::new(caret.block, start));
        self.commit(b)
    }

    /// Ctrl+Delete removes the selection, or the rest of the word and the space after it. At the end of a paragraph it
    /// does what Delete does.
    pub fn delete_word_forward(&mut self) -> Result<ChangeSet, EditorError> {
        if self.has_selection() {
            return self.delete_selection_transaction(Instant::now());
        }
        self.guard_caret()?;
        let Some((caret, p)) = self.caret_paragraph() else {
            return Ok(ChangeSet::default());
        };
        let text = p.text();
        let mut end = next_word_boundary(text, caret.offset);
        // The space after the word goes with it, so the next word closes up to the caret.
        end += text[end..].len() - text[end..].trim_start().len();
        if end == caret.offset {
            return self.delete_forward();
        }
        let mut b = EditBuilder::default();
        b.delete(&mut self.doc, caret.block, caret.offset..end)?;
        self.preferred_x = None;
        self.commit(b)
    }

    /// Runs `edit` with the document's indices rebuilt once at the end
    /// (see [`Document::begin_batch`]).
    fn batched<R>(&mut self, edit: impl FnOnce(&mut Self) -> R) -> R {
        self.doc.begin_batch();
        let result = edit(self);
        self.doc.end_batch();
        result
    }

    /// Deletes the selection as one transaction and collapses the caret at its start.
    fn delete_selection_transaction(&mut self, now: Instant) -> Result<ChangeSet, EditorError> {
        let mut b = EditBuilder::default();
        let caret = self.delete_selection_into(&mut b)?;
        self.place_caret(caret);
        self.commit_at(b, EditKind::Other, now)
    }

    fn delete_selection_into(&mut self, b: &mut EditBuilder) -> Result<DocPosition, EditorError> {
        let Some((start, end)) = self.ordered_selection() else {
            return Ok(self.clamp(self.selection.head));
        };
        if start == end {
            return Ok(start);
        }
        let (Some(first), Some(last)) = (
            self.doc.location_of(start.block),
            self.doc.location_of(end.block),
        ) else {
            return Ok(start);
        };
        self.guard_range(first.index, last.index)?;

        // Both ends in one paragraph or one table: clear the selected text in place. The
        // cells, rows and paragraphs stay, so selecting across a table never takes its
        // structure with it.
        if first.block == last.block {
            let selected: Vec<_> = self
                .pieces(start, end)
                .map(|(p, range)| (p.id, range))
                .collect();
            for (block, range) in selected {
                b.delete(&mut self.doc, block, range)?;
            }
            return Ok(start);
        }

        // Otherwise work on top-level blocks; a table counts as one block here. (`index` counts
        // table-cell paragraphs, so it is not a body index: use `block`.) A table that
        // holds one end of the selection but not the other is only partly selected: it is left
        // alone, and the text that is selected outside it is deleted.
        if first.table.is_none() {
            let len = self.end_of(start.block).offset;
            b.delete(&mut self.doc, start.block, start.offset..len)?;
        }
        if last.table.is_none() {
            b.delete(&mut self.doc, end.block, 0..end.offset)?;
        }
        // Whole blocks in between (tables included: they are inside the selection), removed
        // from the back so indices stay valid.
        self.batched(|ed| {
            for index in (first.block + 1..last.block).rev() {
                if let Some(id) = ed.doc.body().id_at(index) {
                    b.apply(&mut ed.doc, Operation::RemoveBlock { block: id })?;
                }
            }
            Ok::<_, EditorError>(())
        })?;
        match (first.table, last.table) {
            // Bring the surviving tail of the last paragraph up into the first one.
            (None, None) => {
                b.apply(&mut self.doc, Operation::MergeBlocks { first: start.block })?;
                Ok(start)
            }
            // The selection began inside a table: the caret goes where the deleted text was.
            (Some(_), None) => Ok(DocPosition::new(end.block, 0)),
            (_, Some(_)) => Ok(start),
        }
    }

    /// Splits the paragraph at `at` and returns the start of the second half, which gets
    /// `props` (see [`Operation::SplitBlock`]).
    fn split_block(
        &mut self,
        b: &mut EditBuilder,
        at: DocPosition,
        props: Option<ParaProps>,
    ) -> Result<DocPosition, EditorError> {
        let new_id = self.doc.alloc_id();
        b.apply(
            &mut self.doc,
            Operation::SplitBlock {
                block: at.block,
                offset: at.offset,
                new_id,
                props,
            },
        )?;
        Ok(DocPosition::new(new_id, 0))
    }

    /// Splits the paragraph at the caret (replacing any selection) and changes the second half's
    /// paragraph settings with `change`. Returns the start of the second half.
    fn split_at_caret(
        &mut self,
        b: &mut EditBuilder,
        change: impl FnOnce(&mut ParaProps),
    ) -> Result<DocPosition, EditorError> {
        let caret = self.delete_selection_into(b)?;
        let tail = self.split_block(b, caret, None)?;
        let block = tail.block;
        let mut props = self.doc.para_props(block).unwrap_or_default();
        change(&mut props);
        b.apply(&mut self.doc, Operation::SetParaProps { block, props })?;
        Ok(tail)
    }

    /// Inserts a new paragraph as top-level block `index` and returns its id.
    fn insert_paragraph(
        &mut self,
        b: &mut EditBuilder,
        index: usize,
        text: &str,
        props: ParaProps,
    ) -> Result<BlockId, EditorError> {
        let id = self.doc.alloc_id();
        let block = Block::Paragraph(Paragraph::new(id, text).with_props(props));
        b.apply(&mut self.doc, Operation::InsertBlock { index, block })?;
        Ok(id)
    }

    /// Ctrl/Cmd+Enter splits the paragraph at the caret (replacing any selection) and starts
    /// the second half on a new page.
    pub fn insert_page_break(&mut self) -> Result<ChangeSet, EditorError> {
        self.guard_caret()?;
        let mut b = EditBuilder::default();
        let tail = self.split_at_caret(&mut b, |props| props.page_break_before = true)?;
        self.place_caret(tail);
        self.commit(b)
    }

    /// Insert > Section Break: splits the paragraph at the caret and starts a new section on
    /// the second half. The new section keeps the page setup, headers and columns of the one
    /// being left. One undo step.
    pub fn insert_section_break(&mut self) -> Result<ChangeSet, EditorError> {
        self.guard_caret()?;
        let current = self.caret_section();
        let section = self.section_at(current);
        let mut b = EditBuilder::default();
        let tail = self.split_at_caret(&mut b, |props| props.section_start = true)?;
        let index = current + 1;
        b.apply(&mut self.doc, Operation::AddSection { index, section })?;
        self.place_caret(tail);
        self.commit(b)
    }

    /// Rebuilds the table of contents from the headings without recording an undo step.
    /// For a document that was just created or opened (templates, importers), so the TOC
    /// matches before the first edit.
    pub fn refresh_table_of_contents(&mut self) -> Result<ChangeSet, EditorError> {
        let mut b = EditBuilder::default();
        b.dirty.structural = true;
        self.sync_toc(&mut b)?;
        b.dirty.structural = !b.forward.is_empty();
        Ok(b.dirty)
    }

    /// Inserts a table of contents at the caret: a "Contents" title followed by one entry per
    /// chapter heading. Existing entries are left alone. A second TOC is not inserted.
    pub fn insert_table_of_contents(&mut self) -> Result<ChangeSet, EditorError> {
        if self.doc.has_toc() {
            return Ok(ChangeSet::default());
        }
        let index = self.caret_block_index().unwrap_or(self.doc.body().len());
        let mut b = EditBuilder::default();
        let title = ParaProps {
            style: StyleId::TITLE,
            ..ParaProps::default()
        };
        let title = self.insert_paragraph(&mut b, index, "Contents", title)?;
        // A zero-target entry marks the TOC start; the commit replaces it with the chapter
        // entries and keeps them up to date afterwards.
        let marker = ParaProps {
            toc_target: Some(BlockId(0)),
            ..ParaProps::default()
        };
        self.insert_paragraph(&mut b, index + 1, "", marker)?;
        self.place_caret(DocPosition::new(title, 0));
        self.commit(b)
    }

    /// Attaches an empty footnote at the caret. Repeated calls add more notes to the same
    /// paragraph.
    pub fn insert_footnote(&mut self) -> Result<ChangeSet, EditorError> {
        self.insert_note(NoteKind::Footnote)
    }

    /// Attaches an empty endnote at the caret.
    pub fn insert_endnote(&mut self) -> Result<ChangeSet, EditorError> {
        self.insert_note(NoteKind::Endnote)
    }

    fn insert_note(&mut self, kind: NoteKind) -> Result<ChangeSet, EditorError> {
        let DocPosition { block, offset } = self.selection.head;
        let Some(paragraph) = self.doc.paragraph(block) else {
            return Ok(ChangeSet::default());
        };
        let mut notes = paragraph.notes().to_vec();
        let offset = offset.min(paragraph.len());
        notes.push(Note::plain(kind, offset, String::new()));
        self.apply_op(Operation::SetNotes { block, notes })
    }

    /// Replaces the caret paragraph's first footnote text.
    pub fn set_footnote_text(&mut self, text: String) -> Result<ChangeSet, EditorError> {
        let first = self
            .notes()
            .iter()
            .position(|note| note.kind == NoteKind::Footnote);
        match first {
            Some(index) => self.set_note_at(self.selection.head.block, index, text),
            None => Ok(ChangeSet::default()),
        }
    }

    /// The caret paragraph's first footnote text.
    pub fn footnote(&self) -> Option<&str> {
        self.doc
            .paragraph(self.selection.head.block)
            .and_then(Paragraph::note)
    }

    /// All notes on the caret paragraph.
    pub fn notes(&self) -> &[Note] {
        self.doc
            .paragraph(self.selection.head.block)
            .map_or(&[], Paragraph::notes)
    }

    /// Replaces note `index` in `block` with `text` (used by the Notes pane).
    pub fn set_note_at(
        &mut self,
        block: BlockId,
        index: usize,
        text: String,
    ) -> Result<ChangeSet, EditorError> {
        let Some(paragraph) = self.doc.paragraph(block) else {
            return Ok(ChangeSet::default());
        };
        let mut notes = paragraph.notes().to_vec();
        let Some(note) = notes.get_mut(index) else {
            return Ok(ChangeSet::default());
        };
        if note.text == text {
            return Ok(ChangeSet::default());
        }
        note.set_text(text);
        self.apply_op(Operation::SetNotes { block, notes })
    }

    /// The 1-based number of a note. Footnote and endnote numbers are separate.
    pub fn note_number(&self, kind: NoteKind, block: BlockId, offset: usize) -> Option<u32> {
        self.doc
            .paragraphs()
            .flat_map(|p| p.notes().iter().map(move |note| (p.id, note)))
            .filter(|(_, note)| note.kind == kind)
            .position(|(id, note)| id == block && note.offset == offset)
            .map(|index| index as u32 + 1)
    }

    /// The 1-based footnote number of paragraph `block`'s first footnote.
    pub fn footnote_number(&self, block: BlockId) -> Option<u32> {
        let paragraph = self.doc.paragraph(block)?;
        let note = paragraph
            .notes()
            .iter()
            .find(|note| note.kind == NoteKind::Footnote)?;
        self.note_number(NoteKind::Footnote, block, note.offset)
    }

    // ------------------------------------------------------------ bookmarks

    /// Every bookmark in document order, with its paragraph and index in that paragraph.
    pub fn bookmarks(&self) -> Vec<(BlockId, usize, Bookmark)> {
        self.doc
            .paragraphs()
            .flat_map(|p| {
                let bookmarks = p.bookmarks().iter().enumerate();
                bookmarks.map(|(index, bookmark)| (p.id, index, bookmark.clone()))
            })
            .collect()
    }

    /// Where a bookmark points, if the name exists.
    pub fn bookmark_position(&self, name: &str) -> Option<DocPosition> {
        self.doc.paragraphs().find_map(|p| {
            let bookmark = p.bookmark(name)?;
            Some(DocPosition::new(p.id, bookmark.offset))
        })
    }

    /// A fresh, unused name for a new bookmark: `Bookmark_1`, `Bookmark_2`, ...
    pub fn next_bookmark_name(&self) -> String {
        let mut number = 1u32;
        while self.bookmark_taken(&format!("Bookmark_{number}"), None) {
            number += 1;
        }
        format!("Bookmark_{number}")
    }

    /// Adds a bookmark at the caret and returns the name actually used (duplicates and
    /// invalid characters are repaired). Bookmark names are unique, case-insensitively.
    pub fn insert_bookmark(&mut self, name: &str) -> Result<(ChangeSet, String), EditorError> {
        let DocPosition { block, offset } = self.selection.head;
        let Some(paragraph) = self.doc.paragraph(block) else {
            return Ok((ChangeSet::default(), name.to_owned()));
        };
        if paragraph.props.toc_target.is_some() {
            return Err(EditorError::ReadOnly);
        }
        let offset = offset.min(paragraph.len());
        let name = self.unique_bookmark_name(name, None);
        let mut bookmarks = paragraph.bookmarks().to_vec();
        bookmarks.push(Bookmark {
            name: name.clone(),
            offset,
        });
        let change = self.apply_op(Operation::SetBookmarks { block, bookmarks })?;
        Ok((change, name))
    }

    /// Renames bookmark `index` in `block`. The new name is repaired like an inserted one.
    pub fn rename_bookmark(
        &mut self,
        block: BlockId,
        index: usize,
        name: &str,
    ) -> Result<ChangeSet, EditorError> {
        let Some(paragraph) = self.doc.paragraph(block) else {
            return Ok(ChangeSet::default());
        };
        let mut bookmarks = paragraph.bookmarks().to_vec();
        let Some(bookmark) = bookmarks.get_mut(index) else {
            return Ok(ChangeSet::default());
        };
        let name = self.unique_bookmark_name(name, Some((block, index)));
        if name == bookmark.name {
            return Ok(ChangeSet::default());
        }
        bookmark.name = name;
        self.apply_op(Operation::SetBookmarks { block, bookmarks })
    }

    /// Removes bookmark `index` in `block`.
    pub fn remove_bookmark(
        &mut self,
        block: BlockId,
        index: usize,
    ) -> Result<ChangeSet, EditorError> {
        let paragraph = self.doc.paragraph(block);
        match paragraph.and_then(|p| without(p.bookmarks(), index)) {
            Some(bookmarks) => self.apply_op(Operation::SetBookmarks { block, bookmarks }),
            None => Ok(ChangeSet::default()),
        }
    }

    /// A unique name based on `desired`, skipping the bookmark at `skip` (itself).
    /// Scanning the document is O(paragraphs), but this only runs on an explicit action.
    fn unique_bookmark_name(&self, desired: &str, skip: Option<(BlockId, usize)>) -> String {
        let base = sanitise_bookmark_name(desired);
        let mut candidate = base.clone();
        let mut number = 2u32;
        while self.bookmark_taken(&candidate, skip) {
            let suffix = format!("_{number}");
            let keep = 40usize.saturating_sub(suffix.len());
            candidate = format!("{}{suffix}", &base[..base.len().min(keep)]);
            number += 1;
        }
        candidate
    }

    fn bookmark_taken(&self, name: &str, skip: Option<(BlockId, usize)>) -> bool {
        self.doc.paragraphs().any(|p| {
            p.bookmarks().iter().enumerate().any(|(index, bookmark)| {
                bookmark.name.eq_ignore_ascii_case(name) && skip != Some((p.id, index))
            })
        })
    }

    // ------------------------------------------------------------ character formatting

    /// Lays `patch` over the selected text as one undoable step. With a caret, the patch is
    /// kept for the next text typed there instead (nothing changes yet). TOC entries are
    /// skipped: they are generated.
    pub fn format_selection(&mut self, patch: &CharFormat) -> Result<ChangeSet, EditorError> {
        let Some((start, end)) = self.selected_range() else {
            let caret = self.clamp(self.selection.head);
            let base = self.take_pending().unwrap_or_default();
            self.pending = Some((caret, base.overlay(patch)));
            return Ok(ChangeSet::default());
        };
        let changes: Vec<Operation> = self
            .pieces(start, end)
            .filter(|(p, range)| p.props.toc_target.is_none() && !range.is_empty())
            .filter_map(|(p, range)| {
                let (block, runs) = (p.id, p.runs_with(range, patch));
                (runs != p.runs()).then_some(Operation::SetRuns { block, runs })
            })
            .collect();
        let mut b = EditBuilder::default();
        for op in changes {
            b.apply(&mut self.doc, op)?;
        }
        self.commit(b)
    }

    /// Bold on unless the whole selection is already bold, then off.
    pub fn toggle_bold(&mut self) -> Result<ChangeSet, EditorError> {
        let on = self.char_summary().is_bold() != Some(true);
        self.format_selection(&CharFormat {
            weight: Some(if on { BOLD } else { REGULAR }),
            ..CharFormat::default()
        })
    }

    fn toggle_char_flag(
        &mut self,
        current: impl FnOnce(&CharSummary) -> Option<bool>,
        set: impl FnOnce(&mut CharFormat, bool),
    ) -> Result<ChangeSet, EditorError> {
        let on = current(&self.char_summary()) != Some(true);
        let mut fmt = CharFormat::default();
        set(&mut fmt, on);
        self.format_selection(&fmt)
    }

    pub fn toggle_italic(&mut self) -> Result<ChangeSet, EditorError> {
        self.toggle_char_flag(|s| s.italic, |f, on| f.italic = Some(on))
    }

    pub fn toggle_underline(&mut self) -> Result<ChangeSet, EditorError> {
        self.toggle_char_flag(|s| s.underline, |f, on| f.underline = Some(on))
    }

    pub fn toggle_strikethrough(&mut self) -> Result<ChangeSet, EditorError> {
        self.toggle_char_flag(|s| s.strikethrough, |f, on| f.strikethrough = Some(on))
    }

    /// The selection's resolved character formatting (see [`CharSummary`]). O(selected runs
    /// and paragraphs). A caret is O(1).
    pub fn char_summary(&self) -> CharSummary {
        remembered(&self.char_cache, self.summary_key(), || {
            self.work_out_char_summary()
        })
    }

    fn summary_key(&self) -> SummaryKey {
        (self.doc.revision(), self.selection, self.pending.clone())
    }

    fn work_out_char_summary(&self) -> CharSummary {
        let styles = &self.doc.styles;
        let resolved = |p: &Paragraph, f: &CharFormat| styles.resolve_char(p.props.style).apply(f);
        let met = if let Some((start, end)) = self.selected_range() {
            Met::new(
                self.pieces(start, end)
                    .filter(|(_, range)| !range.is_empty())
                    .flat_map(|(p, range)| {
                        // Cut the range at run boundaries; each piece has one resolved format.
                        let ends = p.runs().iter().flat_map(|r| [r.range.start, r.range.end]);
                        let mut starts = vec![range.start];
                        starts.extend(ends.filter(|at| range.start < *at && *at < range.end));
                        starts.sort_unstable();
                        starts.dedup();
                        starts
                            .into_iter()
                            .map(move |at| resolved(p, &p.format_of(at)))
                    }),
            )
        } else {
            self.caret_paragraph().and_then(|(caret, p)| {
                let mut f = p.format_for_typing_at(caret.offset);
                if let Some((at, patch)) = &self.pending
                    && *at == caret
                {
                    f = f.overlay(patch);
                }
                Met::new(std::iter::once(resolved(p, &f)))
            })
        };
        met.as_ref().map(CharSummary::of).unwrap_or_default()
    }

    /// Superscript (or subscript) on unless the whole selection already is, then back to
    /// the baseline.
    pub fn toggle_vertical(&mut self, v: VerticalAlign) -> Result<ChangeSet, EditorError> {
        let on = self.char_summary().vertical != Some(v);
        self.format_selection(&CharFormat {
            vertical: Some(if on { v } else { VerticalAlign::Baseline }),
            ..CharFormat::default()
        })
    }

    // ------------------------------------------------------------ paragraph formatting

    /// Indices of the paragraphs the selection touches (the caret's paragraph for a caret).
    fn selected_paragraphs(&self) -> Option<(usize, usize)> {
        let (start, end) = self.ordered_selection()?;
        Some((
            self.doc.index_of(start.block)?,
            self.doc.index_of(end.block)?,
        ))
    }

    /// Rewrites the properties of every selected paragraph with `f` (given its resolved
    /// formatting) as one undoable step. Unchanged paragraphs record nothing.
    fn edit_paragraphs(
        &mut self,
        f: impl Fn(&ResolvedPara, ParaProps) -> ParaProps,
    ) -> Result<ChangeSet, EditorError> {
        let Some((si, ei)) = self.selected_paragraphs() else {
            return Ok(ChangeSet::default());
        };
        let mut b = EditBuilder::default();
        for index in si..=ei {
            let Some(p) = self.doc.paragraph_at(index) else {
                continue;
            };
            let props = f(&self.doc.styles.resolve_props(&p.props), p.props);
            if props != p.props {
                b.toc |= props.outline_level != p.props.outline_level;
                let block = p.id;
                b.apply(&mut self.doc, Operation::SetParaProps { block, props })?;
            }
        }
        self.commit(b)
    }

    /// Lays `patch` over the selected paragraphs' direct formatting as one undoable step.
    /// A value equal to what the style gives is stored anyway: it is what the user chose.
    pub fn format_paragraphs(&mut self, patch: &ParaFormat) -> Result<ChangeSet, EditorError> {
        self.edit_paragraphs(|_, props| ParaProps {
            format: props.format.overlay(patch),
            ..props
        })
    }

    /// Moves the left indent of each selected paragraph by one [`INDENT_STEP_PT`] step
    /// (`direction` +1 or -1), never past the margin.
    pub fn indent(&mut self, direction: i8) -> Result<ChangeSet, EditorError> {
        let step = direction.signum();
        self.edit_paragraphs(|r, mut props| {
            if let Some(item) = &mut props.list {
                // In a list, indenting changes the item's level (Pages, Word).
                item.level = item.level.saturating_add_signed(step).min(MAX_LIST_LEVEL);
            } else {
                let left = r.indent_left_pt + f32::from(step) * INDENT_STEP_PT;
                props.format.indent_left_pt = Some(left.max(0.0));
            }
            props
        })
    }

    /// Page break before, on or off, for the selected paragraphs.
    pub fn set_page_break_before(&mut self, on: bool) -> Result<ChangeSet, EditorError> {
        self.edit_paragraphs(|_, props| ParaProps {
            page_break_before: on,
            ..props
        })
    }

    /// Applies paragraph style `style` to the selected paragraphs: their direct paragraph
    /// formatting is cleared (as in Pages, character formatting stays), and their heading
    /// level follows the style, so the table of contents picks up new headings.
    pub fn set_paragraph_style(&mut self, style: StyleId) -> Result<ChangeSet, EditorError> {
        if self.doc.styles.get(style).is_none() {
            return Err(EditorError::Model(ModelError::StyleNotFound(style)));
        }
        let level = self.doc.styles.outline_level(style);
        self.edit_paragraphs(|_, mut props| {
            if props.toc_target.is_none() {
                props.style = style;
                props.format = ParaFormat::default();
                props.outline_level = level;
            }
            props
        })
    }

    /// The part of paragraph `index` that "Update style to match" reads character formatting
    /// from: the selected text within it, or the whole paragraph for a caret.
    fn style_source_range(&self, index: usize) -> Range<usize> {
        match (self.doc.paragraph_at(index), self.selected_range()) {
            (Some(p), Some((start, end))) => {
                let part = part_between(p, start, end);
                part.start..part.end.max(part.start)
            }
            (Some(p), None) => 0..p.len(),
            (None, _) => 0..0,
        }
    }

    /// "Update style to match": folds the first selected paragraph's own formatting into
    /// its paragraph style, then clears it from that paragraph, as one undoable step. The
    /// character formatting that moves into the style is what the selected text shares (a
    /// size, say, set on only part of the paragraph). With a caret it is what the whole
    /// paragraph shares. Other paragraphs of the style change with it, keeping their own
    /// overrides.
    pub fn update_style_from_selection(&mut self) -> Result<ChangeSet, EditorError> {
        let Some((si, _)) = self.selected_paragraphs() else {
            return Ok(ChangeSet::default());
        };
        let range = self.style_source_range(si);
        let Some(p) = self.doc.paragraph_at(si) else {
            return Ok(ChangeSet::default());
        };
        let Some(mut style) = self.doc.styles.get(p.props.style).cloned() else {
            return Ok(ChangeSet::default());
        };
        let common = p.common_format(range.clone());
        let (block, id, mut props) = (p.id, p.props.style, p.props);
        if props.format.is_empty() && common.is_empty() {
            return Ok(ChangeSet::default());
        }
        let mut b = EditBuilder::default();
        if !common.is_empty() {
            let runs = p.runs_without(range, &common);
            style.char = style.char.overlay(&common);
            b.apply(&mut self.doc, Operation::SetRuns { block, runs })?;
        }
        style.para = style.para.overlay(&props.format);
        let style = Box::new(style);
        b.apply(&mut self.doc, Operation::SetStyle { id, style })?;
        if !props.format.is_empty() {
            props.format = ParaFormat::default();
            b.apply(&mut self.doc, Operation::SetParaProps { block, props })?;
        }
        self.commit(b)
    }

    /// Turns hyphenation on or off for the whole document (one undoable step). Paragraphs
    /// that set their own hyphenation keep it.
    pub fn set_document_hyphenation(&mut self, on: bool) -> Result<ChangeSet, EditorError> {
        let mut para = self.doc.styles.para_defaults;
        if para.hyphenate == on {
            return Ok(ChangeSet::default());
        }
        para.hyphenate = on;
        self.apply_op(Operation::SetParaDefaults { para })
    }

    /// The document's page setup. Every section shares it until per-section geometry arrives.
    pub fn page_setup(&self) -> PageSetup {
        self.doc.page_setup()
    }

    /// Remembers `word` as an accepted spelling for this document, as one undoable step.
    pub fn ignore_word(&mut self, word: &str) -> Result<ChangeSet, EditorError> {
        let lower = word.trim().to_lowercase();
        if lower.is_empty() || self.doc.ignored_words().contains(&lower) {
            return Ok(ChangeSet::default());
        }
        let mut words = self.doc.ignored_words().clone();
        words.insert(lower);
        self.apply_op(Operation::SetIgnoredWords { words })
    }

    /// Replaces the whole-document page numbering as one undo step.
    pub fn set_page_numbering(
        &mut self,
        numbering: PageNumbering,
    ) -> Result<ChangeSet, EditorError> {
        if self.doc.has_page_numbering() && self.doc.page_numbering() == numbering {
            return Ok(ChangeSet::default());
        }
        let numbering = numbering.clamped();
        let mut b = EditBuilder::default();
        b.apply(
            &mut self.doc,
            Operation::SetPageNumbering {
                numbering: Some(numbering),
            },
        )?;
        // The format exporters carry page numbers on sections; mirror the document-wide
        // setting into every section in the same undo step, so a save keeps it.
        for index in 0..self.doc.sections.len() {
            let mut section = self.section_at(index);
            section.page_numbers = numbering.show.then_some(numbering.position);
            section.hide_first_page = numbering.hide_first_page;
            section.first_page_number = Some(numbering.start_at);
            if section != self.doc.sections[index] {
                b.apply(&mut self.doc, Operation::SetSection { index, section })?;
            }
        }
        self.commit(b)
    }

    /// Applies `change` to every section as one undoable step. Nothing happens when they are
    /// all `done` already.
    fn edit_all_sections(
        &mut self,
        done: impl Fn(&Section) -> bool,
        change: impl Fn(&mut Section),
    ) -> Result<ChangeSet, EditorError> {
        if self.doc.sections.iter().all(done) {
            return Ok(ChangeSet::default());
        }
        let mut b = EditBuilder::default();
        for index in 0..self.doc.sections.len() {
            let mut section = self.section_at(index);
            change(&mut section);
            b.apply(&mut self.doc, Operation::SetSection { index, section })?;
        }
        self.commit(b)
    }

    /// Sets paper, orientation and margins for the whole document as one undoable step. The
    /// app draws every page from section 0's setup, so applying it to every section keeps the
    /// document consistent (and round-trippable once the format crates land).
    pub fn set_page_setup(&mut self, setup: PageSetup) -> Result<ChangeSet, EditorError> {
        self.edit_all_sections(|s| s.page == setup, |s| s.page = setup)
    }

    /// Index of the section the caret is in, if there is one.
    fn section_at_caret(&self) -> Option<usize> {
        let index = self.doc.index_of(self.caret().block)?;
        Some(self.doc.section_of(index)).filter(|section| *section < self.doc.sections.len())
    }

    /// The page setup of the section the caret is in.
    pub fn page_setup_at_caret(&self) -> PageSetup {
        self.section_at_caret()
            .map_or_else(|| self.doc.page_setup(), |i| self.doc.sections[i].page)
    }

    /// Applies a page setup to the caret's section only. Other sections keep their own.
    pub fn set_page_setup_at_caret(&mut self, setup: PageSetup) -> Result<ChangeSet, EditorError> {
        match self.section_at_caret() {
            Some(index) => {
                self.edit_section_with(index, EditKind::Other, |section| section.page = setup)
            }
            None => Ok(ChangeSet::default()),
        }
    }

    /// The document's watermark (the first section's, the app sets them all together).
    pub fn watermark(&self) -> Option<&libertum_model::Watermark> {
        self.doc.sections.first()?.watermark.as_ref()
    }

    /// Sets (or, with `None`, removes) the watermark on every section, as one undoable step.
    pub fn set_watermark(
        &mut self,
        watermark: Option<libertum_model::Watermark>,
    ) -> Result<ChangeSet, EditorError> {
        self.edit_all_sections(
            |s| s.watermark == watermark,
            |s| s.watermark = watermark.clone(),
        )
    }

    /// The document's language tag (the first section's, the app sets them all together).
    pub fn language(&self) -> Option<&str> {
        self.doc.sections.first()?.language.as_deref()
    }

    /// The document's second language tag, if it has one.
    pub fn language2(&self) -> Option<&str> {
        self.doc.sections.first()?.language2.as_deref()
    }

    /// Sets (or, with `None`, clears) the language on every section, as one undoable step.
    /// A tag [`libertum_model::language_tag`] rejects clears it. The second language stays,
    /// unless it is now the same as the first.
    pub fn set_language(&mut self, tag: Option<&str>) -> Result<ChangeSet, EditorError> {
        let second = self.language2().map(str::to_owned);
        self.set_languages(tag, second.as_deref())
    }

    /// Sets the first and second language on every section, as one undoable step. A second
    /// that equals the first, or is not a tag, is dropped.
    pub fn set_languages(
        &mut self,
        first: Option<&str>,
        second: Option<&str>,
    ) -> Result<ChangeSet, EditorError> {
        let tag = first.and_then(libertum_model::language_tag);
        let second = second
            .and_then(libertum_model::language_tag)
            .filter(|s| tag.as_ref() != Some(s));
        let mut change = self.edit_all_sections(
            |s| s.language == tag && s.language2 == second,
            |s| {
                s.language = tag.clone();
                s.language2 = second.clone();
            },
        )?;
        // The language picks the regional font for Chinese, Japanese and Korean text, so
        // every paragraph is laid out again when it changes.
        change.all_styles |= change.sections;
        Ok(change)
    }

    /// Whether the document's text runs vertically (the first section's, the app sets them
    /// all together).
    pub fn vertical_text(&self) -> bool {
        self.doc.sections.first().is_some_and(|s| s.vertical)
    }

    /// Turns vertical text on or off for every section, as one undoable step. The page is
    /// laid out again, since the text flows along the page's other axis.
    pub fn set_vertical_text(&mut self, on: bool) -> Result<ChangeSet, EditorError> {
        let mut change = self.edit_all_sections(|s| s.vertical == on, |s| s.vertical = on)?;
        change.all_styles |= change.sections;
        Ok(change)
    }

    /// The document's page colour (the first section's, the app sets them all together).
    pub fn page_colour(&self) -> Option<[u8; 4]> {
        self.doc.sections.first()?.page_colour
    }

    /// Sets (or, with `None`, removes) the page colour on every section, as one undoable
    /// step. The colour is stored opaque: a page has nothing behind it to show through.
    pub fn set_page_colour(&mut self, colour: Option<[u8; 4]>) -> Result<ChangeSet, EditorError> {
        let colour = colour.map(|[r, g, b, _]| [r, g, b, 255]);
        self.edit_all_sections(|s| s.page_colour == colour, |s| s.page_colour = colour)
    }

    /// Turns the document's default ligature use on (standard ligatures) or off, one undoable
    /// step. Runs that set their own ligatures keep them.
    pub fn set_document_ligatures(
        &mut self,
        ligatures: Ligatures,
    ) -> Result<ChangeSet, EditorError> {
        let mut char = self.doc.styles.defaults.clone();
        if char.ligatures == ligatures {
            return Ok(ChangeSet::default());
        }
        char.ligatures = ligatures;
        self.apply_op(Operation::SetCharDefaults { char })
    }

    /// Makes the selected paragraphs items of a `style` list, or (`None`) removes them from
    /// their lists, as one undoable step. They join the list of the paragraph before the
    /// selection when it has the same style (so a list continues), and otherwise start a new
    /// one. Items keep their levels. TOC entries are skipped.
    pub fn set_list(&mut self, style: Option<ListStyle>) -> Result<ChangeSet, EditorError> {
        let Some((si, _)) = self.selected_paragraphs() else {
            return Ok(ChangeSet::default());
        };
        let list = style.map(|style| {
            let group_at = |index: usize| {
                let item = self.doc.paragraph_at(index)?.props.list?;
                (item.style == style).then_some(item.group)
            };
            let before = si.checked_sub(1).and_then(group_at);
            let group = before.or_else(|| group_at(si));
            ListItem {
                style,
                level: 0,
                group: group.unwrap_or_else(|| self.doc.alloc_id().0),
            }
        });
        self.edit_paragraphs(|_, mut props| {
            if props.toc_target.is_none() {
                let level = props.list.map_or(0, |l| l.level);
                props.list = list.map(|item| ListItem { level, ..item });
            }
            props
        })
    }

    /// True when the caret is in an empty list item.
    fn caret_in_empty_list_item(&self) -> bool {
        self.caret_paragraph()
            .is_some_and(|(_, p)| p.is_empty() && p.props.list.is_some())
    }

    /// True when Tab should change the list level: the caret is at the start of a list item,
    /// or the selection covers list items.
    pub fn tab_changes_list_level(&self) -> bool {
        let Some((si, ei)) = self.selected_paragraphs() else {
            return false;
        };
        let in_list = |i: usize| {
            self.doc
                .paragraph_at(i)
                .is_some_and(|p| p.props.list.is_some())
        };
        let applies = self.has_selection() || self.clamp(self.selection.head).offset == 0;
        applies && (si..=ei).any(in_list)
    }

    /// The selected paragraphs' resolved formatting (see [`ParaSummary`]). O(selected
    /// paragraphs).
    pub fn para_summary(&self) -> ParaSummary {
        remembered(&self.para_cache, self.summary_key(), || {
            self.work_out_para_summary()
        })
    }

    fn work_out_para_summary(&self) -> ParaSummary {
        let Some((si, ei)) = self.selected_paragraphs() else {
            return ParaSummary::default();
        };
        let selected = (si..=ei).filter_map(|index| self.doc.paragraph_at(index));
        // Only what the summary shows: a list's group or a contents entry's target differs in
        // almost every paragraph, and `Met` compares each new format with all those before it.
        let shown = |p: &Paragraph| ParaProps {
            style: p.props.style,
            page_break_before: p.props.page_break_before,
            list: p.props.list.map(|item| ListItem { group: 0, ..item }),
            ..ParaProps::default()
        };
        let met = Met::new(selected.map(|p| (shown(p), self.doc.styles.resolve_props(&p.props))));
        let differs_from_style = self.doc.paragraph_at(si).is_some_and(|p| {
            !p.props.format.is_empty() || !p.common_format(self.style_source_range(si)).is_empty()
        });
        met.map(|met| ParaSummary::of(&met, differs_from_style))
            .unwrap_or_default()
    }

    /// Properties for the paragraph Return starts at `at`: at the end of a paragraph whose
    /// style names a next style (a heading followed by body text), that style with no direct
    /// formatting. Otherwise [`ParaProps::for_split_tail`].
    fn split_tail_props(&self, at: DocPosition) -> Option<ParaProps> {
        let p = self.doc.paragraph(at.block)?;
        let mut tail = p.props.for_split_tail(at.offset, p.len());
        let next = self.doc.styles.next_style(p.props.style);
        if at.offset >= p.len() && next != p.props.style {
            tail.style = next;
            tail.outline_level = self.doc.styles.outline_level(next);
            tail.format = ParaFormat::default();
        }
        Some(tail)
    }

    /// The pending caret formatting, if the caret is still where it was chosen.
    fn take_pending(&mut self) -> Option<CharFormat> {
        let caret = self.clamp(self.selection.head);
        self.pending
            .take()
            .filter(|(at, _)| *at == caret && self.selection.is_collapsed())
            .map(|(_, f)| f)
    }

    /// Index of the section the caret is in.
    pub fn caret_section(&self) -> usize {
        self.doc
            .index_of(self.clamp(self.selection.head).block)
            .map_or(0, |i| self.doc.section_of(i))
    }

    /// Replaces section `index` as one undoable step (Insert > Page Number).
    pub fn set_section(
        &mut self,
        index: usize,
        section: Section,
    ) -> Result<ChangeSet, EditorError> {
        self.edit_section_with(index, EditKind::Other, |current| *current = section)
    }

    /// Number of text columns in section `index`, clamped to 1..=12, as one undoable step.
    pub fn set_columns(&mut self, index: usize, columns: u8) -> Result<ChangeSet, EditorError> {
        self.edit_section_with(index, EditKind::Other, |section| {
            section.set_columns(columns)
        })
    }

    /// Space between columns in section `index`, points, as one undoable step.
    pub fn set_column_gutter(&mut self, index: usize, pt: f32) -> Result<ChangeSet, EditorError> {
        self.edit_section_with(index, EditKind::Other, |section| {
            section.set_column_gutter(pt);
        })
    }

    // ------------------------------------------------------------ headers and footers

    /// A copy of section `index` (the default section when it does not exist).
    fn section_at(&self, index: usize) -> Section {
        self.doc.sections.get(index).cloned().unwrap_or_default()
    }

    /// Applies `change` to section `index` as one undoable step. Consecutive typed changes to
    /// the same section coalesce in the history, so typing a header is one undo step.
    fn edit_section_with(
        &mut self,
        index: usize,
        kind: EditKind,
        change: impl FnOnce(&mut Section),
    ) -> Result<ChangeSet, EditorError> {
        let mut section = self.section_at(index);
        change(&mut section);
        if self.doc.sections.get(index) == Some(&section) {
            return Ok(ChangeSet::default());
        }
        let mut b = EditBuilder::default();
        b.apply(&mut self.doc, Operation::SetSection { index, section })?;
        self.commit_at(b, kind, Instant::now())
    }

    /// Sets the text of section `index`'s header or footer variant, as one undoable step.
    /// Turning a header on by typing into it creates the default variant if there is none.
    pub fn set_header_footer_text(
        &mut self,
        index: usize,
        kind: HfKind,
        variant: HfVariant,
        text: String,
    ) -> Result<ChangeSet, EditorError> {
        self.edit_section_with(index, EditKind::Typing, |section| {
            let set = section.header_footer_mut(kind);
            show_header_footer(set, true);
            set.get_mut(variant)
                .get_or_insert_with(|| HeaderFooter::new(""))
                .text = text;
        })
    }

    /// Shows or hides section `index`'s header or footer (the Document pane's checkbox).
    /// Turning it off keeps the first-page and even-page text for when it is turned back on.
    pub fn set_header_footer_enabled(
        &mut self,
        index: usize,
        kind: HfKind,
        on: bool,
    ) -> Result<ChangeSet, EditorError> {
        self.edit_section_with(index, EditKind::Other, |section| {
            show_header_footer(section.header_footer_mut(kind), on);
        })
    }

    /// Switches the section's first page to its own header and footer (Word's "Different
    /// first page"). Turning it on gives both an empty first-page entry to type into.
    pub fn set_different_first_page(
        &mut self,
        index: usize,
        on: bool,
    ) -> Result<ChangeSet, EditorError> {
        self.edit_section_with(index, EditKind::Other, |section| {
            use_variant(section, HfVariant::First, on);
        })
    }

    /// Switches even pages to their own header and footer (Word's "Different odd & even
    /// pages"). Turning it on gives both an empty even-page entry to type into.
    pub fn set_different_even_odd(
        &mut self,
        index: usize,
        on: bool,
    ) -> Result<ChangeSet, EditorError> {
        self.edit_section_with(index, EditKind::Other, |section| {
            use_variant(section, HfVariant::Even, on);
        })
    }

    /// Sets the distance from the page edge to the header (top) or footer (bottom) for the
    /// whole document, in points, as one undoable step.
    pub fn set_header_footer_distance(
        &mut self,
        kind: HfKind,
        pt: f32,
    ) -> Result<ChangeSet, EditorError> {
        let pt = pt.max(0.0);
        self.edit_all_sections(
            |s| (s.header_footer_distance(kind) - pt).abs() < 0.01,
            |s| s.set_header_footer_distance(kind, pt),
        )
    }

    /// Typing, deleting or splitting inside a generated table-of-contents entry is refused.
    fn guard_caret(&self) -> Result<(), EditorError> {
        if self.has_selection() {
            return match self.selected_paragraphs() {
                Some((si, ei)) => self.guard_range(si, ei),
                None => Ok(()),
            };
        }
        if self.is_toc(self.clamp(self.selection.head).block) {
            return Err(EditorError::ReadOnly);
        }
        Ok(())
    }

    /// Deleting blocks `si..=ei` may not touch a TOC entry or merge away a section start.
    fn guard_range(&self, si: usize, ei: usize) -> Result<(), EditorError> {
        for index in si..=ei {
            let Some(p) = self.doc.paragraph_at(index) else {
                continue;
            };
            if p.props.toc_target.is_some() {
                return Err(EditorError::ReadOnly);
            }
            if index > si && p.props.section_start {
                return Err(EditorError::SectionBoundary);
            }
        }
        Ok(())
    }

    fn guard_merge(&self, first: BlockId, second: BlockId) -> Result<(), EditorError> {
        if self.is_toc(first) || self.is_toc(second) {
            return Err(EditorError::ReadOnly);
        }
        if self.doc.para_props(second).is_some_and(|p| p.section_start) {
            return Err(EditorError::SectionBoundary);
        }
        Ok(())
    }

    fn is_toc(&self, id: BlockId) -> bool {
        self.doc
            .para_props(id)
            .is_some_and(|p| p.toc_target.is_some())
    }

    /// Keeps the table of contents in step with the chapter headings, inside the same
    /// transaction as the edit that changed them, so undo restores both together (a separate
    /// update would shift block indices under the undo history).
    ///
    /// The TOC is the first contiguous run of entry paragraphs. Only chapter headings
    /// (outline level 1) are listed. An empty placeholder entry (target `BlockId(0)`) keeps
    /// the TOC's place when there are none. Page numbers are not stored: layout resolves
    /// them like a page-number field. Runs only when the edit was structural or touched a
    /// heading, so ordinary typing stays O(1).
    fn sync_toc(&mut self, b: &mut EditBuilder) -> Result<(), EditorError> {
        if !self.doc.has_toc() {
            return Ok(());
        }
        let relevant = b.dirty.structural
            || b.toc
            || b.dirty
                .dirty
                .iter()
                .any(|id| self.doc.para_props(*id).is_some_and(|p| p.is_heading()));
        if !relevant {
            return Ok(());
        }
        let body = self.doc.body();
        let is_entry = |p: &Paragraph| p.props.toc_target.is_some();
        let first = |block: &Block| block.as_paragraph().is_some_and(is_entry);
        let Some(start) = body.iter().position(first) else {
            return Ok(());
        };
        let entries: Vec<&Paragraph> = body
            .iter()
            .skip(start)
            .filter_map(Block::as_paragraph)
            .take_while(|p| is_entry(p))
            .collect();
        // The "Contents" title sits just above the first entry and may use a heading style
        // for its look; it is the list's title, not an entry in it.
        let title_block = start.checked_sub(1).and_then(|index| body.id_at(index));
        // Every heading level the document styles produce (Heading 1 to 4 and imported
        // deeper levels) is listed; the entry's own left indent shows its depth.
        let mut desired: Vec<(BlockId, &str, Option<f32>)> = body
            .iter()
            .filter_map(Block::as_paragraph)
            .filter(|p| !is_entry(p) && Some(p.id) != title_block)
            .filter_map(|p| {
                let level = p.props.outline_level.filter(|l| (1..=9).contains(l))?;
                let indent = (level > 1).then(|| f32::from(level - 1) * 18.0);
                Some((p.id, p.text(), indent))
            })
            .collect();
        if desired.is_empty() {
            desired.push((BlockId(0), "", None));
        }
        if entries.len() == desired.len() {
            let mut changes = Vec::new();
            for (entry, (target, text, indent)) in entries.into_iter().zip(desired) {
                let (block, mut props) = (entry.id, entry.props);
                if props.toc_target != Some(target) || props.format.indent_left_pt != indent {
                    props.toc_target = Some(target);
                    props.format.indent_left_pt = indent;
                    changes.push(Operation::SetParaProps { block, props });
                }
                if entry.text() != text && !entry.is_empty() {
                    let range = 0..entry.len();
                    changes.push(Operation::DeleteRange { block, range });
                }
                if entry.text() != text && !text.is_empty() {
                    changes.push(Operation::InsertText {
                        block,
                        offset: 0,
                        text: text.to_owned(),
                        format: None,
                    });
                }
            }
            for op in changes {
                b.apply(&mut self.doc, op)?;
            }
            return Ok(());
        }
        let template = entries[0].props;
        let new: Vec<(ParaProps, String)> = desired
            .into_iter()
            .map(|(target, text, indent)| {
                let mut props = template;
                props.toc_target = Some(target);
                props.outline_level = None;
                props.format.indent_left_pt = indent;
                (props, text.to_owned())
            })
            .collect();
        // Entries that stay as they are at the start and the end of the list are left alone, so
        // one heading more or less does not replace a long list.
        let same = |(entry, (props, text)): &(&&Paragraph, &(ParaProps, String))| {
            entry.props == *props && entry.text() == text
        };
        let head = entries.iter().zip(&new).take_while(same).count();
        let rest = entries.len().min(new.len()) - head;
        let tail = entries.iter().rev().zip(new.iter().rev());
        let tail = tail.take(rest).take_while(same).count();
        let old: Vec<BlockId> = entries[head..entries.len() - tail]
            .iter()
            .map(|p| p.id)
            .collect();
        // After the last entry kept: a table or a box may stand between the entries.
        let kept = head.checked_sub(1).map(|last| entries[last].id);
        let at = kept
            .and_then(|id| body.index_of(id))
            .map_or(start, |index| index + 1);
        self.batched(|ed| {
            for block in old.into_iter().rev() {
                b.apply(&mut ed.doc, Operation::RemoveBlock { block })?;
            }
            for (index, (props, text)) in (at..).zip(&new[head..new.len() - tail]) {
                ed.insert_paragraph(b, index, text, *props)?;
            }
            Ok(())
        })
    }

    /// Replaces byte ranges of one paragraph's text, as one undoable step ("Revert to
    /// posted" in compare mode). The ranges must not overlap. They are applied from the last
    /// to the first, so every range is an offset into the paragraph as it is now. Inserted
    /// text takes the formatting of the character before it. The caret lands after the first
    /// replacement.
    pub fn replace_in_paragraph(
        &mut self,
        block: BlockId,
        edits: &[(Range<usize>, String)],
    ) -> Result<ChangeSet, EditorError> {
        let mut ordered: Vec<&(Range<usize>, String)> = edits.iter().collect();
        ordered.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
        let mut b = EditBuilder::default();
        for (range, text) in &ordered {
            let at = DocPosition::new(block, range.start);
            b.delete(&mut self.doc, block, range.clone())?;
            b.insert(&mut self.doc, at, text, None)?;
        }
        if let Some((range, text)) = ordered.last() {
            self.selection = Selection::caret(DocPosition::new(block, range.start + text.len()));
        }
        self.commit(b)
    }

    /// Removes the top-level paragraphs `remove` and puts body paragraphs holding `texts` in
    /// their place, as one undoable step ("Revert to posted" for whole paragraphs). With
    /// nothing to remove, the new paragraphs go after `after`, or else before `before`, or
    /// else at the start. The document always keeps at least one paragraph. The caret lands
    /// at the start of the first new paragraph (or where the removed ones were).
    pub fn replace_paragraphs(
        &mut self,
        remove: &[BlockId],
        after: Option<BlockId>,
        before: Option<BlockId>,
        texts: &[String],
    ) -> Result<ChangeSet, EditorError> {
        // A neighbour in a table stands for the whole table.
        let index_of = |id: BlockId| {
            let at = self.doc.location_of(id);
            at.map(|at| at.block).ok_or(ModelError::BlockNotFound(id))
        };
        let index = match (remove.first(), after, before) {
            (Some(first), _, _) => index_of(*first)?,
            (None, Some(after), _) => index_of(after)? + 1,
            (None, None, Some(before)) => index_of(before)?,
            (None, None, None) => 0,
        };
        let mut b = EditBuilder::default();
        for id in remove.iter().rev() {
            b.apply(&mut self.doc, Operation::RemoveBlock { block: *id })?;
        }
        let mut texts: Vec<&str> = texts.iter().map(String::as_str).collect();
        if texts.is_empty() && self.doc.body().is_empty() {
            texts.push("");
        }
        let mut first_new = None;
        for (at, text) in (index..).zip(texts) {
            let id = self.insert_paragraph(&mut b, at, text, ParaProps::default())?;
            first_new.get_or_insert(id);
        }
        let caret_block = first_new.or_else(|| {
            let last = self.doc.body().len().checked_sub(1)?;
            self.doc.body().id_at(index.min(last))
        });
        if let Some(block) = caret_block {
            self.selection = Selection::caret(DocPosition::new(block, 0));
        }
        self.commit(b)
    }

    /// Inserts another document's body after the caret's top-level block, as one undoable
    /// step (Import Chapter). Every block gets a fresh id. Paragraph styles are matched by
    /// name (a name this document lacks becomes Body). List groups move past the ones in use,
    /// generated contents entries and bookmarks whose names are taken are left out. Returns
    /// the change. The caret moves to the start of the first inserted paragraph.
    pub fn insert_document(&mut self, source: &Document) -> Result<ChangeSet, EditorError> {
        let at = self
            .caret_block_index()
            .map_or(self.doc.body().len(), |index| index + 1);
        let mut adopter = Adopter::new(&self.doc, &style_names(source));
        let is_entry = |p: &Paragraph| p.props.toc_target.is_some();
        let blocks = source
            .body()
            .iter()
            .filter(|block| !block.as_paragraph().is_some_and(is_entry));
        let mut b = EditBuilder::default();
        let mut first_paragraph = None;
        for (index, block) in (at..).zip(blocks) {
            match block.clone() {
                Block::Paragraph(mut p) => {
                    p.id = self.doc.alloc_id();
                    adopter.adopt(&mut p);
                    first_paragraph.get_or_insert(p.id);
                    let block = Block::Paragraph(p);
                    b.apply(&mut self.doc, Operation::InsertBlock { index, block })?;
                }
                Block::Table(mut table) => {
                    table.id = self.doc.alloc_id();
                    for p in cell_paragraphs_mut(&mut table) {
                        p.id = self.doc.alloc_id();
                        adopter.adopt(p);
                    }
                    b.apply(&mut self.doc, Operation::InsertTable { index, table })?;
                }
            }
        }
        if let Some(block) = first_paragraph {
            self.selection = Selection::caret(DocPosition::new(block, 0));
        }
        self.commit(b)
    }

    /// Applies one operation as an undo step of its own.
    fn apply_op(&mut self, op: Operation) -> Result<ChangeSet, EditorError> {
        let mut b = EditBuilder::default();
        b.apply(&mut self.doc, op)?;
        self.commit(b)
    }

    /// Brings the TOC up to date, then records the transaction.
    fn commit(&mut self, b: EditBuilder) -> Result<ChangeSet, EditorError> {
        self.commit_at(b, EditKind::Other, Instant::now())
    }

    fn commit_at(
        &mut self,
        mut b: EditBuilder,
        kind: EditKind,
        now: Instant,
    ) -> Result<ChangeSet, EditorError> {
        self.sync_toc(&mut b)?;
        Ok(self.record(b, kind, now))
    }

    /// Puts the transaction in the undo history, unless it did nothing.
    fn record(&mut self, b: EditBuilder, kind: EditKind, now: Instant) -> ChangeSet {
        if !b.forward.is_empty() {
            let entry = HistoryEntry::new(b.forward, b.inverse, kind);
            self.history.record(entry, now);
        }
        b.dirty
    }

    // ------------------------------------------------------------ clipboard

    /// Copy: the selected text, or `None` for a caret.
    pub fn copy(&self) -> Option<String> {
        self.selected_text()
    }

    /// Cut: returns the removed text.
    pub fn cut(&mut self) -> Result<Option<String>, EditorError> {
        let Some(text) = self.selected_text() else {
            return Ok(None);
        };
        self.delete_selection_transaction(Instant::now())?;
        Ok(Some(text))
    }

    /// Paste plain text. Rich clipboard formats are out of scope for v1 (PLAN §4.3).
    pub fn paste(&mut self, text: &str) -> Result<ChangeSet, EditorError> {
        self.insert_text(text)
    }

    // ------------------------------------------------------------ movement

    pub fn move_left(&mut self, extend: bool) {
        if !extend && self.has_selection() {
            if let Some((start, _)) = self.ordered_selection() {
                self.selection = Selection::caret(start);
            }
        } else if let Some(pos) = self.previous_position(self.selection.head) {
            self.set_caret(pos, extend);
        }
    }

    pub fn move_right(&mut self, extend: bool) {
        if !extend && self.has_selection() {
            if let Some((_, end)) = self.ordered_selection() {
                self.selection = Selection::caret(end);
            }
        } else if let Some(pos) = self.next_position(self.selection.head) {
            self.set_caret(pos, extend);
        }
    }

    pub fn move_word_left(&mut self, extend: bool) {
        let Some((caret, p)) = self.caret_paragraph() else {
            return;
        };
        let offset = prev_word_boundary(p.text(), caret.offset);
        if offset != caret.offset {
            self.set_caret(DocPosition::new(caret.block, offset), extend);
        } else if let Some(prev) = self.previous_block(caret.block) {
            self.set_caret(self.end_of(prev), extend);
        }
    }

    pub fn move_word_right(&mut self, extend: bool) {
        let Some((caret, p)) = self.caret_paragraph() else {
            return;
        };
        let offset = next_word_boundary(p.text(), caret.offset);
        if offset != caret.offset {
            self.set_caret(DocPosition::new(caret.block, offset), extend);
        } else if let Some(next) = self.next_block(caret.block) {
            self.set_caret(DocPosition::new(next, 0), extend);
        }
    }

    pub fn move_line_start(&mut self, extend: bool) {
        let caret = self.clamp(self.selection.head);
        self.set_caret(DocPosition::new(caret.block, 0), extend);
    }

    pub fn move_line_end(&mut self, extend: bool) {
        let caret = self.clamp(self.selection.head);
        self.set_caret(self.end_of(caret.block), extend);
    }

    /// Paragraph-level up/down. Visual-line movement is provided by the app through layout
    /// hit-testing (`set_caret`), because only layout knows where a visual line starts.
    pub fn move_paragraph(&mut self, delta: isize, extend: bool) {
        let caret = self.clamp(self.selection.head);
        let index = self.doc.index_of(caret.block);
        let target = index.and_then(|index| index.checked_add_signed(delta));
        if let Some(p) = target.and_then(|index| self.doc.paragraph_at(index)) {
            self.set_caret(DocPosition::new(p.id, caret.offset), extend);
        }
    }

    pub fn move_doc_start(&mut self, extend: bool) {
        if let Some(id) = self.doc.first_id() {
            self.set_caret(DocPosition::new(id, 0), extend);
        }
    }

    pub fn move_doc_end(&mut self, extend: bool) {
        if let Some(id) = self.doc.last_id() {
            self.set_caret(self.end_of(id), extend);
        }
    }

    /// The x position (page points) that Up/Down aim for, kept across a run of vertical moves
    /// so passing through a short line does not lose the column. Any other movement or edit
    /// clears it.
    pub fn preferred_x(&self) -> Option<f32> {
        self.preferred_x
    }

    // ------------------------------------------------------------ tables

    /// Index of the top-level block the caret is in: its paragraph, or the table around it.
    fn caret_block_index(&self) -> Option<usize> {
        let caret = self.clamp(self.selection.head);
        self.doc.location_of(caret.block).map(|at| at.block)
    }

    /// Inserts a fresh `rows`×`columns` table after the caret's block (or after the table the
    /// caret is in) and puts the caret in its first cell. A paragraph follows a table at the
    /// end of the document, so there is always somewhere to type below it.
    pub fn insert_table(
        &mut self,
        rows: usize,
        columns: usize,
        width_pt: f32,
    ) -> Result<ChangeSet, EditorError> {
        let Some(block_index) = self.caret_block_index() else {
            return Ok(ChangeSet::default());
        };
        let index = block_index + 1;
        let table = self.doc.new_table(rows, columns, width_pt);
        let first = table.rows.first().and_then(first_paragraph_id);
        let mut b = EditBuilder::default();
        b.apply(&mut self.doc, Operation::InsertTable { index, table })?;
        if self.doc.body().at(index + 1).is_none() {
            self.insert_paragraph(&mut b, index + 1, "", ParaProps::default())?;
        }
        Ok(self.finish_table_edit(b, first.map(|id| DocPosition::new(id, 0))))
    }

    /// Records a change to a table and puts the caret at `caret`, when there is such a place.
    /// The contents table lists body headings only, so it needs no update.
    fn finish_table_edit(&mut self, b: EditBuilder, caret: Option<DocPosition>) -> ChangeSet {
        if let Some(at) = caret {
            self.selection = Selection::caret(at);
        }
        self.preferred_x = None;
        self.record(b, EditKind::Other, Instant::now())
    }

    /// Inserts a text box or chapter item after the caret's block (or after the table or box
    /// the caret is in), so what follows moves down and nothing is overwritten. The caret goes
    /// into the body, ready to type. A chapter item's title is already filled in and is edited
    /// like any text. A paragraph follows it at the end of the document.
    pub fn insert_box(&mut self, kind: BoxKind, width_pt: f32) -> Result<ChangeSet, EditorError> {
        let Some(block_index) = self.caret_block_index() else {
            return Ok(ChangeSet::default());
        };
        let mut index = block_index + 1;
        let table = self.doc.new_box(kind, width_pt);
        let mut b = EditBuilder::default();
        // Two tables that touch are one table to RTF and to Word, so a paragraph goes
        // between a box and a table on either side of it.
        let is_table = |block: &Block| block.as_table().is_some();
        if self.doc.body().at(block_index).is_some_and(is_table) {
            self.insert_paragraph(&mut b, index, "", ParaProps::default())?;
            index += 1;
        }
        let body = table.rows.last().and_then(first_paragraph_id);
        b.apply(&mut self.doc, Operation::InsertTable { index, table })?;
        if self.doc.body().at(index + 1).is_none_or(is_table) {
            self.insert_paragraph(&mut b, index + 1, "", ParaProps::default())?;
        }
        Ok(self.finish_table_edit(b, body.map(|id| DocPosition::new(id, 0))))
    }

    /// The cell the caret is in, with a copy of its table to change.
    fn caret_table(&self) -> Option<(TableCellLocation, Table)> {
        let at = self.caret_cell()?;
        Some((at, self.doc.table(at.table)?.clone()))
    }

    /// A row of `columns` empty cells.
    fn empty_row(&mut self, columns: usize) -> TableRow {
        let cells = (0..columns)
            .map(|_| TableCell::new(Paragraph::new(self.doc.alloc_id(), "")))
            .collect();
        TableRow {
            cells,
            min_height_pt: 0.0,
            keep_together: true,
        }
    }

    /// Tab (or Shift+Tab) in a table cell: move to the next (previous) cell. Tab in the last
    /// cell adds a row, as Word does.
    pub fn tab_in_table(&mut self, backwards: bool) -> Result<ChangeSet, EditorError> {
        let Some((cell, mut table)) = self.caret_table() else {
            return Ok(ChangeSet::default());
        };
        let target = if backwards {
            previous_cell(&table, cell.row, cell.cell)
        } else {
            next_cell(&table, cell.row, cell.cell)
        };
        if let Some((row, index)) = target {
            self.move_to_cell(cell.table, row, index, backwards);
            return Ok(ChangeSet::default());
        }
        if backwards || table.box_kind().is_some() {
            return Ok(ChangeSet::default());
        }
        let row = table.rows.len();
        table.rows.push(self.empty_row(table.columns().max(1)));
        self.replace_table(table, row, 0)
    }

    pub fn insert_row_below(&mut self) -> Result<ChangeSet, EditorError> {
        self.insert_row(true)
    }

    pub fn insert_row_above(&mut self) -> Result<ChangeSet, EditorError> {
        self.insert_row(false)
    }

    fn insert_row(&mut self, below: bool) -> Result<ChangeSet, EditorError> {
        let Some((cell, mut table)) = self.caret_table() else {
            return Ok(ChangeSet::default());
        };
        let columns = table.columns().max(1);
        let row = (cell.row + usize::from(below)).min(table.rows.len());
        table.rows.insert(row, self.empty_row(columns));
        let caret_row = if below { row } else { row + 1 };
        self.replace_table(table, caret_row, cell.cell.min(columns - 1))
    }

    pub fn insert_column_right(&mut self) -> Result<ChangeSet, EditorError> {
        self.insert_column(true)
    }

    pub fn insert_column_left(&mut self) -> Result<ChangeSet, EditorError> {
        self.insert_column(false)
    }

    fn insert_column(&mut self, right: bool) -> Result<ChangeSet, EditorError> {
        let Some((cell, mut table)) = self.caret_table() else {
            return Ok(ChangeSet::default());
        };
        let start = table.column_of(cell.row, cell.cell).unwrap_or(0);
        let at = start + usize::from(right);
        let width = table.widths_pt.get(start).copied().unwrap_or(72.0);
        let paragraphs: Vec<Paragraph> = (0..table.rows.len())
            .map(|_| Paragraph::new(self.doc.alloc_id(), ""))
            .collect();
        insert_column_into(&mut table, at, width, paragraphs.into_iter());
        let index = cell_covering(&table, cell.row, at);
        self.replace_table(table, cell.row, index)
    }

    pub fn delete_row(&mut self) -> Result<ChangeSet, EditorError> {
        let Some((cell, mut table)) = self.caret_table() else {
            return Ok(ChangeSet::default());
        };
        if table.box_kind().is_some() {
            return Ok(ChangeSet::default());
        }
        if table.rows.len() <= 1 {
            return self.delete_table();
        }
        table.rows.remove(cell.row);
        let row = cell.row.min(table.rows.len() - 1);
        let index = cell.cell.min(table.rows[row].cells.len().saturating_sub(1));
        self.replace_table(table, row, index)
    }

    pub fn delete_column(&mut self) -> Result<ChangeSet, EditorError> {
        let Some((cell, mut table)) = self.caret_table() else {
            return Ok(ChangeSet::default());
        };
        if table.box_kind().is_some() {
            return Ok(ChangeSet::default());
        }
        if table.columns() <= 1 {
            return self.delete_table();
        }
        let at = table.column_of(cell.row, cell.cell).unwrap_or(0);
        remove_column_from(&mut table, at);
        let index = cell_covering(&table, cell.row, at);
        self.replace_table(table, cell.row, index)
    }

    pub fn delete_table(&mut self) -> Result<ChangeSet, EditorError> {
        let Some(cell) = self.caret_cell() else {
            return Ok(ChangeSet::default());
        };
        let body = self.doc.body();
        let index = body.index_of(cell.table).unwrap_or(0);
        let paragraph_at = |index: usize| Some(body.at(index)?.as_paragraph()?.id);
        let neighbour =
            paragraph_at(index + 1).or_else(|| index.checked_sub(1).and_then(paragraph_at));
        let mut b = EditBuilder::default();
        b.apply(&mut self.doc, Operation::RemoveTable { table: cell.table })?;
        if self.doc.paragraph_count() == 0 {
            self.insert_paragraph(&mut b, 0, "", ParaProps::default())?;
        }
        let target = neighbour.or_else(|| self.doc.first_id());
        Ok(self.finish_table_edit(b, target.map(|id| self.end_of(id))))
    }

    /// Puts the changed copy `new` of a table in its place, with the caret at the start of
    /// cell `cell` of row `row`.
    fn replace_table(
        &mut self,
        new: Table,
        row: usize,
        cell: usize,
    ) -> Result<ChangeSet, EditorError> {
        // Rows and columns are not added to or taken from a text box or chapter item: its
        // layout (a title row over a body) is what makes it one.
        if new.box_kind().is_some() {
            return Ok(ChangeSet::default());
        }
        let table = new.id;
        let mut b = EditBuilder::default();
        b.apply(&mut self.doc, Operation::ReplaceTable { table, new })?;
        self.move_to_cell(table, row, cell, false);
        Ok(self.finish_table_edit(b, None))
    }

    /// Puts the caret at the start (or end) of a cell, if it exists.
    fn move_to_cell(&mut self, table: BlockId, row: usize, cell: usize, to_end: bool) {
        let target = self
            .doc
            .table(table)
            .and_then(|t| t.cell(row, cell))
            .and_then(|c| {
                if to_end {
                    let last = c.paragraphs.last()?;
                    Some(DocPosition::new(last.id, last.len()))
                } else {
                    Some(DocPosition::new(c.paragraphs.first()?.id, 0))
                }
            });
        if let Some(at) = target {
            self.place_caret(at);
        }
    }

    /// The previous cell when the caret is at the start of its cell's first paragraph.
    fn previous_cell_target(&self) -> Option<(BlockId, usize, usize)> {
        let (caret, _) = self.caret_paragraph()?;
        let cell = self.caret_cell()?;
        if caret.offset != 0 || cell.paragraph != 0 {
            return None;
        }
        let table = self.doc.table(cell.table)?;
        let (row, index) = previous_cell(table, cell.row, cell.cell)?;
        Some((cell.table, row, index))
    }

    /// The next cell when the caret is at the end of its cell's last paragraph.
    fn next_cell_target(&self) -> Option<(BlockId, usize, usize)> {
        let (caret, p) = self.caret_paragraph()?;
        let cell = self.caret_cell()?;
        let table = self.doc.table(cell.table)?;
        let paragraphs = table.cell(cell.row, cell.cell)?.paragraphs.len();
        if caret.offset < p.len() || cell.paragraph + 1 < paragraphs {
            return None;
        }
        let (row, index) = next_cell(table, cell.row, cell.cell)?;
        Some((cell.table, row, index))
    }

    // ------------------------------------------------------------ undo/redo

    pub fn undo(&mut self) -> Result<Option<ChangeSet>, EditorError> {
        let set = self.history.undo(&mut self.doc)?;
        self.after_history_change();
        Ok(set)
    }

    pub fn redo(&mut self) -> Result<Option<ChangeSet>, EditorError> {
        let set = self.history.redo(&mut self.doc)?;
        self.after_history_change();
        Ok(set)
    }

    fn after_history_change(&mut self) {
        let head = self.clamp(self.selection.head);
        let anchor = self.clamp(self.selection.anchor);
        self.selection = Selection::new(anchor, head);
        self.preferred_x = None;
    }

    // ------------------------------------------------------------ edits on someone else's behalf

    /// Checks a range given from outside. Unlike [`set_selection`](Self::set_selection) it
    /// never clamps: a bad range is an error, so nothing is edited by surprise.
    fn check_range(&self, start: DocPosition, end: DocPosition) -> Result<(), EditorError> {
        let invalid = |reason| Err(EditorError::InvalidRange(reason));
        for pos in [start, end] {
            let Some(p) = self.doc.paragraph(pos.block) else {
                return invalid("no such paragraph");
            };
            if !p.text().is_char_boundary(pos.offset) {
                return invalid("offset is past the end or inside a character");
            }
        }
        if self.compare(start, end) == Some(Ordering::Greater) {
            return invalid("start is after end");
        }
        if !self.same_cell(start, end) {
            return invalid("a range cannot cross a table cell boundary");
        }
        Ok(())
    }

    /// Puts the writer's selection back after an outside edit, when both its ends still exist
    /// and the edit did not touch their paragraphs. Otherwise leaves the caret where the
    /// edit ended.
    fn restore_selection_after(&mut self, saved: Selection, change: &ChangeSet) {
        let untouched = |pos: DocPosition| {
            self.doc
                .paragraph(pos.block)
                .is_some_and(|p| pos.offset <= p.len())
                && !change.dirty.contains(&pos.block)
        };
        if untouched(saved.anchor) && untouched(saved.head) {
            self.selection = saved;
            self.preferred_x = None;
        }
    }

    /// Replaces `start..end` with `text` (a deletion when `text` is empty) as one undo step of
    /// its own: it never merges with the writer's typing, and the writer's pending formatting
    /// is left alone. For edits that come from outside, such as an MCP client.
    pub fn replace_range(
        &mut self,
        start: DocPosition,
        end: DocPosition,
        text: &str,
    ) -> Result<ChangeSet, EditorError> {
        self.check_range(start, end)?;
        let saved = self.selection;
        let saved_pending = self.pending.clone();
        self.selection = Selection::new(start, end);
        let now = Instant::now();
        let result = if normalise_newlines(text).is_empty() {
            self.delete_selection_transaction(now)
        } else {
            self.insert_text_impl(now, text, true)
        };
        self.pending = saved_pending;
        match &result {
            Ok(change) => self.restore_selection_after(saved, change),
            Err(_) => self.selection = saved,
        }
        result
    }

    /// Gives a word another spelling (a correction made while typing) as one undo step of its
    /// own. The word keeps its formatting, and the caret stays where it is in the text.
    pub fn correct_word(
        &mut self,
        block: BlockId,
        range: Range<usize>,
        replacement: &str,
    ) -> Result<ChangeSet, EditorError> {
        let at = |offset| DocPosition::new(block, offset);
        self.check_range(at(range.start), at(range.end))?;
        let word = self
            .paragraph_text(block)
            .and_then(|text| text.get(range.clone()))
            .unwrap_or_default();
        // Only the letters that differ are exchanged, so the rest keep what is attached to them.
        let head = shared_len(word.chars(), replacement.chars());
        let tail = shared_len(
            word[head..].chars().rev(),
            replacement[head..].chars().rev(),
        );
        let old = range.start + head..range.end - tail;
        let new = &replacement[head..replacement.len() - tail];
        let mut b = EditBuilder::default();
        // The new letters go in after the old ones, whose formatting they take.
        b.insert(&mut self.doc, at(old.end), new, None)?;
        b.delete(&mut self.doc, block, old.clone())?;
        for pos in [&mut self.selection.anchor, &mut self.selection.head] {
            if pos.block == block && pos.offset >= old.end {
                pos.offset = pos.offset - old.len() + new.len();
            } else if pos.block == block && pos.offset > old.start {
                pos.offset = old.start;
            }
        }
        self.commit(b)
    }

    /// Runs `f` with `selection` in place of the writer's own, then puts theirs back.
    fn with_selection<T>(&mut self, selection: Selection, f: impl FnOnce(&mut Self) -> T) -> T {
        let saved = std::mem::replace(&mut self.selection, selection);
        let result = f(self);
        self.selection = saved;
        self.preferred_x = None;
        result
    }

    /// Lays `patch` over `start..end` as one undo step. An empty range changes nothing (unlike
    /// [`format_selection`](Self::format_selection), it never sets pending formatting), and the
    /// writer's selection is left exactly as it was.
    pub fn format_range(
        &mut self,
        start: DocPosition,
        end: DocPosition,
        patch: &CharFormat,
    ) -> Result<ChangeSet, EditorError> {
        self.check_range(start, end)?;
        if start == end {
            return Ok(ChangeSet::default());
        }
        self.with_selection(Selection::new(start, end), |editor| {
            editor.format_selection(patch)
        })
    }

    /// Applies paragraph style `style` to the paragraph at `index` as one undo step, leaving
    /// the writer's selection alone.
    pub fn set_paragraph_style_at(
        &mut self,
        index: usize,
        style: StyleId,
    ) -> Result<ChangeSet, EditorError> {
        self.with_paragraphs_selected(index, index, |editor| editor.set_paragraph_style(style))
    }

    /// Runs `f` with paragraphs `first..=last` selected, then puts the writer's selection back.
    fn with_paragraphs_selected<T>(
        &mut self,
        first: usize,
        last: usize,
        f: impl FnOnce(&mut Self) -> Result<T, EditorError>,
    ) -> Result<T, EditorError> {
        if first > last {
            return Err(EditorError::InvalidRange(
                "first paragraph is after the last",
            ));
        }
        let (Some(from), Some(to)) = (self.doc.paragraph_at(first), self.doc.paragraph_at(last))
        else {
            return Err(EditorError::InvalidRange("no such paragraph"));
        };
        let from = DocPosition::new(from.id, 0);
        let to = DocPosition::new(to.id, to.len());
        self.with_selection(Selection::new(from, to), f)
    }

    /// Lays `patch` over the direct formatting of paragraphs `first..=last` and, when given,
    /// sets or clears their page break before, as one undo step. The writer's selection is left
    /// as it was.
    pub fn format_paragraphs_at(
        &mut self,
        first: usize,
        last: usize,
        patch: &ParaFormat,
        page_break_before: Option<bool>,
    ) -> Result<ChangeSet, EditorError> {
        self.with_paragraphs_selected(first, last, |editor| {
            editor.edit_paragraphs(|_, props| ParaProps {
                format: props.format.overlay(patch),
                page_break_before: page_break_before.unwrap_or(props.page_break_before),
                ..props
            })
        })
    }

    /// Makes paragraphs `first..=last` list items of `style`, or takes them out of lists, as one
    /// undo step, leaving the writer's selection alone.
    pub fn set_list_at(
        &mut self,
        first: usize,
        last: usize,
        style: Option<ListStyle>,
    ) -> Result<ChangeSet, EditorError> {
        self.with_paragraphs_selected(first, last, |editor| editor.set_list(style))
    }

    /// Makes `start..end` (inside one paragraph) a link to `url`. An empty `url` removes the
    /// links over it. One undo step. The writer's selection is left as it was.
    pub fn set_link_at(
        &mut self,
        start: DocPosition,
        end: DocPosition,
        url: &str,
    ) -> Result<ChangeSet, EditorError> {
        self.check_range(start, end)?;
        if start.block != end.block || start.offset >= end.offset {
            return Err(EditorError::InvalidRange(
                "a link covers some text inside one paragraph",
            ));
        }
        self.with_selection(Selection::new(start, end), |editor| {
            editor.set_link(url, "")
        })
    }

    /// Changes section `index`'s header or footer `variant` as one undo step (see
    /// [`HeaderFooterEdit`]). Editing the first-page or even-page variant turns that variant on
    /// unless the edit says otherwise, because text in a variant that is off would not show.
    pub fn edit_header_footer(
        &mut self,
        index: usize,
        kind: HfKind,
        variant: HfVariant,
        edit: &HeaderFooterEdit,
    ) -> Result<ChangeSet, EditorError> {
        if index >= self.doc.sections.len().max(1) {
            return Err(EditorError::InvalidRange("no such section"));
        }
        self.edit_section_with(index, EditKind::Other, |section| {
            let set = section.header_footer_mut(kind);
            let touched = edit.text.is_some() || edit.align.is_some();
            if touched {
                show_header_footer(set, true);
                let entry = set
                    .get_mut(variant)
                    .get_or_insert_with(|| HeaderFooter::new(""));
                if let Some(text) = &edit.text {
                    entry.text = text.clone();
                }
                if let Some(align) = edit.align {
                    entry.align = align;
                }
            }
            if let Some(on) = edit.enabled {
                show_header_footer(set, on);
            }
            for (setting, part) in [
                (edit.different_first, HfVariant::First),
                (edit.different_even_odd, HfVariant::Even),
            ] {
                if let Some(on) = setting.or((touched && variant == part).then_some(true)) {
                    use_variant(section, part, on);
                }
            }
        })
    }

    // ------------------------------------------------------------ helpers

    fn paragraph_text(&self, block: BlockId) -> Option<&str> {
        self.doc.paragraph(block).map(|p| p.text())
    }

    /// The end of paragraph `block`.
    fn end_of(&self, block: BlockId) -> DocPosition {
        DocPosition::new(block, self.paragraph_text(block).map_or(0, str::len))
    }

    /// The caret, clamped to a valid place, and its paragraph. `None` in an empty document.
    fn caret_paragraph(&self) -> Option<(DocPosition, &Paragraph)> {
        let caret = self.clamp(self.selection.head);
        Some((caret, self.doc.paragraph(caret.block)?))
    }

    /// The cell the caret is in, if it is in a table.
    pub fn caret_cell(&self) -> Option<TableCellLocation> {
        let caret = self.clamp(self.selection.head);
        self.doc.location_of(caret.block)?.table
    }

    pub fn in_table(&self) -> bool {
        self.caret_cell().is_some()
    }

    /// Whether two positions are in the same place for selection purposes: both outside
    /// tables, or both in the same cell.
    fn same_cell(&self, a: DocPosition, b: DocPosition) -> bool {
        let cell = |pos: DocPosition| {
            self.doc
                .location_of(pos.block)
                .and_then(|l| l.table)
                .map(|c| (c.table, c.row, c.cell))
        };
        cell(a) == cell(b)
    }

    fn previous_block(&self, block: BlockId) -> Option<BlockId> {
        let index = self.doc.index_of(block)?;
        (0..index).rev().find_map(|i| self.uncovered_at(i))
    }

    fn next_block(&self, block: BlockId) -> Option<BlockId> {
        let index = self.doc.index_of(block)?;
        (index + 1..self.doc.paragraph_count()).find_map(|i| self.uncovered_at(i))
    }

    /// Paragraph `index`, unless a vertical merge covers its cell: those are not laid out.
    fn uncovered_at(&self, index: usize) -> Option<BlockId> {
        let id = self.doc.paragraph_at(index)?.id;
        (!self.is_covered(id)).then_some(id)
    }

    fn previous_position(&self, pos: DocPosition) -> Option<DocPosition> {
        let pos = self.clamp(pos);
        let text = self.paragraph_text(pos.block)?;
        if pos.offset > 0 {
            let offset = prev_grapheme(text, pos.offset);
            return Some(DocPosition::new(pos.block, offset));
        }
        Some(self.end_of(self.previous_block(pos.block)?))
    }

    fn next_position(&self, pos: DocPosition) -> Option<DocPosition> {
        let pos = self.clamp(pos);
        let text = self.paragraph_text(pos.block)?;
        if pos.offset < text.len() {
            let offset = next_grapheme(text, pos.offset);
            return Some(DocPosition::new(pos.block, offset));
        }
        Some(DocPosition::new(self.next_block(pos.block)?, 0))
    }

    fn compare(&self, a: DocPosition, b: DocPosition) -> Option<Ordering> {
        let a = (self.doc.index_of(a.block)?, a.offset);
        let b = (self.doc.index_of(b.block)?, b.offset);
        Some(a.cmp(&b))
    }

    /// Clamps a position to an existing block and a character boundary.
    fn clamp(&self, pos: DocPosition) -> DocPosition {
        if let Some(text) = self.paragraph_text(pos.block) {
            return DocPosition::new(pos.block, floor_char_boundary(text, pos.offset));
        }
        // A block vanished (for example after an undo): fall back to the document edge.
        match self.doc.last_id() {
            Some(last) => self.end_of(last),
            None => DocPosition::new(BlockId(0), 0),
        }
    }
}

// ---------------------------------------------------------------- edit builder

#[derive(Default)]
struct EditBuilder {
    forward: Vec<Operation>,
    inverse: Vec<Operation>,
    dirty: ChangeSet,
    /// A paragraph stopped (or started) being a heading: the TOC needs a look.
    toc: bool,
}

impl EditBuilder {
    fn apply(&mut self, doc: &mut Document, op: Operation) -> Result<(), EditorError> {
        let set = ChangeSet::from_operation(&op);
        let inverse = doc.apply(op.clone())?;
        self.forward.push(op);
        self.inverse.push(inverse);
        self.dirty.merge(set);
        Ok(())
    }

    /// Deletes `range` of `block`. An empty range records nothing.
    fn delete(
        &mut self,
        doc: &mut Document,
        block: BlockId,
        range: Range<usize>,
    ) -> Result<(), EditorError> {
        if range.is_empty() {
            return Ok(());
        }
        self.apply(doc, Operation::DeleteRange { block, range })
    }

    /// Inserts `text` at `at`. An empty text records nothing. `format` is as for
    /// [`Operation::InsertText`].
    fn insert(
        &mut self,
        doc: &mut Document,
        at: DocPosition,
        text: &str,
        format: Option<Vec<Run>>,
    ) -> Result<(), EditorError> {
        if text.is_empty() {
            return Ok(());
        }
        let op = Operation::InsertText {
            block: at.block,
            offset: at.offset,
            text: text.to_owned(),
            format,
        };
        self.apply(doc, op)
    }
}

// ---------------------------------------------------------------- document from elsewhere

/// Fits paragraphs of another document into this one (Import Chapter, paste).
struct Adopter {
    /// Each source style's place in this document's sheet.
    styles: Vec<StyleId>,
    list_shift: u64,
    /// Lowercased names of the bookmarks this document has by now.
    bookmarks: HashSet<String>,
}

impl Adopter {
    /// `source_styles` are the other document's [`style_names`].
    fn new(doc: &Document, source_styles: &[String]) -> Self {
        let own = style_names(doc);
        let place = |name: &String| own.iter().position(|n| n == name);
        Self {
            styles: source_styles
                .iter()
                .map(|name| place(name).map_or(StyleId::BODY, |i| StyleId(i as u32)))
                .collect(),
            list_shift: doc.max_list_group() + 1,
            bookmarks: doc
                .paragraphs()
                .flat_map(|p| p.bookmarks().iter().map(|b| b.name.to_ascii_lowercase()))
                .collect(),
        }
    }

    /// Matches the paragraph's style by name (one this document lacks becomes Body), moves its
    /// list past the groups in use and drops bookmarks whose names are taken.
    fn adopt(&mut self, p: &mut Paragraph) {
        let style = self.styles.get(p.props.style.0 as usize);
        p.props.style = style.copied().unwrap_or(StyleId::BODY);
        if let Some(list) = &mut p.props.list {
            list.group = list.group.saturating_add(self.list_shift);
        }
        let mut kept = p.bookmarks().to_vec();
        kept.retain(|b| self.bookmarks.insert(b.name.to_ascii_lowercase()));
        if kept.len() != p.bookmarks().len() {
            p.set_bookmarks(kept);
        }
    }
}

/// The names of a document's paragraph styles, lowercased, in style order.
fn style_names(doc: &Document) -> Vec<String> {
    let styles = doc.styles.paragraph.iter();
    styles
        .map(|style| style.name.to_ascii_lowercase())
        .collect()
}

// ---------------------------------------------------------------- header and footer helpers

/// Turns a header or footer on (empty, unless it has text already) or off.
fn show_header_footer(set: &mut HeadersFooters, on: bool) {
    if on {
        set.default.get_or_insert_with(|| HeaderFooter::new(""));
    } else {
        set.default = None;
    }
}

/// Switches the first-page or even-page header and footer of `section` on or off. Turning a
/// variant on gives both an empty entry to type into.
fn use_variant(section: &mut Section, variant: HfVariant, on: bool) {
    for kind in [HfKind::Header, HfKind::Footer] {
        let set = section.header_footer_mut(kind);
        match variant {
            HfVariant::Default => return,
            HfVariant::First => set.different_first = on,
            HfVariant::Even => set.different_even_odd = on,
        }
        if on {
            set.get_mut(variant)
                .get_or_insert_with(|| HeaderFooter::new(""));
        }
    }
}

// ---------------------------------------------------------------- table helpers

fn first_paragraph_id(row: &TableRow) -> Option<BlockId> {
    Some(row.cells.first()?.paragraphs.first()?.id)
}

fn cell_paragraphs_mut(table: &mut Table) -> impl Iterator<Item = &mut Paragraph> {
    let cells = table.rows.iter_mut().flat_map(|row| &mut row.cells);
    cells.flat_map(|cell| &mut cell.paragraphs)
}

/// The `(row, cell)` of every cell in reading order, without those covered by a vertical merge.
fn open_cells(table: &Table) -> impl DoubleEndedIterator<Item = (usize, usize)> {
    table.rows.iter().enumerate().flat_map(|(r, row)| {
        let cells = row.cells.iter().enumerate();
        cells
            .filter(move |(_, cell)| r == 0 || !cell.merged_into_above)
            .map(move |(c, _)| (r, c))
    })
}

/// The cell after `(row, cell)` in reading order.
fn next_cell(table: &Table, row: usize, cell: usize) -> Option<(usize, usize)> {
    open_cells(table).find(|at| *at > (row, cell))
}

/// The cell before `(row, cell)` in reading order.
fn previous_cell(table: &Table, row: usize, cell: usize) -> Option<(usize, usize)> {
    open_cells(table).rfind(|at| *at < (row, cell))
}

/// Index of the cell of `row` that covers grid column `column` (or the last column).
fn cell_covering(table: &Table, row: usize, column: usize) -> usize {
    let column = column.min(table.columns().saturating_sub(1));
    table
        .cell_at_column(row, column)
        .map_or(0, |(index, _)| index)
}

/// Inserts a grid column at `at`. A cell that spans across the insertion point is widened
/// instead, so every row still covers the same grid.
fn insert_column_into(
    table: &mut Table,
    at: usize,
    width_pt: f32,
    mut paragraphs: impl Iterator<Item = Paragraph>,
) {
    let at = at.min(table.widths_pt.len());
    table
        .widths_pt
        .insert(at, width_pt.max(MIN_TABLE_COLUMN_PT));
    for row in 0..table.rows.len() {
        let index = table.cell_at_column(row, at).map(|(index, _)| index);
        let spans = index.is_some_and(|index| table.column_of(row, index) != Some(at));
        let cells = &mut table.rows[row].cells;
        match index {
            Some(index) if spans => {
                cells[index].col_span = cells[index].col_span.max(1).saturating_add(1);
            }
            _ => {
                let paragraph = paragraphs
                    .next()
                    .unwrap_or_else(|| Paragraph::new(BlockId(0), ""));
                cells.insert(index.unwrap_or(cells.len()), TableCell::new(paragraph));
            }
        }
    }
}

/// Removes grid column `at`. A spanning cell shrinks by one column instead.
fn remove_column_from(table: &mut Table, at: usize) {
    let at = at.min(table.widths_pt.len() - 1);
    table.widths_pt.remove(at);
    for row in 0..table.rows.len() {
        let Some((index, _)) = table.cell_at_column(row, at) else {
            continue;
        };
        let cells = &mut table.rows[row].cells;
        if cells[index].col_span > 1 {
            cells[index].col_span -= 1;
        } else if cells.len() > 1 {
            cells.remove(index);
        }
    }
}

// ---------------------------------------------------------------- text helpers

fn first_position(doc: &Document) -> DocPosition {
    DocPosition::new(doc.first_id().unwrap_or(BlockId(0)), 0)
}

/// The part of `p` between `start` and `end`, which may lie in other paragraphs.
fn part_between(p: &Paragraph, start: DocPosition, end: DocPosition) -> Range<usize> {
    let from = if p.id == start.block { start.offset } else { 0 };
    let to = if p.id == end.block {
        end.offset
    } else {
        p.len()
    };
    from..to
}

/// `items` without the one at `index`. `None` when there is no such item.
fn without<T: Clone>(items: &[T], index: usize) -> Option<Vec<T>> {
    let mut rest = items.to_vec();
    (index < rest.len()).then(|| rest.remove(index))?;
    Some(rest)
}

/// The length in bytes of what `a` and `b` start with in common.
fn shared_len(a: impl Iterator<Item = char>, b: impl Iterator<Item = char>) -> usize {
    a.zip(b)
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum()
}

fn normalise_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Repairs a user-typed bookmark name to Word's rules: ASCII letters, digits and underscores,
/// starting with a letter, at most 40 characters. Whitespace and hyphens become underscores.
fn sanitise_bookmark_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
        } else if ch.is_whitespace() || ch == '-' {
            out.push('_');
        }
    }
    if out.is_empty() {
        return "Bookmark".to_owned();
    }
    if !out.as_bytes()[0].is_ascii_alphabetic() {
        out.insert(0, 'B');
    }
    out.truncate(40);
    out
}

/// The byte offset before the grapheme that ends at `offset`.
pub fn prev_grapheme(text: &str, offset: usize) -> usize {
    let offset = floor_char_boundary(text, offset.min(text.len()));
    text[..offset]
        .graphemes(true)
        .next_back()
        .map_or(offset, |g| offset - g.len())
}

/// The byte offset after the grapheme that starts at `offset`.
pub fn next_grapheme(text: &str, offset: usize) -> usize {
    let offset = floor_char_boundary(text, offset.min(text.len()));
    text[offset..]
        .graphemes(true)
        .next()
        .map_or(offset, |g| offset + g.len())
}

/// The byte offsets where a word, a space or a stretch of punctuation starts. The Unicode word
/// rules are enough for most scripts, but Chinese and Japanese have no spaces: by those rules
/// every ideograph is a word of its own, so double-clicking 世界 would select one character.
/// Text with ideographs or kana is segmented with ICU4X's dictionary (cjdict) instead, which
/// finds the words, and the same rules for the Latin text around them.
fn word_starts(text: &str) -> Vec<usize> {
    if text.chars().any(libertum_model::is_ideograph_or_kana) {
        let segmenter = icu_segmenter::WordSegmenter::new_dictionary(
            icu_segmenter::options::WordBreakInvariantOptions::default(),
        );
        let mut breaks: Vec<usize> = segmenter.segment_str(text).collect();
        // The iterator ends with the text's length, which is not a start.
        breaks.pop();
        breaks
    } else {
        text.split_word_bound_indices().map(|(i, _)| i).collect()
    }
}

/// The previous word boundary at or before `offset` (`offset` itself when already on one).
pub fn prev_word_boundary(text: &str, offset: usize) -> usize {
    let offset = floor_char_boundary(text, offset.min(text.len()));
    let starts = word_starts(text).into_iter();
    starts.take_while(|i| *i < offset).last().unwrap_or(0)
}

/// The next word boundary after `offset` (`offset` itself when already on the last one).
pub fn next_word_boundary(text: &str, offset: usize) -> usize {
    let offset = floor_char_boundary(text, offset.min(text.len()));
    let mut starts = word_starts(text).into_iter();
    starts.find(|i| *i > offset).unwrap_or(text.len())
}

#[cfg(test)]
mod tests;
