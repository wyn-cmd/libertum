//! The rich clipboard: copying a stretch of the document with its formatting, links, notes and
//! pictures, and pasting it back as one undoable step.
//!
//! The system clipboard still carries plain text (a clip's `plain` is what the app writes to
//! it). The app keeps the clip beside it and pastes the clip when the clipboard's text is still
//! the clip's text, so a copy inside Libertum keeps everything and a copy from anywhere else
//! pastes as plain text.

use std::collections::HashSet;
use std::ops::Range;

use libertum_model::{BlockId, ChangeSet, Operation, Paragraph};

use super::{
    Adopter, DocPosition, EditBuilder, Editor, EditorError, normalise_newlines, style_names,
};

/// A copied stretch of the document: one paragraph per block the selection touched, the first
/// and last cut to the selection, with the plain text the clipboard holds for it.
#[derive(Clone, Debug)]
pub struct Clip {
    plain: String,
    paragraphs: Vec<Paragraph>,
    /// The names of the source document's styles, so a pasted paragraph keeps its style by name.
    style_names: Vec<String>,
}

impl Clip {
    /// The clip as plain text, as written to the system clipboard.
    pub fn plain(&self) -> &str {
        &self.plain
    }

    /// True when `text` (read back from the clipboard) is this clip's text: nothing else has
    /// been copied since.
    pub fn matches(&self, text: &str) -> bool {
        normalise_newlines(text) == normalise_newlines(&self.plain)
    }

    /// How many paragraphs the clip holds.
    pub fn paragraph_count(&self) -> usize {
        self.paragraphs.len()
    }
}

/// The part `range` of `paragraph`, with everything anchored in it.
fn slice(paragraph: &Paragraph, range: Range<usize>) -> Paragraph {
    let to = range.end.min(paragraph.len());
    let from = range.start.min(to);
    let mut work = paragraph.clone();
    let _ = work.split_off(to, BlockId(0), None);
    work.split_off(from, BlockId(0), Some(paragraph.props))
}

/// `own` followed by `added`, each of those moved along by `shift`.
fn joined<T: Clone>(own: &[T], added: &[T], shift: impl Fn(&mut T)) -> Vec<T> {
    let mut all = own.to_vec();
    all.extend_from_slice(added);
    all[own.len()..].iter_mut().for_each(shift);
    all
}

impl Editor {
    /// Copies the selection with its formatting. `None` for a caret.
    pub fn copy_clip(&self) -> Option<Clip> {
        let (start, end) = self.selected_range()?;
        Some(Clip {
            plain: self.selected_text()?,
            paragraphs: self
                .pieces(start, end)
                .map(|(paragraph, range)| slice(paragraph, range))
                .collect(),
            style_names: style_names(&self.doc),
        })
    }

    /// The clip's paragraphs made fit for this document: styles matched by name (an unknown one
    /// becomes Body), lists moved to a group of their own, no contents entries or section
    /// starts, and no bookmark whose name is taken or cross-reference to one that is missing.
    fn prepare_clip(&self, clip: &Clip) -> Vec<Paragraph> {
        let mut adopter = Adopter::new(&self.doc, &clip.style_names);
        let existing: HashSet<String> = adopter.bookmarks.clone();
        clip.paragraphs
            .iter()
            .map(|source| {
                let mut p = source.clone();
                adopter.adopt(&mut p);
                p.props.outline_level = self.doc.styles.outline_level(p.props.style);
                p.props.toc_target = None;
                p.props.section_start = false;
                let mut refs = p.cross_refs().to_vec();
                refs.retain(|r| existing.contains(&r.target.to_ascii_lowercase()));
                if refs.len() != p.cross_refs().len() {
                    p.set_cross_refs(refs);
                }
                p
            })
            .collect()
    }

    /// Writes `piece` into its block at `at`: the text with its formatting, then everything
    /// anchored in it. Returns the text length inserted.
    fn insert_piece(
        &mut self,
        b: &mut EditBuilder,
        at: DocPosition,
        piece: &Paragraph,
    ) -> Result<usize, EditorError> {
        let DocPosition { block, offset } = at;
        let runs = Some(piece.runs().to_vec());
        b.insert(&mut self.doc, at, piece.text(), runs)?;
        let Some(target) = self.doc.paragraph(block) else {
            return Ok(piece.len());
        };
        let moved = |range: &mut Range<usize>| *range = range.start + offset..range.end + offset;
        let mut anchored = Vec::new();
        if !piece.notes().is_empty() {
            let notes = joined(target.notes(), piece.notes(), |n| n.offset += offset);
            anchored.push(Operation::SetNotes { block, notes });
        }
        if !piece.links().is_empty() {
            let links = joined(target.links(), piece.links(), |l| moved(&mut l.range));
            anchored.push(Operation::SetLinks { block, links });
        }
        if !piece.images().is_empty() {
            let images = joined(target.images(), piece.images(), |i| i.offset += offset);
            anchored.push(Operation::SetImages { block, images });
        }
        if !piece.ruby().is_empty() {
            let ruby = joined(target.ruby(), piece.ruby(), |r| moved(&mut r.range));
            anchored.push(Operation::SetRuby { block, ruby });
        }
        if !piece.date_fields().is_empty() {
            let date_fields = joined(target.date_fields(), piece.date_fields(), |f| {
                moved(&mut f.range);
            });
            anchored.push(Operation::SetDateTimeFields { block, date_fields });
        }
        if !piece.cross_refs().is_empty() {
            let cross_refs = joined(target.cross_refs(), piece.cross_refs(), |r| {
                moved(&mut r.range);
            });
            anchored.push(Operation::SetCrossRefs { block, cross_refs });
        }
        if !piece.bookmarks().is_empty() {
            let bookmarks = joined(target.bookmarks(), piece.bookmarks(), |m| {
                m.offset += offset;
            });
            anchored.push(Operation::SetBookmarks { block, bookmarks });
        }
        for op in anchored {
            b.apply(&mut self.doc, op)?;
        }
        Ok(piece.len())
    }

    /// Pastes a clip at the caret, replacing the selection, as one undoable step. The first
    /// paragraph joins the paragraph at the caret and keeps that paragraph's style. Whole
    /// paragraphs in between keep their own. The last one joins the text after the caret. Into
    /// an empty paragraph, the first paragraph's own style comes along too. The caret ends
    /// after the pasted text.
    pub fn paste_clip(&mut self, clip: &Clip) -> Result<ChangeSet, EditorError> {
        if clip.paragraphs.is_empty() {
            return self.paste(clip.plain());
        }
        self.guard_caret()?;
        let pieces = self.prepare_clip(clip);
        let mut b = EditBuilder::default();
        let mut caret = self.delete_selection_into(&mut b)?;
        let tail_props = self.split_tail_props(caret);
        let count = pieces.len();
        let block = caret.block;
        if count > 1 && self.paragraph_text(block).is_some_and(str::is_empty) {
            let props = pieces[0].props;
            b.apply(&mut self.doc, Operation::SetParaProps { block, props })?;
        }
        self.batched(|ed| {
            for (index, piece) in pieces.iter().enumerate() {
                if index > 0 {
                    let last = index + 1 == count;
                    let props = if last { tail_props } else { Some(piece.props) };
                    caret = ed.split_block(&mut b, caret, props)?;
                }
                caret.offset += ed.insert_piece(&mut b, caret, piece)?;
            }
            Ok::<_, EditorError>(())
        })?;
        self.place_caret(caret);
        self.commit(b)
    }
}
