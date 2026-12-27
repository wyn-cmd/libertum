//! Headers and footers in DOCX.
//!
//! The model keeps one plain paragraph of text per header or footer variant (default, first
//! page, even pages), with `{page}` and `{pages}` standing for the `PAGE` and `NUMPAGES`
//! fields. Word's headers can hold far more (fonts, pictures, tables), so the original parts
//! stay in the package untouched:
//!
//! - **Reading** pulls each header's and footer's text, alignment and page fields out of the
//!   parts a section refers to, so the app and the PDF export show them. A section with no
//!   reference of its own for a variant inherits the previous section's, as in Word.
//! - **Writing** compares the model with what reading the original package would give. A
//!   variant that has not changed keeps its original part, rich content and all. One that was
//!   edited (or has no part yet) gets a new plain part, and the section's reference is
//!   pointed at it.
//! - `evenAndOddHeaders` in `settings.xml` is the document-wide even-page switch.
//! - **Page numbers** (Insert > Page number) are a section setting in the model. They are
//!   written as a paragraph holding only a `PAGE` field, in the header or footer the position
//!   asks for, and a paragraph like that is read back as the setting (with "hide on the first
//!   page" and mirrored sides found from the first-page and even-page parts).

use std::collections::BTreeSet;

use libertum_model::{
    Align, Document, HeaderFooter, HeadersFooters, HfKind, HfVariant, PageNumberHorizontal,
    PageNumberPos, PageNumberVertical, Section,
};

use crate::package::{self, Package};
use crate::watermark::Edits;
use crate::write::{R_NS, W_NS, XML_DECL, ensure_content_type, ensure_relationship, word_type};
use crate::xml::{self, WordNode, XmlNode, escape_attr, escape_text};
use crate::{Extras, SectionExtras};

const TOKENS: [(&str, &str); 2] = [("{pages}", " NUMPAGES "), ("{page}", " PAGE ")];

/// The two kinds, in the order of the pairs in [`Furniture`].
const KINDS: [HfKind; 2] = [HfKind::Header, HfKind::Footer];

fn variant_name(variant: HfVariant) -> &'static str {
    match variant {
        HfVariant::Default => "default",
        HfVariant::First => "first",
        HfVariant::Even => "even",
    }
}

fn reference_name(kind: HfKind) -> &'static str {
    match kind {
        HfKind::Header => "headerReference",
        HfKind::Footer => "footerReference",
    }
}

/// What one section's headers and footers hold, as the package describes them.
#[derive(Clone, Default)]
struct Furniture {
    /// The header and footer sets with every paragraph kept as text.
    sets: [HeadersFooters; 2],
    /// The same sets without a paragraph that is only a `PAGE` field.
    rest: [HeadersFooters; 2],
    /// Alignment of that `PAGE` paragraph, by kind (header, footer) and variant.
    numbers: [[Option<Align>; 3]; 2],
}

fn horizontal_of(align: Align) -> PageNumberHorizontal {
    match align {
        Align::Start => PageNumberHorizontal::Left,
        Align::End => PageNumberHorizontal::Right,
        Align::Centre | Align::Justify => PageNumberHorizontal::Centre,
    }
}

fn flipped(side: PageNumberHorizontal) -> PageNumberHorizontal {
    match side {
        PageNumberHorizontal::Left => PageNumberHorizontal::Right,
        PageNumberHorizontal::Right => PageNumberHorizontal::Left,
        PageNumberHorizontal::Centre => PageNumberHorizontal::Centre,
    }
}

impl Furniture {
    /// The kind (0 header, 1 footer) that carries the page number: the footer when both do.
    fn number_slot(&self) -> Option<usize> {
        [1, 0]
            .into_iter()
            .find(|slot| self.numbers[*slot][0].is_some())
    }

    /// The sets as the model holds them: the page number is a section setting, so its
    /// paragraph is not part of the text.
    fn model_sets(&self) -> [HeadersFooters; 2] {
        let mut sets = self.sets.clone();
        if let Some(slot) = self.number_slot() {
            sets[slot] = self.rest[slot].clone();
        }
        sets
    }

    fn position(&self, slot: usize) -> PageNumberPos {
        let [default, _, even] = self.numbers[slot];
        let side = horizontal_of(default.unwrap_or_default());
        PageNumberPos {
            vertical: if slot == 0 {
                PageNumberVertical::Top
            } else {
                PageNumberVertical::Bottom
            },
            horizontal: side,
            mirror: self.sets[slot].different_even_odd
                && side != PageNumberHorizontal::Centre
                && even.map(horizontal_of) == Some(flipped(side)),
        }
    }

    /// What the package holds now for one variant, in the same terms as [`desired`].
    fn existing(&self, slot: usize, variant: HfVariant) -> Spec {
        let numbered = self.number_slot() == Some(slot);
        let sets = if numbered { &self.rest } else { &self.sets };
        let number = self.numbers[slot][variant as usize].filter(|_| numbered);
        Spec {
            text: sets[slot].get(variant).cloned(),
            number: number.map(horizontal_of),
        }
    }
}

/// The headers and footers of every section, as the package describes them.
fn model(package: &Package, extras: &Extras, sections: usize) -> Vec<Furniture> {
    let relationships = package::document_relationships(package);
    // Whether the package turns on separate even-page headers.
    let even = package
        .text(&package::settings_part(package))
        .is_some_and(|text| text.contains("evenAndOddHeaders"));
    let mut all: Vec<Furniture> = Vec::with_capacity(sections);
    for index in 0..sections {
        let mut furniture = all.last().cloned().unwrap_or_default();
        for (slot, kind) in KINDS.into_iter().enumerate() {
            furniture.sets[slot].different_even_odd = even;
            furniture.rest[slot].different_even_odd = even;
            // First-page and even-page variants are the section's own; only the default is
            // inherited whole, which is how Word links sections.
            let references = extras.get(index).into_iter().flatten();
            for reference in references.filter(|node| node.name == reference_name(kind)) {
                let variant = match reference.attr("type") {
                    Some("first") => HfVariant::First,
                    Some("even") => HfVariant::Even,
                    _ => HfVariant::Default,
                };
                if let Some(root) = package::referenced_part(package, &relationships, reference) {
                    let found = extract(&root);
                    *furniture.sets[slot].get_mut(variant) = Some(found.full);
                    *furniture.rest[slot].get_mut(variant) = Some(found.rest);
                    furniture.numbers[slot][variant as usize] = found.number;
                }
            }
        }
        all.push(furniture);
    }
    all
}

/// Fills the sections' headers, footers and page numbers from the package.
pub(crate) fn read(package: &Package, extras: &Extras, sections: &mut [Section]) {
    let found = model(package, extras, sections.len());
    for (section, furniture) in sections.iter_mut().zip(&found) {
        let [mut headers, mut footers] = furniture.model_sets();
        headers.different_first = section.headers.different_first;
        footers.different_first = section.footers.different_first;
        if let Some(slot) = furniture.number_slot() {
            section.page_numbers = Some(furniture.position(slot));
            // A title page with no number of its own is "hide the number on the first page".
            section.hide_first_page = (headers.different_first || footers.different_first)
                && furniture.numbers[slot][HfVariant::First as usize].is_none();
        }
        section.headers = headers;
        section.footers = footers;
    }
}

/// A header or footer part read back: all its text, the text without the page-number
/// paragraph, and that paragraph's alignment.
struct Found {
    full: HeaderFooter,
    rest: HeaderFooter,
    number: Option<Align>,
}

/// The text, alignment and page fields of a header or footer part's paragraphs.
fn extract(root: &XmlNode) -> Found {
    let lines: Vec<(String, Option<Align>)> = root
        .children_named("p")
        .map(|paragraph| {
            let mut line = String::new();
            collect(paragraph, &mut line, &mut FieldState::default());
            let align = paragraph.props("pPr").val("jc").map(|value| match value {
                "center" => Align::Centre,
                "right" | "end" => Align::End,
                "both" | "distribute" => Align::Justify,
                _ => Align::Start,
            });
            (line.trim().to_owned(), align)
        })
        .collect();
    // The first paragraph that is nothing but a `PAGE` field is the page number.
    let number = lines.iter().position(|(line, _)| line == "{page}");
    let build = |skip: Option<usize>| {
        let kept: Vec<&(String, Option<Align>)> = lines
            .iter()
            .enumerate()
            .filter(|(index, (line, _))| Some(*index) != skip && !line.is_empty())
            .map(|(_, line)| line)
            .collect();
        let texts: Vec<&str> = kept.iter().map(|(line, _)| line.as_str()).collect();
        HeaderFooter {
            text: texts.join(" "),
            align: kept
                .iter()
                .find_map(|(_, align)| *align)
                .unwrap_or_default(),
            ..HeaderFooter::default()
        }
    };
    Found {
        full: build(None),
        rest: build(number),
        number: number.map(|index| lines[index].1.unwrap_or_default()),
    }
}

/// Where a complex field is: after its `begin`, collecting the instruction, then skipping the
/// stored result up to `end`.
#[derive(Default)]
struct FieldState {
    instruction: Option<String>,
    skipping: bool,
}

fn collect(node: &XmlNode, out: &mut String, field: &mut FieldState) {
    for child in node.elements() {
        match child.name.as_str() {
            "t" if !field.skipping => out.push_str(&child.text()),
            "tab" if !field.skipping => out.push(' '),
            "instrText" => {
                if let Some(instruction) = field.instruction.as_mut() {
                    instruction.push_str(&child.text());
                }
            }
            "fldChar" => match child.attr("fldCharType") {
                Some("begin") => {
                    field.instruction = Some(String::new());
                    field.skipping = false;
                }
                Some(mark @ ("separate" | "end")) => {
                    if let Some(instruction) = field.instruction.take() {
                        out.push_str(token_for(&instruction));
                    }
                    field.skipping = mark == "separate";
                }
                _ => {}
            },
            "fldSimple" => out.push_str(token_for(child.attr("instr").unwrap_or_default())),
            // A watermark or picture run has no text of its own; everything else is
            // searched for runs (hyperlinks, smart tags, content controls).
            _ => collect(child, out, field),
        }
    }
}

fn token_for(instruction: &str) -> &'static str {
    let word = instruction.split_whitespace().next().unwrap_or("");
    match word.to_ascii_uppercase().as_str() {
        "PAGE" => "{page}",
        "NUMPAGES" => "{pages}",
        _ => "",
    }
}

/// The paragraph XML of a header or footer.
fn paragraph(text: &str, align: Align) -> String {
    let jc = match align {
        Align::Start => "",
        Align::Centre => "<w:pPr><w:jc w:val=\"center\"/></w:pPr>",
        Align::End => "<w:pPr><w:jc w:val=\"right\"/></w:pPr>",
        Align::Justify => "<w:pPr><w:jc w:val=\"both\"/></w:pPr>",
    };
    let mut runs = String::new();
    let mut rest = text;
    while let Some((at, length, instruction)) = TOKENS
        .iter()
        .filter_map(|(token, instruction)| Some((rest.find(token)?, token.len(), *instruction)))
        .min_by_key(|(at, _, _)| *at)
    {
        text_runs(&rest[..at], &mut runs);
        runs.push_str(&format!(
            "<w:fldSimple w:instr=\"{instruction}\"><w:r><w:t>1</w:t></w:r></w:fldSimple>"
        ));
        rest = &rest[at + length..];
    }
    text_runs(rest, &mut runs);
    format!("<w:p>{jc}{runs}</w:p>")
}

fn text_runs(text: &str, out: &mut String) {
    for (index, piece) in text.split('\t').enumerate() {
        if index > 0 {
            out.push_str("<w:r><w:tab/></w:r>");
        }
        if !piece.is_empty() {
            out.push_str(&format!(
                "<w:r><w:t xml:space=\"preserve\">{}</w:t></w:r>",
                escape_text(piece)
            ));
        }
    }
}

/// A paragraph holding only a `PAGE` field, on the given side.
fn number_paragraph(side: PageNumberHorizontal) -> String {
    let align = match side {
        PageNumberHorizontal::Left => Align::Start,
        PageNumberHorizontal::Centre => Align::Centre,
        PageNumberHorizontal::Right => Align::End,
    };
    paragraph("{page}", align)
}

/// One variant of a header or footer as it is to be written: its text, if any, and the side
/// of the page-number paragraph, if it has one.
#[derive(Clone, PartialEq)]
struct Spec {
    text: Option<HeaderFooter>,
    number: Option<PageNumberHorizontal>,
}

/// A whole header or footer part.
fn part_xml(kind: HfKind, spec: &Spec) -> String {
    let root = match kind {
        HfKind::Header => "hdr",
        HfKind::Footer => "ftr",
    };
    let mut body = String::new();
    if let Some(side) = spec.number {
        body.push_str(&number_paragraph(side));
    }
    if let Some(hf) = &spec.text
        && (!hf.text.is_empty() || spec.number.is_none())
    {
        body.push_str(&paragraph(&hf.text, hf.align));
    }
    if body.is_empty() {
        body.push_str("<w:p/>");
    }
    format!("{XML_DECL}<w:{root} xmlns:w=\"{W_NS}\" xmlns:r=\"{R_NS}\">{body}</w:{root}>")
}

/// The kind of part a section's page number lives in.
fn number_kind(section: &Section) -> Option<HfKind> {
    section.page_numbers.map(|pos| match pos.vertical {
        PageNumberVertical::Top => HfKind::Header,
        PageNumberVertical::Bottom => HfKind::Footer,
    })
}

/// What one variant of a section's header or footer should hold. The kind that carries the
/// page number also gets the number paragraph, and the parts Word needs to show it as the
/// section asks: a first-page part without it when it is hidden there, an even-page part with
/// the mirrored side when the sides alternate.
fn desired(section: &Section, kind: HfKind, variant: HfVariant, even_and_odd: bool) -> Spec {
    let set = section.header_footer(kind);
    let own = set.get(variant).cloned();
    let carried = section
        .page_numbers
        .filter(|_| number_kind(section) == Some(kind));
    let Some(pos) = carried else {
        return Spec {
            text: own,
            number: None,
        };
    };
    let side = pos.horizontal;
    let default_text = set.default.clone().filter(|text| !text.text.is_empty());
    let title_page = section.headers.different_first || section.footers.different_first;
    let (text, number) = match variant {
        HfVariant::Default => (own, Some(side)),
        // Hidden on the first page: the part exists to be empty of the number, and keeps the
        // text the section shows on its other pages.
        HfVariant::First if section.hide_first_page => (own.or(default_text), None),
        HfVariant::First => (own, title_page.then_some(side)),
        // Word shows no default footer on even pages once they are switched on, so the part
        // carries the number (and the text that would otherwise be missing).
        HfVariant::Even if even_and_odd => {
            let side = if pos.mirror { flipped(side) } else { side };
            (own.or(default_text), Some(side))
        }
        HfVariant::Even => (own, None),
    };
    Spec { text, number }
}

/// Works out the edits for the model's headers and footers, and points the sections'
/// references at the new parts.
pub(crate) fn plan(document: &Document, extras: &mut Extras, origin: Option<&Package>) -> Edits {
    let mut edits = Edits::default();
    let sections = document.sections.len();
    if extras.len() < sections {
        extras.resize_with(sections, SectionExtras::default);
    }
    let baseline = origin.map_or_else(
        || vec![Furniture::default(); sections],
        |package| model(package, extras, sections),
    );
    edits.even_and_odd = document.sections.iter().any(|section| {
        section.headers.different_even_odd
            || section.footers.different_even_odd
            || section.page_numbers.is_some_and(|pos| pos.mirror)
    });
    let mut created = 0usize;
    for (index, section) in document.sections.iter().enumerate() {
        for (slot, kind) in KINDS.into_iter().enumerate() {
            for variant in HfVariant::ALL {
                let now = desired(section, kind, variant, edits.even_and_odd);
                if now == baseline[index].existing(slot, variant) {
                    continue;
                }
                let (reference, variant) = (reference_name(kind), variant_name(variant));
                let extra = &mut extras[index];
                extra.retain(|node| {
                    node.name != reference || node.attr("type").unwrap_or("default") != variant
                });
                // A variant taken away still needs an (empty) part where an earlier section
                // would otherwise be inherited.
                if now.text.is_none() && now.number.is_none() && index == 0 {
                    continue;
                }
                created += 1;
                let stem = match kind {
                    HfKind::Header => "header",
                    HfKind::Footer => "footer",
                };
                let part = edits.unused_part_name(origin, stem, created);
                let id = format!("rIdLbtHf{created}");
                edits.add_part(part.clone(), part_xml(kind, &now));
                edits.refer(extra, reference, variant, id, part);
            }
        }
    }
    edits
}

/// The document variable that holds a document's second language. Word has no setting for a
/// second proofing language of this kind, and a document variable is how a file carries a
/// value of its own without Word reading it as anything else.
const LANGUAGE2_VAR: &str = "LibertumLanguage2";

/// The document variable that holds words saved as accepted spelling in this document.
const IGNORED_WORDS_VAR: &str = "LibertumIgnoredWords";

/// Reads a single `<w:docVar>` value from `settings.xml` (decoding XML entities).
fn read_doc_var(package: &Package, var_name: &str) -> Option<String> {
    let part = package::settings_part(package);
    let root = xml::parse(&package.text(&part)?, &part).ok()?;
    root.props("docVars")
        .children_named("docVar")
        .find(|var| var.attr("name") == Some(var_name))?
        .attr("val")
        .map(str::to_owned)
}

/// Adds a `settings.xml` with `content` to a package that has none.
fn create_settings(package: &mut Package, content: &str) {
    const NAME: &str = "word/settings.xml";
    package.set_text(
        NAME,
        format!("{XML_DECL}<w:settings xmlns:w=\"{W_NS}\">{content}</w:settings>"),
    );
    ensure_content_type(package, NAME, &word_type("settings"));
    ensure_relationship(package, "settings.xml", "settings");
}

/// Puts `element` before the first of `later` found (the elements that follow it in the
/// schema's order), or at the end.
fn insert_before(text: &mut String, later: &[&str], element: &str) {
    let markers = later.iter().filter_map(|marker| text.find(marker));
    let at = markers.min().unwrap_or(text.len());
    text.insert_str(at, element);
}

/// Writes (or, with `None`, removes) a `<w:docVar>` entry in `settings.xml`, creating the
/// part when there is none.
fn set_doc_var(package: &mut Package, var_name: &str, value: Option<&str>) {
    let part = package::settings_part(package);
    let var = value.map(|value| {
        let value = escape_attr(value);
        format!("<w:docVar w:name=\"{var_name}\" w:val=\"{value}\"/>")
    });
    let Some(mut text) = package.text(&part) else {
        if let Some(var) = var {
            create_settings(package, &format!("<w:docVars>{var}</w:docVars>"));
        }
        return;
    };
    // The one an earlier save left goes first.
    if let Some(at) = text.find(&format!("<w:docVar w:name=\"{var_name}\""))
        && let Some(end) = text[at..].find("/>")
    {
        text.replace_range(at..at + end + 2, "");
    }
    if let Some(var) = var {
        if let Some(close) = text.find("</w:docVars>") {
            text.insert_str(close, &var);
        } else {
            let later = &EVEN_AND_ODD_LATER[6..];
            insert_before(&mut text, later, &format!("<w:docVars>{var}</w:docVars>"));
        }
    }
    package.set_text(&part, text);
}

/// The second language written by [`set_language2`], from `settings.xml`.
pub(crate) fn read_language2(package: &Package) -> Option<String> {
    libertum_model::language_tag(&read_doc_var(package, LANGUAGE2_VAR)?)
}

/// Writes (or, with `None`, removes) the second language as a document variable in
/// `settings.xml`, creating the part when there is none.
pub(crate) fn set_language2(package: &mut Package, tag: Option<&str>) {
    set_doc_var(package, LANGUAGE2_VAR, tag);
}

/// Reads the words saved as accepted spelling for this document from `settings.xml`.
pub(crate) fn read_ignored_words(package: &Package) -> BTreeSet<String> {
    let value = read_doc_var(package, IGNORED_WORDS_VAR).unwrap_or_default();
    value.split_whitespace().map(str::to_lowercase).collect()
}

/// Writes (or, when empty, removes) the document's accepted spelling list in `settings.xml`.
pub(crate) fn set_ignored_words(package: &mut Package, words: &BTreeSet<String>) {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let value = (!words.is_empty()).then(|| words.join(" "));
    set_doc_var(package, IGNORED_WORDS_VAR, value.as_deref());
}

/// Puts `<w:evenAndOddHeaders/>` into `settings.xml`, creating the part when there is none.
pub(crate) fn turn_on_even_and_odd(package: &mut Package) {
    turn_on_setting(package, "evenAndOddHeaders", &EVEN_AND_ODD_LATER);
}

/// Puts `<w:displayBackgroundShape/>` into `settings.xml` (Word shows a page colour only
/// with it), creating the part when there is none.
pub(crate) fn turn_on_display_background(package: &mut Package) {
    const LATER: [&str; 22] = [
        "<w:printPostScriptOverText",
        "<w:printFractionalCharacterWidth",
        "<w:printFormsData",
        "<w:embedTrueTypeFonts",
        "<w:embedSystemFonts",
        "<w:saveSubsetFonts",
        "<w:saveFormsData",
        "<w:mirrorMargins",
        "<w:alignBordersAndEdges",
        "<w:gutterAtTop",
        "<w:hideSpellingErrors",
        "<w:hideGrammaticalErrors",
        "<w:activeWritingStyle",
        "<w:proofState",
        "<w:attachedTemplate",
        "<w:documentProtection",
        "<w:defaultTabStop",
        "<w:evenAndOddHeaders",
        "<w:characterSpacingControl",
        "<w:compat",
        "<w:rsids",
        "</w:settings>",
    ];
    turn_on_setting(package, "displayBackgroundShape", &LATER);
}

/// What follows `evenAndOddHeaders` in the schema's order. What comes after `docVars` follows a
/// `docVars` too.
const EVEN_AND_ODD_LATER: [&str; 13] = [
    "<w:bookFoldRevPrinting",
    "<w:characterSpacingControl",
    "<w:footnotePr",
    "<w:endnotePr",
    "<w:compat",
    "<w:docVars",
    "<w:rsids",
    "<m:mathPr",
    "<w:themeFontLang",
    "<w:clrSchemeMapping",
    "<w:decimalSymbol",
    "<w:listSeparator",
    "</w:settings>",
];

/// Puts the empty on/off element `<w:{element}/>` into `settings.xml`, before the first of
/// `later` found (the schema's order), creating the part when there is none.
fn turn_on_setting(package: &mut Package, element: &str, later: &[&str]) {
    let part = package::settings_part(package);
    let tag = format!("<w:{element}/>");
    match package.text(&part) {
        Some(text) if text.contains(&format!("<w:{element}")) => {}
        Some(mut text) => {
            insert_before(&mut text, later, &tag);
            package.set_text(&part, text);
        }
        None => create_settings(package, &tag),
    }
}
