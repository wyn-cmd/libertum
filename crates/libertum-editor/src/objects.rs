//! Inline images, cross-references, table styles and cell merging (PLAN Phase 6).
//!
//! Every command here is one undoable transaction built from model operations, like the
//! rest of the editor. None of them is on the keystroke path: they run on explicit actions
//! (a menu item, a pane button, a save), so the cross-reference commands may scan the
//! document.

use std::ops::Range;
use std::sync::Arc;

use libertum_model::{
    Align, Block, BlockId, ChangeSet, CrossRef, CrossRefKind, DateTimeField, DateTimeFormat,
    DateTimeSource, InlineImage, Link, MAX_IMAGE_PT, MIN_IMAGE_PT, Media, MediaLink, Operation,
    ParaProps, Paragraph, Ruby, Run, Table, TableCell, TableStyle,
};

use super::{
    DocPosition, EditBuilder, Editor, EditorError, Selection, cell_paragraphs_mut, without,
};

/// Shown for a page reference whose target is not paginated yet or no longer exists.
pub const UNKNOWN_PAGE: &str = "?";

impl Editor {
    // ------------------------------------------------------------ ruby

    /// The paragraph and the part of it the Ruby and Link commands apply to: the selection when
    /// it lies in one paragraph, else what `around` finds at the caret.
    fn command_target(
        &self,
        around: impl Fn(&Paragraph, usize) -> Option<Range<usize>>,
    ) -> Option<(&Paragraph, Range<usize>)> {
        let (start, end) = self.ordered_selection()?;
        let paragraph = self.doc.paragraph(start.block)?;
        if start == end {
            return Some((paragraph, around(paragraph, start.offset)?));
        }
        let len = paragraph.len();
        let range = start.offset.min(len)..end.offset.min(len);
        (start.block == end.block && !range.is_empty()).then_some((paragraph, range))
    }

    /// The text the Ruby field applies to: the selection when it lies in one paragraph, else
    /// the ruby the caret is in. Returns the paragraph, the byte range and the reading now set
    /// over it (empty when there is none).
    pub fn ruby_target(&self) -> Option<(BlockId, Range<usize>, String)> {
        let (p, range) = self.command_target(|p, at| Some(p.ruby_at(at)?.range.clone()))?;
        // The reading already over exactly this text, if any.
        let current = p.ruby().iter().find(|r| r.range == range);
        let reading = current.map(|r| r.text.clone()).unwrap_or_default();
        Some((p.id, range, reading))
    }

    /// Sets the reading over the Ruby field's target (see [`ruby_target`](Self::ruby_target)),
    /// replacing any ruby that overlaps it. An empty reading removes it. One undo step.
    pub fn set_ruby(&mut self, reading: &str) -> Result<ChangeSet, EditorError> {
        let Some((block, range, _)) = self.ruby_target() else {
            return Ok(ChangeSet::default());
        };
        let Some(paragraph) = self.doc.paragraph(block) else {
            return Ok(ChangeSet::default());
        };
        if paragraph.props.toc_target.is_some() {
            return Err(EditorError::ReadOnly);
        }
        let mut ruby = paragraph.ruby().to_vec();
        ruby.retain(|r| r.range.end <= range.start || r.range.start >= range.end);
        if !reading.is_empty() {
            ruby.push(Ruby::new(range, reading));
        }
        self.apply_op(Operation::SetRuby { block, ruby })
    }

    // ------------------------------------------------------------ links

    /// What the Link command applies to: the selection when it lies in one paragraph, else the
    /// link the caret is in. Returns the paragraph, the byte range, the text now there and the
    /// link already covering exactly that range or the caret, if any.
    pub fn link_target(&self) -> Option<(BlockId, Range<usize>, String, Option<Link>)> {
        let (p, range) = self.command_target(|p, at| Some(p.link_at(at)?.range.clone()))?;
        let text = p.text().get(range.clone())?.to_owned();
        let existing = p.links().iter().find(|l| l.range == range).cloned();
        Some((p.id, range, text, existing))
    }

    /// Makes the link command's target (see [`link_target`](Self::link_target)) open `url`,
    /// replacing any link that overlaps it. An empty address removes the link. One undo step.
    pub fn set_link(&mut self, url: &str, title: &str) -> Result<ChangeSet, EditorError> {
        let Some((block, range, _, _)) = self.link_target() else {
            return Ok(ChangeSet::default());
        };
        self.replace_links(block, range, url.trim(), title)
    }

    /// Removes the link under the caret or over the selection. One undo step.
    pub fn remove_link(&mut self) -> Result<ChangeSet, EditorError> {
        self.set_link("", "")
    }

    /// Inserts `text` at the caret (replacing the selection) and makes it a link to `url`. One
    /// undo step. Used by Insert > Link when nothing was selected.
    pub fn insert_link(
        &mut self,
        text: &str,
        url: &str,
        title: &str,
    ) -> Result<ChangeSet, EditorError> {
        let url = url.trim();
        if text.is_empty() || url.is_empty() {
            return Ok(ChangeSet::default());
        }
        let (start, _) = self.ordered_selection().ok_or(EditorError::ReadOnly)?;
        let mut changes = self.insert_text(text)?;
        let range = start.offset..start.offset + text.len();
        changes.merge(self.replace_links(start.block, range, url, title)?);
        self.merge_last_undo_steps(2);
        Ok(changes)
    }

    fn replace_links(
        &mut self,
        block: BlockId,
        range: Range<usize>,
        url: &str,
        title: &str,
    ) -> Result<ChangeSet, EditorError> {
        let Some(paragraph) = self.doc.paragraph(block) else {
            return Ok(ChangeSet::default());
        };
        if paragraph.props.toc_target.is_some() {
            return Err(EditorError::ReadOnly);
        }
        let mut links = paragraph.links().to_vec();
        links.retain(|l| l.range.end <= range.start || l.range.start >= range.end);
        if !url.is_empty() {
            links.push(Link::new(range, url).with_title(title));
        }
        self.apply_op(Operation::SetLinks { block, links })
    }

    // ------------------------------------------------------------ images

    /// Inserts `media` as an inline image at the caret, at its natural size scaled down to
    /// fit `max_width_pt` (the text column). `name` is the file name it came from.
    pub fn insert_image(
        &mut self,
        media: Arc<Media>,
        max_width_pt: f32,
        name: &str,
    ) -> Result<ChangeSet, EditorError> {
        self.insert_image_with(media, max_width_pt, name, "")
    }

    /// Inserts a picture that stands for an online picture or video: `media` is its preview
    /// (or a placeholder), `link` the address AO3's HTML will use, `alt` its description.
    pub fn insert_linked_media(
        &mut self,
        media: Arc<Media>,
        max_width_pt: f32,
        link: &MediaLink,
        alt: &str,
    ) -> Result<ChangeSet, EditorError> {
        self.insert_image_with(media, max_width_pt, &link.name(), alt)
    }

    /// Inserts a music player on its own line at the caret: the paragraph is split there when
    /// the caret is inside text, the player goes between the halves, and the caret lands on the
    /// line after it. `media` is the player's picture, `width_pt` the text width it spans,
    /// `height_pt` its height, `link` the audio address and `title` what it is called.
    pub fn insert_player(
        &mut self,
        media: Arc<Media>,
        width_pt: f32,
        height_pt: f32,
        link: &MediaLink,
        title: &str,
    ) -> Result<ChangeSet, EditorError> {
        let mut image = InlineImage::fitted(0, media, width_pt);
        image.width_pt = width_pt;
        image.height_pt = height_pt;
        image.name = link.name();
        image.alt = title.to_owned();
        image.clamp_size();
        self.insert_image_line(image, None)
    }

    /// Inserts a QR code for `text` on its own line at the caret, centred. `media` is its
    /// picture and `width_pt` the side it is shown at (it is square). The text goes in the
    /// picture's name, so the code can be edited again and AO3 gets it as text.
    pub fn insert_qr(
        &mut self,
        media: Arc<Media>,
        width_pt: f32,
        text: &str,
    ) -> Result<ChangeSet, EditorError> {
        let mut image = InlineImage::fitted(0, media, width_pt);
        image.width_pt = width_pt;
        image.height_pt = width_pt;
        image.name = InlineImage::qr_name(text);
        image.alt = format!("QR code: {text}");
        image.clamp_size();
        self.insert_image_line(image, Some(Align::Centre))
    }

    /// Gives QR code `index` of `block` new text and the picture that shows it.
    pub fn set_qr(
        &mut self,
        block: BlockId,
        index: usize,
        media: Arc<Media>,
        text: &str,
    ) -> Result<ChangeSet, EditorError> {
        self.edit_image(block, index, |image| {
            image.media = media;
            image.name = InlineImage::qr_name(text);
            image.alt = format!("QR code: {text}");
        })
    }

    /// Puts `image` on a line of its own at the caret: the paragraph is split there when the
    /// caret is inside text, the picture goes between the halves, and the caret lands on the
    /// line after it. `align` is the picture's paragraph alignment when given.
    fn insert_image_line(
        &mut self,
        image: InlineImage,
        align: Option<Align>,
    ) -> Result<ChangeSet, EditorError> {
        self.guard_caret()?;
        let Some((caret, paragraph)) = self.caret_paragraph() else {
            return Ok(ChangeSet::default());
        };
        let block = caret.block;
        let text_len = paragraph.len();
        let empty_line = text_len == 0 && paragraph.images().is_empty();
        let mut props = paragraph.props;
        let Some(caret_index) = self.doc.body().index_of(block) else {
            // Inside a table cell there is no body position: it goes in the cell's paragraph.
            let mut images = paragraph.images().to_vec();
            images.push(image);
            return self.apply_op(Operation::SetImages { block, images });
        };
        let mut b = EditBuilder::default();
        // Where the player's own paragraph goes.
        let index = if empty_line {
            // An empty line becomes the player's line.
            let images = vec![image];
            b.apply(&mut self.doc, Operation::SetImages { block, images })?;
            if align.is_some() {
                props.format.align = align;
                b.apply(&mut self.doc, Operation::SetParaProps { block, props })?;
            }
            caret_index
        } else {
            let index = if caret.offset == 0 {
                caret_index
            } else if caret.offset >= text_len {
                caret_index + 1
            } else {
                self.split_block(&mut b, caret, None)?;
                caret_index + 1
            };
            let mut line = Paragraph::new(self.doc.alloc_id(), "");
            line.set_images(vec![image]);
            line.props.format.align = align;
            let block = Block::Paragraph(line);
            b.apply(&mut self.doc, Operation::InsertBlock { index, block })?;
            index
        };
        // The caret goes to the text after the player; when there is none (the next block is
        // not a paragraph, or there is no next block), to a new empty line.
        let next = match self.doc.body().at(index + 1) {
            Some(Block::Paragraph(next)) => next.id,
            _ => self.insert_paragraph(&mut b, index + 1, "", ParaProps::default())?,
        };
        self.place_caret(DocPosition::new(next, 0));
        self.commit(b)
    }

    /// Swaps the picture of image `index` in `block` for `media` (a preview that has now been
    /// downloaded), keeping its width and the new picture's proportions.
    pub fn replace_image_media(
        &mut self,
        block: BlockId,
        index: usize,
        media: Arc<Media>,
    ) -> Result<ChangeSet, EditorError> {
        self.edit_image(block, index, |image| {
            let (w, h) = (
                media.width_px().max(1) as f32,
                media.height_px().max(1) as f32,
            );
            image.height_pt = image.width_pt * h / w;
            image.media = media;
        })
    }

    /// The caret and its paragraph, for something to be inserted there: an error in a contents
    /// entry, which is generated.
    fn insertion_point(&self) -> Result<Option<(DocPosition, &Paragraph)>, EditorError> {
        let point = self.caret_paragraph();
        if point.is_some_and(|(_, p)| p.props.toc_target.is_some()) {
            return Err(EditorError::ReadOnly);
        }
        Ok(point)
    }

    fn insert_image_with(
        &mut self,
        media: Arc<Media>,
        max_width_pt: f32,
        name: &str,
        alt: &str,
    ) -> Result<ChangeSet, EditorError> {
        let Some((caret, paragraph)) = self.insertion_point()? else {
            return Ok(ChangeSet::default());
        };
        let mut image = InlineImage::fitted(caret.offset, media, max_width_pt);
        image.name = name.to_owned();
        image.alt = alt.to_owned();
        let mut images = paragraph.images().to_vec();
        // After any image already at this offset, so repeated inserts keep their order.
        let at = images.partition_point(|i| i.offset <= caret.offset);
        images.insert(at, image);
        let block = caret.block;
        self.apply_op(Operation::SetImages { block, images })
    }

    /// The images of the caret's paragraph, with the paragraph's id (the inspector's Image
    /// group lists and edits these).
    pub fn caret_images(&self) -> (BlockId, &[InlineImage]) {
        let block = self.clamp(self.selection.head).block;
        let images = self.doc.paragraph(block).map_or(&[][..], Paragraph::images);
        (block, images)
    }

    /// Number of inline images in the document (O(paragraphs), tests and the status line).
    pub fn image_count(&self) -> usize {
        self.doc.paragraphs().map(|p| p.images().len()).sum()
    }

    /// Sets the width of image `index` in `block`, keeping its proportions.
    pub fn resize_image(
        &mut self,
        block: BlockId,
        index: usize,
        width_pt: f32,
    ) -> Result<ChangeSet, EditorError> {
        self.edit_image(block, index, |image| {
            let width = if width_pt.is_finite() {
                width_pt.clamp(MIN_IMAGE_PT, MAX_IMAGE_PT)
            } else {
                image.width_pt
            };
            image.height_pt = width * image.aspect();
            image.width_pt = width;
        })
    }

    /// Sets the alternative text of image `index` in `block`.
    pub fn set_image_alt(
        &mut self,
        block: BlockId,
        index: usize,
        alt: &str,
    ) -> Result<ChangeSet, EditorError> {
        self.edit_image(block, index, |image| image.alt = alt.to_owned())
    }

    /// Removes image `index` from `block`.
    pub fn remove_image(&mut self, block: BlockId, index: usize) -> Result<ChangeSet, EditorError> {
        let paragraph = self.doc.paragraph(block);
        match paragraph.and_then(|p| without(p.images(), index)) {
            Some(images) => self.apply_op(Operation::SetImages { block, images }),
            None => Ok(ChangeSet::default()),
        }
    }

    fn edit_image(
        &mut self,
        block: BlockId,
        index: usize,
        change: impl FnOnce(&mut InlineImage),
    ) -> Result<ChangeSet, EditorError> {
        let Some(paragraph) = self.doc.paragraph(block) else {
            return Ok(ChangeSet::default());
        };
        let mut images = paragraph.images().to_vec();
        let Some(image) = images.get_mut(index) else {
            return Ok(ChangeSet::default());
        };
        let before = image.clone();
        change(image);
        image.clamp_size();
        if *image == before {
            return Ok(ChangeSet::default());
        }
        self.apply_op(Operation::SetImages { block, images })
    }

    // ------------------------------------------------------------ cross-references

    /// Every cross-reference in document order, with its paragraph and index in it.
    pub fn cross_refs(&self) -> Vec<(BlockId, usize, CrossRef)> {
        self.doc
            .paragraphs()
            .flat_map(|p| {
                let cross_refs = p.cross_refs().iter().enumerate();
                cross_refs.map(|(index, cross_ref)| (p.id, index, cross_ref.clone()))
            })
            .collect()
    }

    /// What a reference to bookmark `target` shows now. `page_of` gives the page number of
    /// a paragraph (the app asks the layout). `None` there shows [`UNKNOWN_PAGE`]. Returns
    /// `None` when no bookmark has that name.
    ///
    /// A text reference shows the bookmark's paragraph, without the text of any
    /// cross-reference inside it, so a reference to its own paragraph cannot grow each time
    /// it is refreshed.
    pub fn cross_ref_text(
        &self,
        target: &str,
        kind: CrossRefKind,
        page_of: &dyn Fn(BlockId) -> Option<u32>,
    ) -> Option<String> {
        let paragraph = self
            .doc
            .paragraphs()
            .find(|p| p.bookmark(target).is_some())?;
        if kind == CrossRefKind::Page {
            let page = page_of(paragraph.id);
            return Some(page.map_or_else(|| UNKNOWN_PAGE.to_owned(), |n| n.to_string()));
        }
        let text = paragraph.text();
        let mut out = String::with_capacity(text.len());
        let mut at = 0usize;
        for r in paragraph.cross_refs() {
            out.push_str(text.get(at..r.range.start).unwrap_or(""));
            at = r.range.end;
        }
        out.push_str(text.get(at..).unwrap_or(""));
        let shown = out.trim();
        Some(if shown.is_empty() { target } else { shown }.to_owned())
    }

    /// Inserts a cross-reference to bookmark `target` at the caret (replacing a selection
    /// is not supported: the reference goes at the caret). Does nothing when the bookmark
    /// does not exist.
    pub fn insert_cross_ref(
        &mut self,
        target: &str,
        kind: CrossRefKind,
        page_of: &dyn Fn(BlockId) -> Option<u32>,
    ) -> Result<ChangeSet, EditorError> {
        let Some((caret, paragraph)) = self.insertion_point()? else {
            return Ok(ChangeSet::default());
        };
        let Some(text) = self.cross_ref_text(target, kind, page_of) else {
            return Ok(ChangeSet::default());
        };
        // Inside an existing reference the new one would overlap it: put it after.
        let offset = paragraph
            .cross_ref_at(caret.offset)
            .filter(|r| r.range.start < caret.offset)
            .map_or(caret.offset, |r| r.range.end);
        let block = caret.block;
        self.insert_field(DocPosition::new(block, offset), &text, |p, range| {
            let mut cross_refs = p.cross_refs().to_vec();
            cross_refs.push(CrossRef {
                range,
                target: target.to_owned(),
                kind,
            });
            Operation::SetCrossRefs { block, cross_refs }
        })
    }

    /// Inserts `text` at `at` and makes it a field with `set`, which gets the paragraph with the
    /// text in it and the text's range. The caret lands after the field. One undo step.
    fn insert_field(
        &mut self,
        at: DocPosition,
        text: &str,
        set: impl FnOnce(&Paragraph, Range<usize>) -> Operation,
    ) -> Result<ChangeSet, EditorError> {
        let end = at.offset + text.len();
        let mut b = EditBuilder::default();
        b.insert(&mut self.doc, at, text, None)?;
        if let Some(paragraph) = self.doc.paragraph(at.block) {
            let op = set(paragraph, at.offset..end);
            b.apply(&mut self.doc, op)?;
        }
        self.place_caret(DocPosition::new(at.block, end));
        self.commit(b)
    }

    /// Brings every cross-reference's text up to date (bookmark text and page numbers), as
    /// one undoable step. References whose bookmark is gone keep their last text. Returns an
    /// empty change set when nothing was stale.
    pub fn refresh_cross_refs(
        &mut self,
        page_of: &dyn Fn(BlockId) -> Option<u32>,
    ) -> Result<ChangeSet, EditorError> {
        self.refresh_fields(
            Paragraph::cross_refs,
            |r| r.range.clone(),
            |r, range| r.range = range,
            |editor, r| editor.cross_ref_text(&r.target, r.kind, page_of),
            |block, cross_refs| Operation::SetCrossRefs { block, cross_refs },
        )
    }

    // ------------------------------------------------------------ table styles and merging

    /// Name of the style of the table the caret is in.
    pub fn table_style_name(&self) -> Option<String> {
        let cell = self.caret_cell()?;
        let style = self.doc.table(cell.table)?.style.as_ref()?;
        Some(style.name.clone())
    }

    /// Applies the built-in table style `name` to the caret's table (`None` removes the
    /// style and leaves the borders as they are). Unknown names do nothing.
    pub fn set_table_style(&mut self, name: Option<&str>) -> Result<ChangeSet, EditorError> {
        let Some((_, old)) = self.caret_table() else {
            return Ok(ChangeSet::default());
        };
        // A text box or chapter item is defined by its style; the Table menu's styles would
        // turn it back into a plain table.
        if old.box_kind().is_some() {
            return Ok(ChangeSet::default());
        }
        let mut new = old.clone();
        match name.map(TableStyle::builtin) {
            None => new.style = None,
            Some(Some((style, borders))) => new.apply_style(Some(style), borders),
            // No built-in style has that name.
            Some(None) => return Ok(ChangeSet::default()),
        }
        self.replace_table_keeping_caret(Some(new).filter(|new| *new != old))
    }

    /// Whether the caret's cell can merge with the cell to its right.
    pub fn can_merge_cell_right(&self) -> bool {
        self.merged_right().is_some()
    }

    /// Whether the caret's cell can merge with the cell below it.
    pub fn can_merge_cell_below(&self) -> bool {
        self.merged_below().is_some()
    }

    /// Whether the caret's cell is a merged cell that can be split.
    pub fn can_split_cell(&self) -> bool {
        self.split().is_some()
    }

    /// Merges the caret's cell with the cell to its right: one cell across both, holding
    /// the text of both.
    pub fn merge_cell_right(&mut self) -> Result<ChangeSet, EditorError> {
        self.replace_table_keeping_caret(self.merged_right())
    }

    /// Merges the caret's cell with the cell below it: the cell below becomes a
    /// continuation of this one and its text moves up.
    pub fn merge_cell_below(&mut self) -> Result<ChangeSet, EditorError> {
        self.replace_table_keeping_caret(self.merged_below())
    }

    /// Splits the caret's merged cell: a cell merged downwards is separated from the cells
    /// below it first. Otherwise a cell across several columns becomes one cell per column.
    pub fn split_cell(&mut self) -> Result<ChangeSet, EditorError> {
        self.replace_table_keeping_caret(self.split())
    }

    /// Width of the grid column the caret's cell starts at, points.
    pub fn caret_column_width(&self) -> Option<f32> {
        let at = self.caret_cell()?;
        let table = self.doc.table(at.table)?;
        let column = table.column_of(at.row, at.cell)?;
        table.widths_pt.get(column).copied()
    }

    /// Sets the width of the grid column the caret's cell starts at, points. The table keeps
    /// its overall width: the other columns share the difference in proportion, and no column
    /// is left narrower than [`MIN_COLUMN_WIDTH_PT`]. A one-column table simply takes the new
    /// width.
    pub fn set_caret_column_width(&mut self, width_pt: f32) -> Result<ChangeSet, EditorError> {
        let resized = self.caret_table().and_then(|(at, mut table)| {
            let column = table.column_of(at.row, at.cell)?;
            resize_column(&mut table.widths_pt, column, width_pt).then_some(table)
        });
        self.replace_table_keeping_caret(resized)
    }

    /// Gives every column of the caret's table the same width, keeping the table's overall
    /// width.
    pub fn equalise_table_columns(&mut self) -> Result<ChangeSet, EditorError> {
        let equalised = self
            .caret_table()
            .and_then(|(_, mut table)| equalise_widths(&mut table.widths_pt).then_some(table));
        self.replace_table_keeping_caret(equalised)
    }

    /// The caret's table after merging the caret's cell with its right neighbour. Cells that
    /// take part in a vertical merge are left alone, so merged areas stay rectangular.
    fn merged_right(&self) -> Option<Table> {
        let (at, mut table) = self.caret_table()?;
        if table.box_kind().is_some() {
            return None;
        }
        let left = table.cell(at.row, at.cell)?;
        let right = table.cell(at.row, at.cell + 1)?;
        let column = table.column_of(at.row, at.cell)?;
        let right_column = column + usize::from(left.col_span.max(1));
        if left.merged_into_above
            || right.merged_into_above
            || continuation_at(&table, at.row + 1, column).is_some()
            || continuation_at(&table, at.row + 1, right_column).is_some()
        {
            return None;
        }
        let span = left.col_span.max(1).checked_add(right.col_span.max(1))?;
        let cells = &mut table.rows[at.row].cells;
        let removed = cells.remove(at.cell + 1);
        cells[at.cell].col_span = span;
        absorb_paragraphs(&mut cells[at.cell], removed.paragraphs);
        Some(table)
    }

    /// The caret's table after merging the caret's cell with the cell below it (below any
    /// cells it already covers). The cell below must cover the same columns.
    fn merged_below(&self) -> Option<Table> {
        let (at, mut table) = self.caret_table()?;
        let origin = table.cell(at.row, at.cell)?;
        if table.box_kind().is_some() || origin.merged_into_above {
            return None;
        }
        let column = table.column_of(at.row, at.cell)?;
        // The first row below that this cell does not already cover.
        let mut row = at.row + 1;
        while continuation_at(&table, row, column).is_some() {
            row += 1;
        }
        let (index, below) = table.cell_at_column(row, column)?;
        if table.column_of(row, index)? != column
            || below.col_span.max(1) != origin.col_span.max(1)
            || below.merged_into_above
        {
            return None;
        }
        let below = &mut table.rows[row].cells[index];
        below.merged_into_above = true;
        // The covered cell keeps one empty paragraph (a cell is never empty); everything
        // with content moves into the cell above under its own id.
        let (moved, mut empty): (Vec<_>, Vec<_>) = std::mem::take(&mut below.paragraphs)
            .into_iter()
            .partition(has_content);
        below.paragraphs = vec![empty.pop().unwrap_or_else(placeholder)];
        absorb_paragraphs(&mut table.rows[at.row].cells[at.cell], moved);
        Some(table)
    }

    /// The caret's table after splitting the caret's cell.
    fn split(&self) -> Option<Table> {
        let (at, mut table) = self.caret_table()?;
        if table.box_kind().is_some() {
            return None;
        }
        let column = table.column_of(at.row, at.cell)?;
        // A vertical merge comes apart first: the covered cells become cells again.
        let mut row = at.row + 1;
        while let Some(index) = continuation_at(&table, row, column) {
            table.rows[row].cells[index].merged_into_above = false;
            row += 1;
        }
        if row > at.row + 1 {
            return Some(table);
        }
        let cells = &mut table.rows[at.row].cells;
        let span = usize::from(std::mem::replace(&mut cells[at.cell].col_span, 1));
        if span <= 1 {
            return None;
        }
        for slot in at.cell + 1..at.cell + span {
            cells.insert(slot, TableCell::new(placeholder()));
        }
        Some(table)
    }

    /// Puts `new` in place of the caret's table (`None` changes nothing), with real ids for its
    /// [`placeholder`] paragraphs. The caret stays in its paragraph when that still exists
    /// (otherwise the clamp moves it to a valid place).
    fn replace_table_keeping_caret(
        &mut self,
        new: Option<Table>,
    ) -> Result<ChangeSet, EditorError> {
        let Some(mut new) = new else {
            return Ok(ChangeSet::default());
        };
        for p in cell_paragraphs_mut(&mut new).filter(|p| p.id == PLACEHOLDER_ID) {
            p.id = self.doc.alloc_id();
        }
        let table = new.id;
        let mut b = EditBuilder::default();
        b.apply(&mut self.doc, Operation::ReplaceTable { table, new })?;
        let caret = self.clamp(self.selection.head);
        Ok(self.finish_table_edit(b, Some(caret)))
    }

    /// True when `block` is a paragraph of a cell covered by a vertical merge: it is not
    /// laid out, so the caret must never rest in it.
    pub(crate) fn is_covered(&self, block: BlockId) -> bool {
        let Some(at) = self.doc.location_of(block).and_then(|l| l.table) else {
            return false;
        };
        at.row > 0
            && self
                .doc
                .table(at.table)
                .and_then(|t| t.cell(at.row, at.cell))
                .is_some_and(|c| c.merged_into_above)
    }
}

/// The id of a [`placeholder`]. No paragraph in a document has it.
const PLACEHOLDER_ID: BlockId = BlockId(0);

/// An empty paragraph for a table that is still being put together.
fn placeholder() -> Paragraph {
    Paragraph::new(PLACEHOLDER_ID, "")
}

fn has_content(p: &Paragraph) -> bool {
    !p.is_empty() || !p.images().is_empty()
}

/// Index of the cell of `row` that starts at grid column `column` and continues the cell
/// above it.
fn continuation_at(table: &Table, row: usize, column: usize) -> Option<usize> {
    let (index, cell) = table.cell_at_column(row, column)?;
    (row > 0 && cell.merged_into_above && table.column_of(row, index)? == column).then_some(index)
}

/// Moves `paragraphs` into `cell`, dropping empty ones. An empty `cell` is replaced by them.
fn absorb_paragraphs(cell: &mut TableCell, paragraphs: Vec<Paragraph>) {
    let incoming: Vec<Paragraph> = paragraphs.into_iter().filter(has_content).collect();
    if cell.paragraphs.iter().any(has_content) {
        cell.paragraphs.extend(incoming);
    } else if !incoming.is_empty() {
        cell.paragraphs = incoming;
    }
}

/// Smallest width a table column can be set to, points (a quarter inch).
pub const MIN_COLUMN_WIDTH_PT: f32 = 18.0;
/// Largest width a table column can be set to, points (well beyond any page).
pub const MAX_COLUMN_WIDTH_PT: f32 = 4_000.0;

/// Resizes `column` of `widths` and shares the difference between the other columns in
/// proportion, so the table keeps its total width. Returns whether anything changed.
fn resize_column(widths: &mut [f32], column: usize, width_pt: f32) -> bool {
    if widths.is_empty() || column >= widths.len() || !width_pt.is_finite() {
        return false;
    }
    let total: f32 = widths.iter().sum();
    let others = total - widths[column];
    let least = MIN_COLUMN_WIDTH_PT * (widths.len() - 1) as f32;
    let widest = if widths.len() == 1 {
        MAX_COLUMN_WIDTH_PT
    } else {
        (total - least).max(MIN_COLUMN_WIDTH_PT)
    };
    let width = width_pt.clamp(MIN_COLUMN_WIDTH_PT, widest);
    let rest = (total - width).max(least);
    // Other columns keep their proportions to each other.
    let factor = if others > 0.0 { rest / others } else { 1.0 };
    let mut changed = false;
    for (index, value) in widths.iter_mut().enumerate() {
        let new = if index == column {
            width
        } else {
            (*value * factor).max(MIN_COLUMN_WIDTH_PT)
        };
        changed |= (*value - new).abs() > 0.01;
        *value = new;
    }
    changed
}

/// Gives every column the same width, keeping the total. Returns whether anything changed.
fn equalise_widths(widths: &mut [f32]) -> bool {
    if widths.is_empty() {
        return false;
    }
    let each = widths.iter().sum::<f32>() / widths.len() as f32;
    let changed = widths.iter().any(|width| (width - each).abs() > 0.01);
    widths.fill(each);
    changed
}

// ---------------------------------------------------------------- date and time fields

/// Writes `seconds` (unix time, UTC) as a local date, time or both in `format`.
///
/// The clock and the time zone belong to the machine, not the document, so this lives here
/// rather than in `libertum-model`. A timestamp out of range falls back to "now" instead of
/// panicking.
pub fn format_date_time(seconds: i64, format: DateTimeFormat) -> String {
    use chrono::TimeZone as _;
    let at = chrono::Local
        .timestamp_opt(seconds, 0)
        .single()
        .unwrap_or_else(chrono::Local::now);
    let pattern = match format {
        DateTimeFormat::DateLong => "%-d %B %Y",
        DateTimeFormat::DateMedium => "%-d %b %Y",
        DateTimeFormat::DateShort => "%d/%m/%Y",
        DateTimeFormat::DateIso => "%Y-%m-%d",
        DateTimeFormat::DateTimeLong => "%-d %B %Y at %H:%M",
        DateTimeFormat::DateTimeMedium => "%-d %b %Y, %H:%M",
        DateTimeFormat::DateTimeIso => "%Y-%m-%d %H:%M",
        DateTimeFormat::Time24 => "%H:%M",
        DateTimeFormat::Time24Seconds => "%H:%M:%S",
        DateTimeFormat::Time12 => "%-I:%M %P",
        DateTimeFormat::Time12Seconds => "%-I:%M:%S %P",
    };
    at.format(pattern).to_string()
}

impl Editor {
    /// Inserts a date and time at the caret, as one undo step.
    ///
    /// An [`Updated`](DateTimeSource::Updated) field shows the document's last save (or
    /// `now_secs` when it has never been saved) and is rewritten on every save. An
    /// [`Inserted`](DateTimeSource::Inserted) field keeps the moment it was inserted.
    pub fn insert_date_time(
        &mut self,
        now_secs: i64,
        source: DateTimeSource,
        format: DateTimeFormat,
    ) -> Result<ChangeSet, EditorError> {
        let stamp = match source {
            DateTimeSource::Inserted => now_secs,
            DateTimeSource::Updated => self.doc.saved_at().unwrap_or(now_secs),
        };
        let text = format_date_time(stamp, format);
        let Some((caret, paragraph)) = self.insertion_point()? else {
            return Ok(ChangeSet::default());
        };
        // Inside an existing date field the new one would overlap it: put it after.
        let offset = paragraph
            .date_field_at(caret.offset)
            .filter(|f| f.range.start < caret.offset)
            .map_or(caret.offset, |f| f.range.end);
        let block = caret.block;
        self.insert_field(DocPosition::new(block, offset), &text, |p, range| {
            let mut date_fields = p.date_fields().to_vec();
            date_fields.push(DateTimeField::new(range, source, format));
            Operation::SetDateTimeFields { block, date_fields }
        })
    }

    /// Rewrites every "updated date and time" field to the document's last save (or
    /// `now_secs` when it has none), as one undoable step. Called before a save. Returns an
    /// empty change set when nothing was stale.
    pub fn refresh_date_fields(&mut self, now_secs: i64) -> Result<ChangeSet, EditorError> {
        let stamp = self.doc.saved_at().unwrap_or(now_secs);
        self.refresh_fields(
            Paragraph::date_fields,
            |field| field.range.clone(),
            |field, range| field.range = range,
            |_, field| {
                let stale = field.follows_save();
                stale.then(|| format_date_time(stamp, field.format))
            },
            |block, date_fields| Operation::SetDateTimeFields { block, date_fields },
        )
    }

    /// Brings the text of every field of one kind up to date, as one undoable step. `fields`
    /// are a paragraph's fields, `range_of` and `set_range` read and move one, `wanted` is the
    /// text it should show (`None` leaves it alone) and `set` the operation that stores them.
    /// The caret keeps its block. Its offset is clamped to the new text.
    fn refresh_fields<F: Clone>(
        &mut self,
        fields: fn(&Paragraph) -> &[F],
        range_of: fn(&F) -> Range<usize>,
        set_range: fn(&mut F, Range<usize>),
        wanted: impl Fn(&Self, &F) -> Option<String>,
        set: fn(BlockId, Vec<F>) -> Operation,
    ) -> Result<ChangeSet, EditorError> {
        // (paragraph, [(index, new text)]) for every stale field.
        let mut stale: Vec<(BlockId, Vec<(usize, String)>)> = Vec::new();
        for paragraph in self.doc.paragraphs() {
            let mut changes = Vec::new();
            for (index, field) in fields(paragraph).iter().enumerate() {
                if let Some(text) = wanted(self, field)
                    && paragraph.text().get(range_of(field)) != Some(text.as_str())
                {
                    changes.push((index, text));
                }
            }
            if !changes.is_empty() {
                stale.push((paragraph.id, changes));
            }
        }
        if stale.is_empty() {
            return Ok(ChangeSet::default());
        }
        let mut b = EditBuilder::default();
        for (block, changes) in stale {
            let Some(paragraph) = self.doc.paragraph(block) else {
                continue;
            };
            let old = fields(paragraph).to_vec();
            let mut new = old.clone();
            let ranges: Vec<_> = old.iter().map(range_of).collect();
            for (field, range) in new.iter_mut().zip(shifted_ranges(&ranges, &changes)) {
                set_range(field, range);
            }
            // Deleting a field's text drops the field, and undoing the deletion only brings the
            // text back. Setting the list to itself first makes the undo's last step put the
            // old fields back over the restored text.
            b.apply(&mut self.doc, set(block, old))?;
            // Back to front, so earlier offsets stay valid.
            for (index, text) in changes.iter().rev() {
                self.replace_field_text(&mut b, block, ranges[*index].clone(), text)?;
            }
            b.apply(&mut self.doc, set(block, new))?;
        }
        let change = self.commit(b)?;
        let Selection { anchor, head } = self.selection;
        self.selection = Selection::new(self.clamp(anchor), self.clamp(head));
        Ok(change)
    }

    /// Puts `text` in place of a field's text at `range`, with the formatting the old text
    /// started with.
    fn replace_field_text(
        &mut self,
        b: &mut EditBuilder,
        block: BlockId,
        range: Range<usize>,
        text: &str,
    ) -> Result<(), EditorError> {
        let at = DocPosition::new(block, range.start);
        let format = self.doc.paragraph(block).map(|p| p.format_of(at.offset));
        let runs = format
            .filter(|format| !format.is_empty())
            .map(|format| Run {
                range: 0..text.len(),
                format,
            });
        b.delete(&mut self.doc, block, range)?;
        b.insert(&mut self.doc, at, text, Some(runs.into_iter().collect()))
    }
}

/// Where each of `ranges` (front to back) is once the texts in `changes` replaced theirs.
fn shifted_ranges(ranges: &[Range<usize>], changes: &[(usize, String)]) -> Vec<Range<usize>> {
    let mut shift = 0isize;
    ranges
        .iter()
        .enumerate()
        .map(|(index, range)| {
            let start = (range.start as isize + shift) as usize;
            let len = match changes.iter().find(|(i, _)| *i == index) {
                Some((_, text)) => {
                    shift += text.len() as isize - range.len() as isize;
                    text.len()
                }
                None => range.len(),
            };
            start..start + len
        })
        .collect()
}
