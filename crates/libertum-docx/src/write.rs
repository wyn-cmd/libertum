//! Writing the model back as a DOCX package (PLAN §6.2).
//!
//! Every package part the importer kept stays in the package. This module overwrites only
//! `word/document.xml`, `word/styles.xml`, `word/numbering.xml` and the footnotes/endnotes
//! parts, and makes sure the package content types and relationships mention them. A new
//! document gets a complete minimal package (content types, relationships, core/app
//! properties).

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use libertum_formats_common::toc::LIBERTUM_TOC_TAG;
use libertum_model::{
    Align, Block, BlockId, CharFormat, CrossRefKind, Document, InlineImage, LineSpacing, Link,
    ListStyle, Media, Note, NoteKind, Orientation, PageSetup, ParaFormat, Paragraph, Run, Section,
    StyleId, TabStopKind, Table, TableStyle, VerticalAlign,
};

use crate::names::{BUILTIN_STYLES, HIGHLIGHTS, note_name};
use crate::package::{self, DOCUMENT_RELS, Package};
use crate::xml::{XmlNode, escape_attr, escape_text};
use crate::{Extras, SectionExtras};

pub(crate) const XML_DECL: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";
pub(crate) const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
/// The namespace of `r:id`, and what every relationship type starts with.
pub(crate) const R_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const REL_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const WP_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing";
const A_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const PIC_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/picture";
const CT_NS: &str = "http://schemas.openxmlformats.org/package/2006/content-types";
/// Part-name prefix for the picture parts Libertum writes. They are named by content hash, and
/// every save replaces the ones a previous save wrote.
const MEDIA_PREFIX: &str = "word/media/lbt-";
/// Relationship ids Libertum gives its picture relationships.
const IMAGE_REL_PREFIX: &str = "rIdImg";
const LINK_REL_PREFIX: &str = "rIdLnk";
const EMU_PER_POINT: f32 = 12_700.0;

const DOCUMENT: &str = "word/document.xml";
const STYLES: &str = "word/styles.xml";
const NUMBERING: &str = "word/numbering.xml";
const CORE: &str = "docProps/core.xml";
const APP: &str = "docProps/app.xml";
const PACKAGE_RELS: &str = "_rels/.rels";
const CT_CORE: &str = "application/vnd.openxmlformats-package.core-properties+xml";
const CT_APP: &str = "application/vnd.openxmlformats-officedocument.extended-properties+xml";

/// The content type of a WordprocessingML part, such as `styles` or `header`.
pub(crate) fn word_type(kind: &str) -> String {
    format!("application/vnd.openxmlformats-officedocument.wordprocessingml.{kind}+xml")
}

pub(crate) fn build(
    document: &Document,
    extras: &Extras,
    origin: Option<&Package>,
    toc_pages: &HashMap<BlockId, u32>,
) -> Package {
    let note_ids = NoteIds::new(document);
    let footnotes = notes_xml(NoteKind::Footnote, &note_ids.footnotes);
    let endnotes = notes_xml(NoteKind::Endnote, &note_ids.endnotes);
    let table_styles = table_styles(document);
    // Watermarks live in the headers: work out their edits first, since new headers add
    // references to the sections' properties.
    let mut extras = extras.clone();
    // Edited headers and footers first (they become parts the watermark is then added to).
    let mut staged = origin.cloned().unwrap_or_default();
    let mut header_edits = crate::headers::plan(document, &mut extras, origin);
    header_edits.clone().apply(&mut staged);
    crate::watermark::plan(document, &mut extras, &staged, &mut header_edits);
    header_edits.display_background = document.sections.iter().any(|s| s.page_colour.is_some());

    let mut writer = DocumentWriter::new(document, &note_ids, &table_styles, toc_pages);
    writer.document(document, &extras);
    let DocumentWriter {
        out: body,
        media,
        links,
        ..
    } = writer;
    let styles = styles_xml(document, &table_styles);
    let numbering = numbering_xml(document);

    let mut package = match origin {
        Some(origin) => {
            let mut package = origin.clone();
            // Pictures and links written by an earlier save are replaced by the current set.
            // Other producers' relationships stay.
            package.remove_prefix(MEDIA_PREFIX);
            strip_relationships(&mut package, IMAGE_REL_PREFIX);
            strip_relationships(&mut package, LINK_REL_PREFIX);
            package.set_text(DOCUMENT, body);
            package.set_text(STYLES, styles);
            // Keep the part (and its relationship) valid when the last list is removed.
            let empty = || format!("{XML_DECL}<w:numbering xmlns:w=\"{W_NS}\"/>");
            if let Some(numbering) = numbering.or_else(|| package.contains(NUMBERING).then(empty)) {
                package.set_text(NUMBERING, numbering);
            }
            ensure_notes_part(&mut package, NoteKind::Footnote, footnotes);
            ensure_notes_part(&mut package, NoteKind::Endnote, endnotes);
            ensure_content_type(&mut package, DOCUMENT, &word_type("document.main"));
            ensure_content_type(&mut package, STYLES, &word_type("styles"));
            if package.contains(NUMBERING) {
                ensure_content_type(&mut package, NUMBERING, &word_type("numbering"));
                ensure_relationship(&mut package, "numbering.xml", "numbering");
            }
            ensure_relationship(&mut package, "styles.xml", "styles");
            package
        }
        None => new_package(body, styles, numbering, footnotes, endnotes),
    };
    add_media(&mut package, &media);
    add_links(&mut package, &links);
    header_edits.apply(&mut package);
    let first_section = document.sections.first();
    crate::headers::set_language2(
        &mut package,
        first_section.and_then(|section| section.language2.as_deref()),
    );
    crate::headers::set_ignored_words(&mut package, document.ignored_words());

    for (part, text, content_type) in [
        (CORE, core_properties(), CT_CORE),
        (APP, app_properties(), CT_APP),
    ] {
        if !package.contains(part) {
            package.set_text(part, text);
            ensure_content_type(&mut package, part, content_type);
        }
    }
    if !package.contains(PACKAGE_RELS) {
        package.set_text(PACKAGE_RELS, package_relationships());
    }
    package
}

// ------------------------------------------------------------------ package plumbing

fn new_package(
    document: String,
    styles: String,
    numbering: Option<String>,
    footnotes: Option<String>,
    endnotes: Option<String>,
) -> Package {
    let parts = [
        ("document", "document.main", Some(document)),
        ("styles", "styles", Some(styles)),
        ("numbering", "numbering", numbering),
        ("footnotes", "footnotes", footnotes),
        ("endnotes", "endnotes", endnotes),
    ];
    let mut package = Package::default();
    let mut written = Vec::new();
    for (name, kind, text) in parts {
        if let Some(text) = text {
            package.set_text(&format!("word/{name}.xml"), text);
            written.push((name, kind));
        }
    }
    package.set_text(CORE, core_properties());
    package.set_text(APP, app_properties());
    for (name, kind) in &written {
        ensure_content_type(&mut package, &format!("word/{name}.xml"), &word_type(kind));
    }
    ensure_content_type(&mut package, CORE, CT_CORE);
    ensure_content_type(&mut package, APP, CT_APP);
    package.set_text(PACKAGE_RELS, package_relationships());
    // The document part itself is the target of the package's relationships, not of its own.
    for (name, _) in &written[1..] {
        ensure_relationship(&mut package, &format!("{name}.xml"), name);
    }
    package
}

fn package_relationships() -> String {
    format!(
        "{XML_DECL}<Relationships xmlns=\"{REL_NS}\">\
         <Relationship Id=\"rId1\" Type=\"{R_NS}/officeDocument\" Target=\"word/document.xml\"/>\
         <Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties\" Target=\"docProps/core.xml\"/>\
         <Relationship Id=\"rId3\" Type=\"{R_NS}/extended-properties\" Target=\"docProps/app.xml\"/>\
         </Relationships>"
    )
}

/// Writes a note part when the document has notes, and replaces a stale part with empty
/// separators when the last note was removed, so the relationship stays valid. A package that
/// already points at a non-standard notes part keeps that name.
fn ensure_notes_part(package: &mut Package, kind: NoteKind, notes: Option<String>) {
    let existing = package::notes_part(package, kind);
    let Some(text) = notes.or_else(|| existing.is_some().then(|| notes_part_xml(kind, &[]))) else {
        return;
    };
    let plural = format!("{}s", note_name(kind));
    let part = existing.unwrap_or_else(|| format!("word/{plural}.xml"));
    package.set_text(&part, text);
    let target = part
        .strip_prefix("word/")
        .map_or_else(|| format!("../{part}"), str::to_owned);
    ensure_content_type(package, &part, &word_type(&plural));
    ensure_relationship(package, &target, &plural);
}

const CONTENT_TYPES: &str = "[Content_Types].xml";

/// Adds the content-type override for `part` if the package does not declare it.
pub(crate) fn ensure_content_type(package: &mut Package, part: &str, content_type: &str) {
    let text = package.text(CONTENT_TYPES).unwrap_or_else(|| {
        format!(
            "{XML_DECL}<Types xmlns=\"{CT_NS}\">\
             <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
             <Default Extension=\"xml\" ContentType=\"application/xml\"/></Types>"
        )
    });
    if !text.contains(&format!("PartName=\"/{part}\"")) {
        let insert =
            format!("<Override PartName=\"/{part}\" ContentType=\"{content_type}\"/></Types>");
        package.set_text(CONTENT_TYPES, text.replacen("</Types>", &insert, 1));
    }
}

/// One relationship to a part of the package.
fn relationship_xml(id: &str, kind: &str, target: &str) -> String {
    format!("<Relationship Id=\"{id}\" Type=\"{R_NS}/{kind}\" Target=\"{target}\"/>")
}

/// Adds relationships at the end of those of `document.xml`.
fn append_relationships(package: &mut Package, xml: &str) {
    let text = package
        .text(DOCUMENT_RELS)
        .unwrap_or_else(|| format!("{XML_DECL}<Relationships xmlns=\"{REL_NS}\"></Relationships>"));
    let insert = format!("{xml}</Relationships>");
    package.set_text(DOCUMENT_RELS, text.replacen("</Relationships>", &insert, 1));
}

/// Adds a relationship from `document.xml` to `target` (a part beside it) if there is none.
pub(crate) fn ensure_relationship(package: &mut Package, target: &str, kind: &str) {
    let text = package.text(DOCUMENT_RELS).unwrap_or_default();
    if !text.contains(&format!("Target=\"{target}\"")) {
        let id = next_relationship_id(&text);
        append_relationships(package, &relationship_xml(&id, kind, target));
    }
}

/// Adds the relationship `id` from `document.xml` to a header or footer part, unless the id is
/// taken.
pub(crate) fn add_header_relationship(package: &mut Package, id: &str, part: &str) {
    let taken = package
        .text(DOCUMENT_RELS)
        .is_some_and(|text| text.contains(&format!("Id=\"{id}\"")));
    if !taken {
        let target = part.strip_prefix("word/").unwrap_or(part);
        let kind = header_part_kind(part);
        append_relationships(package, &relationship_xml(id, kind, target));
    }
}

/// Whether a part Libertum named is a `header` or a `footer`, which is also what its content
/// type and relationship type are called.
pub(crate) fn header_part_kind(part: &str) -> &'static str {
    if part.starts_with("word/footer") {
        "footer"
    } else {
        "header"
    }
}

/// A picture part to write, with the relationship id `document.xml` refers to it by.
struct MediaPart {
    part: String,
    rel_id: String,
    media: Arc<Media>,
}

/// A hyperlink target to write as an external relationship.
struct LinkPart {
    rel_id: String,
    url: String,
}

/// Removes the relationships an earlier save wrote with ids that start with `prefix`.
fn strip_relationships(package: &mut Package, prefix: &str) {
    let Some(text) = package.text(DOCUMENT_RELS) else {
        return;
    };
    let marker = format!("Id=\"{prefix}");
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    // Relationship elements are always self-closing.
    while let Some(start) = rest.find("<Relationship ")
        && let Some(length) = rest[start..].find("/>")
    {
        let end = start + length + 2;
        let stripped = rest[start..end].contains(&marker);
        out.push_str(&rest[..if stripped { start } else { end }]);
        rest = &rest[end..];
    }
    out.push_str(rest);
    package.set_text(DOCUMENT_RELS, out);
}

/// Adds the picture parts, their relationships and the `Default` content types.
fn add_media(package: &mut Package, media: &[MediaPart]) {
    for MediaPart {
        part,
        rel_id,
        media,
    } in media
    {
        package.set(part, media.bytes().to_vec());
        let format = media.format();
        ensure_default_content_type(package, format.extension(), format.mime());
        let target = part.strip_prefix("word/").unwrap_or(part);
        append_relationships(package, &relationship_xml(rel_id, "image", target));
    }
}

/// Adds the external relationships the document's hyperlinks refer to.
fn add_links(package: &mut Package, links: &[LinkPart]) {
    if links.is_empty() {
        return;
    }
    let relationships: String = links
        .iter()
        .map(|link| {
            format!(
                "<Relationship Id=\"{}\" Type=\"{R_NS}/hyperlink\" Target=\"{}\" TargetMode=\"External\"/>",
                link.rel_id,
                escape_attr(&link.url)
            )
        })
        .collect();
    append_relationships(package, &relationships);
}

/// Adds `<Default Extension=...>` to the content types if the package has none for it.
fn ensure_default_content_type(package: &mut Package, extension: &str, content_type: &str) {
    let Some(mut text) = package.text(CONTENT_TYPES) else {
        return;
    };
    let declared = text
        .to_ascii_lowercase()
        .contains(&format!("extension=\"{extension}\""));
    if !declared
        && let Some(open) = text.find("<Types")
        && let Some(length) = text[open..].find('>')
    {
        text.insert_str(
            open + length + 1,
            &format!("<Default Extension=\"{extension}\" ContentType=\"{content_type}\"/>"),
        );
        package.set_text(CONTENT_TYPES, text);
    }
}

fn next_relationship_id(rels: &str) -> String {
    let highest = rels
        .split("Id=\"rId")
        .skip(1)
        .filter_map(|rest| {
            let digits = rest
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(rest.len());
            rest[..digits].parse::<u32>().ok()
        })
        .max()
        .unwrap_or(0);
    format!("rId{}", highest + 1)
}

fn core_properties() -> String {
    format!(
        "{XML_DECL}<cp:coreProperties xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" \
         xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\
         <dc:creator>Libertum</dc:creator><cp:lastModifiedBy>Libertum</cp:lastModifiedBy>\
         </cp:coreProperties>"
    )
}

fn app_properties() -> String {
    format!(
        "{XML_DECL}<Properties xmlns=\"http://schemas.openxmlformats.org/officeDocument/2006/extended-properties\">\
         <Application>Libertum</Application></Properties>"
    )
}

// ------------------------------------------------------------------ shared XML shapes

/// A small element with its value in `w:val`.
fn val_xml(name: &str, value: impl std::fmt::Display) -> String {
    format!("<w:{name} w:val=\"{value}\"/>")
}

/// An on/off element: present for on, `w:val="0"` for off.
fn switch_xml(name: &str, on: bool) -> String {
    if on {
        format!("<w:{name}/>")
    } else {
        val_xml(name, 0)
    }
}

/// One line of a paragraph's or table's borders. `w:sz` is in eighths of a point.
fn border_xml(name: &str, width_pt: f32, space: i32, colour: [u8; 4]) -> String {
    let size = (width_pt * 8.0).round().clamp(2.0, 96.0) as u32;
    let colour = fill_hex(colour);
    format!("<w:{name} w:val=\"single\" w:sz=\"{size}\" w:space=\"{space}\" w:color=\"{colour}\"/>")
}

/// A plain background fill.
fn shd_xml(fill: &str) -> String {
    format!("<w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"{fill}\"/>")
}

fn fill_hex([r, g, b, _]: [u8; 4]) -> String {
    format!("{r:02X}{g:02X}{b:02X}")
}

/// Points as twips (twentieths of a point).
fn twips(points: f32) -> i32 {
    (points * 20.0).round() as i32
}

/// Points as twips, for lengths that cannot be negative.
fn size_twips(points: f32) -> u32 {
    (points * 20.0).round() as u32
}

/// Everything of a complex field before its result. [`FIELD_END`] closes it.
fn field_start_xml(instruction: &str) -> String {
    format!(
        "<w:r><w:fldChar w:fldCharType=\"begin\"/></w:r><w:r><w:instrText xml:space=\"preserve\">{}</w:instrText></w:r><w:r><w:fldChar w:fldCharType=\"separate\"/></w:r>",
        escape_text(instruction)
    )
}

const FIELD_END: &str = "<w:r><w:fldChar w:fldCharType=\"end\"/></w:r>";

/// Stretches of `text` that have one format and one link each, in order and with the gaps
/// between runs included. Link text gets the link colour and an underline, so Word shows it as
/// a link too. The reader takes that look off again.
fn stretches<'a>(
    text: &str,
    runs: &[Run],
    links: &'a [Link],
) -> Vec<(Range<usize>, Option<&'a Link>, CharFormat)> {
    let clamp = |range: &Range<usize>| {
        text.floor_char_boundary(range.start)..text.floor_char_boundary(range.end)
    };
    let ranges = runs.iter().map(|run| &run.range);
    let mut cuts = vec![0, text.len()];
    for range in ranges.chain(links.iter().map(|link| &link.range)) {
        let range = clamp(range);
        cuts.extend([range.start, range.end]);
    }
    cuts.sort_unstable();
    cuts.dedup();
    cuts.windows(2)
        .map(|pair| {
            let covers = |range: &Range<usize>| {
                let range = clamp(range);
                range.start <= pair[0] && pair[1] <= range.end
            };
            let link = links.iter().find(|link| covers(&link.range));
            let run = runs.iter().find(|run| covers(&run.range));
            let mut format = run.map(|run| run.format.clone()).unwrap_or_default();
            if link.is_some() {
                format.colour = Some(libertum_model::LINK_COLOUR);
                format.underline = Some(true);
            }
            (pair[0]..pair[1], link, format)
        })
        .collect()
}

// ------------------------------------------------------------------ notes

/// DOCX ids for the notes, plus the notes each part has to carry, in id order from 1. Footnote
/// and endnote ids are separate sequences, as in Word.
#[derive(Default)]
struct NoteIds<'a> {
    ids: HashMap<(BlockId, usize), usize>,
    footnotes: Vec<&'a Note>,
    endnotes: Vec<&'a Note>,
}

impl<'a> NoteIds<'a> {
    fn new(document: &'a Document) -> Self {
        let mut note_ids = Self::default();
        for paragraph in document.paragraphs() {
            for (index, note) in paragraph.notes().iter().enumerate() {
                let notes = match note.kind {
                    NoteKind::Footnote => &mut note_ids.footnotes,
                    NoteKind::Endnote => &mut note_ids.endnotes,
                };
                notes.push(note);
                note_ids.ids.insert((paragraph.id, index), notes.len());
            }
        }
        note_ids
    }
}

fn notes_xml(kind: NoteKind, notes: &[&Note]) -> Option<String> {
    (!notes.is_empty()).then(|| notes_part_xml(kind, notes))
}

/// A note part with Word's separator and continuation-separator entries and one plain-text
/// paragraph per note.
fn notes_part_xml(kind: NoteKind, notes: &[&Note]) -> String {
    let item = note_name(kind);
    let mut out = String::with_capacity(512 + notes.len() * 128);
    out.push_str(XML_DECL);
    out.push_str(&format!("<w:{item}s xmlns:w=\"{W_NS}\">"));
    for (id, element) in [(-1, "separator"), (0, "continuationSeparator")] {
        out.push_str(&format!(
            "<w:{item} w:type=\"{element}\" w:id=\"{id}\"><w:p>\
             <w:pPr><w:spacing w:after=\"0\" w:line=\"240\" w:lineRule=\"auto\"/></w:pPr>\
             <w:r><w:{element}/></w:r></w:p></w:{item}>"
        ));
    }
    for (id, note) in (1..).zip(notes) {
        out.push_str(&format!(
            "<w:{item} w:id=\"{id}\"><w:p>\
             <w:r><w:rPr><w:vertAlign w:val=\"superscript\"/></w:rPr><w:{item}Ref/></w:r>{}\
             </w:p></w:{item}>",
            note_body_xml(note)
        ));
    }
    out.push_str(&format!("</w:{item}s>"));
    out
}

/// A note body: its runs with their formatting, and each link as a `HYPERLINK` field (a note
/// part has no relationships of its own to point a `w:hyperlink` at).
fn note_body_xml(note: &Note) -> String {
    const CLOSE: &str = "</w:fldSimple>";
    let mut out = String::new();
    let mut open: Option<&Link> = None;
    for (range, link, format) in stretches(&note.text, &note.runs, &note.links) {
        if open != link {
            if open.is_some() {
                out.push_str(CLOSE);
            }
            if let Some(link) = link {
                let instruction = match link.bookmark() {
                    Some(name) => format!("HYPERLINK \\l \"{name}\""),
                    None => format!("HYPERLINK \"{}\"", link.url),
                };
                out.push_str(&format!(
                    "<w:fldSimple w:instr=\"{}\">",
                    escape_attr(&instruction)
                ));
            }
            open = link;
        }
        out.push_str(&run_xml(&note.text[range], &format));
    }
    if open.is_some() {
        out.push_str(CLOSE);
    }
    out
}

// ------------------------------------------------------------------ document.xml

/// Something that sits between the characters of a paragraph.
enum Anchor<'a> {
    /// XML that does not depend on what was written before it.
    Xml(String),
    Bookmark(&'a str),
    Image(&'a InlineImage),
    /// The start of a hyperlink.
    Link(&'a Link),
}

/// Writes `document.xml`: the text so far, and the numbers and registries that run through the
/// whole part.
struct DocumentWriter<'a> {
    out: String,
    list_ids: HashMap<(ListStyle, u64), usize>,
    note_ids: &'a NoteIds<'a>,
    table_styles: &'a [TableStyleDef<'a>],
    bookmarks: u32,
    drawings: u32,
    media: Vec<MediaPart>,
    /// External hyperlink targets, one relationship per distinct address.
    links: Vec<LinkPart>,
    /// Lower-case names of bookmarks that a text cross-reference points at. Their bookmark
    /// runs to the end of its paragraph, so Word's own refresh of a `REF` field shows the
    /// paragraph text, as the model says it does.
    text_targets: HashSet<String>,
    /// The headings the table of contents points at: each gets a `_Toc` bookmark.
    toc_targets: HashSet<BlockId>,
    /// Page number of each of those headings, as the layout resolved them.
    toc_pages: &'a HashMap<BlockId, u32>,
    /// Counter for the ids of the content controls that wrap a table of contents.
    controls: u32,
}

impl<'a> DocumentWriter<'a> {
    fn new(
        document: &Document,
        note_ids: &'a NoteIds<'a>,
        table_styles: &'a [TableStyleDef<'a>],
        toc_pages: &'a HashMap<BlockId, u32>,
    ) -> Self {
        Self {
            out: String::with_capacity(document.body().len() * 160),
            list_ids: list_ids(document),
            note_ids,
            table_styles,
            bookmarks: 0,
            drawings: 0,
            media: Vec::new(),
            links: Vec::new(),
            text_targets: document
                .paragraphs()
                .flat_map(|paragraph| paragraph.cross_refs())
                .filter(|cross_ref| cross_ref.kind == CrossRefKind::Text)
                .map(|cross_ref| cross_ref.target.to_lowercase())
                .collect(),
            toc_targets: document.paragraphs().filter_map(toc_heading).collect(),
            toc_pages,
            controls: 0,
        }
    }

    /// The relationship id for an external address, registering it on first use.
    fn link_rel(&mut self, url: &str) -> String {
        if let Some(part) = self.links.iter().find(|part| part.url == url) {
            return part.rel_id.clone();
        }
        let rel_id = format!("{LINK_REL_PREFIX}{}", self.links.len() + 1);
        self.links.push(LinkPart {
            rel_id: rel_id.clone(),
            url: url.to_owned(),
        });
        rel_id
    }

    /// The relationship id for `media`, registering a part for it on first use.
    fn media_rel(&mut self, media: &Arc<Media>) -> String {
        if let Some(part) = self
            .media
            .iter()
            .find(|part| Arc::ptr_eq(&part.media, media) || *part.media == **media)
        {
            return part.rel_id.clone();
        }
        let rel_id = format!("{IMAGE_REL_PREFIX}{}", self.media.len() + 1);
        let extension = media.format().extension();
        self.media.push(MediaPart {
            part: format!("{MEDIA_PREFIX}{:016x}.{extension}", media.hash()),
            rel_id: rel_id.clone(),
            media: Arc::clone(media),
        });
        rel_id
    }

    fn document(&mut self, document: &Document, extras: &Extras) {
        self.out.push_str(XML_DECL);
        self.out.push_str(&format!(
            "<w:document xmlns:w=\"{W_NS}\" xmlns:r=\"{R_NS}\" xmlns:wp=\"{WP_NS}\">"
        ));
        // The page colour comes before the body; `settings.xml` must also turn on
        // `w:displayBackgroundShape` or Word does not show it.
        if let Some(colour) = document.sections.first().and_then(|s| s.page_colour) {
            self.out
                .push_str(&format!("<w:background w:color=\"{}\"/>", fill_hex(colour)));
        }
        self.out.push_str("<w:body>");

        let body = document.body();
        let section_props = |index: usize| match (document.sections.get(index), extras.get(index)) {
            (Some(section), Some(extra)) => sect_pr(section, extra),
            _ => String::new(),
        };
        let paragraph_at = |index: usize| body.at(index).and_then(Block::as_paragraph);
        let is_entry = |paragraph: Option<&Paragraph>| {
            paragraph.is_some_and(|paragraph| paragraph.props.toc_target.is_some())
        };
        let mut section = 0usize;
        let mut following = body.iter().filter_map(Block::as_paragraph).skip(1);
        for (index, block) in body.iter().enumerate() {
            let paragraph = match block {
                Block::Paragraph(paragraph) => paragraph,
                Block::Table(table) => {
                    self.table(table);
                    continue;
                }
            };
            let ends_section = following
                .next()
                .is_some_and(|next| next.props.section_start);
            // One content control holds each run of contents entries, and the title above it
            // when there is one.
            let above = index.checked_sub(1).and_then(paragraph_at);
            let entry_follows = is_entry(paragraph_at(index + 1));
            if is_entry(Some(paragraph)) {
                let first = !is_entry(above);
                if first && above.is_none() {
                    self.open_toc();
                }
                let page = document.sections.get(section).map(|section| section.page);
                let width = page.map_or(9026, text_width_twips);
                self.toc_entry(paragraph, first, !entry_follows, width);
                if !entry_follows {
                    self.out.push_str("</w:sdtContent></w:sdt>");
                }
            } else {
                if entry_follows {
                    self.open_toc();
                }
                let sect = if ends_section {
                    section_props(section)
                } else {
                    String::new()
                };
                self.paragraph(paragraph, &sect);
            }
            section += usize::from(ends_section);
        }
        // The final section's properties belong to the body.
        self.out.push_str(&section_props(section));
        self.out.push_str("</w:body></w:document>");
    }

    /// A table block (`w:tbl`): grid, borders, header rows, cell fills and cell paragraphs.
    fn table(&mut self, table: &Table) {
        let style = table
            .style
            .as_ref()
            .and_then(|style| self.table_styles.iter().find(|def| def.style == style));
        // CT_TblPr order: tblStyle, tblW, tblBorders, tblLayout, tblLook.
        self.out.push_str("<w:tbl><w:tblPr>");
        if let Some(def) = style {
            self.out
                .push_str(&val_xml("tblStyle", escape_attr(&def.id)));
        }
        self.out.push_str("<w:tblW w:w=\"0\" w:type=\"auto\"/>");
        let borders = &table.borders;
        if borders.is_visible() {
            self.out.push_str("<w:tblBorders>");
            for (name, on) in [
                ("top", borders.outer),
                ("left", borders.outer),
                ("bottom", borders.outer),
                ("right", borders.outer),
                ("insideH", borders.inner),
                ("insideV", borders.inner),
            ] {
                self.out.push_str(&if on {
                    border_xml(name, borders.width_pt, 0, borders.colour)
                } else {
                    val_xml(name, "nil")
                });
            }
            self.out.push_str("</w:tblBorders>");
        }
        self.out.push_str("<w:tblLayout w:type=\"fixed\"/>");
        if let Some(def) = style {
            self.out.push_str(&tbl_look_xml(table, def.style));
        }
        self.out.push_str("</w:tblPr><w:tblGrid>");
        for width in &table.widths_pt {
            let width = size_twips(*width);
            self.out.push_str(&format!("<w:gridCol w:w=\"{width}\"/>"));
        }
        self.out.push_str("</w:tblGrid>");
        for (row_index, row) in table.rows.iter().enumerate() {
            self.out.push_str("<w:tr>");
            let mut props = String::new();
            if row.keep_together {
                props.push_str("<w:cantSplit/>");
            }
            if row_index < usize::from(table.header_rows) {
                props.push_str("<w:tblHeader/>");
            }
            if row.min_height_pt > 0.0 {
                props.push_str(&format!(
                    "<w:trHeight w:val=\"{}\" w:hRule=\"atLeast\"/>",
                    size_twips(row.min_height_pt)
                ));
            }
            if !props.is_empty() {
                self.out.push_str(&format!("<w:trPr>{props}</w:trPr>"));
            }
            let mut column = 0usize;
            for cell in &row.cells {
                let span = usize::from(cell.col_span.max(1));
                let width: f32 = table.widths_pt.iter().skip(column).take(span).sum();
                self.out.push_str(&format!(
                    "<w:tc><w:tcPr><w:tcW w:w=\"{}\" w:type=\"dxa\"/>",
                    size_twips(width)
                ));
                if span > 1 {
                    self.out.push_str(&val_xml("gridSpan", span));
                }
                if cell.merged_into_above {
                    self.out.push_str("<w:vMerge/>");
                }
                if let Some(fill) = cell.fill {
                    self.out.push_str(&shd_xml(&fill_hex(fill)));
                }
                self.out.push_str("</w:tcPr>");
                for paragraph in &cell.paragraphs {
                    self.paragraph(paragraph, "");
                }
                self.out.push_str("</w:tc>");
                column += span;
            }
            self.out.push_str("</w:tr>");
        }
        self.out.push_str("</w:tbl>");
    }

    /// A paragraph. `sect` is the `w:sectPr` of the section it ends, or empty.
    fn paragraph<'p>(&mut self, paragraph: &'p Paragraph, sect: &str) {
        let props = &paragraph.props;
        let list = props.list.and_then(|list| {
            let num_id = self.list_ids.get(&(list.style, list.group))?;
            Some((*num_id, list.level))
        });
        self.out.push_str(&format!(
            "<w:p><w:pPr>{}{}{sect}</w:pPr>",
            val_xml("pStyle", style_docx_id(props.style)),
            para_format_xml(
                &props.format,
                props.page_break_before,
                list,
                props.outline_level
            )
        ));
        // A heading the table of contents points at carries the bookmark its entry links to.
        let toc_bookmark = self
            .toc_targets
            .contains(&paragraph.id)
            .then(|| self.open_bookmark(&toc_bookmark_name(paragraph.id)));

        let text = paragraph.text();
        // Closing a field comes before anything else at its offset and opening one after, so
        // adjacent references never nest and a picture at a boundary stays outside the field.
        let mut anchors: Vec<(usize, Anchor)> = Vec::new();
        let mut openings: Vec<(usize, Anchor)> = Vec::new();
        let mut enclose = |range: &Range<usize>, open: Anchor<'p>, close: &str| {
            let end = range.end.min(text.len());
            let start = range.start.min(end);
            if start < end && text.is_char_boundary(start) && text.is_char_boundary(end) {
                openings.push((start, open));
                anchors.push((end, Anchor::Xml(close.to_owned())));
            }
        };
        for cross_ref in paragraph.cross_refs() {
            let instruction = cross_ref_instruction(&cross_ref.target, cross_ref.kind);
            let start = Anchor::Xml(field_start_xml(&instruction));
            enclose(&cross_ref.range, start, FIELD_END);
        }
        for ruby in paragraph.ruby() {
            let start = Anchor::Xml(ruby_start_xml(&ruby.text));
            enclose(&ruby.range, start, "</w:rubyBase></w:ruby></w:r>");
        }
        for link in paragraph.links() {
            enclose(&link.range, Anchor::Link(link), "</w:hyperlink>");
        }
        for (index, note) in paragraph.notes().iter().enumerate() {
            // An offset past the end or inside a character moves back to a place that can be cut.
            if let Some(id) = self.note_ids.ids.get(&(paragraph.id, index)) {
                let reference = Anchor::Xml(note_reference_xml(note.kind, *id));
                anchors.push((text.floor_char_boundary(note.offset), reference));
            }
        }
        for bookmark in paragraph.bookmarks() {
            anchors.push((bookmark.offset, Anchor::Bookmark(&bookmark.name)));
        }
        for image in paragraph.images() {
            anchors.push((image.offset.min(text.len()), Anchor::Image(image)));
        }
        anchors.append(&mut openings);
        anchors.sort_by_key(|(offset, _)| *offset);

        let mut anchors = anchors.into_iter().peekable();
        let mut open_bookmarks = Vec::new();
        for (range, _, format) in stretches(text, paragraph.runs(), paragraph.links()) {
            let mut position = range.start;
            // An anchor at the end belongs before the text that follows it.
            while let Some((offset, anchor)) = anchors.next_if(|(offset, _)| *offset < range.end) {
                let at = offset.max(position);
                self.out.push_str(&run_xml(&text[position..at], &format));
                self.anchor(&anchor, &mut open_bookmarks);
                position = at;
            }
            self.out
                .push_str(&run_xml(&text[position..range.end], &format));
        }
        for (_, anchor) in anchors {
            self.anchor(&anchor, &mut open_bookmarks);
        }
        for id in open_bookmarks.into_iter().chain(toc_bookmark) {
            self.close_bookmark(id);
        }
        self.out.push_str("</w:p>");
    }

    /// Writes an anchor. A bookmark that stays open to the end of the paragraph adds its id to
    /// `open_bookmarks`.
    fn anchor(&mut self, anchor: &Anchor<'_>, open_bookmarks: &mut Vec<u32>) {
        match anchor {
            Anchor::Xml(xml) => self.out.push_str(xml),
            Anchor::Bookmark(name) => {
                let id = self.open_bookmark(name);
                if self.text_targets.contains(&name.to_lowercase()) {
                    // Closed at the end of the paragraph, so `REF` yields the paragraph text.
                    open_bookmarks.push(id);
                } else {
                    self.close_bookmark(id);
                }
            }
            Anchor::Image(image) => self.image(image),
            Anchor::Link(link) => {
                let target = match link.bookmark() {
                    Some(name) => format!("w:anchor=\"{}\"", escape_attr(name)),
                    None => format!("r:id=\"{}\"", self.link_rel(&link.url)),
                };
                let tip = if link.title.is_empty() {
                    String::new()
                } else {
                    format!(" w:tooltip=\"{}\"", escape_attr(&link.title))
                };
                self.out
                    .push_str(&format!("<w:hyperlink {target}{tip} w:history=\"1\">"));
            }
        }
    }

    /// Starts a bookmark and returns its id.
    fn open_bookmark(&mut self, name: &str) -> u32 {
        let id = self.bookmarks;
        self.bookmarks += 1;
        self.out.push_str(&format!(
            "<w:bookmarkStart w:id=\"{id}\" w:name=\"{}\"/>",
            escape_attr(name)
        ));
        id
    }

    fn close_bookmark(&mut self, id: u32) {
        self.out
            .push_str(&format!("<w:bookmarkEnd w:id=\"{id}\"/>"));
    }

    /// An inline picture (`w:drawing/wp:inline`) at its natural place among the runs.
    fn image(&mut self, image: &InlineImage) {
        let rel_id = self.media_rel(&image.media);
        self.drawings += 1;
        let drawing_id = self.drawings;
        let emu = |points: f32| (points * EMU_PER_POINT).round().max(1.0) as i64;
        let (cx, cy) = (emu(image.width_pt), emu(image.height_pt));
        self.out.push_str(&format!(
            "<w:r><w:drawing><wp:inline distT=\"0\" distB=\"0\" distL=\"0\" distR=\"0\"><wp:extent cx=\"{cx}\" cy=\"{cy}\"/><wp:effectExtent l=\"0\" t=\"0\" r=\"0\" b=\"0\"/><wp:docPr id=\"{drawing_id}\" name=\"Picture {drawing_id}\" descr=\"{alt}\"/><wp:cNvGraphicFramePr><a:graphicFrameLocks xmlns:a=\"{A_NS}\" noChangeAspect=\"1\"/></wp:cNvGraphicFramePr><a:graphic xmlns:a=\"{A_NS}\"><a:graphicData uri=\"{PIC_NS}\"><pic:pic xmlns:pic=\"{PIC_NS}\"><pic:nvPicPr><pic:cNvPr id=\"{drawing_id}\" name=\"{name}\"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed=\"{rel_id}\"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>",
            alt = escape_attr(&image.alt),
            name = escape_attr(&image.name),
        ));
    }

    /// Opens the content control Word uses for a table of contents. Its tag says Libertum wrote
    /// it, so reading it back needs no warning.
    fn open_toc(&mut self) {
        self.controls += 1;
        self.out.push_str(&format!(
            "<w:sdt><w:sdtPr><w:tag w:val=\"{LIBERTUM_TOC_TAG}\"/><w:id w:val=\"{}\"/><w:docPartObj><w:docPartGallery w:val=\"Table of Contents\"/><w:docPartUnique/></w:docPartObj></w:sdtPr><w:sdtContent>",
            1_000_000 + self.controls
        ));
    }

    /// One entry of the table of contents: a paragraph in the `TOC n` style holding the
    /// heading's text as a link to its `_Toc` bookmark, then a right-aligned tab and a `PAGEREF`
    /// field with the page number. The first entry also opens the `TOC` field and the last closes
    /// it, as Word writes it, so Word's Update Table rebuilds the whole list.
    fn toc_entry(&mut self, paragraph: &Paragraph, first: bool, last: bool, width_twips: u32) {
        let heading = toc_heading(paragraph);
        let page = heading.and_then(|heading| self.toc_pages.get(&heading));
        self.out.push_str(&format!(
            "<w:p><w:pPr><w:pStyle w:val=\"TOC{}\"/>",
            toc_level(paragraph)
        ));
        if page.is_some() {
            self.out.push_str(&format!(
                "<w:tabs><w:tab w:val=\"right\" w:leader=\"dot\" w:pos=\"{width_twips}\"/></w:tabs>"
            ));
        }
        self.out.push_str("</w:pPr>");
        if first {
            let field = field_start_xml(" TOC \\o \"1-9\" \\h \\z \\u ");
            self.out.push_str(&field);
        }
        let mut text = run_xml(paragraph.text(), &CharFormat::default());
        if let Some(heading) = heading {
            let name = toc_bookmark_name(heading);
            if let Some(page) = page {
                text.push_str(&format!(
                    "<w:r><w:tab/></w:r>{}<w:r><w:t>{page}</w:t></w:r>{FIELD_END}",
                    field_start_xml(&format!(" PAGEREF {name} \\h "))
                ));
            }
            text = format!("<w:hyperlink w:anchor=\"{name}\" w:history=\"1\">{text}</w:hyperlink>");
        }
        self.out.push_str(&text);
        if last {
            self.out.push_str(FIELD_END);
        }
        self.out.push_str("</w:p>");
    }
}

fn note_reference_xml(kind: NoteKind, id: usize) -> String {
    let name = note_name(kind);
    format!(
        "<w:r><w:rPr><w:vertAlign w:val=\"superscript\"/></w:rPr><w:{name}Reference w:id=\"{id}\"/></w:r>"
    )
}

/// Everything of a phonetic guide before the text it sits over.
fn ruby_start_xml(reading: &str) -> String {
    format!(
        "<w:r><w:ruby><w:rubyPr><w:rubyAlign w:val=\"distributeSpace\"/><w:hps w:val=\"10\"/><w:hpsRaise w:val=\"18\"/><w:hpsBaseText w:val=\"21\"/><w:lid w:val=\"ja-JP\"/></w:rubyPr><w:rt><w:r><w:t xml:space=\"preserve\">{}</w:t></w:r></w:rt><w:rubyBase>",
        escape_text(reading)
    )
}

/// The field instruction for a cross-reference: `REF` for the text, `PAGEREF` for the page.
fn cross_ref_instruction(target: &str, kind: CrossRefKind) -> String {
    let keyword = match kind {
        CrossRefKind::Text => "REF",
        CrossRefKind::Page => "PAGEREF",
    };
    if target.chars().any(char::is_whitespace) {
        format!(" {keyword} \"{}\" \\h ", target.replace('"', "'"))
    } else {
        format!(" {keyword} {target} \\h ")
    }
}

// ------------------------------------------------------------------ table of contents

/// The heading a table-of-contents entry points at. `None` for the placeholder entry.
fn toc_heading(paragraph: &Paragraph) -> Option<BlockId> {
    paragraph.props.toc_target.filter(|target| target.0 != 0)
}

/// The name of the bookmark on the heading an entry points at, in the form Word uses.
fn toc_bookmark_name(heading: BlockId) -> String {
    format!("_Toc{}", heading.0)
}

/// Width of the text area in twips, where a table of contents puts its right-aligned page
/// numbers.
fn text_width_twips(page: PageSetup) -> u32 {
    let (width, _) = paper_points(page);
    size_twips((width - page.margins.left - page.margins.right).max(72.0))
}

/// How deep an entry sits, 1 to 9: Libertum indents each level by 18 pt.
fn toc_level(paragraph: &Paragraph) -> usize {
    let indent = paragraph.props.format.indent_left_pt.unwrap_or(0.0);
    ((indent.max(0.0) / 18.0).round() as usize + 1).clamp(1, 9)
}

// ------------------------------------------------------------------ formatting

fn style_docx_id(id: StyleId) -> String {
    match BUILTIN_STYLES.iter().find(|(builtin, ..)| *builtin == id) {
        Some((_, docx_id, ..)) => (*docx_id).to_owned(),
        None => format!("Libertum{}", id.0),
    }
}

fn run_xml(text: &str, format: &CharFormat) -> String {
    if text.is_empty() {
        return String::new();
    }
    let mut out = String::from("<w:r>");
    out.push_str(&char_format_xml(format));
    for (index, piece) in text.split('\t').enumerate() {
        if index > 0 {
            out.push_str("<w:tab/>");
        }
        if !piece.is_empty() {
            out.push_str(&format!(
                "<w:t xml:space=\"preserve\">{}</w:t>",
                escape_text(piece)
            ));
        }
    }
    out.push_str("</w:r>");
    out
}

fn char_format_xml(format: &CharFormat) -> String {
    let inner = char_props_xml(format);
    if inner.is_empty() {
        String::new()
    } else {
        format!("<w:rPr>{inner}</w:rPr>")
    }
}

fn char_props_xml(format: &CharFormat) -> String {
    let highlight = |colour: Option<[u8; 4]>| match colour {
        None => val_xml("highlight", "none"),
        Some(colour) => match HIGHLIGHTS.iter().find(|(_, rgb)| *rgb == colour[..3]) {
            Some((name, _)) => val_xml("highlight", name),
            None => shd_xml(&fill_hex(colour)),
        },
    };
    let vertical = |vertical| match vertical {
        VerticalAlign::Superscript => "superscript",
        VerticalAlign::Subscript => "subscript",
        VerticalAlign::Baseline => "baseline",
    };
    [
        format.family.as_deref().map(|family| {
            let family = escape_attr(family);
            format!("<w:rFonts w:ascii=\"{family}\" w:hAnsi=\"{family}\"/>")
        }),
        format.weight.map(|weight| switch_xml("b", weight >= 600)),
        format.italic.map(|on| switch_xml("i", on)),
        format
            .underline
            .map(|on| val_xml("u", if on { "single" } else { "none" })),
        format.strikethrough.map(|on| switch_xml("strike", on)),
        format
            .size_pt
            .map(|size| val_xml("sz", (size * 2.0).round().clamp(2.0, 3276.0) as u32)),
        format
            .colour
            .map(|colour| val_xml("color", fill_hex(colour))),
        format.highlight.map(highlight),
        format.vertical.map(|v| val_xml("vertAlign", vertical(v))),
        format
            .letter_spacing_pt
            .map(|spacing| val_xml("spacing", twips(spacing))),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// What goes in `w:pPr` after the style, in CT_PPr order. `list` is the `w:numId` and level.
fn para_format_xml(
    format: &ParaFormat,
    page_break_before: bool,
    list: Option<(usize, u8)>,
    outline_level: Option<u8>,
) -> String {
    let align = |align| match align {
        Align::Start => "left",
        Align::Centre => "center",
        Align::End => "right",
        Align::Justify => "both",
    };
    [
        format.keep_with_next.map(|on| switch_xml("keepNext", on)),
        format.keep_together.map(|on| switch_xml("keepLines", on)),
        page_break_before.then(|| switch_xml("pageBreakBefore", true)),
        format
            .widow_control
            .map(|on| switch_xml("widowControl", on)),
        list.map(|(num_id, level)| {
            format!(
                "<w:numPr>{}{}</w:numPr>",
                val_xml("ilvl", level),
                val_xml("numId", num_id)
            )
        }),
        borders_xml(format),
        tab_stops_xml(format),
        (format.hyphenate == Some(false)).then(|| switch_xml("suppressAutoHyphens", true)),
        spacing_xml(format),
        indent_xml(format),
        format.align.map(|value| val_xml("jc", align(value))),
        outline_level.map(|level| val_xml("outlineLvl", level.saturating_sub(1))),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn borders_xml(format: &ParaFormat) -> Option<String> {
    let borders = format.borders.filter(|borders| borders.is_visible())?;
    let sides: String = [
        ("top", borders.sides.top),
        ("left", borders.sides.left),
        ("bottom", borders.sides.bottom),
        ("right", borders.sides.right),
    ]
    .into_iter()
    .filter(|(_, present)| *present)
    .map(|(name, _)| {
        let space = twips(borders.space_pt);
        border_xml(name, borders.width_pt, space, borders.colour)
    })
    .collect();
    Some(format!("<w:pBdr>{sides}</w:pBdr>"))
}

fn tab_stops_xml(format: &ParaFormat) -> Option<String> {
    let tabs = format.tab_stops.filter(|tabs| !tabs.is_empty())?;
    let stops: String = tabs
        .iter()
        .map(|stop| {
            let kind = match stop.kind {
                TabStopKind::Left => "left",
                TabStopKind::Centre => "center",
                TabStopKind::Right => "right",
                TabStopKind::Decimal => "decimal",
            };
            let position = twips(stop.position_pt);
            format!("<w:tab w:val=\"{kind}\" w:pos=\"{position}\"/>")
        })
        .collect();
    Some(format!("<w:tabs>{stops}</w:tabs>"))
}

fn spacing_xml(format: &ParaFormat) -> Option<String> {
    let line = format.line_spacing.map(|line| {
        let (value, rule) = match line {
            LineSpacing::Multiple(multiple) => ((multiple * 240.0).round() as i32, "auto"),
            LineSpacing::Exactly(points) => (twips(points), "exact"),
            LineSpacing::AtLeast(points) => (twips(points), "atLeast"),
            // "Single plus N points": Word has no direct equivalent, so write the equivalent
            // multiple for a 12 pt body (the document size is not known here).
            LineSpacing::Leading(points) => {
                ((240.0 + points / 14.4 * 240.0).round() as i32, "auto")
            }
        };
        format!(" w:line=\"{value}\" w:lineRule=\"{rule}\"")
    });
    attributes_xml(
        "spacing",
        [
            twips_attribute("before", format.space_before_pt),
            twips_attribute("after", format.space_after_pt),
            line,
        ],
    )
}

fn indent_xml(format: &ParaFormat) -> Option<String> {
    let first = match format.indent_first_pt {
        Some(first) if first >= 0.0 => twips_attribute("firstLine", Some(first)),
        hanging => twips_attribute("hanging", hanging.map(|first| -first)),
    };
    attributes_xml(
        "ind",
        [
            twips_attribute("left", format.indent_left_pt),
            twips_attribute("right", format.indent_right_pt),
            first,
        ],
    )
}

fn twips_attribute(name: &str, points: Option<f32>) -> Option<String> {
    points.map(|points| format!(" w:{name}=\"{}\"", twips(points)))
}

/// An element with the attributes that are there. `None` when none is.
fn attributes_xml(name: &str, attributes: [Option<String>; 3]) -> Option<String> {
    let attributes: String = attributes.into_iter().flatten().collect();
    (!attributes.is_empty()).then(|| format!("<w:{name}{attributes}/>"))
}

// ------------------------------------------------------------------ sections

/// A `w:sectPr` child the reader kept, as it was. A header or footer reference points at its
/// part with `r:id`. The reader keeps only local names.
fn kept_xml(node: &XmlNode) -> String {
    let attributes: String = node
        .attrs
        .iter()
        .map(|(key, value)| {
            let prefix = if key == "id" { "r" } else { "w" };
            format!(" {prefix}:{key}=\"{}\"", escape_attr(value))
        })
        .collect();
    format!("<w:{}{attributes}/>", node.name)
}

fn sect_pr(section: &Section, extra: &SectionExtras) -> String {
    let kept = |name: &str| extra.iter().find(|node| node.name == name).map(kept_xml);
    // CT_SectPr order: header/footer references, pgSz, pgMar, pgNumType, cols, titlePg,
    // docGrid. Word repairs documents that put these out of order.
    let mut out = String::from("<w:sectPr>");
    out.extend(
        extra
            .iter()
            .filter(|node| matches!(node.name.as_str(), "headerReference" | "footerReference"))
            .map(kept_xml),
    );

    let (width, height) = paper_points(section.page);
    let landscape = section.page.orientation == Orientation::Landscape;
    out.push_str(&format!(
        "<w:pgSz w:w=\"{}\" w:h=\"{}\"{}/>",
        size_twips(width),
        size_twips(height),
        if landscape {
            " w:orient=\"landscape\""
        } else {
            ""
        }
    ));
    let margins = section.page.margins;
    out.push_str(&format!(
        "<w:pgMar w:top=\"{}\" w:right=\"{}\" w:bottom=\"{}\" w:left=\"{}\" w:header=\"{}\" w:footer=\"{}\" w:gutter=\"0\"/>",
        twips(margins.top),
        twips(margins.right),
        twips(margins.bottom),
        twips(margins.left),
        twips(section.header_distance_pt),
        twips(section.footer_distance_pt),
    ));
    let page_number = section.first_page_number;
    out.extend(
        kept("pgNumType")
            .or_else(|| page_number.map(|start| format!("<w:pgNumType w:start=\"{start}\"/>"))),
    );
    if section.columns > 1 {
        out.push_str(&format!(
            "<w:cols w:num=\"{}\" w:space=\"{}\"/>",
            section.columns,
            twips(section.column_gutter_pt)
        ));
    }
    let title_page = section.headers.different_first
        || section.footers.different_first
        || (section.hide_first_page && section.page_numbers.is_some());
    out.extend(kept("titlePg").or_else(|| title_page.then(|| "<w:titlePg/>".to_owned())));
    // Vertical text, right to left. CT_SectPr puts it after titlePg and before docGrid.
    if section.vertical {
        out.push_str(&val_xml("textDirection", "tbRl"));
    }
    out.extend(kept("docGrid"));
    out.push_str("</w:sectPr>");
    out
}

pub(crate) fn paper_points(setup: PageSetup) -> (f32, f32) {
    let (width, height) = setup.paper.points();
    match setup.orientation {
        Orientation::Portrait => (width, height),
        Orientation::Landscape => (height, width),
    }
}

// ------------------------------------------------------------------ table styles

/// One table style definition to write, and the id tables refer to it by.
struct TableStyleDef<'a> {
    /// The model style as tables carry it.
    style: &'a TableStyle,
    id: String,
    /// The name written. Differs from `style.name` only when two different styles share a name.
    name: String,
}

/// One definition for each distinct table style in the document. Ids are `Tbl` plus the
/// name's letters and digits, made unique. Word needs unique names too, so a second style
/// with the same name but other fills gets a number after its name.
fn table_styles(document: &Document) -> Vec<TableStyleDef<'_>> {
    /// `base`, or `base` with the first number from 2 that makes it new to `taken`.
    fn unique(taken: &mut HashSet<String>, base: &str, separator: &str) -> String {
        let mut candidate = base.to_owned();
        let mut counter = 1u32;
        while !taken.insert(candidate.to_lowercase()) {
            counter += 1;
            candidate = format!("{base}{separator}{counter}");
        }
        candidate
    }
    let mut defs: Vec<TableStyleDef> = Vec::new();
    let mut ids = HashSet::new();
    let mut names = HashSet::new();
    let tables = document.body().iter().filter_map(Block::as_table);
    for style in tables.filter_map(|table| table.style.as_ref()) {
        if defs.iter().any(|def| def.style == style) {
            continue;
        }
        let letters = style.name.chars().filter(char::is_ascii_alphanumeric);
        let base_id: String = "Tbl".chars().chain(letters).collect();
        defs.push(TableStyleDef {
            style,
            id: unique(&mut ids, &base_id, ""),
            name: unique(&mut names, &style.name, " "),
        });
    }
    defs
}

/// `w:tblLook`: which conditional parts of the style the table uses. The first row counts
/// when the table has a header row and the style paints something, so that Word starts the
/// bands after it, as the model does. Vertical banding is always off.
fn tbl_look_xml(table: &Table, style: &TableStyle) -> String {
    let first_row =
        table.header_rows > 0 && (style.header_fill.is_some() || style.band_fill.is_some());
    let no_h_band = style.band_fill.is_none();
    let value =
        (if first_row { 0x0020 } else { 0 }) | (if no_h_band { 0x0200 } else { 0 }) | 0x0400;
    format!(
        "<w:tblLook w:val=\"{value:04X}\" w:firstRow=\"{}\" w:lastRow=\"0\" w:firstColumn=\"0\" w:lastColumn=\"0\" w:noHBand=\"{}\" w:noVBand=\"1\"/>",
        u8::from(first_row),
        u8::from(no_h_band)
    )
}

/// Word's own default table style, which the styles below build on.
const TABLE_NORMAL_XML: &str = "<w:style w:type=\"table\" w:default=\"1\" w:styleId=\"TableNormal\"><w:name w:val=\"Normal Table\"/><w:uiPriority w:val=\"99\"/><w:semiHidden/><w:unhideWhenUsed/><w:tblPr><w:tblInd w:w=\"0\" w:type=\"dxa\"/><w:tblCellMar><w:top w:w=\"0\" w:type=\"dxa\"/><w:left w:w=\"108\" w:type=\"dxa\"/><w:bottom w:w=\"0\" w:type=\"dxa\"/><w:right w:w=\"108\" w:type=\"dxa\"/></w:tblCellMar></w:tblPr></w:style>";

/// `w:style w:type="table"`: the header fill on `firstRow`, and the band fill on `band2Horz`.
/// With the first row counted, Word numbers the first body row `band1Horz` and the second
/// `band2Horz`, so the model's "every second body row" is `band2Horz`. With no header row the
/// first row is `band1Horz`, which gives the same rows.
fn table_style_xml(def: &TableStyleDef) -> String {
    let band = def.style.band_fill.map(fill_hex);
    // An explicit "no fill" first row keeps the first row out of the banding.
    let no_fill = band.is_some().then(|| "auto".to_owned());
    let header = def.style.header_fill.map(fill_hex).or(no_fill);
    let mut out = format!(
        "<w:style w:type=\"table\" w:styleId=\"{}\"><w:name w:val=\"{}\"/><w:basedOn w:val=\"TableNormal\"/><w:uiPriority w:val=\"59\"/><w:tblPr><w:tblStyleRowBandSize w:val=\"1\"/><w:tblStyleColBandSize w:val=\"1\"/></w:tblPr>",
        escape_attr(&def.id),
        escape_attr(&def.name)
    );
    for (condition, fill) in [("firstRow", header), ("band2Horz", band)] {
        if let Some(fill) = fill {
            out.push_str(&format!(
                "<w:tblStylePr w:type=\"{condition}\"><w:tcPr>{}</w:tcPr></w:tblStylePr>",
                shd_xml(&fill)
            ));
        }
    }
    out.push_str("</w:style>");
    out
}

// ------------------------------------------------------------------ styles.xml

fn styles_xml(document: &Document, table_styles: &[TableStyleDef]) -> String {
    let styles = &document.styles;
    let mut out = String::with_capacity(4096);
    out.push_str(XML_DECL);
    out.push_str(&format!(
        "<w:styles xmlns:w=\"{W_NS}\"><w:docDefaults><w:rPrDefault><w:rPr>"
    ));
    let defaults = &styles.defaults;
    out.push_str(&char_props_xml(&CharFormat {
        family: Some(defaults.family.clone()),
        size_pt: Some(defaults.size_pt),
        weight: Some(defaults.weight),
        italic: Some(defaults.italic),
        underline: Some(defaults.underline),
        strikethrough: Some(defaults.strikethrough),
        colour: Some(defaults.colour),
        highlight: defaults.highlight.map(Some),
        vertical: Some(defaults.vertical),
        letter_spacing_pt: Some(defaults.letter_spacing_pt),
        ligatures: None,
    }));
    // The document's language; the tag came through `language_tag`, so it is safe to print.
    // `w:lang` is the last child Libertum writes here, as the schema's order wants.
    let first_section = document.sections.first();
    if let Some(language) = first_section.and_then(|section| section.language.as_deref()) {
        out.push_str(&val_xml("lang", language));
    }
    out.push_str("</w:rPr></w:rPrDefault><w:pPrDefault><w:pPr>");
    let para_defaults = &styles.para_defaults;
    let format = ParaFormat {
        align: Some(para_defaults.align),
        indent_left_pt: Some(para_defaults.indent_left_pt),
        indent_right_pt: Some(para_defaults.indent_right_pt),
        indent_first_pt: Some(para_defaults.indent_first_pt),
        space_before_pt: Some(para_defaults.space_before_pt),
        space_after_pt: Some(para_defaults.space_after_pt),
        line_spacing: Some(para_defaults.line_spacing),
        keep_with_next: Some(para_defaults.keep_with_next),
        keep_together: Some(para_defaults.keep_together),
        widow_control: Some(para_defaults.widow_control),
        hyphenate: Some(para_defaults.hyphenate),
        borders: para_defaults.borders,
        tab_stops: para_defaults.tab_stops,
    };
    out.push_str(&para_format_xml(&format, false, None, None));
    out.push_str("</w:pPr></w:pPrDefault></w:docDefaults>");

    for (id, style) in (0..).map(StyleId).zip(&styles.paragraph) {
        let builtin = BUILTIN_STYLES.iter().find(|(builtin, ..)| *builtin == id);
        let name = builtin.map_or(style.name.as_str(), |(_, _, name, _)| name);
        let default = if id == StyleId::BODY {
            " w:default=\"1\""
        } else {
            ""
        };
        out.push_str(&format!(
            "<w:style w:type=\"paragraph\"{default} w:styleId=\"{}\"><w:name w:val=\"{}\"/>",
            style_docx_id(id),
            escape_attr(name)
        ));
        if let Some(base) = style.base {
            out.push_str(&val_xml("basedOn", style_docx_id(base)));
        }
        if let Some(next) = style.next {
            out.push_str(&val_xml("next", style_docx_id(next)));
        }
        out.push_str("<w:qFormat/>");
        let para = para_format_xml(&style.para, false, None, style.outline_level);
        if !para.is_empty() {
            out.push_str(&format!("<w:pPr>{para}</w:pPr>"));
        }
        out.push_str(&char_format_xml(&style.char));
        out.push_str("</w:style>");
    }
    if !table_styles.is_empty() {
        out.push_str(TABLE_NORMAL_XML);
        out.extend(table_styles.iter().map(table_style_xml));
    }
    // The `TOC 1` to `TOC 9` styles, when the document has a table of contents. Word's own
    // definitions are the same shape: based on Normal, indented a level at a time.
    if document.paragraphs().any(|p| p.props.toc_target.is_some()) {
        out.extend((1..=9).map(|level| {
            format!(
                "<w:style w:type=\"paragraph\" w:styleId=\"TOC{level}\"><w:name w:val=\"toc {level}\"/><w:basedOn w:val=\"Normal\"/><w:next w:val=\"Normal\"/><w:uiPriority w:val=\"39\"/><w:unhideWhenUsed/><w:pPr><w:spacing w:after=\"100\"/><w:ind w:left=\"{}\"/></w:pPr></w:style>",
                (level - 1) * 360
            )
        }));
    }
    out.push_str("</w:styles>");
    out
}

// ------------------------------------------------------------------ numbering.xml

/// `(style, group)` to the `w:numId` written for it, one per list actually used, from 1.
fn list_ids(document: &Document) -> HashMap<(ListStyle, u64), usize> {
    let mut ids = HashMap::new();
    for list in document.paragraphs().filter_map(|p| p.props.list) {
        let next = ids.len() + 1;
        ids.entry((list.style, list.group)).or_insert(next);
    }
    ids
}

fn numbering_xml(document: &Document) -> Option<String> {
    let mut lists: Vec<_> = list_ids(document).into_iter().collect();
    if lists.is_empty() {
        return None;
    }
    lists.sort_by_key(|(_, id)| *id);
    let mut out = String::with_capacity(4096);
    out.push_str(XML_DECL);
    out.push_str(&format!("<w:numbering xmlns:w=\"{W_NS}\">"));
    for (index, ((style, _group), _id)) in lists.iter().enumerate() {
        out.push_str(&format!("<w:abstractNum w:abstractNumId=\"{index}\">"));
        for level in 0..9u8 {
            let (format, text) = level_format(*style, level);
            out.push_str(&format!(
                "<w:lvl w:ilvl=\"{level}\"><w:start w:val=\"1\"/><w:numFmt w:val=\"{format}\"/>\
                 <w:lvlText w:val=\"{}\"/><w:lvlJc w:val=\"left\"/>\
                 <w:pPr><w:ind w:left=\"{}\" w:hanging=\"360\"/></w:pPr></w:lvl>",
                escape_attr(&text),
                360 * i32::from(level + 1)
            ));
        }
        out.push_str("</w:abstractNum>");
    }
    for (index, (_, id)) in lists.iter().enumerate() {
        out.push_str(&format!(
            "<w:num w:numId=\"{id}\"><w:abstractNumId w:val=\"{index}\"/></w:num>"
        ));
    }
    out.push_str("</w:numbering>");
    Some(out)
}

/// The `w:numFmt` and `w:lvlText` of one level of a list. The formats repeat as it gets deeper.
fn level_format(style: ListStyle, level: u8) -> (&'static str, String) {
    let formats: &[&str] = match style {
        ListStyle::Bullet => {
            let glyphs = ["\u{2022}", "\u{25E6}", "\u{25AA}"];
            return ("bullet", glyphs[usize::from(level) % 3].to_owned());
        }
        ListStyle::Numbered => &["decimal"],
        ListStyle::Lettered => &["upperLetter", "lowerLetter", "lowerRoman"],
        ListStyle::Harvard => &["upperRoman", "upperLetter", "decimal", "lowerLetter"],
    };
    let format = formats[usize::from(level) % formats.len()];
    (format, format!("%{}.", level + 1))
}
