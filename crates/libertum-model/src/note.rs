//! Footnotes and endnotes attached to a paragraph.
//!
//! A note is anchored at a byte offset in its paragraph and carries its own body: text with
//! character formatting (`runs`) and hyperlinks (`links`), both as byte ranges of the note's
//! own text. Numbers are computed in document order; they are never stored.

use std::ops::Range;

use crate::link::Link;
use crate::paragraph::{Run, ceil_char_boundary, floor_char_boundary, normalise_runs};

/// A note kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum NoteKind {
    Footnote,
    Endnote,
}

/// One note anchored in a paragraph.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Note {
    pub kind: NoteKind,
    /// Byte offset in the paragraph's text where the reference sits.
    pub offset: usize,
    /// The body as plain text. Search, word counts and the Notes pane use this.
    pub text: String,
    /// Direct character formatting over ranges of `text` (bold, italic, underline, colour and
    /// so on). Normalised like a paragraph's runs. Empty for a plain note.
    #[serde(default)]
    pub runs: Vec<Run>,
    /// Hyperlinks over ranges of `text`: sorted, non-overlapping, never empty.
    #[serde(default)]
    pub links: Vec<Link>,
}

impl Note {
    /// A note with a plain-text body.
    pub fn plain(kind: NoteKind, offset: usize, text: String) -> Self {
        Self {
            kind,
            offset,
            text,
            runs: Vec::new(),
            links: Vec::new(),
        }
    }

    /// A note with formatted text and links. The ranges are cleaned up like a paragraph's.
    pub fn rich(
        kind: NoteKind,
        offset: usize,
        text: impl Into<String>,
        runs: Vec<Run>,
        links: Vec<Link>,
    ) -> Self {
        let mut note = Self {
            kind,
            offset,
            text: text.into(),
            runs,
            links,
        };
        note.normalise();
        note
    }

    /// True when the body has any formatting or link.
    pub fn is_rich(&self) -> bool {
        !self.runs.is_empty() || !self.links.is_empty()
    }

    /// Puts `runs` and `links` in normal form for the current text: inside the text, on
    /// character boundaries, sorted, without empty or overlapping entries.
    pub fn normalise(&mut self) {
        let len = self.text.len();
        for run in &mut self.runs {
            run.range.start = floor_char_boundary(&self.text, run.range.start.min(len));
            run.range.end = ceil_char_boundary(&self.text, run.range.end.min(len));
        }
        self.runs = normalise_runs(len, std::mem::take(&mut self.runs));
        for link in &mut self.links {
            let start = floor_char_boundary(&self.text, link.range.start.min(len));
            let end = ceil_char_boundary(&self.text, link.range.end.min(len).max(start));
            link.range = start..end;
        }
        self.links
            .retain(|l| l.range.start < l.range.end && !l.url.trim().is_empty());
        self.links.sort_by_key(|l| l.range.start);
        let mut kept: Vec<Link> = Vec::with_capacity(self.links.len());
        for link in std::mem::take(&mut self.links) {
            if kept
                .last()
                .is_some_and(|last| link.range.start < last.range.end)
            {
                continue;
            }
            kept.push(link);
        }
        self.links = kept;
    }

    /// Replaces the body text, carrying formatting and links over what did not change: the
    /// unchanged start and end of the text anchor them, so an edit in the middle leaves the
    /// formatting on both sides in place and a deleted stretch loses its own.
    pub fn set_text(&mut self, text: String) {
        if self.text == text {
            return;
        }
        let old = std::mem::take(&mut self.text);
        let prefix = common_prefix(&old, &text);
        let suffix = common_suffix(&old[prefix..], &text[prefix..]);
        let old_tail = old.len() - suffix;
        let new_tail = text.len() - suffix;
        // A range that starts exactly where text was inserted starts after the insertion.
        let start_of = |x: usize| {
            if x < prefix {
                x
            } else if x >= old_tail {
                x - old_tail + new_tail
            } else if x == prefix {
                x
            } else {
                new_tail
            }
        };
        let end_of = |x: usize| {
            if x <= prefix {
                x
            } else if x >= old_tail {
                x - old_tail + new_tail
            } else {
                prefix
            }
        };
        let remap = |range: &Range<usize>| start_of(range.start)..end_of(range.end);
        for run in &mut self.runs {
            run.range = remap(&run.range);
        }
        for link in &mut self.links {
            link.range = remap(&link.range);
        }
        self.text = text;
        self.normalise();
    }
}

fn common_prefix(a: &str, b: &str) -> usize {
    let mut length = 0usize;
    for (x, y) in a.chars().zip(b.chars()) {
        if x != y {
            break;
        }
        length += x.len_utf8();
    }
    length
}

fn common_suffix(a: &str, b: &str) -> usize {
    let mut length = 0usize;
    for (x, y) in a.chars().rev().zip(b.chars().rev()) {
        if x != y {
            break;
        }
        length += x.len_utf8();
    }
    length
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::CharFormat;

    fn bold(range: Range<usize>) -> Run {
        Run {
            range,
            format: CharFormat::bold(),
        }
    }

    #[test]
    fn ranges_are_cleaned_up() {
        let note = Note::rich(
            NoteKind::Footnote,
            0,
            "héllo world",
            vec![bold(0..400), bold(2..2)],
            vec![
                Link::new(1..2, "https://a.example"),
                Link::new(6..400, "  "),
                Link::new(0..3, "https://b.example"),
            ],
        );
        assert_eq!(note.runs.len(), 1);
        assert_eq!(note.runs[0].range, 0..note.text.len());
        // The first link starts inside a character and is snapped; the one that overlaps it
        // and the one with no address are dropped.
        assert_eq!(note.links.len(), 1);
        assert!(note.text.is_char_boundary(note.links[0].range.start));
        assert!(note.text.is_char_boundary(note.links[0].range.end));
    }

    #[test]
    fn editing_the_text_keeps_formatting_on_both_sides() {
        let mut note = Note::rich(
            NoteKind::Footnote,
            0,
            "See Moby Dick, ch. 4.",
            vec![bold(4..13)],
            vec![Link::new(0..3, "https://a.example")],
        );
        // Typing after the formatted title leaves it where it was.
        note.set_text("See Moby Dick, ch. 4, p. 12.".to_owned());
        assert_eq!(note.runs, vec![bold(4..13)]);
        assert_eq!(note.links[0].range, 0..3);
        // Typing before it moves both.
        note.set_text("Cf. See Moby Dick, ch. 4, p. 12.".to_owned());
        assert_eq!(note.runs, vec![bold(8..17)]);
        assert_eq!(note.links[0].range, 4..7);
        // Deleting the formatted words removes the formatting but not the rest.
        note.set_text("Cf. See , ch. 4, p. 12.".to_owned());
        assert!(note.runs.is_empty());
        assert_eq!(note.links[0].range, 4..7);
        // Plain note, plain edit.
        let mut plain = Note::plain(NoteKind::Endnote, 3, "abc".to_owned());
        plain.set_text("abcd".to_owned());
        assert!(!plain.is_rich());
    }
}
