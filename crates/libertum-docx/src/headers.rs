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
//!   variant that has not changed keeps its original part, rich content and all; one that was
//!   edited (or has no part yet) gets a new plain part, and the section's reference is
//!   pointed at it.
//! - `evenAndOddHeaders` in `settings.xml` is the document-wide even-page switch.
//! - **Page numbers** (Insert > Page number) are a section setting in the model. They are
//!   written as a paragraph holding only a `PAGE` field, in the header or footer the position
//!   asks for, and a paragraph like that is read back as the setting (with "hide on the first
//!   page" and mirrored sides found from the first-page and even-page parts).

use libertum_model::{
    Align, HeaderFooter, HeadersFooters, HfKind, HfVariant, PageNumberHorizontal, PageNumberPos,
    PageNumberVertical, Section,
};

use crate::package::Package;
use crate::watermark::Edits;
use crate::write::{CT_SETTINGS, R_NS, W_NS, XML_DECL, ensure_content_type};
use crate::xml::{self, XmlNode, escape_text};
use crate::{Extras, SectionExtras};

const TOKENS: [(&str, &str); 2] = [("{pages}", " NUMPAGES "), ("{page}", " PAGE ")];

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

fn attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

/// Whether the package turns on separate even-page headers.
fn even_and_odd(package: &Package) -> bool {
    package
        .related_part("settings", "word/settings.xml")
        .and_then(|part| package.text(&part))
        .is_some_and(|text| text.contains("evenAndOddHeaders"))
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

fn variant_slot(variant: HfVariant) -> usize {
    match variant {
        HfVariant::Default => 0,
        HfVariant::First => 1,
        HfVariant::Even => 2,
    }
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
        if self.numbers[1][0].is_some() {
            Some(1)
        } else if self.numbers[0][0].is_some() {
            Some(0)
        } else {
            None
        }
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
        let side = horizontal_of(self.numbers[slot][0].unwrap_or_default());
        let even = self.numbers[slot][2].map(horizontal_of);
        PageNumberPos {
            vertical: if slot == 0 {
                PageNumberVertical::Top
            } else {
                PageNumberVertical::Bottom
            },
            horizontal: side,
            mirror: self.sets[slot].different_even_odd
                && side != PageNumberHorizontal::Centre
                && even == Some(flipped(side)),
        }
    }
}

/// The headers and footers of every section, as the package describes them.
fn model(package: &Package, extras: &Extras, sections: usize) -> Vec<Furniture> {
    let relationships = package.document_relationships();
    let even = even_and_odd(package);
    let mut all: Vec<Furniture> = Vec::with_capacity(sections);
    for index in 0..sections {
        let mut furniture = all.last().cloned().unwrap_or_default();
        for (slot, kind) in [HfKind::Header, HfKind::Footer].into_iter().enumerate() {
            furniture.sets[slot].different_even_odd = even;
            furniture.rest[slot].different_even_odd = even;
            // First-page and even-page variants are the section's own; only the default is
            // inherited whole, which is how Word links sections.
            let Some(extra) = extras.get(index) else {
                continue;
            };
            for (name, attrs) in &extra.elements {
                if name != reference_name(kind) {
                    continue;
                }
                let variant = match attr(attrs, "type") {
                    Some("first") => HfVariant::First,
                    Some("even") => HfVariant::Even,
                    _ => HfVariant::Default,
                };
                let found = attr(attrs, "id")
                    .and_then(|id| relationships.iter().find(|rel| rel.id == id))
                    .and_then(|rel| rel.part.as_deref())
                    .and_then(|part| Some((part, package.text(part)?)))
                    .and_then(|(part, text)| xml::parse(&text, part).ok())
                    .map(|root| extract(&root));
                if let Some(found) = found {
                    *furniture.sets[slot].get_mut(variant) = Some(found.full);
                    *furniture.rest[slot].get_mut(variant) = Some(found.rest);
                    furniture.numbers[slot][variant_slot(variant)] = found.number;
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
        let [headers, footers] = furniture.model_sets();
        let (first_header, first_footer) = (
            section.headers.different_first,
            section.footers.different_first,
        );
        section.headers = headers;
        section.footers = footers;
        section.headers.different_first = first_header;
        section.footers.different_first = first_footer;
        if let Some(slot) = furniture.number_slot() {
            section.page_numbers = Some(furniture.position(slot));
            // A title page with no number of its own is "hide the number on the first page".
            section.hide_first_page =
                (first_header || first_footer) && furniture.numbers[slot][1].is_none();
        }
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
    let mut lines: Vec<(String, Option<Align>)> = Vec::new();
    for paragraph in root.children_named("p") {
        let mut line = String::new();
        let mut field = FieldState::default();
        collect(paragraph, &mut line, &mut field);
        let align = paragraph
            .child("pPr")
            .and_then(|properties| properties.child("jc"))
            .and_then(|jc| jc.attr("val"))
            .map(|value| match value {
                "center" => Align::Centre,
                "right" | "end" => Align::End,
                "both" | "distribute" => Align::Justify,
                _ => Align::Start,
            });
        lines.push((line.trim().to_owned(), align));
    }
    // The first paragraph that is nothing but a `PAGE` field is the page number.
    let number = lines.iter().position(|(line, _)| line == "{page}");
    let build = |skip: Option<usize>| {
        let mut text = String::new();
        let mut align = None;
        for (index, (line, line_align)) in lines.iter().enumerate() {
            if Some(index) == skip || line.is_empty() {
                continue;
            }
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(line);
            if align.is_none() {
                align = *line_align;
            }
        }
        HeaderFooter {
            text,
            align: align.unwrap_or_default(),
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
                Some("separate") => {
                    if let Some(instruction) = field.instruction.take() {
                        out.push_str(&token_for(&instruction));
                    }
                    field.skipping = true;
                }
                Some("end") => {
                    if let Some(instruction) = field.instruction.take() {
                        out.push_str(&token_for(&instruction));
                    }
                    field.skipping = false;
                }
                _ => {}
            },
            "fldSimple" => {
                if let Some(instruction) = child.attr("instr") {
                    out.push_str(&token_for(instruction));
                }
            }
            // A watermark or picture run has no text of its own; everything else is
            // searched for runs (hyperlinks, smart tags, content controls).
            _ => collect(child, out, field),
        }
    }
}

fn token_for(instruction: &str) -> String {
    let word = instruction.split_whitespace().next().unwrap_or("");
    match word.to_ascii_uppercase().as_str() {
        "PAGE" => "{page}".to_owned(),
        "NUMPAGES" => "{pages}".to_owned(),
        _ => String::new(),
    }
}

/// The paragraph XML of a header or footer.
fn paragraph(hf: &HeaderFooter) -> String {
    let jc = match hf.align {
        Align::Start => "",
        Align::Centre => "<w:pPr><w:jc w:val=\"center\"/></w:pPr>",
        Align::End => "<w:pPr><w:jc w:val=\"right\"/></w:pPr>",
        Align::Justify => "<w:pPr><w:jc w:val=\"both\"/></w:pPr>",
    };
    let mut runs = String::new();
    let mut rest = hf.text.as_str();
    loop {
        let next = TOKENS
            .iter()
            .filter_map(|(token, instruction)| Some((rest.find(token)?, token.len(), *instruction)))
            .min_by_key(|(at, _, _)| *at);
        let Some((at, length, instruction)) = next else {
            text_runs(rest, &mut runs);
            break;
        };
        text_runs(&rest[..at], &mut runs);
        runs.push_str(&format!(
            "<w:fldSimple w:instr=\"{instruction}\"><w:r><w:t>1</w:t></w:r></w:fldSimple>"
        ));
        rest = &rest[at + length..];
    }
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
    let jc = match side {
        PageNumberHorizontal::Left => "",
        PageNumberHorizontal::Centre => "<w:pPr><w:jc w:val=\"center\"/></w:pPr>",
        PageNumberHorizontal::Right => "<w:pPr><w:jc w:val=\"right\"/></w:pPr>",
    };
    format!("<w:p>{jc}<w:fldSimple w:instr=\" PAGE \"><w:r><w:t>1</w:t></w:r></w:fldSimple></w:p>")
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
        body.push_str(&paragraph(hf));
    }
    if body.is_empty() {
        body.push_str("<w:p/>");
    }
    format!("{XML_DECL}<w:{root} xmlns:w=\"{W_NS}\" xmlns:r=\"{R_NS}\">{body}</w:{root}>")
}

fn unused_part_name(origin: Option<&Package>, edits: &Edits, kind: HfKind, from: usize) -> String {
    let stem = match kind {
        HfKind::Header => "header",
        HfKind::Footer => "footer",
    };
    (from..)
        .map(|number| format!("word/{stem}{number}.xml"))
        .find(|name| !origin.is_some_and(|package| package.contains(name)) && !edits.has_part(name))
        .unwrap_or_else(|| format!("word/{stem}-libertum.xml"))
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
    let Some(pos) = section
        .page_numbers
        .filter(|_| number_kind(section) == Some(kind))
    else {
        return Spec {
            text: own,
            number: None,
        };
    };
    let side = pos.horizontal;
    let default_text = set.default.clone().filter(|text| !text.text.is_empty());
    let title_page = section.headers.different_first
        || section.footers.different_first
        || section.hide_first_page;
    match variant {
        HfVariant::Default => Spec {
            text: own,
            number: Some(side),
        },
        // Hidden on the first page: the part exists to be empty of the number, and keeps the
        // text the section shows on its other pages.
        HfVariant::First if section.hide_first_page => Spec {
            text: own.or(default_text),
            number: None,
        },
        HfVariant::First if title_page => Spec {
            text: own,
            number: Some(side),
        },
        HfVariant::First => Spec {
            text: own,
            number: None,
        },
        // Word shows no default footer on even pages once they are switched on, so the part
        // carries the number (and the text that would otherwise be missing).
        HfVariant::Even if even_and_odd => Spec {
            text: own.or(default_text),
            number: Some(if pos.mirror { flipped(side) } else { side }),
        },
        HfVariant::Even => Spec {
            text: own,
            number: None,
        },
    }
}

/// What the package holds now for one variant, in the same terms as [`desired`].
fn existing(furniture: &Furniture, slot: usize, variant: HfVariant) -> Spec {
    if furniture.number_slot() == Some(slot) {
        Spec {
            text: furniture.rest[slot].get(variant).cloned(),
            number: furniture.numbers[slot][variant_slot(variant)].map(horizontal_of),
        }
    } else {
        Spec {
            text: furniture.sets[slot].get(variant).cloned(),
            number: None,
        }
    }
}

/// Works out the edits for the model's headers and footers, and points the sections'
/// references at the new parts.
pub(crate) fn plan(
    document: &libertum_model::Document,
    extras: &mut Extras,
    origin: Option<&Package>,
) -> Edits {
    let mut edits = Edits::default();
    if extras.len() < document.sections.len() {
        extras.resize_with(document.sections.len(), SectionExtras::default);
    }
    let baseline = origin.map_or_else(
        || vec![Furniture::default(); document.sections.len()],
        |package| model(package, extras, document.sections.len()),
    );
    let even_and_odd = document.sections.iter().any(|section| {
        section.headers.different_even_odd
            || section.footers.different_even_odd
            || section.page_numbers.is_some_and(|pos| pos.mirror)
    });
    let mut created = 0usize;
    for (index, section) in document.sections.iter().enumerate() {
        for (slot, kind) in [HfKind::Header, HfKind::Footer].into_iter().enumerate() {
            for variant in HfVariant::ALL {
                let now = desired(section, kind, variant, even_and_odd);
                let was = existing(&baseline[index], slot, variant);
                if now == was {
                    continue;
                }
                let kind_name = variant_name(variant);
                let extra = &mut extras[index];
                extra.elements.retain(|(name, attrs)| {
                    !(name == reference_name(kind)
                        && attr(attrs, "type").unwrap_or("default") == kind_name)
                });
                // A variant taken away still needs an (empty) part where an earlier section
                // would otherwise be inherited.
                if now.text.is_none() && now.number.is_none() && index == 0 {
                    continue;
                }
                created += 1;
                let part = unused_part_name(origin, &edits, kind, created);
                let id = format!("rIdLbtHf{created}");
                edits.add_part(part.clone(), part_xml(kind, &now));
                edits.add_relationship(id.clone(), part);
                extra.elements.insert(
                    0,
                    (
                        reference_name(kind).to_owned(),
                        vec![
                            ("type".to_owned(), kind_name.to_owned()),
                            ("id".to_owned(), id),
                        ],
                    ),
                );
            }
        }
    }
    if even_and_odd {
        edits.require_even_and_odd();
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
    let name = package
        .related_part("settings", "word/settings.xml")
        .unwrap_or_else(|| "word/settings.xml".to_owned());
    let text = package.text(&name)?;
    let root = xml::parse(&text, &name).ok()?;
    let vars = root.child("docVars")?;
    for var in vars.children_named("docVar") {
        if var.attr("name") == Some(var_name) {
            return var.attr("val").map(str::to_owned);
        }
    }
    None
}

/// Writes (or, with `None`, removes) a `<w:docVar>` entry in `settings.xml`, creating the
/// part when there is none.
fn set_doc_var(package: &mut Package, var_name: &str, value: Option<&str>) {
    const NAME: &str = "word/settings.xml";
    let name = package
        .related_part("settings", NAME)
        .unwrap_or_else(|| NAME.to_owned());
    let var = value.map(|v| {
        format!(
            "<w:docVar w:name=\"{var_name}\" w:val=\"{}\"/>",
            crate::xml::escape_attr(v)
        )
    });
    let Some(mut text) = package.text(&name) else {
        let Some(var) = var else {
            return;
        };
        package.set_text(
            NAME,
            format!(
                "{XML_DECL}<w:settings xmlns:w=\"{W_NS}\"><w:docVars>{var}</w:docVars></w:settings>"
            ),
        );
        ensure_content_type(package, NAME, CT_SETTINGS);
        crate::write::ensure_relationship(package, "settings.xml", "settings");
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
            let at = [
                "<w:rsids",
                "<m:mathPr",
                "<w:themeFontLang",
                "<w:clrSchemeMapping",
                "<w:decimalSymbol",
                "<w:listSeparator",
                "</w:settings>",
            ]
            .iter()
            .filter_map(|marker| text.find(marker))
            .min()
            .unwrap_or(text.len());
            text.insert_str(at, &format!("<w:docVars>{var}</w:docVars>"));
        }
    }
    package.set_text(&name, text);
}

/// The second language written by [`set_language2`], from `settings.xml`.
pub(crate) fn read_language2(package: &Package) -> Option<String> {
    let value = read_doc_var(package, LANGUAGE2_VAR)?;
    libertum_model::language_tag(&value)
}

/// Writes (or, with `None`, removes) the second language as a document variable in
/// `settings.xml`, creating the part when there is none.
pub(crate) fn set_language2(package: &mut Package, tag: Option<&str>) {
    set_doc_var(package, LANGUAGE2_VAR, tag);
}

/// Reads the words saved as accepted spelling for this document from `settings.xml`.
pub(crate) fn read_ignored_words(package: &Package) -> std::collections::BTreeSet<String> {
    let Some(value) = read_doc_var(package, IGNORED_WORDS_VAR) else {
        return std::collections::BTreeSet::new();
    };
    value
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|w| !w.is_empty())
        .collect()
}

/// Writes (or, when empty, removes) the document's accepted spelling list in `settings.xml`.
pub(crate) fn set_ignored_words(package: &mut Package, words: &std::collections::BTreeSet<String>) {
    if words.is_empty() {
        set_doc_var(package, IGNORED_WORDS_VAR, None);
    } else {
        let joined: String = words
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(" ");
        set_doc_var(package, IGNORED_WORDS_VAR, Some(&joined));
    }
}

/// Puts `<w:evenAndOddHeaders/>` into `settings.xml`, creating the part when there is none.
pub(crate) fn turn_on_even_and_odd(package: &mut Package) {
    // The element sits before these in the schema's order; the first one found marks the
    // place, and the end of the part is the fallback.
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
    const NAME: &str = "word/settings.xml";
    let name = package
        .related_part("settings", NAME)
        .unwrap_or_else(|| NAME.to_owned());
    let tag = format!("<w:{element}/>");
    match package.text(&name) {
        Some(text) if text.contains(&format!("<w:{element}")) => {}
        Some(text) => {
            let at = later
                .iter()
                .filter_map(|marker| text.find(marker))
                .min()
                .unwrap_or(text.len());
            let mut edited = text;
            edited.insert_str(at, &tag);
            package.set_text(&name, edited);
        }
        None => {
            package.set_text(
                NAME,
                format!("{XML_DECL}<w:settings xmlns:w=\"{W_NS}\">{tag}</w:settings>"),
            );
            ensure_content_type(package, NAME, CT_SETTINGS);
            crate::write::ensure_relationship(package, "settings.xml", "settings");
        }
    }
}
