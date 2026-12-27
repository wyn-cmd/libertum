//! Reading a DOCX package into the model (PLAN §6.2).
//!
//! The body is parsed as a stream: each `w:p` is read into a small tree and mapped, so a
//! 500-page document never needs a tree for the whole part. Unknown *package* parts are kept
//! by [`Package`]. Body content the model cannot carry (drawings, fields, tracked changes,
//! nested or empty tables) is refused with [`DocxError::Unsupported`], because saving would
//! silently lose it.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use libertum_formats_common::media::media_from_bytes;
use libertum_formats_common::toc::TOC_REBUILT_WARNING;
use libertum_model::{
    Align, Block, BlockId, Bookmark, Borders, CharFormat, CrossRef, CrossRefKind, Document,
    InlineImage, Ligatures, LineSpacing, Link, ListItem, ListStyle, MAX_LIST_LEVEL,
    MIN_TABLE_COLUMN_PT, Media, Note, NoteKind, Orientation, ParaFormat, ParaProps, Paragraph,
    ParagraphStyle, Ruby, Run, Section, StyleId, StyleSheet, TabStop, TabStopKind, TabStops, Table,
    TableBorders, TableCell, TableRow, TableStyle, VerticalAlign,
};
use quick_xml::Reader;
use quick_xml::events::Event;

use crate::names::{BUILTIN_STYLES, HIGHLIGHTS, note_name};
use crate::package::{self, Package};
use crate::toc;
use crate::xml::{self, WordNode, XmlNode};
use crate::{Docx, DocxError, Extras, SectionExtras};

const DOCUMENT_PART: &str = "word/document.xml";

pub(crate) fn read(bytes: &[u8]) -> Result<Docx, DocxError> {
    let package = Package::read(bytes)?;
    let document_xml = package.text(DOCUMENT_PART).ok_or(DocxError::NoDocument)?;
    let mut warnings = Vec::new();
    let styles = parse_styles(package.text("word/styles.xml").as_deref(), &mut warnings)?;
    let mut body = BodyReader {
        numbering: parse_numbering(package.text("word/numbering.xml").as_deref()),
        notes: parse_notes(&package, &styles, &mut warnings)?,
        images: Images::new(&package, &document_xml),
        styles: &styles,
        warnings,
        next_id: 1,
        blocks: Vec::new(),
        sections: Vec::new(),
        extras: Vec::new(),
        opens_section: false,
        open_toc_fields: 0,
    };
    body.read(&document_xml)?;
    let BodyReader {
        warnings,
        blocks,
        sections,
        extras,
        ..
    } = body;

    let mut document = Document::from_blocks(blocks);
    document.sections = sections;
    crate::headers::read(&package, &extras, &mut document.sections);
    let language2 = crate::headers::read_language2(&package);
    // A watermark in the headers belongs to the whole document.
    let watermark = crate::watermark::read(&package, &extras);
    for section in &mut document.sections {
        section.language = styles.language.clone();
        section.language2 = language2.clone();
        section.watermark = watermark.clone();
    }
    document.styles = styles.sheet;
    let ignored_words = crate::headers::read_ignored_words(&package);
    if !ignored_words.is_empty() {
        document.set_ignored_words(ignored_words);
    }

    Ok(Docx {
        document,
        extras,
        origin: Some(package),
        warnings,
        toc_pages: HashMap::new(),
    })
}

fn unsupported(what: &str) -> DocxError {
    DocxError::Unsupported {
        part: DOCUMENT_PART.to_owned(),
        what: what.to_owned(),
    }
}

// ------------------------------------------------------------------ styles

#[derive(Default)]
struct Styles {
    sheet: StyleSheet,
    ids: HashMap<String, StyleId>,
    /// Character styles (`w:rStyle`), already resolved through their `basedOn` chain.
    char_styles: HashMap<String, CharFormat>,
    /// Table styles by `w:styleId`, with the fills their conditional formatting gives.
    table_styles: HashMap<String, TableStyle>,
    /// The document's language (`w:lang` in the document defaults), as a normalised tag.
    language: Option<String>,
}

impl Styles {
    /// The formatting of a run: its direct formatting over its character style.
    fn run_format(&self, run: &XmlNode) -> CharFormat {
        let rpr = run.props("rPr");
        let direct = parse_char_format(rpr);
        match rpr.val("rStyle").and_then(|id| self.char_styles.get(id)) {
            Some(style) => style.overlay(&direct),
            None => direct,
        }
    }
}

/// The `w:style` elements of one type, with their ids. A style without a type is a paragraph
/// style.
fn styles_of_type<'a>(
    root: &'a XmlNode,
    kind: &'a str,
) -> impl Iterator<Item = (&'a str, &'a XmlNode)> {
    root.children_named("style")
        .filter(move |style| style.attr("type").unwrap_or("paragraph") == kind)
        .filter_map(|style| Some((style.attr("styleId")?, style)))
}

fn parse_styles(xml_text: Option<&str>, warnings: &mut Vec<String>) -> Result<Styles, DocxError> {
    let mut sheet = StyleSheet::default();
    let mut ids: HashMap<String, StyleId> = BUILTIN_STYLES
        .iter()
        .flat_map(|(id, docx_id, _, alias)| [(docx_id.to_string(), *id), (alias.to_string(), *id)])
        .collect();
    let Some(xml_text) = xml_text else {
        return Ok(Styles {
            sheet,
            ids,
            ..Styles::default()
        });
    };
    let root = xml::parse(xml_text, "word/styles.xml")?;

    let defaults = root.props("docDefaults");
    let default_rpr = defaults.props("rPrDefault").props("rPr");
    let default_ppr = defaults.props("pPrDefault").props("pPr");
    sheet.defaults = sheet.defaults.apply(&parse_char_format(default_rpr));
    sheet.para_defaults = sheet.para_defaults.apply(&parse_para_format(default_ppr));

    let paragraph_styles: Vec<(&str, &str, &XmlNode)> = styles_of_type(&root, "paragraph")
        .map(|(docx_id, style)| (docx_id, style.val("name").unwrap_or(docx_id), style))
        .collect();

    // First pass: give every style a model id. Built-in names keep their slot.
    for (docx_id, name, _) in &paragraph_styles {
        let trimmed = name.trim();
        let builtin = BUILTIN_STYLES
            .iter()
            .find(|(_, id, _, alias)| {
                trimmed.eq_ignore_ascii_case(id) || trimmed.eq_ignore_ascii_case(alias)
            })
            .or_else(|| BUILTIN_STYLES.iter().find(|(_, id, ..)| id == docx_id));
        let id = match builtin {
            Some((id, ..)) => *id,
            None => {
                sheet.paragraph.push(ParagraphStyle {
                    name: (*name).to_owned(),
                    base: None,
                    char: CharFormat::default(),
                    para: ParaFormat::default(),
                    next: None,
                    outline_level: None,
                });
                StyleId(sheet.paragraph.len() as u32 - 1)
            }
        };
        ids.insert((*docx_id).to_owned(), id);
    }

    // Second pass: fill in the definitions now that every id exists.
    for (docx_id, name, style) in &paragraph_styles {
        let id_of = |child: &str| style.val(child).and_then(|name| ids.get(name).copied());
        let slot = ids
            .get(*docx_id)
            .and_then(|id| sheet.paragraph.get_mut(id.0 as usize));
        if let Some(slot) = slot {
            if !name.is_empty() {
                slot.name = (*name).to_owned();
            }
            // The file's definition replaces the built-in one; properties it leaves out
            // inherit from `docDefaults`, as in Word.
            slot.char = parse_char_format(style.props("rPr"));
            slot.para = parse_para_format(style.props("pPr"));
            slot.outline_level = style
                .path(&["pPr", "outlineLvl"])
                .or_else(|| style.child("outlineLvl"))
                .and_then(outline_level);
            slot.base = id_of("basedOn");
            slot.next = id_of("next");
        }
        if let Some(base) = style.val("basedOn")
            && !ids.contains_key(base)
        {
            warnings.push(format!("style {name:?} is based on unknown style {base:?}"));
        }
    }

    let char_defs: HashMap<&str, &XmlNode> = styles_of_type(&root, "character").collect();
    Ok(Styles {
        sheet,
        ids,
        char_styles: char_defs
            .keys()
            .map(|id| ((*id).to_owned(), resolve_char_style(id, &char_defs, 0)))
            .collect(),
        table_styles: parse_table_styles(&root),
        language: default_rpr
            .val("lang")
            .and_then(libertum_model::language_tag),
    })
}

/// The formatting of the character style `id`, with what it inherits through `basedOn`.
fn resolve_char_style(id: &str, defs: &HashMap<&str, &XmlNode>, depth: u8) -> CharFormat {
    let Some(style) = defs.get(id) else {
        return CharFormat::default();
    };
    let own = parse_char_format(style.props("rPr"));
    match style.val("basedOn") {
        Some(parent) if depth < 16 => resolve_char_style(parent, defs, depth + 1).overlay(&own),
        _ => own,
    }
}

/// The table styles of `styles.xml`. The header fill is the shading of `firstRow` and the band
/// fill that of `band2Horz` (the model's "every second body row"). Both are looked up through
/// `basedOn`. Other conditional formatting (`band1Horz`, columns, corners) is ignored.
/// Word's default table style, and a name-less style, map to no style at all.
fn parse_table_styles(root: &XmlNode) -> HashMap<String, TableStyle> {
    let defs: HashMap<&str, &XmlNode> = styles_of_type(root, "table").collect();
    let fill = |id: &str, condition: &str| -> Option<[u8; 4]> {
        let mut current = id;
        for _ in 0..8 {
            let style = defs.get(current)?;
            let own = style
                .children_named("tblStylePr")
                .find(|pr| pr.attr("type") == Some(condition))
                .and_then(|pr| pr.path(&["tcPr", "shd"]));
            if let Some(shd) = own {
                return shd.attr("fill").and_then(parse_hex_colour);
            }
            current = style.val("basedOn")?;
        }
        None
    };
    defs.iter()
        .filter(|(id, style)| style.attr("default") != Some("1") && **id != "TableNormal")
        .filter_map(|(id, style)| {
            let style = TableStyle {
                name: style.val("name")?.to_owned(),
                header_fill: fill(id, "firstRow"),
                band_fill: fill(id, "band2Horz"),
            };
            Some(((*id).to_owned(), style))
        })
        .collect()
}

// ------------------------------------------------------------------ numbering

/// `w:numId` to the model's list style and group.
type Numbering = HashMap<String, (ListStyle, u64)>;

fn parse_numbering(xml_text: Option<&str>) -> Numbering {
    let Some(root) = xml_text.and_then(|text| xml::parse(text, "word/numbering.xml").ok()) else {
        return Numbering::new();
    };
    let abstract_styles: HashMap<&str, ListStyle> = root
        .children_named("abstractNum")
        .filter_map(|definition| {
            let format = definition.child("lvl").and_then(|lvl| lvl.val("numFmt"));
            let style = list_style(format.unwrap_or("decimal"));
            Some((definition.attr("abstractNumId")?, style))
        })
        .collect();
    root.children_named("num")
        .filter_map(|num| Some((num.attr("numId")?, num)))
        .zip(1u64..)
        .map(|((num_id, num), group)| {
            let style = num
                .val("abstractNumId")
                .and_then(|id| abstract_styles.get(id))
                .unwrap_or(&ListStyle::Numbered);
            (num_id.to_owned(), (*style, group))
        })
        .collect()
}

fn list_style(format: &str) -> ListStyle {
    match format.to_ascii_lowercase().as_str() {
        "bullet" => ListStyle::Bullet,
        "upperletter" | "lowerletter" => ListStyle::Lettered,
        "upperroman" | "lowerroman" => ListStyle::Harvard,
        _ => ListStyle::Numbered,
    }
}

// ------------------------------------------------------------------ text and links

/// Text with its formatting and links: a note body, or what a paragraph has so far.
#[derive(Default)]
struct RichText {
    text: String,
    runs: Vec<Run>,
    links: Vec<Link>,
}

impl RichText {
    fn push(&mut self, text: &str, format: &CharFormat) {
        if text.is_empty() {
            return;
        }
        let start = self.text.len();
        self.text.push_str(text);
        self.runs.push(Run {
            range: start..self.text.len(),
            format: format.clone(),
        });
    }

    /// Makes everything from `start` on a link. The link look Word draws (blue, underlined)
    /// belongs to the link, not to the text, so it comes off the runs.
    fn link_from(&mut self, start: usize, url: String, title: &str) {
        let end = self.text.len();
        if start == end {
            return;
        }
        self.links
            .push(Link::new(start..end, url).with_title(title));
        for run in &mut self.runs {
            if run.range.start >= start {
                strip_link_look(&mut run.format);
            }
        }
    }
}

/// Takes off the look of Word's Hyperlink style: blue (Word's, or plain 0000FF) and underlined.
fn strip_link_look(format: &mut CharFormat) {
    let blue = |c: [u8; 4]| c[..3] == libertum_model::LINK_COLOUR[..3] || c[..3] == [0, 0, 255];
    if format.colour.is_some_and(blue) {
        format.colour = None;
    }
    if format.underline == Some(true) {
        format.underline = None;
    }
}

/// Where a `w:hyperlink` goes: its relationship's address, or `#name` for a bookmark. Word's own
/// table of contents links to `_Toc` bookmarks. Libertum rebuilds that list, so those are not
/// kept as links.
fn link_url(hyperlink: &XmlNode, addresses: &HashMap<String, String>) -> Option<String> {
    let address = hyperlink.attr("id").and_then(|id| addresses.get(id));
    address.cloned().or_else(|| {
        hyperlink
            .attr("anchor")
            .filter(|name| !is_toc_bookmark(name))
            .map(|name| format!("#{name}"))
    })
}

fn is_toc_bookmark(name: &str) -> bool {
    name.to_ascii_lowercase().starts_with("_toc")
}

// ------------------------------------------------------------------ notes

/// Note bodies by their kind and DOCX id. Separator entries are dropped.
type Notes = HashMap<(NoteKind, u32), RichText>;

fn parse_notes(
    package: &Package,
    styles: &Styles,
    warnings: &mut Vec<String>,
) -> Result<Notes, DocxError> {
    let mut notes = Notes::new();
    for kind in [NoteKind::Footnote, NoteKind::Endnote] {
        let Some(part) = package::notes_part(package, kind) else {
            continue;
        };
        let Some(text) = package.text(&part) else {
            continue;
        };
        let hyperlinks = package::part_hyperlinks(package, &part);
        for note in xml::parse(&text, &part)?.children_named(note_name(kind)) {
            // Word writes a separator and a continuation separator before the real notes; both
            // are layout artefacts, not content.
            if !matches!(note.attr("type"), None | Some("normal")) {
                continue;
            }
            let id = note.attr("id").and_then(|id| id.parse::<i64>().ok());
            let Some(id) = id.filter(|id| *id >= 1) else {
                continue;
            };
            let (body, lossy) = read_note_body(note, styles, &hyperlinks);
            if lossy {
                warnings.push(format!(
                    "a {} with several paragraphs, a table or a picture was flattened to plain text",
                    note_name(kind)
                ));
            }
            if let Ok(id) = u32::try_from(id) {
                notes.insert((kind, id), body);
            }
        }
    }
    Ok(notes)
}

/// Where a note body is being read: the text so far and whether the automatic marker was seen.
struct NoteReader<'a> {
    styles: &'a Styles,
    hyperlinks: &'a HashMap<String, String>,
    body: RichText,
    lossy: bool,
    /// Word puts a space after the automatic note marker. It is not part of the note.
    after_marker: bool,
}

impl NoteReader<'_> {
    fn push(&mut self, text: &str, format: &CharFormat) {
        let at_marker = self.after_marker && self.body.text.is_empty();
        let text = match text.strip_prefix(' ') {
            Some(rest) if at_marker => rest,
            _ => text,
        };
        self.body.push(text, format);
    }

    fn run(&mut self, run: &XmlNode) {
        if run
            .elements()
            .any(|e| matches!(e.name.as_str(), "footnoteRef" | "endnoteRef"))
        {
            self.after_marker = true;
            return;
        }
        let format = self.styles.run_format(run);
        for child in run.elements() {
            match child.name.as_str() {
                "t" => self.push(&child.text(), &format),
                "tab" => self.push("\t", &format),
                "br" | "cr" => self.push(" ", &format),
                "noBreakHyphen" => self.push("\u{2011}", &format),
                "drawing" | "pict" | "object" | "delText" => self.lossy = true,
                _ => {}
            }
        }
    }

    /// The runs inside a link or field, then a link over what they added.
    fn linked(&mut self, container: &XmlNode, url: Option<String>) {
        let start = self.body.text.len();
        for run in container.children_named("r") {
            self.run(run);
        }
        if let Some(url) = url.filter(|url| !url.trim().is_empty()) {
            let title = container.attr("tooltip").unwrap_or_default();
            self.body.link_from(start, url, title);
        }
    }

    fn paragraph(&mut self, paragraph: &XmlNode) {
        for child in paragraph.elements() {
            match child.name.as_str() {
                "r" => self.run(child),
                "hyperlink" => self.linked(child, link_url(child, self.hyperlinks)),
                "fldSimple" => {
                    let url = hyperlink_instruction(child.attr("instr").unwrap_or_default());
                    self.lossy |= url.is_none();
                    self.linked(child, url);
                }
                "smartTag" | "ins" | "customXml" => {
                    self.lossy = true;
                    self.linked(child, None);
                }
                "del" => self.lossy = true,
                _ => {}
            }
        }
    }

    /// The text of anything the model cannot hold structurally, kept as plain text.
    fn plain_text(&mut self, node: &XmlNode) {
        for child in node.elements() {
            if child.name == "t" {
                self.push(&child.text(), &CharFormat::default());
            } else {
                self.plain_text(child);
            }
        }
    }
}

/// The address a `HYPERLINK` field instruction points at: `HYPERLINK "url"`, or
/// `HYPERLINK \l "bookmark"` for a place in the document (stored as `#bookmark`).
fn hyperlink_instruction(instruction: &str) -> Option<String> {
    let rest = instruction.trim().strip_prefix("HYPERLINK")?;
    let quoted = rest.split('"').nth(1).filter(|quoted| !quoted.is_empty())?;
    let hash = if rest.contains("\\l") { "#" } else { "" };
    Some(format!("{hash}{quoted}"))
}

/// A note body with its formatting and links, and whether anything beyond that was dropped
/// (several paragraphs, tables, pictures, tracked changes).
fn read_note_body(
    note: &XmlNode,
    styles: &Styles,
    hyperlinks: &HashMap<String, String>,
) -> (RichText, bool) {
    let mut reader = NoteReader {
        styles,
        hyperlinks,
        body: RichText::default(),
        lossy: false,
        after_marker: false,
    };
    let mut paragraphs = 0usize;
    for child in note.elements() {
        match child.name.as_str() {
            "p" => {
                paragraphs += 1;
                if paragraphs > 1 {
                    reader.lossy = true;
                    if !reader.body.text.is_empty() && !reader.body.text.ends_with(' ') {
                        reader.push(" ", &CharFormat::default());
                    }
                }
                reader.paragraph(child);
            }
            "tbl" | "sdt" => {
                reader.lossy = true;
                reader.plain_text(child);
            }
            _ => {}
        }
    }
    (reader.body, reader.lossy)
}

// ------------------------------------------------------------------ pictures and fields

/// What reading pictures, links and cross-references needs from the package.
struct Images<'a> {
    package: &'a Package,
    /// Image relationship ids of `document.xml` and the parts they point at.
    parts: HashMap<String, String>,
    decoded: HashMap<String, Arc<Media>>,
    /// Lower-case names of the bookmarks `REF` and `PAGEREF` fields point at. Such a bookmark
    /// is kept even when Word hides it (`_Ref...`), or the reference would lose its target.
    ref_targets: HashSet<String>,
    /// External hyperlink relationship ids and their addresses.
    hyperlinks: HashMap<String, String>,
}

impl<'a> Images<'a> {
    fn new(package: &'a Package, document_xml: &str) -> Self {
        let mut parts = HashMap::new();
        let mut hyperlinks = HashMap::new();
        for relationship in package::document_relationships(package) {
            if relationship.kind.ends_with("/hyperlink") {
                hyperlinks.insert(relationship.id, relationship.target);
            } else if relationship.kind.ends_with("/image")
                && let Some(part) = relationship.part
            {
                parts.insert(relationship.id, part);
            }
        }
        Self {
            package,
            parts,
            decoded: HashMap::new(),
            ref_targets: collect_ref_targets(document_xml),
            hyperlinks,
        }
    }

    /// The image behind a relationship id, and the name of its part.
    fn media(&mut self, rel_id: &str) -> Result<(Arc<Media>, String), DocxError> {
        let missing = || unsupported("a picture whose image part is missing");
        let part = self.parts.get(rel_id).ok_or_else(missing)?;
        if let Some(media) = self.decoded.get(part) {
            return Ok((Arc::clone(media), part.clone()));
        }
        let bytes = self.package.get(part).ok_or_else(missing)?;
        let media = media_from_bytes(bytes.to_vec())
            .map_err(|_| unsupported("a picture in an image format Libertum cannot read"))?;
        self.decoded.insert(part.clone(), Arc::clone(&media));
        Ok((media, part.clone()))
    }
}

/// Splits an instruction into words. Double quotes group a word that has spaces.
fn instruction_words(instruction: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    let mut started = false;
    for character in instruction.chars() {
        match character {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            c if c.is_whitespace() && !quoted => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            c => {
                word.push(c);
                started = true;
            }
        }
    }
    if started {
        words.push(word);
    }
    words
}

/// The bookmark and kind of a cross-reference field: `REF name` or `PAGEREF name`, with only the
/// `\h` (hyperlink) and `\*` (result format) switches. Other switches change what the field shows
/// (paragraph numbers, relative position), which a cross-reference of the model cannot say, so
/// they stay refused, like any other field (`None`).
fn parse_instruction(instruction: &str) -> Option<(String, CrossRefKind)> {
    let mut words = instruction_words(instruction).into_iter();
    let kind = match words.next()?.to_ascii_uppercase().as_str() {
        "REF" => CrossRefKind::Text,
        "PAGEREF" => CrossRefKind::Page,
        _ => return None,
    };
    let mut target: Option<String> = None;
    while let Some(word) = words.next() {
        if let Some(switch) = word.strip_prefix('\\') {
            match switch.to_ascii_lowercase().as_str() {
                "h" => {}
                "*" => {
                    words.next();
                }
                _ => return None,
            }
        } else if target.replace(word).is_some() {
            return None;
        }
    }
    let target = target.filter(|target| !target.is_empty())?;
    Some((target, kind))
}

/// The bookmark names the document's `REF` and `PAGEREF` fields point at, found with one pass
/// over `document.xml` before the body is read.
fn collect_ref_targets(xml_text: &str) -> HashSet<String> {
    let mut targets = HashSet::new();
    let mut note = |instruction: &str| {
        if let Some((target, _)) = parse_instruction(instruction) {
            targets.insert(target.to_lowercase());
        }
    };
    let mut reader = Reader::from_str(xml_text);
    let mut instruction = String::new();
    let mut in_instruction = false;
    while let Ok(event) = reader.read_event() {
        match event {
            Event::Start(start) | Event::Empty(start) => match start.local_name().as_ref() {
                "instrText" => in_instruction = true,
                "fldSimple" => {
                    for attribute in start.attributes().flatten() {
                        if attribute.key.local_name().as_ref() == "instr"
                            && let Ok(value) =
                                attribute.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                        {
                            note(&value);
                        }
                    }
                }
                "fldChar" if !instruction.is_empty() => {
                    note(&instruction);
                    instruction.clear();
                }
                _ => {}
            },
            Event::End(end) if end.local_name().as_ref() == "instrText" => in_instruction = false,
            Event::Text(text) if in_instruction => {
                let raw = text.into_inner();
                if let Ok(value) = quick_xml::escape::unescape(&raw) {
                    instruction.push_str(&value);
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    targets
}

/// Reads an inline picture. Floating drawings, shapes, charts, cropped or rotated pictures
/// and linked images are refused: saving would lose what they show.
fn read_drawing(drawing: &XmlNode, images: &mut Images<'_>) -> Result<InlineImage, DocxError> {
    if drawing.child("anchor").is_some() {
        return Err(unsupported("a floating picture or drawing"));
    }
    let inline = drawing
        .child("inline")
        .ok_or_else(|| unsupported("a picture or drawing"))?;
    let pic = inline
        .path(&["graphic", "graphicData", "pic"])
        .ok_or_else(|| unsupported("a drawing that is not a picture"))?;
    let blip_fill = pic.props("blipFill");
    let embed = blip_fill
        .child("blip")
        .ok_or_else(|| unsupported("a picture without an image"))?
        .attr("embed")
        .filter(|id| !id.is_empty())
        .ok_or_else(|| unsupported("a linked picture"))?;
    let is_set = |node: &XmlNode, name| node.attr_f32(name).is_some_and(|value| value != 0.0);
    let crop = blip_fill.props("srcRect");
    if ["l", "t", "r", "b"].iter().any(|side| is_set(crop, side)) {
        return Err(unsupported("a cropped picture"));
    }
    if is_set(pic.props("spPr").props("xfrm"), "rot") {
        return Err(unsupported("a rotated picture"));
    }
    let (media, part) = images.media(embed)?;

    let (natural_width, natural_height) = media.natural_size_pt();
    let extent = inline.props("extent");
    let size = |name: &str, natural: f32| {
        extent
            .attr_f32(name)
            .filter(|emu| *emu > 0.0)
            .map_or(natural, |emu| emu / 12_700.0)
    };
    // The picture's own name (Word puts the file name there) wins, even when empty; then the
    // drawing's name unless it is Word's generic "Picture 1"; then the part's file name.
    let generic = |name: &str| {
        let lower = name.to_ascii_lowercase();
        ["picture ", "image ", "graphic "].iter().any(|prefix| {
            lower
                .strip_prefix(prefix)
                .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
        })
    };
    let doc_pr = inline.props("docPr");
    let name = pic
        .path(&["nvPicPr", "cNvPr"])
        .and_then(|properties| properties.attr("name"))
        .or_else(|| {
            doc_pr
                .attr("name")
                .filter(|name| !name.is_empty() && !generic(name))
        })
        .unwrap_or_else(|| part.rsplit('/').next().unwrap_or_default());
    let mut image = InlineImage {
        offset: 0,
        width_pt: size("cx", natural_width),
        height_pt: size("cy", natural_height),
        media,
        alt: doc_pr.attr("descr").unwrap_or_default().to_owned(),
        name: name.to_owned(),
    };
    image.clamp_size();
    Ok(image)
}

// ------------------------------------------------------------------ the body

/// The body as read so far, and what its paragraphs and tables refer to.
struct BodyReader<'a> {
    styles: &'a Styles,
    numbering: Numbering,
    notes: Notes,
    images: Images<'a>,
    warnings: Vec<String>,
    next_id: u64,
    blocks: Vec<Block>,
    sections: Vec<Section>,
    extras: Extras,
    /// The last paragraph ended a section, so the next one opens a section.
    opens_section: bool,
    /// While Libertum is replacing a table of contents that was written as a bare field, the
    /// entries between the field's start and its end are skipped. This counts the open fields.
    open_toc_fields: i32,
}

impl BodyReader<'_> {
    fn read(&mut self, xml_text: &str) -> Result<(), DocxError> {
        let mut reader = Reader::from_str(xml_text);
        let mut in_body = false;
        let mut body_sect: Option<XmlNode> = None;
        // The page colour (`w:background w:color`, a sibling before `w:body`).
        let mut page_colour: Option<[u8; 4]> = None;
        loop {
            let event = reader.read_event();
            match event.map_err(|error| xml::xml_error(DOCUMENT_PART, error))? {
                Event::Start(start) | Event::Empty(start)
                    if !in_body && start.local_name().as_ref() == "background" =>
                {
                    page_colour = background_colour(&start);
                }
                Event::Start(start) if start.local_name().as_ref() == "body" => in_body = true,
                Event::End(end) if end.local_name().as_ref() == "body" => in_body = false,
                Event::Start(start) if in_body => {
                    let name = start.local_name();
                    if matches!(name.as_ref(), "customXml" | "altChunk") {
                        return Err(unsupported(&format!("a {} block", name.as_ref())));
                    }
                    let node = xml::read_node(&mut reader, &start, DOCUMENT_PART)?;
                    match node.name.as_str() {
                        "p" => self.body_paragraph(&node)?,
                        "tbl" => {
                            let table = self.table(&node)?;
                            self.blocks.push(Block::Table(table));
                        }
                        "sectPr" => body_sect = Some(node),
                        "sdt" => self.contents_control(&node)?,
                        _ => {}
                    }
                }
                Event::Empty(start) if in_body => {
                    let name = start.local_name();
                    if matches!(name.as_ref(), "tbl" | "drawing" | "pict" | "object") {
                        return Err(unsupported(&format!("<{}>", name.as_ref())));
                    }
                }
                Event::Eof => break,
                _ => {}
            }
        }

        // The final section is the body-level `w:sectPr` (Word always writes one).
        if body_sect.is_some() || self.sections.is_empty() {
            self.add_section(&body_sect.unwrap_or_default());
        }
        // DOCX keeps one page colour for the whole document; the model keeps it per section.
        for section in &mut self.sections {
            section.page_colour = page_colour;
        }
        Ok(())
    }

    fn new_id(&mut self) -> BlockId {
        let id = BlockId(self.next_id);
        self.next_id += 1;
        id
    }

    fn add_paragraph(&mut self, mut paragraph: Paragraph) {
        if std::mem::take(&mut self.opens_section) {
            paragraph.props.section_start = true;
        }
        // Word marks a heading by its style: the style carries the outline level and the
        // paragraph only names the style. The model keeps the level on the paragraph (the
        // editor copies it there when a style is applied), and the table of contents and the
        // Headers pane read it from there, so a Word heading needs it filled in.
        if paragraph.props.outline_level.is_none() {
            paragraph.props.outline_level = self.styles.sheet.outline_level(paragraph.props.style);
        }
        self.blocks.push(Block::Paragraph(paragraph));
    }

    fn add_section(&mut self, sect: &XmlNode) {
        let (section, extra) = parse_section(sect, &mut self.warnings);
        self.sections.push(section);
        self.extras.push(extra);
    }

    fn body_paragraph(&mut self, node: &XmlNode) -> Result<(), DocxError> {
        let marks = toc::field_marks(node);
        let opened = marks.begins - marks.ends;
        if self.open_toc_fields > 0 {
            // An entry of the table of contents being rebuilt.
            self.open_toc_fields = (self.open_toc_fields + opened).max(0);
            return Ok(());
        }
        let instruction = marks.first_instruction.as_deref();
        if instruction.is_some_and(toc::is_supported_toc) {
            // A table of contents written as a bare field, with no content control around it
            // and so no title of its own.
            // An ordinary paragraph right above it ("Contents") is the title. A heading above
            // it is not: the table of contents would leave it out, so an empty title goes in
            // between.
            let titled = matches!(
                self.blocks.last(),
                Some(Block::Paragraph(above)) if above.props.outline_level.is_none()
            );
            if !titled {
                let title = toc::empty_title(self.new_id());
                self.add_paragraph(title);
            }
            let marker = toc::marker(self.new_id());
            self.add_paragraph(marker);
            self.warnings.push(TOC_REBUILT_WARNING.to_owned());
            self.open_toc_fields = opened.max(0);
            return Ok(());
        }
        for paragraph in self.paragraph(node)? {
            self.add_paragraph(paragraph);
        }
        if let Some(sect) = node.path(&["pPr", "sectPr"]) {
            self.add_section(sect);
            self.opens_section = true;
        }
        Ok(())
    }

    /// Reads a content control, which must hold a table of contents.
    fn contents_control(&mut self, node: &XmlNode) -> Result<(), DocxError> {
        if !toc::is_toc_control(node) {
            return Err(unsupported("a content control"));
        }
        let (title, supported) = toc::split_control(node);
        if !supported {
            return Err(unsupported(
                "a table of contents built from something other than headings",
            ));
        }
        // The control's first paragraph is its title; the entries are rebuilt.
        let title = match title {
            Some(title) => self.paragraph(title)?,
            None => vec![toc::empty_title(self.new_id())],
        };
        for paragraph in title {
            self.add_paragraph(paragraph);
        }
        let marker = toc::marker(self.new_id());
        self.add_paragraph(marker);
        if !toc::is_ours(node) {
            self.warnings.push(TOC_REBUILT_WARNING.to_owned());
        }
        Ok(())
    }

    /// Parses a `w:tbl` into a table block, allocating ids for the table and its cell
    /// paragraphs. Nested tables are refused (the model does not nest them).
    fn table(&mut self, node: &XmlNode) -> Result<Table, DocxError> {
        let tblpr = node.props("tblPr");
        let mut rows = Vec::new();
        for row in node.children_named("tr") {
            let mut cells = Vec::new();
            for cell in row.children_named("tc") {
                cells.push(self.cell(cell)?);
            }
            if cells.is_empty() {
                continue;
            }
            let trpr = row.props("trPr");
            rows.push(TableRow {
                cells,
                min_height_pt: trpr.props("trHeight").pt("val").unwrap_or(0.0),
                // Word's default is a row that may break across pages.
                keep_together: trpr.switch("cantSplit") == Some(true),
            });
        }
        if rows.is_empty() {
            return Err(unsupported("an empty table"));
        }
        let header_rows = node
            .children_named("tr")
            .take_while(|row| row.path(&["trPr", "tblHeader"]).is_some())
            .count()
            .min(usize::from(u8::MAX)) as u8;

        let mut widths: Vec<f32> = node
            .props("tblGrid")
            .children_named("gridCol")
            .filter_map(|col| col.pt("w"))
            .map(|width| width.max(MIN_TABLE_COLUMN_PT))
            .collect();
        let columns = rows.iter().map(TableRow::span).max().unwrap_or(1).max(1);
        if widths.len() < columns {
            let total = tblpr.props("tblW").pt("w");
            let total = total.unwrap_or(72.0 * columns as f32);
            widths.resize(columns, (total / columns as f32).max(MIN_TABLE_COLUMN_PT));
        }

        let style = tblpr.val("tblStyle").and_then(|id| {
            let style = self.styles.table_styles.get(id);
            if style.is_none() && id != "TableNormal" {
                self.warnings.push(format!(
                    "table style {id:?} has no definition and was dropped"
                ));
            }
            style.cloned()
        });
        let mut table = Table {
            style,
            id: self.new_id(),
            widths_pt: widths,
            rows,
            header_rows,
            borders: parse_table_borders(tblpr),
        };
        table.normalise();
        Ok(table)
    }

    fn cell(&mut self, cell: &XmlNode) -> Result<TableCell, DocxError> {
        let mut paragraphs = Vec::new();
        for child in cell.elements() {
            match child.name.as_str() {
                "p" => paragraphs.append(&mut self.paragraph(child)?),
                "tbl" => return Err(unsupported("a nested table")),
                _ => {}
            }
        }
        if paragraphs.is_empty() {
            paragraphs.push(Paragraph::new(self.new_id(), ""));
        }
        let tcpr = cell.props("tcPr");
        Ok(TableCell {
            col_span: tcpr
                .props("gridSpan")
                .attr_u32("val")
                .map_or(1, |span| span.clamp(1, 63) as u8),
            // A vMerge continuation cell is covered by the cell above; "restart" starts a new
            // merge and is an ordinary cell for the model.
            merged_into_above: tcpr
                .child("vMerge")
                .is_some_and(|merge| merge.attr("val") != Some("restart")),
            paragraphs,
            fill: tcpr.props("shd").attr("fill").and_then(parse_hex_colour),
        })
    }

    /// Reads a `w:p`. A page break inside it splits it, so it can give several paragraphs.
    fn paragraph(&mut self, node: &XmlNode) -> Result<Vec<Paragraph>, DocxError> {
        let props = parse_props(node.props("pPr"), self.styles, &self.numbering);
        let mut pieces = Pieces::default();
        pieces.current.starts_page = props.page_break_before;
        for child in node.elements() {
            match child.name.as_str() {
                "r" => self.run(child, &mut pieces)?,
                "bookmarkStart" => {
                    let name = child.attr("name").unwrap_or_default();
                    // Word's hidden bookmarks start with an underscore (`_GoBack`, `_Toc...`);
                    // keep one only when a cross-reference points at it.
                    // The `_Toc` ones are the table of contents' own links to its headings,
                    // which Libertum rebuilds, so they are never kept.
                    let wanted = !name.starts_with('_')
                        || (self.images.ref_targets.contains(&name.to_lowercase())
                            && !is_toc_bookmark(name));
                    if !name.is_empty() && wanted {
                        let piece = &mut pieces.current;
                        piece.bookmarks.push(Bookmark {
                            name: name.to_owned(),
                            offset: piece.body.text.len(),
                        });
                    }
                }
                "hyperlink" => {
                    let url = link_url(child, &self.images.hyperlinks)
                        .filter(|url| !url.trim().is_empty());
                    let start = pieces.position();
                    self.runs(child, &mut pieces)?;
                    if url.is_none() {
                        self.warnings
                            .push("a hyperlink was flattened to text".to_owned());
                    } else if let Some(url) = url
                        && let Some(range) = pieces.added_since(start)
                    {
                        let title = child.attr("tooltip").unwrap_or_default();
                        pieces.current.body.link_from(range.start, url, title);
                    }
                }
                "smartTag" | "customXml" => {
                    self.runs(child, &mut pieces)?;
                    self.warnings
                        .push("a hyperlink or content control was flattened to text".to_owned());
                }
                "ins" | "del" => return Err(unsupported("tracked changes")),
                "fldSimple" => {
                    let instruction = child.attr("instr").unwrap_or_default();
                    let (target, kind) =
                        parse_instruction(instruction).ok_or_else(|| unsupported("a field"))?;
                    let start = pieces.position();
                    self.runs(child, &mut pieces)?;
                    pieces.add_cross_ref(start, target, kind)?;
                }
                _ => {}
            }
        }
        if !matches!(pieces.field, FieldState::Outside) {
            return Err(unsupported("a field"));
        }
        // A page break at the very end of the paragraph leaves nothing to put on the new page.
        if pieces.done.is_empty() || !pieces.current.is_empty() {
            pieces.done.push(pieces.current);
        }
        let paragraphs = pieces.done.into_iter();
        Ok(paragraphs
            .map(|piece| piece.into_paragraph(self.new_id(), props))
            .collect())
    }

    /// Reads the runs directly inside a link, field or other wrapper.
    fn runs(&mut self, wrapper: &XmlNode, pieces: &mut Pieces) -> Result<(), DocxError> {
        wrapper
            .children_named("r")
            .try_for_each(|run| self.run(run, pieces))
    }

    fn run(&mut self, run: &XmlNode, pieces: &mut Pieces) -> Result<(), DocxError> {
        let format = self.styles.run_format(run);
        for child in run.elements() {
            let name = child.name.as_str();
            // Between `begin` and `separate` the run only carries the instruction.
            if matches!(pieces.field, FieldState::Instruction(_))
                && !matches!(name, "instrText" | "fldChar")
            {
                continue;
            }
            let piece = &mut pieces.current;
            match name {
                "t" => piece.body.push(&child.text(), &format),
                "tab" => piece.body.push("\t", &format),
                "noBreakHyphen" => piece.body.push("\u{2011}", &format),
                "cr" => piece.body.push(" ", &format),
                "br" => {
                    let kind = child.attr("type").unwrap_or_default();
                    if kind.eq_ignore_ascii_case("page") {
                        pieces.break_page();
                    } else {
                        piece.body.push(" ", &format);
                        self.warnings
                            .push("a line break inside a paragraph became a space".to_owned());
                    }
                }
                "drawing" => {
                    let mut image = read_drawing(child, &mut self.images)?;
                    image.offset = piece.body.text.len();
                    piece.images.push(image);
                }
                "ruby" => {
                    // The reading is in `rt`, the text it sits over in `rubyBase`.
                    let reading: String = child
                        .props("rt")
                        .children_named("r")
                        .flat_map(|run| run.children_named("t"))
                        .map(XmlNode::text)
                        .collect();
                    let start = pieces.position();
                    self.runs(child.props("rubyBase"), pieces)?;
                    if let Some(range) = pieces.added_since(start)
                        && !reading.is_empty()
                    {
                        pieces.current.ruby.push(Ruby::new(range, reading));
                    }
                }
                "pict" | "object" => return Err(unsupported("a picture or drawing")),
                "fldChar" => pieces.field_mark(child.attr("fldCharType"))?,
                "instrText" => match &mut pieces.field {
                    FieldState::Instruction(instruction) => instruction.push_str(&child.text()),
                    _ => return Err(unsupported("a field")),
                },
                "delText" => return Err(unsupported("tracked changes")),
                "footnoteReference" | "endnoteReference" => {
                    let kind = if name == "footnoteReference" {
                        NoteKind::Footnote
                    } else {
                        NoteKind::Endnote
                    };
                    let id = child.attr("id").and_then(|id| id.parse().ok());
                    match id.and_then(|id| self.notes.get(&(kind, id))) {
                        Some(body) => piece.notes.push(Note::rich(
                            kind,
                            piece.body.text.len(),
                            body.text.clone(),
                            body.runs.clone(),
                            body.links.clone(),
                        )),
                        None => self.warnings.push(format!(
                            "a {} reference to a missing note was dropped",
                            note_name(kind)
                        )),
                    }
                }
                "commentReference" => return Err(unsupported("comments")),
                _ => {}
            }
        }
        Ok(())
    }
}

/// Parses a section's `w:sectPr` into the model and the XML we must write back unchanged.
fn parse_section(node: &XmlNode, warnings: &mut Vec<String>) -> (Section, SectionExtras) {
    let mut section = Section::default();

    if let Some(size) = node.child("pgSz")
        && let (Some(width), Some(height)) = (size.pt("w"), size.pt("h"))
    {
        let orient = size.attr("orient").unwrap_or_default();
        section.page.orientation = if orient.eq_ignore_ascii_case("landscape") {
            Orientation::Landscape
        } else {
            Orientation::Portrait
        };
        let (best, best_delta) = libertum_formats_common::units::nearest_paper(width, height);
        if best_delta > 8.0 {
            warnings.push(format!(
                "page size {width:.0}x{height:.0} pt is not a standard paper; using {best:?}"
            ));
        }
        section.page.paper = best;
    }

    let page_margins = node.props("pgMar");
    let margins = &mut section.page.margins;
    for (name, distance) in [
        ("top", &mut margins.top),
        ("right", &mut margins.right),
        ("bottom", &mut margins.bottom),
        ("left", &mut margins.left),
        ("header", &mut section.header_distance_pt),
        ("footer", &mut section.footer_distance_pt),
    ] {
        if let Some(points) = page_margins.pt(name) {
            *distance = points;
        }
    }

    let cols = node.props("cols");
    if let Some(count) = cols.attr_u32("num") {
        section.set_columns(count.min(u32::from(libertum_model::MAX_COLUMNS)) as u8);
    }
    if let Some(space) = cols.pt("space") {
        section.set_column_gutter(space);
    }

    section.first_page_number = node.props("pgNumType").attr_u32("start");
    let title_page = node.child("titlePg").is_some();
    section.headers.different_first = title_page;
    section.footers.different_first = title_page;
    // Vertical text, right to left (`tbRl`; `tbRlV` is the same flow with Latin kept upright).
    // `btLr` and `tbLrV` turn the page another way and are not modelled.
    section.vertical = matches!(node.val("textDirection"), Some("tbRl" | "tbRlV"));

    // Raw elements we do not model yet: keep them so a save does not drop header/footer
    // references, grid settings or page-number formats.
    let kept = |child: &&XmlNode| {
        matches!(
            child.name.as_str(),
            "headerReference" | "footerReference" | "pgNumType" | "titlePg" | "docGrid"
        )
    };
    (section, node.elements().filter(kept).cloned().collect())
}

// ------------------------------------------------------------------ paragraphs

/// Part of a paragraph: all of it, or what lies between two page breaks inside it.
#[derive(Default)]
struct Piece {
    body: RichText,
    notes: Vec<Note>,
    bookmarks: Vec<Bookmark>,
    images: Vec<InlineImage>,
    cross_refs: Vec<CrossRef>,
    ruby: Vec<Ruby>,
    starts_page: bool,
}

impl Piece {
    fn is_empty(&self) -> bool {
        self.body.text.is_empty()
            && self.notes.is_empty()
            && self.bookmarks.is_empty()
            && self.images.is_empty()
    }

    fn into_paragraph(self, id: BlockId, props: ParaProps) -> Paragraph {
        let mut paragraph =
            Paragraph::with_runs(id, self.body.text, self.body.runs).with_props(ParaProps {
                page_break_before: self.starts_page,
                ..props
            });
        if !self.notes.is_empty() {
            paragraph.set_notes(self.notes);
        }
        if !self.bookmarks.is_empty() {
            paragraph.set_bookmarks(self.bookmarks);
        }
        if !self.images.is_empty() {
            paragraph.set_images(self.images);
        }
        if !self.cross_refs.is_empty() {
            paragraph.set_cross_refs(self.cross_refs);
        }
        if !self.ruby.is_empty() {
            paragraph.set_ruby(self.ruby);
        }
        if !self.body.links.is_empty() {
            paragraph.set_links(self.body.links);
        }
        paragraph
    }
}

/// A place in a paragraph being read: how many pieces came before, and the offset in this one.
type Position = (usize, usize);

/// Where a paragraph's complex-field state machine is.
#[derive(Default)]
enum FieldState {
    #[default]
    Outside,
    /// Between `begin` and `separate`: collecting the instruction.
    Instruction(String),
    /// Between `separate` and `end`: the runs are the cross-reference's cached result.
    Result {
        target: String,
        kind: CrossRefKind,
        start: Position,
    },
}

/// A paragraph being read. A page break inside it ends the current piece and starts another.
#[derive(Default)]
struct Pieces {
    done: Vec<Piece>,
    current: Piece,
    field: FieldState,
}

impl Pieces {
    fn break_page(&mut self) {
        let next = Piece {
            starts_page: true,
            ..Piece::default()
        };
        self.done.push(std::mem::replace(&mut self.current, next));
    }

    fn position(&self) -> Position {
        (self.done.len(), self.current.body.text.len())
    }

    /// The text added since `start`. `None` when there is none or a page break came between.
    fn added_since(&self, (piece, start): Position) -> Option<Range<usize>> {
        let range = start..self.current.body.text.len();
        (piece == self.done.len() && !range.is_empty()).then_some(range)
    }

    /// Adds the cross-reference whose result is the text since `start`. A result that is empty
    /// or that crosses a page break cannot be one text range.
    fn add_cross_ref(
        &mut self,
        start: Position,
        target: String,
        kind: CrossRefKind,
    ) -> Result<(), DocxError> {
        if start.0 != self.done.len() {
            return Err(unsupported("a cross-reference that spans a page break"));
        }
        let range = self
            .added_since(start)
            .ok_or_else(|| unsupported("a cross-reference with no result text"))?;
        self.current.cross_refs.push(CrossRef {
            range,
            target,
            kind,
        });
        Ok(())
    }

    /// Moves the field on at a `w:fldChar`.
    fn field_mark(&mut self, mark: Option<&str>) -> Result<(), DocxError> {
        match (mark, std::mem::take(&mut self.field)) {
            (Some("begin"), FieldState::Outside) => {
                self.field = FieldState::Instruction(String::new());
            }
            (Some("separate"), FieldState::Instruction(instruction)) => {
                let (target, kind) =
                    parse_instruction(&instruction).ok_or_else(|| unsupported("a field"))?;
                let start = self.position();
                self.field = FieldState::Result {
                    target,
                    kind,
                    start,
                };
            }
            (
                Some("end"),
                FieldState::Result {
                    target,
                    kind,
                    start,
                },
            ) => self.add_cross_ref(start, target, kind)?,
            _ => return Err(unsupported("a field")),
        }
        Ok(())
    }
}

// ------------------------------------------------------------------ formatting

fn parse_char_format(rpr: &XmlNode) -> CharFormat {
    let fonts = rpr.props("rFonts");
    let family = fonts.attr("ascii").or_else(|| fonts.attr("hAnsi"));
    CharFormat {
        family: family.map(Arc::from),
        size_pt: rpr.props("sz").attr_f32("val").map(|size| size / 2.0),
        weight: rpr.switch("b").map(|bold| if bold { 700 } else { 400 }),
        italic: rpr.switch("i"),
        underline: rpr.child("u").map(|underline| {
            underline
                .attr("val")
                .is_none_or(|value| !value.eq_ignore_ascii_case("none"))
        }),
        strikethrough: rpr.switch("strike"),
        colour: rpr.val("color").and_then(parse_hex_colour),
        highlight: rpr.val("highlight").and_then(highlight_colour).map(Some),
        vertical: rpr.val("vertAlign").and_then(|value| {
            match value.to_ascii_lowercase().as_str() {
                "superscript" => Some(VerticalAlign::Superscript),
                "subscript" => Some(VerticalAlign::Subscript),
                "baseline" => Some(VerticalAlign::Baseline),
                _ => None,
            }
        }),
        letter_spacing_pt: rpr.props("spacing").pt("val"),
        ligatures: rpr.val("ligatures").and_then(|value| {
            match value.to_ascii_lowercase().as_str() {
                "none" => Some(Ligatures::None),
                "standard" => Some(Ligatures::Standard),
                "all" | "contextual" => Some(Ligatures::All),
                _ => None,
            }
        }),
    }
}

fn parse_para_format(ppr: &XmlNode) -> ParaFormat {
    let indent = ppr.props("ind");
    let spacing = ppr.props("spacing");
    ParaFormat {
        align: ppr
            .val("jc")
            .and_then(|value| match value.to_ascii_lowercase().as_str() {
                "center" | "centre" => Some(Align::Centre),
                "right" | "end" => Some(Align::End),
                "both" | "justify" | "distribute" => Some(Align::Justify),
                "left" | "start" => Some(Align::Start),
                _ => None,
            }),
        indent_left_pt: indent.pt("left").or_else(|| indent.pt("start")),
        indent_right_pt: indent.pt("right").or_else(|| indent.pt("end")),
        indent_first_pt: indent
            .pt("firstLine")
            .or_else(|| indent.pt("hanging").map(|hanging| -hanging)),
        space_before_pt: spacing.pt("before"),
        space_after_pt: spacing.pt("after"),
        line_spacing: spacing
            .attr_f32("line")
            .map(|line| match spacing.attr("lineRule") {
                Some("exact") => LineSpacing::Exactly(line / 20.0),
                Some("atLeast") => LineSpacing::AtLeast(line / 20.0),
                _ => LineSpacing::Multiple((line / 240.0).max(0.1)),
            }),
        keep_together: ppr.switch("keepLines"),
        keep_with_next: ppr.switch("keepNext"),
        widow_control: ppr.switch("widowControl"),
        hyphenate: ppr.switch("suppressAutoHyphens").map(|off| !off),
        borders: ppr.child("pBdr").map(parse_borders),
        tab_stops: ppr.child("tabs").map(parse_tab_stops),
    }
}

/// The side `name` of a set of borders, when it has a visible line.
fn visible_side<'a>(borders: &'a XmlNode, name: &str) -> Option<&'a XmlNode> {
    let side = borders.child(name)?;
    (!matches!(side.attr("val"), Some("nil" | "none"))).then_some(side)
}

fn parse_borders(node: &XmlNode) -> Borders {
    let mut borders = Borders::none();
    for (name, side) in [
        ("top", &mut borders.sides.top),
        ("left", &mut borders.sides.left),
        ("bottom", &mut borders.sides.bottom),
        ("right", &mut borders.sides.right),
    ] {
        let Some(line) = visible_side(node, name) else {
            continue;
        };
        *side = true;
        // `w:sz` is in eighths of a point; Word draws nothing thinner than a quarter point.
        let width = line.attr_f32("sz").map_or(0.0, |size| size / 8.0);
        borders.width_pt = borders.width_pt.max(width).max(0.25);
        if let Some(colour) = line.attr("color").and_then(parse_hex_colour) {
            borders.colour = colour;
        }
        if let Some(space) = line.pt("space") {
            borders.space_pt = space;
        }
    }
    borders
}

/// Table borders from `w:tblPr/w:tblBorders`. Word's default when the element is absent.
fn parse_table_borders(tblpr: &XmlNode) -> TableBorders {
    let Some(borders) = tblpr.child("tblBorders") else {
        return TableBorders::default();
    };
    let visible = |names: &[&str]| -> Vec<&XmlNode> {
        names
            .iter()
            .filter_map(|name| visible_side(borders, name))
            .collect()
    };
    let outer = visible(&["top", "left", "bottom", "right"]);
    let inner = visible(&["insideH", "insideV"]);
    if outer.is_empty() && inner.is_empty() {
        return TableBorders::none();
    }
    let lines = || outer.iter().chain(&inner);
    TableBorders {
        // `w:sz` is in eighths of a point.
        width_pt: lines()
            .filter_map(|line| line.attr_f32("sz"))
            .fold(0.0, |width, size| width.max(size / 8.0)),
        colour: lines()
            .find_map(|line| line.attr("color").and_then(parse_hex_colour))
            .unwrap_or([0, 0, 0, 255]),
        outer: !outer.is_empty(),
        inner: !inner.is_empty(),
    }
}

fn parse_tab_stops(tabs: &XmlNode) -> TabStops {
    let mut stops = TabStops::new();
    for tab in tabs.children_named("tab") {
        let Some(position_pt) = tab.pt("pos") else {
            continue;
        };
        let kind = tab.attr("val").unwrap_or_default().to_ascii_lowercase();
        let kind = match kind.as_str() {
            "center" | "centre" => TabStopKind::Centre,
            "right" | "end" => TabStopKind::Right,
            "decimal" => TabStopKind::Decimal,
            _ => TabStopKind::Left,
        };
        stops.push(TabStop { position_pt, kind });
    }
    stops
}

/// The model's outline level (1 is a chapter) of a `w:outlineLvl`, which counts from 0.
fn outline_level(node: &XmlNode) -> Option<u8> {
    let level = node.attr_u32("val")?;
    Some(level.min(8) as u8 + 1)
}

fn parse_props(ppr: &XmlNode, styles: &Styles, numbering: &Numbering) -> ParaProps {
    let style = ppr.val("pStyle").and_then(|style| styles.ids.get(style));
    let mut props = ParaProps {
        style: style.copied().unwrap_or_default(),
        format: parse_para_format(ppr),
        page_break_before: ppr.switch("pageBreakBefore") == Some(true),
        outline_level: ppr.child("outlineLvl").and_then(outline_level),
        ..ParaProps::default()
    };
    if let Some(list) = ppr.child("numPr")
        && let Some((style, group)) = numbering.get(list.val("numId").unwrap_or_default())
    {
        let level = list.val("ilvl").and_then(|level| level.parse().ok());
        props.list = Some(ListItem {
            style: *style,
            level: level.unwrap_or(0).min(MAX_LIST_LEVEL),
            group: *group,
        });
        // The model derives a list item's indents from its level.
        props.format.indent_left_pt = None;
        props.format.indent_first_pt = None;
    }
    props
}

/// The colour of a `w:background` element (`w:color`, six hex digits, "auto" is none).
fn background_colour(start: &quick_xml::events::BytesStart<'_>) -> Option<[u8; 4]> {
    start
        .attributes()
        .flatten()
        .find(|attribute| attribute.key.local_name().as_ref() == "color")
        .and_then(|attribute| parse_hex_colour(&attribute.value))
}

/// Six hex digits. "auto" is no colour, and neither is the `#RRGGBB` form of the other formats.
fn parse_hex_colour(value: &str) -> Option<[u8; 4]> {
    if value.trim_start().starts_with('#') {
        return None;
    }
    libertum_formats_common::colour::parse(value)
}

fn highlight_colour(name: &str) -> Option<[u8; 4]> {
    let name = match name.to_ascii_lowercase().as_str() {
        "gray" | "grey" => "darkGray",
        "lightgrey" => "lightGray",
        // Word's own name for the darker grey is not recognised yet.
        "darkgray" => return None,
        _ => name,
    };
    let (_, [r, g, b]) = HIGHLIGHTS
        .iter()
        .find(|(known, _)| known.eq_ignore_ascii_case(name))?;
    Some([*r, *g, *b, 255])
}
