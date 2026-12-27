//! Paragraphs, runs and blocks (PLAN §4.1).
//!
//! A paragraph owns its own text, so an edit touches one paragraph (or a few when splitting
//! or merging), never a whole-document buffer.

use std::ops::Range;

use crate::bookmark::Bookmark;
use crate::field::DateTimeField;
use crate::format::{CharFormat, ParaFormat, StyleId};
use crate::link::Link;
use crate::lists::ListItem;
use crate::media::{CrossRef, InlineImage};
use crate::note::{Note, NoteKind};
use crate::ruby::Ruby;

/// Stable identity of a block for the lifetime of a document.
///
/// Ids are allocated by [`Document::alloc_id`](crate::Document::alloc_id) and never change.
/// Layout caches and undo entries are keyed by them.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub struct BlockId(pub u64);

/// Directly formatted text: a byte range of the paragraph and the formatting set on it
/// (partial, the rest comes from the paragraph style). Ranges lie on character boundaries.
///
/// A paragraph keeps its runs *normalised*: sorted, non-overlapping, non-empty, with a
/// non-empty format, and adjacent runs with equal formats merged. So two paragraphs that look
/// the same compare equal, which keeps "apply, then undo" exactly checkable.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Run {
    pub range: Range<usize>,
    pub format: CharFormat,
}

/// Horizontal alignment of a paragraph's lines (DOCX `w:jc`, ODT `fo:text-align`).
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum Align {
    #[default]
    Start,
    Centre,
    End,
    Justify,
}

impl Align {
    /// The value of the HTML `align` attribute for this alignment, or `None` for the
    /// default (start), which needs no attribute.
    pub fn html_value(self) -> Option<&'static str> {
        match self {
            Align::Start => None,
            Align::Centre => Some("center"),
            Align::End => Some("right"),
            Align::Justify => Some("justify"),
        }
    }
}

/// Paragraph-level properties (direct formatting, the style sheet arrives with Phase 2).
///
/// The page-flow properties are modelled the way both formats store them, so import and
/// export map one to one:
/// - `page_break_before`: DOCX `w:pageBreakBefore`, ODT `fo:break-before="page"`. Ctrl/Cmd+
///   Enter sets it (DOCX's own Ctrl+Enter writes a `w:br w:type="page"` run, which the
///   importer will turn into this property on the following paragraph).
/// - `section_start`: the paragraph opens a new section on a new page (a DOCX "next page"
///   section break, an ODT master-page change). Section `n` is the `n`-th such paragraph.
/// - `outline_level`: heading level, 1 = chapter (DOCX `w:outlineLvl`, ODT `text:h`).
/// - `toc_target`: this paragraph is a generated table-of-contents entry for that heading
///   (DOCX TOC field result, ODT `text:table-of-content` body). It is read-only to the user.
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ParaProps {
    /// Paragraph style (DOCX `w:pStyle`, ODT `text:style-name`).
    pub style: StyleId,
    /// Direct paragraph formatting over the style (DOCX `w:pPr`, ODT automatic paragraph
    /// style): alignment, indents, spacing and the keep options.
    pub format: ParaFormat,
    pub page_break_before: bool,
    pub section_start: bool,
    pub outline_level: Option<u8>,
    pub toc_target: Option<BlockId>,
    /// Bulleted or numbered list item (DOCX `w:numPr`, ODT `text:list-item`).
    pub list: Option<ListItem>,
}

impl ParaProps {
    /// Properties for the second half of a split at `at` of a paragraph `len` bytes long.
    ///
    /// Page-flow markers stay with the first half (otherwise Enter would start two pages or
    /// two sections). Splitting at the very end of a heading starts a body paragraph, as in
    /// Word and Pages: no heading level and no direct formatting. (The editor then applies the
    /// style sheet's "next style", which this type cannot see.)
    pub fn for_split_tail(self, at: usize, len: usize) -> Self {
        let mut tail = Self {
            page_break_before: false,
            section_start: false,
            toc_target: None,
            ..self
        };
        if at >= len && self.outline_level.is_some() {
            tail.outline_level = None;
            tail.format = ParaFormat::default();
            tail.style = StyleId::BODY;
        }
        tail
    }

    pub fn is_heading(&self) -> bool {
        self.outline_level.is_some()
    }
}

/// A paragraph: stable id, text, styled runs and paragraph properties.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Paragraph {
    pub id: BlockId,
    /// Bumped on every edit. Layout caches are keyed by `(id, version)`.
    pub version: u64,
    text: String,
    runs: Vec<Run>,
    pub props: ParaProps,
    /// Footnotes and endnotes anchored in this paragraph, sorted by offset.
    notes: Vec<Note>,
    /// Named anchors in this paragraph, sorted by offset.
    bookmarks: Vec<Bookmark>,
    /// Inline images anchored in this paragraph, sorted by offset.
    images: Vec<InlineImage>,
    /// Cross-references: ranges of this paragraph's text that show a bookmark's text or
    /// page number. Sorted by start, non-overlapping, never empty.
    cross_refs: Vec<CrossRef>,
    /// Date and time fields: ranges of this paragraph's text that show a date, a time or
    /// both. Sorted by start, non-overlapping, never empty.
    #[serde(default)]
    date_fields: Vec<DateTimeField>,
    /// Ruby: readings set beside ranges of this paragraph's text (furigana, pinyin).
    /// Sorted by start, non-overlapping, never empty.
    #[serde(default)]
    ruby: Vec<Ruby>,
    /// Hyperlinks over ranges of this paragraph's text. Sorted by start, non-overlapping,
    /// never empty, each with an address.
    #[serde(default)]
    links: Vec<Link>,
}

impl Paragraph {
    pub fn new(id: BlockId, text: impl Into<String>) -> Self {
        Self {
            id,
            version: 0,
            text: text.into(),
            runs: Vec::new(),
            props: ParaProps::default(),
            notes: Vec::new(),
            bookmarks: Vec::new(),
            images: Vec::new(),
            cross_refs: Vec::new(),
            date_fields: Vec::new(),
            ruby: Vec::new(),
            links: Vec::new(),
        }
    }

    pub fn with_runs(id: BlockId, text: impl Into<String>, runs: Vec<Run>) -> Self {
        let mut p = Self::new(id, text);
        p.runs = normalise_runs(p.text.len(), runs);
        p
    }

    pub fn with_props(mut self, props: ParaProps) -> Self {
        self.props = props;
        self
    }

    /// Replaces the paragraph properties and bumps the version (a layout cache key).
    pub fn set_props(&mut self, props: ParaProps) -> ParaProps {
        self.version += 1;
        std::mem::replace(&mut self.props, props)
    }

    /// All notes attached to this paragraph, in order.
    pub fn notes(&self) -> &[Note] {
        &self.notes
    }

    /// Replaces the notes and returns the old list.
    pub fn set_notes(&mut self, mut notes: Vec<Note>) -> Vec<Note> {
        for note in &mut notes {
            note.normalise();
        }
        notes.sort_by_key(|note| note.offset);
        self.version += 1;
        std::mem::replace(&mut self.notes, notes)
    }

    /// Every bookmark anchored in this paragraph, sorted by offset.
    pub fn bookmarks(&self) -> &[Bookmark] {
        &self.bookmarks
    }

    /// Replaces the bookmarks and returns the old list. Sorted by offset, then name, so
    /// undo and round-trip comparisons are deterministic.
    pub fn set_bookmarks(&mut self, mut bookmarks: Vec<Bookmark>) -> Vec<Bookmark> {
        bookmarks.sort_by(|a, b| a.offset.cmp(&b.offset).then_with(|| a.name.cmp(&b.name)));
        self.version += 1;
        std::mem::replace(&mut self.bookmarks, bookmarks)
    }

    /// Inline images anchored in this paragraph, sorted by offset.
    pub fn images(&self) -> &[InlineImage] {
        &self.images
    }

    /// Replaces the images and returns the old list. Offsets are clamped to the text and
    /// snapped to character boundaries. Sizes are clamped. The sort is stable, so images at
    /// one offset keep their order.
    pub fn set_images(&mut self, images: Vec<InlineImage>) -> Vec<InlineImage> {
        self.version += 1;
        self.restore_images(images)
    }

    /// Shifts this paragraph's id and the references that point at ids by `shift`, and its
    /// list group by `list_shift`. Used when documents are stitched into one book.
    pub fn restamp(&mut self, shift: u64, list_shift: u64) {
        self.id = BlockId(self.id.0 + shift);
        if let Some(target) = self.props.toc_target {
            self.props.toc_target = Some(BlockId(target.0 + shift));
        }
        if let Some(list) = &mut self.props.list {
            list.group = list.group.saturating_add(list_shift);
        }
    }

    /// Replaces the images without counting as an edit: used when a reader fills in image
    /// bytes, because opening a file must not change a paragraph's version.
    pub(crate) fn restore_images(&mut self, mut images: Vec<InlineImage>) -> Vec<InlineImage> {
        for image in &mut images {
            image.offset = floor_char_boundary(&self.text, image.offset);
            image.clamp_size();
        }
        images.sort_by_key(|image| image.offset);
        std::mem::replace(&mut self.images, images)
    }

    /// Cross-references in this paragraph, sorted by start.
    pub fn cross_refs(&self) -> &[CrossRef] {
        &self.cross_refs
    }

    /// Replaces the cross-references and returns the old list. Ranges are clamped to the text and
    /// snapped to character boundaries. Empty and overlapping ones are dropped.
    pub fn set_cross_refs(&mut self, cross_refs: Vec<CrossRef>) -> Vec<CrossRef> {
        let cross_refs = normalise_ranged(&self.text, cross_refs);
        self.version += 1;
        std::mem::replace(&mut self.cross_refs, cross_refs)
    }

    /// The cross-reference whose text covers byte `offset`, if any.
    pub fn cross_ref_at(&self, offset: usize) -> Option<&CrossRef> {
        self.cross_refs.iter().find(|r| r.range.contains(&offset))
    }

    /// Date and time fields in this paragraph, sorted by start.
    pub fn date_fields(&self) -> &[DateTimeField] {
        &self.date_fields
    }

    /// Replaces the date fields and returns the old list. Ranges are clamped to the text and
    /// snapped to character boundaries. Empty and overlapping ones are dropped.
    pub fn set_date_fields(&mut self, date_fields: Vec<DateTimeField>) -> Vec<DateTimeField> {
        let date_fields = normalise_ranged(&self.text, date_fields);
        self.version += 1;
        std::mem::replace(&mut self.date_fields, date_fields)
    }

    /// The date field whose text covers byte `offset`, if any.
    pub fn date_field_at(&self, offset: usize) -> Option<&DateTimeField> {
        self.date_fields.iter().find(|f| f.range.contains(&offset))
    }

    /// Ruby in this paragraph, sorted by start.
    pub fn ruby(&self) -> &[Ruby] {
        &self.ruby
    }

    /// Replaces the ruby and returns the old list. Ranges are clamped to the text and snapped
    /// to character boundaries. Empty ranges, readings with no text and overlaps are dropped.
    pub fn set_ruby(&mut self, ruby: Vec<Ruby>) -> Vec<Ruby> {
        let ruby = normalise_ranged(&self.text, ruby);
        self.version += 1;
        std::mem::replace(&mut self.ruby, ruby)
    }

    /// The ruby whose base text covers byte `offset`, if any.
    pub fn ruby_at(&self, offset: usize) -> Option<&Ruby> {
        self.ruby.iter().find(|r| r.range.contains(&offset))
    }

    /// Hyperlinks in this paragraph, sorted by start.
    pub fn links(&self) -> &[Link] {
        &self.links
    }

    /// Replaces the links and returns the old list. Ranges are clamped to the text and snapped
    /// to character boundaries. Empty ranges, links with no address and overlaps are dropped.
    pub fn set_links(&mut self, links: Vec<Link>) -> Vec<Link> {
        let links = merge_adjacent_links(normalise_ranged(&self.text, links));
        self.version += 1;
        std::mem::replace(&mut self.links, links)
    }

    /// The link whose text covers byte `offset`, if any.
    pub fn link_at(&self, offset: usize) -> Option<&Link> {
        self.links.iter().find(|l| l.range.contains(&offset))
    }

    /// The first bookmark with `name` (Word names are case-insensitive).
    pub fn bookmark(&self, name: &str) -> Option<&Bookmark> {
        self.bookmarks
            .iter()
            .find(|bookmark| bookmark.name.eq_ignore_ascii_case(name))
    }

    /// The first footnote's text (compatibility for the single-note UI).
    pub fn note(&self) -> Option<&str> {
        self.notes
            .iter()
            .find(|note| note.kind == NoteKind::Footnote)
            .map(|note| note.text.as_str())
    }

    /// Replaces the first footnote and returns its old text.
    pub fn set_note(&mut self, note: Option<String>) -> Option<String> {
        let old = self.note().map(str::to_owned);
        self.notes.retain(|note| note.kind != NoteKind::Footnote);
        if let Some(text) = note {
            self.notes.push(Note::plain(NoteKind::Footnote, 0, text));
        }
        self.notes.sort_by_key(|note| note.offset);
        self.version += 1;
        old
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn runs(&self) -> &[Run] {
        &self.runs
    }

    /// Length in bytes (offset space used by the model and parley).
    pub fn len(&self) -> usize {
        self.text.len()
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    #[inline(always)]
    pub fn word_count(&self) -> usize {
        count_words(&self.text)
    }

    /// Structural equality: same id, text, runs and props. The edit `version` is a cache key,
    /// so undo/redo and round-trip tests compare content, not versions.
    ///
    /// Notes, bookmarks, images and cross-references are compared separately (see
    /// [`anchors_eq`](Self::anchors_eq)): an anchor exactly on a paragraph
    /// boundary cannot be attributed to one side after a merge, so including them here would
    /// make a merge followed by its inverse look unequal even though no text changed.
    pub fn content_eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.text == other.text
            && self.runs == other.runs
            && self.props == other.props
    }

    /// True when the notes, bookmarks, images and cross-references match. Round-trip tests
    /// use this beside [`content_eq`](Self::content_eq).
    pub fn anchors_eq(&self, other: &Self) -> bool {
        self.notes == other.notes
            && self.bookmarks == other.bookmarks
            && self.images == other.images
            && self.cross_refs == other.cross_refs
            && self.date_fields == other.date_fields
            && self.ruby == other.ruby
            && self.links == other.links
    }

    /// Inserts `text` at byte offset `at`, keeping runs consistent, and bumps the version.
    ///
    /// `at` is snapped down to a character boundary if necessary.
    pub fn insert_text(&mut self, at: usize, text: &str) {
        let at = floor_char_boundary(&self.text, at);
        self.text.insert_str(at, text);
        let n = text.len();
        // New text takes the formatting of the character before it (or, at the start, of
        // the first character), as typing does in Word and Pages.
        let grows =
            |r: &Run| (r.range.start < at && at <= r.range.end) || (at == 0 && r.range.start == 0);
        let mut grown = false;
        for run in &mut self.runs {
            if !grown && grows(run) {
                run.range.end += n;
                grown = true;
            } else if run.range.start >= at {
                run.range.start += n;
                run.range.end += n;
            }
        }
        // Text typed at an image's offset goes before the image, so the image stays put
        // relative to what follows it. Notes and bookmarks do the same.
        self.move_points(|offset| if offset >= at { offset + n } else { offset });
        self.notes.sort_by_key(|note| note.offset);
        self.bookmarks
            .sort_by(|a, b| a.offset.cmp(&b.offset).then_with(|| a.name.cmp(&b.name)));
        // A ranged annotation grows only when text lands strictly inside it; text typed at
        // either edge stays outside.
        grow_or_move(&mut self.cross_refs, at, n);
        grow_or_move(&mut self.date_fields, at, n);
        grow_or_move(&mut self.ruby, at, n);
        grow_or_move(&mut self.links, at, n);
        self.version += 1;
    }

    /// Inserts `text` at `at` with exactly the formatting `runs` (ranges relative to `text`,
    /// gaps are unformatted). Undoing a deletion uses this to bring the formatting back.
    pub fn insert_text_formatted(&mut self, at: usize, text: &str, runs: &[Run]) {
        let at = floor_char_boundary(&self.text, at);
        self.insert_text(at, text);
        let end = at + text.len();
        let mut kept = Vec::with_capacity(self.runs.len() + runs.len());
        for Run { range, format } in std::mem::take(&mut self.runs) {
            // The parts on either side of the new text; `normalise_runs` drops an empty one.
            kept.push(Run {
                range: range.start..range.end.min(at),
                format: format.clone(),
            });
            kept.push(Run {
                range: range.start.max(end)..range.end,
                format,
            });
        }
        kept.extend(shifted_runs(runs, at));
        self.runs = normalise_runs(self.text.len(), kept);
    }

    /// Moves every note, bookmark and image: `to` gives the new byte offset of an old one.
    fn move_points(&mut self, to: impl Fn(usize) -> usize) {
        for note in &mut self.notes {
            note.offset = to(note.offset);
        }
        for bookmark in &mut self.bookmarks {
            bookmark.offset = to(bookmark.offset);
        }
        for image in &mut self.images {
            image.offset = to(image.offset);
        }
    }

    /// Moves both ends of every run, field, reference, reading and link, as
    /// [`move_points`](Self::move_points) does for the rest.
    fn move_ranges(&mut self, to: impl Fn(usize) -> usize) {
        map_ranges(&mut self.runs, &to);
        map_ranges(&mut self.cross_refs, &to);
        map_ranges(&mut self.date_fields, &to);
        map_ranges(&mut self.ruby, &to);
        map_ranges(&mut self.links, &to);
    }

    /// Replaces the runs (normalised) and returns the old ones. Bumps the version.
    pub fn set_runs(&mut self, runs: Vec<Run>) -> Vec<Run> {
        self.version += 1;
        let runs = normalise_runs(self.text.len(), runs);
        std::mem::replace(&mut self.runs, runs)
    }

    /// The runs this paragraph would have with `patch` laid over `range` (the properties
    /// `patch` sets win, the rest of each run is kept). Used to build a `SetRuns` operation.
    pub fn runs_with(&self, range: Range<usize>, patch: &CharFormat) -> Vec<Run> {
        self.runs_changed(range, |format| *format = format.overlay(patch))
    }

    /// The runs this paragraph would have with every property `strip` sets removed from the
    /// direct formatting over `range`, so the text there inherits it from its style instead.
    pub fn runs_without(&self, range: Range<usize>, strip: &CharFormat) -> Vec<Run> {
        self.runs_changed(range, |format| format.clear(strip))
    }

    /// The runs this paragraph would have after `change` to the direct formatting of `range`.
    fn runs_changed(&self, range: Range<usize>, change: impl Fn(&mut CharFormat)) -> Vec<Run> {
        let len = self.text.len();
        let Range { start, end } = snap_range(&self.text, &range);
        let mut cuts = vec![0, start, end, len];
        cuts.extend(self.runs.iter().flat_map(|r| [r.range.start, r.range.end]));
        cuts.sort_unstable();
        cuts.dedup();
        let pieces = cuts.windows(2).map(|w| {
            let mut format = self.format_of(w[0]);
            if w[0] >= start && w[1] <= end {
                change(&mut format);
            }
            Run {
                range: w[0]..w[1],
                format,
            }
        });
        normalise_runs(len, pieces.collect())
    }

    /// The direct formatting every character of `range` shares: a property is set only
    /// when all of them carry the same value (unformatted text counts as carrying none).
    /// Empty when `range` is empty.
    pub fn common_format(&self, range: Range<usize>) -> CharFormat {
        let Range { start, end } = snap_range(&self.text, &range);
        if start == end {
            return CharFormat::default();
        }
        let mut common = self.format_of(start);
        // The formatting can only change where a run starts or ends.
        for at in self.runs.iter().flat_map(|r| [r.range.start, r.range.end]) {
            if start < at && at < end {
                common.keep_common(&self.format_of(at));
            }
        }
        common
    }

    /// Direct formatting of the character starting at byte `offset` (empty if unformatted).
    pub fn format_of(&self, offset: usize) -> CharFormat {
        self.runs
            .iter()
            .find(|r| r.range.start <= offset && offset < r.range.end)
            .map(|r| r.format.clone())
            .unwrap_or_default()
    }

    /// Direct formatting text typed at `offset` would get: that of the character before it,
    /// or of the first character at the very start.
    pub fn format_for_typing_at(&self, offset: usize) -> CharFormat {
        self.format_of(offset.saturating_sub(1))
    }

    /// Removes `range` and returns the removed text. Offsets are snapped to character
    /// boundaries and clamped to the text, so this never panics.
    pub fn delete_range(&mut self, range: Range<usize>) -> String {
        self.delete_range_with_runs(range).0
    }

    /// Like [`delete_range`](Self::delete_range), also returning the formatting of the
    /// removed text (ranges relative to it), so the deletion can be undone exactly.
    pub fn delete_range_with_runs(&mut self, range: Range<usize>) -> (String, Vec<Run>) {
        let Range { start, end } = snap_range(&self.text, &range);
        if start >= end {
            return (String::new(), Vec::new());
        }
        let removed_runs: Vec<Run> = self
            .runs
            .iter()
            .filter(|r| r.range.start < end && r.range.end > start)
            .map(|r| Run {
                range: r.range.start.max(start) - start..r.range.end.min(end) - start,
                format: r.format.clone(),
            })
            .collect();
        let removed = self.text.drain(start..end).as_str().to_owned();
        // An offset inside the deletion moves to where it was; one after it moves left.
        let moved = |x: usize| {
            if x >= end {
                x - (end - start)
            } else {
                x.min(start)
            }
        };
        self.move_points(moved);
        self.move_ranges(moved);
        self.runs = normalise_runs(self.text.len(), std::mem::take(&mut self.runs));
        self.cross_refs.retain(|r| r.range.start < r.range.end);
        self.date_fields.retain(|f| f.range.start < f.range.end);
        self.ruby.retain(|r| r.range.start < r.range.end);
        self.links.retain(|l| l.range.start < l.range.end);
        self.version += 1;
        (removed, removed_runs)
    }

    /// Splits the paragraph at `at`: the left half stays here, the right half is returned as
    /// a new paragraph with `new_id`. Both versions are bumped. The right half gets
    /// `tail_props`, or [`ParaProps::for_split_tail`] when `None`.
    pub fn split_off(
        &mut self,
        at: usize,
        new_id: BlockId,
        tail_props: Option<ParaProps>,
    ) -> Paragraph {
        let len = self.text.len();
        let at = floor_char_boundary(&self.text, at);
        let props = tail_props.unwrap_or_else(|| self.props.for_split_tail(at, len));
        let mut tail = Paragraph {
            props,
            runs: ranges_past(&self.runs, at),
            notes: self.notes.extract_if(.., |n| n.offset >= at).collect(),
            bookmarks: self.bookmarks.extract_if(.., |b| b.offset >= at).collect(),
            images: self.images.extract_if(.., |i| i.offset >= at).collect(),
            // A link cut by the split stays a link on both sides.
            links: ranges_past(&self.links, at),
            // A reference, a date field or ruby keeps its first part; the rest becomes plain
            // text.
            cross_refs: split_ranges(&mut self.cross_refs, at),
            date_fields: split_ranges(&mut self.date_fields, at),
            ruby: split_ranges(&mut self.ruby, at),
            ..Paragraph::new(new_id, self.text.split_off(at))
        };
        split_ranges(&mut self.links, at);
        tail.move_points(|x| x - at);
        tail.move_ranges(|x| x.saturating_sub(at));
        tail.runs = normalise_runs(tail.text.len(), tail.runs);
        self.runs = normalise_runs(at, std::mem::take(&mut self.runs));
        self.version += 1;
        tail
    }

    /// Appends `other` to the end of this paragraph (the merge half of a split).
    pub fn append(&mut self, mut other: Paragraph) {
        let boundary = self.text.len();
        self.text.push_str(&other.text);
        other.move_points(|x| x + boundary);
        other.move_ranges(|x| x + boundary);
        self.notes.extend(other.notes);
        self.notes.sort_by_key(|note| note.offset);
        self.bookmarks.extend(other.bookmarks);
        self.bookmarks
            .sort_by(|a, b| a.offset.cmp(&b.offset).then_with(|| a.name.cmp(&b.name)));
        self.images.extend(other.images);
        self.cross_refs.extend(other.cross_refs);
        self.date_fields.extend(other.date_fields);
        self.ruby.extend(other.ruby);
        self.links.extend(other.links);
        // The two halves of a link cut by a split join again when the address matches.
        self.links = merge_adjacent_links(std::mem::take(&mut self.links));
        self.runs.append(&mut other.runs);
        self.runs = normalise_runs(self.text.len(), std::mem::take(&mut self.runs));
        self.version += 1;
    }
}

/// A top-level document block: a paragraph or a table. (Section breaks, page breaks and
/// generated TOC entries are modelled on paragraphs for now. Opaque preserved content joins
/// this enum with the importers.)
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Block {
    Paragraph(Paragraph),
    Table(crate::table::Table),
}

impl Block {
    pub fn id(&self) -> BlockId {
        match self {
            Block::Paragraph(p) => p.id,
            Block::Table(t) => t.id,
        }
    }

    pub fn as_paragraph(&self) -> Option<&Paragraph> {
        match self {
            Block::Paragraph(p) => Some(p),
            Block::Table(_) => None,
        }
    }

    pub fn as_paragraph_mut(&mut self) -> Option<&mut Paragraph> {
        match self {
            Block::Paragraph(p) => Some(p),
            Block::Table(_) => None,
        }
    }

    pub fn as_table(&self) -> Option<&crate::table::Table> {
        match self {
            Block::Paragraph(_) => None,
            Block::Table(t) => Some(t),
        }
    }

    pub fn as_table_mut(&mut self) -> Option<&mut crate::table::Table> {
        match self {
            Block::Paragraph(_) => None,
            Block::Table(t) => Some(t),
        }
    }

    pub fn word_count(&self) -> usize {
        match self {
            Block::Paragraph(p) => p.word_count(),
            Block::Table(t) => t.word_count(),
        }
    }

    /// Content equality (ignores the paragraph edit version).
    pub fn content_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Block::Paragraph(a), Block::Paragraph(b)) => a.content_eq(b),
            (Block::Table(a), Block::Table(b)) => a.content_eq(b),
            _ => false,
        }
    }
}

/// Puts runs in normal form: clamped to `len`, sorted, without empty ranges or empty
/// formats, and with touching runs of equal format merged.
pub(crate) fn normalise_runs(len: usize, mut runs: Vec<Run>) -> Vec<Run> {
    for run in &mut runs {
        run.range.end = run.range.end.min(len);
    }
    runs.retain(|r| r.range.start < r.range.end && !r.format.is_empty());
    runs.sort_by_key(|r| r.range.start);
    runs.dedup_by(|run, last| {
        if last.range.end == run.range.start && last.format == run.format {
            last.range.end = run.range.end;
            return true;
        }
        // Overlaps (never produced by this module) keep the earlier run's claim.
        run.range.start = run.range.start.max(last.range.end);
        run.range.start >= run.range.end
    });
    runs
}

/// Copies of `runs` moved `by` bytes to the right.
pub(crate) fn shifted_runs(runs: &[Run], by: usize) -> impl Iterator<Item = Run> {
    runs.iter().map(move |r| Run {
        range: r.range.start + by..r.range.end + by,
        format: r.format.clone(),
    })
}

/// Something in a paragraph that covers a byte range of its text.
pub(crate) trait Ranged {
    fn range(&self) -> &Range<usize>;
    fn range_mut(&mut self) -> &mut Range<usize>;
    fn is_valid(&self) -> bool {
        true
    }
}

impl Ranged for Run {
    fn range(&self) -> &Range<usize> {
        &self.range
    }
    fn range_mut(&mut self) -> &mut Range<usize> {
        &mut self.range
    }
}

impl Ranged for CrossRef {
    fn range(&self) -> &Range<usize> {
        &self.range
    }
    fn range_mut(&mut self) -> &mut Range<usize> {
        &mut self.range
    }
}

impl Ranged for DateTimeField {
    fn range(&self) -> &Range<usize> {
        &self.range
    }
    fn range_mut(&mut self) -> &mut Range<usize> {
        &mut self.range
    }
}

impl Ranged for Ruby {
    fn range(&self) -> &Range<usize> {
        &self.range
    }
    fn range_mut(&mut self) -> &mut Range<usize> {
        &mut self.range
    }
    fn is_valid(&self) -> bool {
        !self.text.is_empty()
    }
}

impl Ranged for Link {
    fn range(&self) -> &Range<usize> {
        &self.range
    }
    fn range_mut(&mut self) -> &mut Range<usize> {
        &mut self.range
    }
    fn is_valid(&self) -> bool {
        !self.url.trim().is_empty()
    }
}

/// Puts ranged annotations in normal form: clamped to the text, snapped to character
/// boundaries, filtered to non-empty valid items, sorted, and non-overlapping.
pub(crate) fn normalise_ranged<T: Ranged>(text: &str, mut items: Vec<T>) -> Vec<T> {
    for item in &mut items {
        *item.range_mut() = snap_range(text, item.range());
    }
    items.retain(|item| item.range().start < item.range().end && item.is_valid());
    items.sort_by_key(|item| item.range().start);
    items.dedup_by(|item, last| item.range().start < last.range().end);
    items
}

/// Moves both ends of every range: `to` gives the new byte offset of an old one.
fn map_ranges<T: Ranged>(items: &mut [T], to: impl Fn(usize) -> usize) {
    for item in items {
        let r = item.range_mut();
        *r = to(r.start)..to(r.end);
    }
}

/// Copies of the items that reach past `at`, the one it cuts included.
fn ranges_past<T: Ranged + Clone>(items: &[T], at: usize) -> Vec<T> {
    let past = items.iter().filter(|item| item.range().end > at);
    past.cloned().collect()
}

/// Takes out the items that start at or after `at`, and ends one that `at` cuts there.
fn split_ranges<T: Ranged>(items: &mut Vec<T>, at: usize) -> Vec<T> {
    let tail = items.extract_if(.., |i| i.range().start >= at).collect();
    for item in items {
        let r = item.range_mut();
        r.end = r.end.min(at);
    }
    tail
}

/// Text typed strictly inside a ranged annotation grows it. Text at either edge stays outside.
fn grow_or_move<T: Ranged>(items: &mut [T], at: usize, n: usize) {
    for item in items {
        let r = item.range_mut();
        if at <= r.start {
            r.start += n;
            r.end += n;
        } else if at < r.end {
            r.end += n;
        }
    }
}

/// Joins neighbouring links with the same address and title into one.
fn merge_adjacent_links(mut links: Vec<Link>) -> Vec<Link> {
    links.dedup_by(|link, last| {
        let same_target = last.url == link.url && last.title == link.title;
        let joins = same_target && last.range.end == link.range.start;
        if joins {
            last.range.end = link.range.end;
        }
        joins
    });
    links
}

/// `range` clamped to `text` and widened to character boundaries. Never runs backwards.
fn snap_range(text: &str, range: &Range<usize>) -> Range<usize> {
    let start = floor_char_boundary(text, range.start);
    start..ceil_char_boundary(text, range.end.max(start))
}

pub fn floor_char_boundary(text: &str, mut at: usize) -> usize {
    at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

pub fn ceil_char_boundary(text: &str, mut at: usize) -> usize {
    at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at += 1;
    }
    at
}

/// Counts the words in `text` the way Word does: words are separated by white space, but each
/// Han ideograph and each kana is a word by itself (Chinese and Japanese have no spaces),
/// while Hangul is counted by its space-separated words like any alphabetic script. CJK
/// punctuation and full-width forms are not words. They separate the words around them.
#[inline(always)]
pub fn count_words(text: &str) -> usize {
    // Word counts are adjusted on every keystroke, so keep prose on the vectorised white-space
    // path. Everything the CJK rule treats specially is U+2000 or above, so bytes below 0xE2
    // cannot start one; Latin, Greek, Cyrillic and the rest then need only the ordinary
    // Unicode white-space rules. The CJK loop is out of line so this hot path stays small.
    if text.as_bytes().iter().copied().max().unwrap_or(0) < 0xE2 {
        return text.split_whitespace().count();
    }
    count_words_with_cjk(text)
}

#[cold]
#[inline(never)]
fn count_words_with_cjk(text: &str) -> usize {
    let mut count = 0;
    let mut in_word = false;
    for c in text.chars() {
        if c.is_whitespace() || is_east_asian_punctuation(c) {
            in_word = false;
        } else if is_ideograph_or_kana(c) {
            count += 1;
            in_word = false;
        } else if !in_word {
            count += 1;
            in_word = true;
        }
    }
    count
}

/// A Han ideograph or a kana: counted one by one, since nothing separates them.
pub fn is_ideograph_or_kana(c: char) -> bool {
    matches!(
        u32::from(c),
        0x3005 | 0x3007
            | 0x3021..=0x3029
            | 0x3038..=0x303B
            | 0x3041..=0x30FF
            | 0x31F0..=0x31FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0xFF66..=0xFF9F
            | 0x1B000..=0x1B16F
            | 0x20000..=0x2EBEF
            | 0x2F800..=0x2FA1F
            | 0x30000..=0x323AF
    )
}

/// CJK punctuation, vertical forms and full-width ASCII punctuation (not full-width letters
/// and digits, which are words like any others).
fn is_east_asian_punctuation(c: char) -> bool {
    match u32::from(c) {
        // Ideographic space and punctuation, minus the ideographs and marks that are letters.
        0x3000..=0x3004 | 0x3008..=0x3020 | 0x302A..=0x3037 | 0x303C..=0x303F => true,
        0xFE30..=0xFE4F | 0xFF01..=0xFF0F | 0xFF1A..=0xFF20 | 0xFF3B..=0xFF40 => true,
        0xFF5B..=0xFF65 | 0xFFE0..=0xFFEE => true,
        _ => false,
    }
}
