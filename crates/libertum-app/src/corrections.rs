//! Corrections made while typing, and the record that lets the writer see and undo each one.
//!
//! A rule looks at the word that was just finished and may give another spelling of it. [`RULES`]
//! lists them; `App::type_text` runs them, and everything after that (the undo step, the dotted
//! line, the right-click menu, the switch in Settings) is the same for all of them. To add one:
//! a [`Kind`], its labels, its setting in `Settings::corrects`, and its line in [`RULES`].
//!
//! It costs nothing at rest. Rules run only for a keystroke that ends a word, and read back from
//! the caret no further than the sentence end before it.

use std::ops::Range;

use libertum_model::{BlockId, Document};

use crate::strings as s;

/// What a correction did. The writer can turn each kind off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A capital for the first word of a sentence.
    Capital,
}

impl Kind {
    /// The right-click command that turns this kind off.
    pub fn turn_off_label(self) -> &'static str {
        match self {
            Self::Capital => s::CORRECTION_CAPITALS_OFF,
        }
    }
}

/// The word that was just finished.
struct Word<'a> {
    text: &'a str,
    /// The paragraph up to the word.
    before: &'a str,
    /// The character that finished it.
    ended_by: char,
    /// The document's language tag.
    language: Option<&'a str>,
    /// Whether the paragraph is a list item or in a table.
    is_item: bool,
}

/// Where a word is typed.
#[derive(Debug, Clone, Copy, Default)]
pub struct Place<'a> {
    /// The document's language tag.
    pub language: Option<&'a str>,
    /// Whether the paragraph is a list item or in a table. Those often are not sentences.
    pub is_item: bool,
}

type Rule = fn(&Word<'_>) -> Option<String>;

/// Every rule. The first one with something to say about a word decides.
const RULES: &[(Kind, Rule)] = &[(Kind::Capital, capital)];

/// Another spelling for the word at `range` of a paragraph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fix {
    pub kind: Kind,
    pub range: Range<usize>,
    pub replacement: String,
}

/// Whether typing `c` finishes the word before it.
pub fn ends_word(c: char) -> bool {
    !is_word_char(c)
}

/// The correction for the word that ends `before` (the paragraph up to the caret), now that
/// `ended_by` is typed after it.
pub fn check(
    before: &str,
    ended_by: char,
    place: Place<'_>,
    is_on: impl Fn(Kind) -> bool,
) -> Option<Fix> {
    let end = before.trim_end_matches(is_apostrophe).len();
    let start = before[..end].trim_end_matches(is_word_char).len();
    let word = before[start..end].trim_start_matches(is_apostrophe);
    if word.is_empty() {
        return None;
    }
    let start = end - word.len();
    let word = Word {
        text: word,
        before: &before[..start],
        ended_by,
        language: place.language,
        is_item: place.is_item,
    };
    RULES
        .iter()
        .filter(|(kind, _)| is_on(*kind))
        .find_map(|(kind, rule)| {
            rule(&word).map(|replacement| Fix {
                kind: *kind,
                range: start..end,
                replacement,
            })
        })
}

fn is_apostrophe(c: char) -> bool {
    matches!(c, '\'' | '\u{2019}' | '\u{2018}')
}

fn is_word_char(c: char) -> bool {
    // The range is the combining accents.
    c.is_alphanumeric() || is_apostrophe(c) || ('\u{300}'..='\u{36F}').contains(&c)
}

// ---------------------------------------------------------------- capitals

/// A capital for the first word of a paragraph, and for the first one after a full stop, a
/// question mark or an exclamation mark.
fn capital(word: &Word<'_>) -> Option<String> {
    let mut rest = word.text.chars();
    let first = rest.next()?;
    let rest = rest.as_str();
    // Georgian has capitals in Unicode but does not start sentences with them.
    if !first.is_lowercase() || ('\u{10D0}'..='\u{10FF}').contains(&first) {
        return None;
    }
    // Written that way on purpose: iPhone, x64.
    if rest.chars().any(|c| c.is_uppercase() || c.is_numeric()) {
        return None;
    }
    // The start of an address, a path or an abbreviation (e.g.), not of a sentence.
    let is_address = match word.ended_by {
        '@' | '/' | '\\' | '_' => true,
        ':' => matches!(word.text, "http" | "https" | "ftp" | "mailto"),
        '.' => rest.is_empty() || word.text == "www",
        _ => false,
    };
    let starts_paragraph = word
        .before
        .chars()
        .all(|c| c.is_whitespace() || is_opening(c));
    let starts_sentence = if starts_paragraph {
        // "a)" numbers the paragraph.
        !word.is_item && !(rest.is_empty() && word.ended_by == ')')
    } else {
        follows_sentence(word.before)
    };
    if is_address || !starts_sentence {
        return None;
    }
    let turkic = word
        .language
        .is_some_and(|tag| matches!(tag.split('-').next(), Some("tr" | "az")));
    let mut upper = first.to_uppercase();
    let capital = if turkic && first == 'i' {
        '\u{130}'
    } else {
        upper.next()?
    };
    // One letter that becomes two (\u{DF}) never starts a word.
    if upper.next().is_some() && !turkic {
        return None;
    }
    Some(format!("{capital}{rest}"))
}

/// Abbreviations that end in a full stop without ending the sentence. Ones that are also
/// ordinary words at the end of a sentence (no, ed, mar) are left out.
const ABBREVIATIONS: &[&str] = &[
    "mr", "mrs", "ms", "mx", "dr", "prof", "sr", "jr", "st", "rev", "gen", "capt", "lt", "sgt",
    "col", "hon", "vs", "etc", "eg", "ie", "cf", "al", "approx", "dept", "est", "fig", "figs",
    "vol", "pp", "eds", "inc", "ltd", "co", "corp", "ave", "blvd", "jan", "feb", "apr", "aug",
    "sept", "oct", "nov", "dec",
];

/// Whether `before` ends with a finished sentence, spaces, and perhaps an opening quote.
fn follows_sentence(before: &str) -> bool {
    let opened = before.trim_end_matches(is_opening);
    let spaced = opened.trim_end_matches(char::is_whitespace);
    if spaced.len() == opened.len() {
        return false;
    }
    // A closing quote or bracket after ? or ! leaves it open whether the sentence goes on, as in
    // "Stop!" she said. Before a full stop it does not: speech that goes on ends in a comma.
    if let Some(asked) = spaced.strip_suffix(['?', '!']) {
        let asked = asked.trim_end_matches(|c: char| matches!(c, '?' | '!') || c.is_whitespace());
        return !asked.is_empty() && !asked.ends_with(['.', '\u{2026}']);
    }
    let Some(sentence) = spaced.trim_end_matches(is_closing).strip_suffix('.') else {
        return false;
    };
    let last = sentence
        .rsplit(|c: char| c.is_whitespace() || is_opening(c) || c == '\u{2014}')
        .next()
        .unwrap_or_default();
    let mut letters = last.chars();
    let is_initial = letters.next().is_some_and(char::is_alphabetic) && letters.next().is_none();
    // "1." at the start of a paragraph numbers it.
    let is_number = last.len() == sentence.len() && last.chars().all(char::is_numeric);
    // An empty word or one with a full stop in it is an ellipsis, or e.g. and U.S.
    !(last.is_empty()
        || last.contains(['.', '\u{2026}'])
        || is_initial
        || is_number
        || ABBREVIATIONS.iter().any(|a| last.eq_ignore_ascii_case(a)))
}

fn is_opening(c: char) -> bool {
    matches!(
        c,
        '"' | '\''
            | '\u{201C}'
            | '\u{201E}'
            | '\u{2018}'
            | '\u{AB}'
            | '('
            | '['
            | '{'
            | '\u{BF}'
            | '\u{A1}'
    )
}

fn is_closing(c: char) -> bool {
    matches!(
        c,
        '"' | '\'' | '\u{201D}' | '\u{201C}' | '\u{2019}' | '\u{BB}' | ')' | ']' | '}'
    )
}

// ---------------------------------------------------------------- record

/// One correction that was made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Correction {
    pub kind: Kind,
    pub block: BlockId,
    pub start: usize,
    pub original: String,
    pub replacement: String,
    /// Has its dotted line: the caret has not been to the word since. Without it the correction
    /// can still be changed back.
    marked: bool,
    /// Length of the paragraph when `start` was right.
    paragraph_len: usize,
}

impl Correction {
    pub fn range(&self) -> Range<usize> {
        self.start..self.start + self.replacement.len()
    }

    fn touches(&self, block: BlockId, offset: usize) -> bool {
        let range = self.range();
        self.block == block && range.start <= offset && offset <= range.end
    }
}

/// The most corrections remembered; the oldest go first.
const MAX_KEPT: usize = 256;

/// The corrections made in the open document since it was opened. They are not saved with it.
#[derive(Default)]
pub struct Corrections {
    document: Option<u64>,
    made: Vec<Correction>,
    /// The last word whose correction the writer took back, so it is not made again there.
    refused: Option<(BlockId, usize, String)>,
    epoch: u64,
}

impl Corrections {
    /// Starts afresh when another document is open.
    pub fn open(&mut self, document: u64) {
        if self.document != Some(document) {
            *self = Self {
                document: Some(document),
                epoch: self.epoch.wrapping_add(1),
                ..Self::default()
            };
        }
    }

    /// Changes whenever [`marked`](Self::marked) may give something else.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// The words to underline.
    pub fn marked(&self) -> impl Iterator<Item = &Correction> {
        self.made.iter().filter(|c| c.marked)
    }

    pub fn is_refused(&self, block: BlockId, start: usize, word: &str) -> bool {
        self.refused
            .as_ref()
            .is_some_and(|(b, at, w)| (*b, *at, w.as_str()) == (block, start, word))
    }

    /// Notes a correction that `document` already has.
    pub fn note(&mut self, document: &Document, block: BlockId, fix: Fix, original: String) {
        let Some(paragraph) = document.paragraph(block) else {
            return;
        };
        if self.made.len() >= MAX_KEPT {
            self.made.remove(0);
        }
        self.made.push(Correction {
            kind: fix.kind,
            block,
            start: fix.range.start,
            original,
            replacement: fix.replacement,
            marked: true,
            paragraph_len: paragraph.len(),
        });
        self.epoch = self.epoch.wrapping_add(1);
    }

    /// Follows the words through an edit, and forgets those that were changed or removed.
    pub fn follow(&mut self, document: &Document) {
        let mut moved = false;
        let refused = &mut self.refused;
        self.made.retain_mut(|c| {
            let Some(paragraph) = document.paragraph(c.block) else {
                moved = true;
                return false;
            };
            let text = paragraph.text();
            let grown = (c.start + text.len()).checked_sub(c.paragraph_len);
            for start in [Some(c.start), grown].into_iter().flatten() {
                if is_word_at(text, start, &c.replacement) {
                    moved |= start != c.start;
                    c.start = start;
                    c.paragraph_len = text.len();
                    return true;
                }
            }
            if is_word_at(text, c.start, &c.original) {
                // Undone.
                *refused = Some((c.block, c.start, c.original.clone()));
            }
            moved = true;
            false
        });
        if moved {
            self.epoch = self.epoch.wrapping_add(1);
        }
    }

    /// Takes the line away from the word the caret is in or next to.
    pub fn caret_at(&mut self, block: BlockId, offset: usize) {
        for c in &mut self.made {
            if c.marked && c.touches(block, offset) {
                c.marked = false;
                self.epoch = self.epoch.wrapping_add(1);
            }
        }
    }

    /// The correction of the word at a place in the text.
    pub fn at(&self, block: BlockId, offset: usize) -> Option<&Correction> {
        self.made.iter().rev().find(|c| c.touches(block, offset))
    }

    /// Forgets every correction of one kind.
    pub fn forget(&mut self, kind: Kind) {
        self.made.retain(|c| c.kind != kind);
        self.epoch = self.epoch.wrapping_add(1);
    }
}

/// Whether `word` stands at `start` as a whole word.
fn is_word_at(text: &str, start: usize, word: &str) -> bool {
    let end = start + word.len();
    text.get(start..end) == Some(word)
        && !text[..start].ends_with(char::is_alphanumeric)
        && !text[end..].starts_with(char::is_alphanumeric)
}

#[cfg(test)]
mod tests {
    use super::*;
    use libertum_model::Paragraph;

    fn typed(text: &str, ended_by: char) -> Option<String> {
        check(text, ended_by, Place::default(), |_| true).map(|fix| {
            assert_eq!(fix.range.end - fix.range.start, fix.replacement.len());
            fix.replacement
        })
    }

    #[test]
    fn the_word_after_a_full_stop_gets_a_capital() {
        for (text, word) in [
            ("It rained. then", "Then"),
            ("It rained.  then", "Then"),
            ("It rained. \u{201C}then", "Then"),
            ("\u{201C}It rained.\u{201D} then", "Then"),
            ("(It rained.) then", "Then"),
            ("It rained. 'then'", "Then"),
            ("It rained. don\u{2019}t", "Don\u{2019}t"),
            ("It rained. a", "A"),
            ("Le soir. \u{E9}t\u{E9}", "\u{C9}t\u{E9}"),
            ("In 1999. then", "Then"),
        ] {
            assert_eq!(typed(text, ' ').as_deref(), Some(word), "{text}");
        }
        assert_eq!(typed("I know. yes", '.').as_deref(), Some("Yes"));
        assert_eq!(typed("I know. yes", '\n').as_deref(), Some("Yes"));
    }

    #[test]
    fn a_question_or_an_exclamation_ends_a_sentence_unless_a_quote_closes_after_it() {
        for text in [
            "Was it over? then",
            "It was over! then",
            "Was it over?! then",
            "Plan B? then",
            "Was it over? \"then",
            "\"Stop! then",
            "\u{201C}Was it over? then",
            "C'est fini\u{A0}? then",
        ] {
            assert_eq!(typed(text, ' ').as_deref(), Some("Then"), "{text}");
        }
        for text in [
            "\"Was it over?\" she",
            "\"Stop!\" she",
            "'Was it over?' she",
            "'Stop!' she",
            "\u{201C}Was it over?\u{201D} she",
            "\u{2018}Stop!\u{2019} she",
            "\u{AB} Stop\u{A0}! \u{BB} she",
            "He was (really?) late",
            "Was it...? then",
            "over?then",
            "? then",
        ] {
            assert_eq!(typed(text, ' '), None, "{text}");
        }
    }

    #[test]
    fn a_full_stop_that_ends_no_sentence_is_left_alone() {
        for text in [
            "It rained, then",
            "It rained.then",
            "It rained. Then",
            "It rained... then",
            "It rained\u{2026} then",
            "Wait. ... then",
            "Mr. smith",
            "cats, dogs, etc. and",
            "e.g. this",
            "the U.S. army",
            "J. smith",
            "1. milk",
            "My phone. iPhone",
            "Sizes. x64",
            "It rained. ",
            "",
            ".",
            " . a",
        ] {
            assert_eq!(typed(text, ' '), None, "{text}");
        }
    }

    #[test]
    fn the_first_word_of_a_paragraph_gets_a_capital_but_not_of_a_list_item_or_a_cell() {
        let item = Place {
            language: None,
            is_item: true,
        };
        for text in ["then", "  then", "\"then", "\u{201C}then", "(then", "'then"] {
            assert_eq!(typed(text, ' ').as_deref(), Some("Then"), "{text}");
            assert_eq!(check(text, ' ', item, |_| true), None, "{text}");
        }
        assert!(check("Rain. then", ' ', item, |_| true).is_some());
        for (text, ended_by) in [
            ("iPhone", ' '),
            ("e", '.'),
            ("a", ')'),
            ("(a", ')'),
            ("sam", '@'),
            ("https", ':'),
            ("- then", ' '),
            ("Then", ' '),
        ] {
            assert_eq!(typed(text, ended_by), None, "{text}{ended_by}");
        }
    }

    #[test]
    fn addresses_and_abbreviations_being_typed_are_left_alone() {
        for (text, ended_by) in [
            ("Write to me. sam", '@'),
            ("See this. https", ':'),
            ("See this. www", '.'),
            ("Fruit. e", '.'),
            ("Open it. home", '/'),
        ] {
            assert_eq!(typed(text, ended_by), None, "{text}{ended_by}");
        }
    }

    #[test]
    fn capitals_follow_the_language() {
        let first = |text: &str, language| {
            let place = Place {
                language,
                is_item: false,
            };
            check(text, ' ', place, |_| true).map(|fix| fix.replacement)
        };
        assert_eq!(
            first("Geldi. ile", Some("tr-TR")).as_deref(),
            Some("\u{130}le")
        );
        assert_eq!(first("Geldi. ve", Some("tr")).as_deref(), Some("Ve"));
        assert_eq!(first("It rained. it", Some("en-GB")).as_deref(), Some("It"));
        assert_eq!(
            first("\u{10D0}\u{10D1}. \u{10D0}\u{10D1}", Some("ka")),
            None
        );
        assert_eq!(
            first("\u{434}\u{430}. \u{456}\u{43D}", Some("uk")).as_deref(),
            Some("\u{406}\u{43D}")
        );
    }

    #[test]
    fn a_kind_that_is_off_does_nothing() {
        assert_eq!(
            check("It rained. then", ' ', Place::default(), |_| false),
            None
        );
    }

    const BLOCK: BlockId = BlockId(1);

    fn document(text: &str) -> Document {
        Document::from_paragraphs(vec![Paragraph::new(BLOCK, text)])
    }

    fn corrected() -> Corrections {
        let mut made = Corrections::default();
        made.open(1);
        let fix = check("Rain. then", ' ', Place::default(), |_| true).expect("a correction");
        made.note(&document("Rain. Then "), BLOCK, fix, "then".to_owned());
        made
    }

    #[test]
    fn the_line_goes_when_the_caret_reaches_the_word_but_the_record_stays() {
        for offset in [6, 8, 10] {
            let mut made = corrected();
            made.caret_at(BLOCK, 11);
            made.caret_at(BLOCK, 5);
            made.caret_at(BlockId(2), 8);
            assert_eq!(made.marked().count(), 1);
            let epoch = made.epoch();
            made.caret_at(BLOCK, offset);
            assert_eq!(made.marked().count(), 0, "caret at {offset}");
            assert_ne!(made.epoch(), epoch);
            assert!(made.at(BLOCK, 8).is_some(), "it can still be changed back");
        }
    }

    #[test]
    fn a_correction_follows_its_word_until_the_word_changes() {
        let mut made = corrected();
        made.follow(&document("Rain. Then it stopped"));
        assert_eq!(made.at(BLOCK, 6).map(|c| c.start), Some(6));
        made.follow(&document("Heavy rain. Then it stopped"));
        assert_eq!(made.at(BLOCK, 12).map(|c| c.start), Some(12));
        assert_eq!(made.marked().count(), 1);
        made.follow(&document("Heavy rain. Thence it stopped"));
        assert_eq!(made.marked().count(), 0);
        assert!(made.at(BLOCK, 12).is_none());
    }

    #[test]
    fn a_correction_taken_back_is_not_made_again_there() {
        let mut made = corrected();
        made.follow(&document("Rain. then "));
        assert_eq!(made.marked().count(), 0);
        assert!(made.is_refused(BLOCK, 6, "then"));
        assert!(!made.is_refused(BLOCK, 20, "then"));
    }

    #[test]
    fn another_document_starts_with_none() {
        let mut made = corrected();
        made.open(1);
        assert_eq!(made.marked().count(), 1);
        made.open(2);
        assert_eq!(made.marked().count(), 0);
    }

    #[test]
    fn only_the_newest_corrections_are_kept() {
        let mut made = Corrections::default();
        let page = document("Rain. Then ");
        for _ in 0..MAX_KEPT + 5 {
            let fix = check("Rain. then", ' ', Place::default(), |_| true).expect("a correction");
            made.note(&page, BLOCK, fix, "then".to_owned());
        }
        assert_eq!(made.marked().count(), MAX_KEPT);
    }
}
