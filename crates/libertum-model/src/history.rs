//! Undo/redo over transactions, with typing coalescing (PLAN §4.1).

use std::time::{Duration, Instant};

use crate::document::{ChangeSet, Document, ModelError, Section};
use crate::header_footer::{HfKind, HfVariant};
use crate::ops::Operation;
use crate::paragraph::shifted_runs;

/// How long a run of typing may pause before it becomes a separate undo step.
pub const TYPING_PAUSE: Duration = Duration::from_secs(1);

/// Whether an entry may be coalesced with the previous one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditKind {
    /// A single-character insertion or deletion on a collapsed selection.
    Typing,
    /// Anything else (paste, Enter, delete selection, formatting).
    Other,
}

/// One undoable step: the operations to redo and the operations to undo.
#[derive(Clone, Debug, PartialEq)]
pub struct HistoryEntry {
    pub forward: Vec<Operation>,
    pub inverse: Vec<Operation>,
    pub kind: EditKind,
}

impl HistoryEntry {
    pub fn new(forward: Vec<Operation>, inverse: Vec<Operation>, kind: EditKind) -> Self {
        Self {
            forward,
            inverse,
            kind,
        }
    }

    pub fn change_set(&self) -> ChangeSet {
        let mut set = ChangeSet::default();
        for op in &self.forward {
            set.merge(ChangeSet::from_operation(op));
        }
        set
    }
}

/// Bounded undo and redo stacks.
#[derive(Debug)]
pub struct History {
    undo: Vec<HistoryEntry>,
    redo: Vec<HistoryEntry>,
    cap: usize,
    typing: Option<TypingRun>,
}

#[derive(Clone, Copy, Debug)]
struct TypingRun {
    at: Instant,
    last_char_whitespace: bool,
}

impl Default for History {
    fn default() -> Self {
        Self::new(10_000)
    }
}

impl History {
    pub fn new(cap: usize) -> Self {
        Self {
            undo: Vec::new(),
            redo: Vec::new(),
            cap: cap.max(1),
            typing: None,
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }

    /// Records an entry. Consecutive typing on the same block coalesces into one step until a
    /// whitespace character, a pause longer than [`TYPING_PAUSE`], or a different edit breaks
    /// the run.
    pub fn record(&mut self, entry: HistoryEntry, now: Instant) {
        self.redo.clear();
        if entry.forward.is_empty() {
            return;
        }
        if entry.kind == EditKind::Typing
            && let Some(run) = self.typing
            && now.saturating_duration_since(run.at) <= TYPING_PAUSE
            && (self.try_coalesce(run, &entry) || self.try_coalesce_section(&entry))
        {
            return;
        }
        self.typing = typing_run_after(&entry, now);
        self.undo.push(entry);
        if self.undo.len() > self.cap {
            self.undo.remove(0);
        }
    }

    /// Adds typed or deleted text to the last step when it carries straight on from it, and
    /// returns whether it did.
    fn try_coalesce(&mut self, run: TypingRun, entry: &HistoryEntry) -> bool {
        let Some(last) = self.undo.last_mut().filter(|_| !run.last_char_whitespace) else {
            return false;
        };
        let ([forward], [inverse], [next], next_inverse) = (
            last.forward.as_mut_slice(),
            last.inverse.as_mut_slice(),
            entry.forward.as_slice(),
            entry.inverse.as_slice(),
        ) else {
            return false;
        };
        if forward.block() != inverse.block() || forward.block() != next.block() {
            return false;
        }
        match (forward, inverse, next, next_inverse) {
            // Insert: delete the previous range, then insert the bigger range.
            (
                Operation::InsertText {
                    offset,
                    text,
                    format: None,
                    ..
                },
                Operation::DeleteRange { range, .. },
                Operation::InsertText {
                    offset: at,
                    text: typed,
                    format: None,
                    ..
                },
                _,
            ) => {
                if *offset + text.len() != *at || typed.contains(char::is_whitespace) {
                    return false;
                }
                text.push_str(typed);
                *range = *offset..*offset + text.len();
                true
            }
            // Delete: extend the previous deletion range and its inverse insertion. The undo
            // re-inserts the merged text with the formatting of both parts.
            (
                Operation::DeleteRange { range, .. },
                Operation::InsertText {
                    offset,
                    text,
                    format: Some(runs),
                    ..
                },
                Operation::DeleteRange { range: next, .. },
                [
                    Operation::InsertText {
                        text: removed,
                        format: Some(removed_runs),
                        ..
                    },
                ],
            ) => {
                if removed.contains(char::is_whitespace) {
                    return false;
                }
                if next.end == range.start {
                    range.start = next.start;
                    let kept = shifted_runs(runs, removed.len());
                    *runs = removed_runs.iter().cloned().chain(kept).collect();
                    text.insert_str(0, removed);
                } else if next.start == range.end {
                    range.end = next.end;
                    runs.extend(shifted_runs(removed_runs, text.len()));
                    text.push_str(removed);
                } else {
                    return false;
                }
                *offset = range.start;
                true
            }
            _ => false,
        }
    }

    /// Consecutive typed edits of one section (a header being typed in the inspector) fold
    /// into one undo step: the latest forward operation replaces the last one and the first
    /// inverse is kept, so undo returns to the text before the run. Only a run that changes
    /// the *same* header or footer text field coalesces, so typing two different variants in
    /// quick succession is two undo steps and redo restores both.
    fn try_coalesce_section(&mut self, entry: &HistoryEntry) -> bool {
        let Some(last) = self.undo.last_mut() else {
            return false;
        };
        let (Some((index, typed)), Some((old_index, old)), Some((new_index, new))) = (
            sole_section(&last.forward),
            sole_section(&last.inverse),
            sole_section(&entry.forward),
        ) else {
            return false;
        };
        let slot = sole_header_text_change(old, typed);
        if index != new_index
            || index != old_index
            || slot.is_none()
            || slot != sole_header_text_change(typed, new)
        {
            return false;
        }
        last.forward.clone_from(&entry.forward);
        true
    }

    /// Joins the last `count` undo steps into one, so a single undo reverts them all and a
    /// single redo repeats them (a macro run is one step). The forward operations keep their
    /// order. The inverses keep the same order, so that undoing applies them back to front.
    /// Returns false, changing nothing, when `count` is under two or more than the steps held.
    pub fn merge_last(&mut self, count: usize) -> bool {
        if count < 2 || count > self.undo.len() {
            return false;
        }
        self.typing = None;
        let tail = self.undo.split_off(self.undo.len() - count);
        let mut merged = HistoryEntry::new(Vec::new(), Vec::new(), EditKind::Other);
        for entry in tail {
            merged.forward.extend(entry.forward);
            merged.inverse.extend(entry.inverse);
        }
        self.undo.push(merged);
        true
    }

    /// Undoes the last step, applying its inverse operations in reverse order.
    pub fn undo(&mut self, doc: &mut Document) -> Result<Option<ChangeSet>, ModelError> {
        self.typing = None;
        let Some(entry) = self.undo.pop() else {
            return Ok(None);
        };
        apply_all(doc, entry.inverse.iter().rev())?;
        let set = entry.change_set();
        self.redo.push(entry);
        Ok(Some(set))
    }

    /// Redoes the last undone step, applying its forward operations in order.
    pub fn redo(&mut self, doc: &mut Document) -> Result<Option<ChangeSet>, ModelError> {
        self.typing = None;
        let Some(entry) = self.redo.pop() else {
            return Ok(None);
        };
        apply_all(doc, entry.forward.iter())?;
        let set = entry.change_set();
        self.undo.push(entry);
        Ok(Some(set))
    }
}

/// Applies the operations of one step in order, as one batch.
fn apply_all<'a>(
    doc: &mut Document,
    mut ops: impl Iterator<Item = &'a Operation>,
) -> Result<(), ModelError> {
    doc.begin_batch();
    let result = ops.try_for_each(|op| doc.apply(op.clone()).map(drop));
    doc.end_batch();
    result
}

/// The section an edit sets, when that is all it does.
fn sole_section(ops: &[Operation]) -> Option<(usize, &Section)> {
    match ops {
        [Operation::SetSection { index, section }] => Some((*index, section)),
        _ => None,
    }
}

/// The header or footer text field that differs between two sections, when that is the only
/// difference. `None` for any other change, so unrelated section edits never coalesce.
///
/// Adding or removing the variant (typing the first character of a header creates it, an
/// empty text field) counts as a text change of that field, so that first keystroke coalesces
/// with the rest of the run and one undo removes the whole header.
fn sole_header_text_change(a: &Section, b: &Section) -> Option<(HfKind, HfVariant)> {
    for kind in [HfKind::Header, HfKind::Footer] {
        for variant in HfVariant::ALL {
            let after = b.header_footer(kind).get(variant);
            if a.header_footer(kind).get(variant) == after {
                continue;
            }
            let mut probe = a.clone();
            *probe.header_footer_mut(kind).get_mut(variant) = after.cloned();
            if probe == *b {
                return Some((kind, variant));
            }
        }
    }
    None
}

fn typing_run_after(entry: &HistoryEntry, now: Instant) -> Option<TypingRun> {
    (entry.kind == EditKind::Typing).then(|| TypingRun {
        at: now,
        last_char_whitespace: matches!(
            entry.forward.as_slice(),
            [Operation::InsertText { text, .. }] if text.ends_with(char::is_whitespace)
        ),
    })
}
