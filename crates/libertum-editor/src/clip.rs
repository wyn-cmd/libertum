//! The rich clipboard: copying a stretch of the document with its formatting, links, notes and
//! pictures, and pasting it back as one undoable step.
//!
//! The system clipboard still carries plain text (a clip's `plain` is what the app writes to
//! it). The app keeps the clip beside it and pastes the clip when the clipboard's text is still
//! the clip's text, so a copy inside Libertum keeps everything and a copy from anywhere else
//! pastes as plain text.

use std::time::Instant;

use libertum_model::{BlockId, Bookmark, ChangeSet, EditKind, Operation, Paragraph, StyleId};

use super::{DocPosition, EditBuilder, Editor, EditorError, Selection, normalise_newlines};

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

/// The part of `paragraph` from `from` to `to`, with everything anchored in it.
fn slice(paragraph: &Paragraph, from: usize, to: usize) -> Paragraph {
    let to = to.min(paragraph.len());
    let from = from.min(to);
    let mut work = paragraph.clone();
    let _ = work.split_off(to, BlockId(0), None);
    work.split_off(from, BlockId(0), Some(paragraph.props))
}

impl Editor {
    /// Copies the selection with its formatting. `None` for a caret.
    pub fn copy_clip(&self) -> Option<Clip> {
        let (start, end) = self.ordered_selection()?;
        if start == end {
            return None;
        }
        let plain = self.selected_text()?;
        let first = self.doc.index_of(start.block)?;
        let last = self.doc.index_of(end.block)?;
        let mut paragraphs = Vec::with_capacity(last - first + 1);
        for i in first..=last {
            let paragraph = self.doc.paragraph_at(i)?;
            let from = if i == first { start.offset } else { 0 };
            let to = if i == last {
                end.offset
            } else {
                paragraph.len()
            };
            paragraphs.push(slice(paragraph, from, to));
        }
        let style_names = (0..)
            .map_while(|i| self.doc.styles.get(StyleId(i)))
            .map(|style| style.name.to_ascii_lowercase())
            .collect();
        Some(Clip {
            plain,
            paragraphs,
            style_names,
        })
    }

    /// The clip's paragraphs made fit for this document: styles matched by name (an unknown one
    /// becomes Body), lists moved to a group of their own, no contents entries or section
    /// starts, and no bookmark whose name is taken or cross-reference to one that is missing.
    fn prepare_clip(&self, clip: &Clip) -> Vec<Paragraph> {
        let names: Vec<String> = (0..)
            .map_while(|i| self.doc.styles.get(StyleId(i)))
            .map(|style| style.name.to_ascii_lowercase())
            .collect();
        let style_for = |id: StyleId| {
            clip.style_names
                .get(id.0 as usize)
                .and_then(|name| names.iter().position(|n| n == name))
                .map_or(StyleId::BODY, |i| StyleId(i as u32))
        };
        let list_shift = self.doc.max_list_group() + 1;
        let mut taken: std::collections::HashSet<String> = self
            .doc
            .paragraphs()
            .flat_map(|p| p.bookmarks().iter().map(|b| b.name.to_ascii_lowercase()))
            .collect();
        let existing = taken.clone();
        clip.paragraphs
            .iter()
            .map(|source| {
                let mut p = source.clone();
                let mut props = p.props;
                props.style = style_for(props.style);
                props.outline_level = self.doc.styles.outline_level(props.style);
                props.toc_target = None;
                props.section_start = false;
                if let Some(list) = &mut props.list {
                    list.group = list.group.saturating_add(list_shift);
                }
                p.props = props;
                let kept: Vec<Bookmark> = p
                    .bookmarks()
                    .iter()
                    .filter(|b| taken.insert(b.name.to_ascii_lowercase()))
                    .cloned()
                    .collect();
                if kept.len() != p.bookmarks().len() {
                    p.set_bookmarks(kept);
                }
                let refs: Vec<_> = p
                    .cross_refs()
                    .iter()
                    .filter(|r| existing.contains(&r.target.to_ascii_lowercase()))
                    .cloned()
                    .collect();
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
        let block = at.block;
        let offset = at.offset;
        if !piece.text().is_empty() {
            b.apply(
                &mut self.doc,
                Operation::InsertText {
                    block,
                    offset,
                    text: piece.text().to_owned(),
                    format: Some(piece.runs().to_vec()),
                },
            )?;
        }
        let Some(target) = self.doc.paragraph(block) else {
            return Ok(piece.len());
        };
        if !piece.notes().is_empty() {
            let mut notes = target.notes().to_vec();
            notes.extend(piece.notes().iter().cloned().map(|mut note| {
                note.offset += offset;
                note
            }));
            notes.sort_by_key(|note| note.offset);
            b.apply(&mut self.doc, Operation::SetNotes { block, notes })?;
        }
        let Some(target) = self.doc.paragraph(block) else {
            return Ok(piece.len());
        };
        if !piece.links().is_empty() {
            let mut links = target.links().to_vec();
            links.extend(piece.links().iter().cloned().map(|mut link| {
                link.range = link.range.start + offset..link.range.end + offset;
                link
            }));
            b.apply(&mut self.doc, Operation::SetLinks { block, links })?;
        }
        let Some(target) = self.doc.paragraph(block) else {
            return Ok(piece.len());
        };
        if !piece.images().is_empty() {
            let mut images = target.images().to_vec();
            images.extend(piece.images().iter().cloned().map(|mut image| {
                image.offset += offset;
                image
            }));
            b.apply(&mut self.doc, Operation::SetImages { block, images })?;
        }
        let Some(target) = self.doc.paragraph(block) else {
            return Ok(piece.len());
        };
        if !piece.ruby().is_empty() {
            let mut ruby = target.ruby().to_vec();
            ruby.extend(piece.ruby().iter().cloned().map(|mut r| {
                r.range = r.range.start + offset..r.range.end + offset;
                r
            }));
            b.apply(&mut self.doc, Operation::SetRuby { block, ruby })?;
        }
        let Some(target) = self.doc.paragraph(block) else {
            return Ok(piece.len());
        };
        if !piece.date_fields().is_empty() {
            let mut date_fields = target.date_fields().to_vec();
            date_fields.extend(piece.date_fields().iter().cloned().map(|mut f| {
                f.range = f.range.start + offset..f.range.end + offset;
                f
            }));
            b.apply(
                &mut self.doc,
                Operation::SetDateTimeFields { block, date_fields },
            )?;
        }
        let Some(target) = self.doc.paragraph(block) else {
            return Ok(piece.len());
        };
        if !piece.cross_refs().is_empty() {
            let mut cross_refs = target.cross_refs().to_vec();
            cross_refs.extend(piece.cross_refs().iter().cloned().map(|mut r| {
                r.range = r.range.start + offset..r.range.end + offset;
                r
            }));
            b.apply(&mut self.doc, Operation::SetCrossRefs { block, cross_refs })?;
        }
        let Some(target) = self.doc.paragraph(block) else {
            return Ok(piece.len());
        };
        if !piece.bookmarks().is_empty() {
            let mut bookmarks = target.bookmarks().to_vec();
            bookmarks.extend(piece.bookmarks().iter().cloned().map(|mut m| {
                m.offset += offset;
                m
            }));
            b.apply(&mut self.doc, Operation::SetBookmarks { block, bookmarks })?;
        }
        Ok(piece.len())
    }

    /// Pastes a clip at the caret, replacing the selection, as one undoable step. The first
    /// paragraph joins the paragraph at the caret and keeps that paragraph's style; whole
    /// paragraphs in between keep their own; the last one joins the text after the caret. Into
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
        if count > 1
            && self
                .doc
                .paragraph(caret.block)
                .is_some_and(|p| p.is_empty())
        {
            b.apply(
                &mut self.doc,
                Operation::SetParaProps {
                    block: caret.block,
                    props: pieces[0].props,
                },
            )?;
        }
        for (index, piece) in pieces.iter().enumerate() {
            if index > 0 {
                let new_id = self.doc.alloc_id();
                let props = if index + 1 == count {
                    tail_props
                } else {
                    Some(piece.props)
                };
                b.apply(
                    &mut self.doc,
                    Operation::SplitBlock {
                        block: caret.block,
                        offset: caret.offset,
                        new_id,
                        props,
                    },
                )?;
                caret = DocPosition {
                    block: new_id,
                    offset: 0,
                };
            }
            caret.offset += self.insert_piece(&mut b, caret, piece)?;
        }
        self.selection = Selection::caret(caret);
        self.preferred_x = None;
        self.commit(&mut b, EditKind::Other, Instant::now())?;
        Ok(b.dirty)
    }
}
