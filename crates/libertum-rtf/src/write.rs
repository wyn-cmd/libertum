//! Writing RTF 1.9.1 (PLAN §6.5).
//!
//! The writer emits a complete document: header, font table, colour table, style sheet,
//! list tables and the body. Every non-ASCII character is written as `\uN?` (signed UTF-16
//! code units, two for a surrogate pair), all text is escaped, and property changes are
//! grouped per paragraph and per run rather than written character by character.
//!
//! The generated tables come from the model, like the DOCX and ODT writers regenerate
//! `styles.xml` and `content.xml`: `\stylesheet` is built from [`StyleSheet`], the font table
//! from every family the document uses, and the colour table from every colour. Raw fragments
//! preserved by the reader are re-emitted from [`Rtf`](crate::Rtf)'s preamble and paragraph
//! snippets.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::ops::Range;

use libertum_model::{
    Align, Block, BlockId, CharFormat, CrossRef, CrossRefKind, Document, HeaderFooter, HfKind,
    HfVariant, ImageFormat, InlineImage, LineSpacing, Link, ListStyle, MIN_TABLE_COLUMN_PT, Note,
    NoteKind, Orientation, ParaFormat, Paragraph, ResolvedChar, ResolvedPara, Section, StyleId,
    StyleSheet, TabStopKind, Table, TableBorders, VerticalAlign, floor_char_boundary,
};

use crate::{HeaderKey, Rtf, Snippet};

/// Builds the whole RTF stream.
pub(crate) fn build(rtf: &Rtf) -> Vec<u8> {
    let document = &rtf.document;
    let ctx = Context {
        styles: &document.styles,
        fonts: FontTable::collect(document),
        colours: ColourTable::collect(document),
        lists: ListPlan::collect(document),
        snippets: &rtf.snippets,
        header_snippets: &rtf.header_snippets,
        stylesheet_extras: &rtf.stylesheet_extras,
    };

    let mut out = Vec::with_capacity(document.word_count() * 8 + 4096);
    put(&mut out, "{\\rtf1\\ansi\\ansicpg1252\\deff0\\uc1\n");
    write_font_table(&mut out, &ctx);
    write_colour_table(&mut out, &ctx);
    write_style_sheet(&mut out, &ctx);
    write_list_tables(&mut out, &ctx);
    for raw in &rtf.preamble {
        out.extend_from_slice(raw);
        out.push(b'\n');
    }
    write_body(&mut out, document, &ctx);
    out.push(b'}');
    out
}

struct Context<'a> {
    styles: &'a StyleSheet,
    fonts: FontTable,
    colours: ColourTable,
    lists: ListPlan,
    snippets: &'a HashMap<BlockId, Vec<Snippet>>,
    header_snippets: &'a HashMap<HeaderKey, Vec<Vec<u8>>>,
    stylesheet_extras: &'a [Vec<u8>],
}

// ---------------------------------------------------------------------- tables

#[derive(Default)]
struct FontTable {
    families: Vec<String>,
    lookup: HashMap<String, usize>,
}

impl FontTable {
    fn collect(document: &Document) -> Self {
        let mut table = Self::default();
        let default: &str = &document.styles.defaults.family;
        table.add(if default.is_empty() {
            "Cambria"
        } else {
            default
        });
        for style in &document.styles.paragraph {
            table.add(style.char.family.as_deref().unwrap_or(""));
        }
        for run in document.paragraphs().flat_map(|p| p.runs()) {
            table.add(run.format.family.as_deref().unwrap_or(""));
        }
        table
    }

    /// Adds a family that is not in the table yet. An empty name is no family.
    fn add(&mut self, family: &str) {
        if !family.is_empty() && !self.lookup.contains_key(family) {
            self.lookup.insert(family.to_owned(), self.families.len());
            self.families.push(family.to_owned());
        }
    }

    fn index(&self, family: &str) -> i32 {
        self.lookup.get(family).map_or(0, |index| *index as i32)
    }
}

struct ColourTable {
    /// Index 0 is RTF's "automatic" colour and is never emitted as an explicit entry.
    colours: Vec<[u8; 4]>,
    lookup: HashMap<[u8; 4], usize>,
}

impl ColourTable {
    fn collect(document: &Document) -> Self {
        let mut colours = Self {
            colours: vec![[0, 0, 0, 255]],
            lookup: HashMap::new(),
        };
        let defaults = &document.styles.defaults;
        colours.add(Some(defaults.colour));
        colours.add(defaults.highlight);
        for style in &document.styles.paragraph {
            colours.add(style.char.colour);
            colours.add(style.char.highlight.flatten());
        }
        for paragraph in document.paragraphs() {
            colours.add(paragraph.props.format.borders.map(|borders| borders.colour));
            for run in paragraph.runs() {
                colours.add(run.format.colour);
                colours.add(run.format.highlight.flatten());
            }
        }
        for table in document.body().iter().filter_map(Block::as_table) {
            colours.add(Some(table.borders.colour));
            for (row_index, row) in table.rows.iter().enumerate() {
                for cell in &row.cells {
                    // The resolved fill (the cell's own, else the table style's) is what is
                    // written.
                    colours.add(table.resolved_fill(row_index, cell));
                }
            }
        }
        colours
    }

    /// Adds a colour that is visible and not in the table yet.
    fn add(&mut self, colour: Option<[u8; 4]>) {
        if let Some(colour) = colour
            && colour[3] != 0
            && !self.lookup.contains_key(&colour)
        {
            self.lookup.insert(colour, self.colours.len());
            self.colours.push(colour);
        }
    }

    fn index(&self, colour: [u8; 4]) -> i32 {
        self.lookup.get(&colour).map_or(0, |index| *index as i32)
    }
}

/// The document's lists in order. List `n` (from 0) is written as `\lsN+1` with the list id
/// 1000 + `n`.
#[derive(Default)]
struct ListPlan {
    styles: Vec<ListStyle>,
    lookup: HashMap<(ListStyle, u64), i32>,
}

impl ListPlan {
    fn collect(document: &Document) -> Self {
        let mut plan = Self::default();
        for item in document.paragraphs().filter_map(|p| p.props.list) {
            if let Entry::Vacant(entry) = plan.lookup.entry((item.style, item.group)) {
                entry.insert(list_number(plan.styles.len()));
                plan.styles.push(item.style);
            }
        }
        plan
    }
}

/// The `\ls` number of list `index`.
fn list_number(index: usize) -> i32 {
    (index + 1).min(usize::from(u16::MAX)) as i32
}

// ---------------------------------------------------------------------- header tables

fn write_font_table(out: &mut Vec<u8>, ctx: &Context<'_>) {
    put(out, "{\\fonttbl\n");
    for (index, family) in ctx.fonts.families.iter().enumerate() {
        put(out, &format!("{{\\f{index}\\fcharset0 "));
        write_name(out, family);
        put(out, ";}\n");
    }
    put(out, "}\n");
}

/// Writes a font or style name. It ends at `;`, so a semicolon cannot be represented.
/// Everything else is ordinary RTF text.
fn write_name(out: &mut Vec<u8>, name: &str) {
    for character in name.chars() {
        match character {
            ';' | '\r' | '\n' => out.push(b' '),
            character => write_char(out, character),
        }
    }
}

fn write_colour_table(out: &mut Vec<u8>, ctx: &Context<'_>) {
    put(out, "{\\colortbl;");
    for [red, green, blue, _] in ctx.colours.colours.iter().skip(1) {
        put(out, &format!("\\red{red}\\green{green}\\blue{blue};"));
    }
    put(out, "}\n");
}

fn write_style_sheet(out: &mut Vec<u8>, ctx: &Context<'_>) {
    put(out, "{\\stylesheet\n");
    for (index, style) in ctx.styles.paragraph.iter().enumerate() {
        let id = StyleId(index as u32);
        out.push(b'{');
        ctrl_i(out, "s", index as i32);
        ctrl_i(out, "snext", style.next.unwrap_or(id).0 as i32);
        if index > 0 {
            let base = style.base.unwrap_or(StyleId::BODY);
            ctrl_i(out, "sbasedon", base.0 as i32);
        }
        if let Some(level) = style.outline_level {
            ctrl_i(out, "outlinelevel", i32::from(level.saturating_sub(1)));
        }
        let (char, para) = if index == 0 {
            (
                resolved_char_format(&ctx.styles.defaults).overlay(&style.char),
                resolved_para_format(&ctx.styles.para_defaults).overlay(&style.para),
            )
        } else {
            (style.char.clone(), style.para)
        };
        write_char_format(out, &char, ctx);
        write_para_format(out, &para, ctx.styles.defaults.size_pt);
        write_name(out, style_name(id, &style.name));
        put(out, ";}\n");
    }
    for raw in ctx.stylesheet_extras {
        out.extend_from_slice(raw);
        out.push(b'\n');
    }
    put(out, "}\n");
}

/// The name Word knows a built-in style by. Other styles keep their own.
fn style_name(id: StyleId, own: &str) -> &str {
    match id {
        StyleId::BODY => "Normal",
        StyleId::TITLE => "Title",
        StyleId::HEADING_1 => "heading 1",
        StyleId::HEADING_2 => "heading 2",
        StyleId::HEADING_3 => "heading 3",
        StyleId::HEADING_4 => "heading 4",
        StyleId::QUOTE => "Quote",
        _ => own,
    }
}

fn write_list_tables(out: &mut Vec<u8>, ctx: &Context<'_>) {
    if ctx.lists.styles.is_empty() {
        return;
    }
    put(out, "{\\*\\listtable\n");
    for (index, style) in ctx.lists.styles.iter().enumerate() {
        let list_id = 1000 + index;
        put(out, &format!("{{\\list\\listtemplateid{list_id} "));
        for level in 0..9u8 {
            write_list_level(out, *style, level);
        }
        put(out, &format!("\\listid{list_id}}}\n"));
    }
    put(out, "}\n{\\*\\listoverridetable\n");
    for index in 0..ctx.lists.styles.len() {
        let (list_id, ls) = (1000 + index, list_number(index));
        put(
            out,
            &format!("{{\\listoverride\\listid{list_id}\\listoverridecount0\\ls{ls}}}\n"),
        );
    }
    put(out, "}\n");
}

fn write_list_level(out: &mut Vec<u8>, style: ListStyle, level: u8) {
    let (nfc, template) = level_format(style, level);
    let indent = 720 * (i32::from(level) + 1);
    let numbers = if style == ListStyle::Bullet {
        ""
    } else {
        "\\'01"
    };
    put(
        out,
        &format!(
            "{{\\listlevel\\levelnfc{nfc}\\levelnfcn{nfc}\\leveljc0\\leveljcn0\
             \\levelfollow0\\levelstartat1\\levelspace0\\levelindent0\n\
             {{\\leveltext{template}}}\n\
             {{\\levelnumbers{numbers};}}\n\
             \\fi-360\\li{indent}\\lin{indent}\\jclisttab\\tx{indent}}}\n"
        ),
    );
}

/// `(levelnfc, raw leveltext destination body)`. The first byte of the level text is its
/// length. `\'00` is the level-number placeholder.
fn level_format(style: ListStyle, level: u8) -> (i32, &'static str) {
    const DECIMAL: &str = "\\'02\\'00.;";
    const PAREN: &str = "\\'03(\\'00);";
    let level = usize::from(level);
    match style {
        ListStyle::Bullet => (23, "\\'01\\'95;"),
        ListStyle::Numbered => ([0, 4, 2][level % 3], DECIMAL),
        ListStyle::Lettered => ([3, 4, 2][level % 3], DECIMAL),
        ListStyle::Harvard => [
            (1, DECIMAL),
            (3, DECIMAL),
            (0, DECIMAL),
            (4, DECIMAL),
            (0, PAREN),
            (4, PAREN),
            (2, DECIMAL),
        ][level % 7],
    }
}

// ---------------------------------------------------------------------- body

fn write_body(out: &mut Vec<u8>, document: &Document, ctx: &Context<'_>) {
    let default = Section::default();
    let section_at = |index: usize| document.sections.get(index).unwrap_or(&default);
    let mut section_index = 0usize;
    let mut first_paragraph = true;
    write_section_props(out, section_at(0));
    for block in document.body().iter() {
        match block {
            Block::Paragraph(paragraph) => {
                if paragraph.props.section_start
                    && !first_paragraph
                    && section_index + 1 < document.sections.len()
                {
                    write_section_furniture(out, section_at(section_index), section_index, ctx);
                    ctrl(out, "sect");
                    section_index += 1;
                    write_section_props(out, section_at(section_index));
                }
                write_paragraph(out, paragraph, false, ctx);
                first_paragraph = false;
            }
            Block::Table(table) => write_table(out, table, ctx),
        }
    }
    write_section_furniture(out, section_at(section_index), section_index, ctx);
}

fn write_section_props(out: &mut Vec<u8>, section: &Section) {
    let page = &section.page;
    ctrl(out, "sectd");
    ctrl_twips(out, "paperw", page.width_pt());
    ctrl_twips(out, "paperh", page.height_pt());
    ctrl_twips(out, "margl", page.margins.left);
    ctrl_twips(out, "margr", page.margins.right);
    ctrl_twips(out, "margt", page.margins.top);
    ctrl_twips(out, "margb", page.margins.bottom);
    ctrl_twips(out, "headery", section.header_distance_pt);
    ctrl_twips(out, "footery", section.footer_distance_pt);
    ctrl(
        out,
        match page.orientation {
            Orientation::Landscape => "landscape",
            Orientation::Portrait => "portrait",
        },
    );
    if section.columns > 1 {
        ctrl_i(out, "cols", i32::from(section.columns));
        ctrl_twips(out, "colsx", section.column_gutter_pt);
    }
    if section.headers.different_first || section.footers.different_first {
        ctrl(out, "titlepg");
    }
    if let Some(start) = section.first_page_number {
        ctrl_i(out, "pgnstart", start as i32);
    }
}

fn write_section_furniture(
    out: &mut Vec<u8>,
    section: &Section,
    section_index: usize,
    ctx: &Context<'_>,
) {
    for (kind, word, set) in [
        (HfKind::Header, "header", &section.headers),
        (HfKind::Footer, "footer", &section.footers),
    ] {
        // A first or even page variant that is switched on but empty shows the default one.
        let default = set.default.as_ref();
        let first = set.first.as_ref().or(default);
        let even = set.even.as_ref().or(default);
        for (variant, side, content) in [
            (HfVariant::Default, "", default),
            (HfVariant::First, "f", first.filter(|_| set.different_first)),
            (
                HfVariant::Even,
                "l",
                even.filter(|_| set.different_even_odd),
            ),
        ] {
            if let Some(content) = content {
                let raw = ctx.header_snippets.get(&(section_index, kind, variant));
                put(out, "{\\");
                put(out, word);
                put(out, side);
                put(out, " \\pard \\plain ");
                write_furniture(out, content);
                for raw in raw.into_iter().flatten() {
                    out.extend_from_slice(raw);
                }
                out.push(b'}');
            }
        }
    }
}

/// Writes a header's or footer's paragraph, with its page tokens as fields.
fn write_furniture(out: &mut Vec<u8>, furniture: &HeaderFooter) {
    write_align(out, furniture.align);
    for (index, part) in furniture.text.split("{pages}").enumerate() {
        if index > 0 {
            open_field(out, "NUMPAGES");
            put(out, "1}}");
        }
        for (index, text) in part.split("{page}").enumerate() {
            if index > 0 {
                open_field(out, "PAGE");
                put(out, "1}}");
            }
            write_text(out, text);
        }
    }
    ctrl(out, "par");
}

/// Opens a field and its `\fldrslt` group. The caller writes the cached text and closes both
/// groups with `}}`.
fn open_field(out: &mut Vec<u8>, instruction: &str) {
    put(out, r"{\field{\*\fldinst ");
    write_text(out, instruction);
    put(out, r"}{\fldrslt ");
}

fn write_paragraph(out: &mut Vec<u8>, paragraph: &Paragraph, in_table: bool, ctx: &Context<'_>) {
    out.push(b'{');
    ctrl(out, "pard");
    ctrl(out, "plain");
    ctrl_i(out, "s", paragraph.props.style.0 as i32);
    if in_table {
        ctrl(out, "intbl");
    }
    write_para_format(out, &paragraph.props.format, ctx.styles.defaults.size_pt);
    if paragraph.props.page_break_before {
        ctrl(out, "pagebb");
    }
    if let Some(item) = paragraph.props.list
        && let Some(ls) = ctx.lists.lookup.get(&(item.style, item.group))
    {
        ctrl_i(out, "ls", *ls);
        ctrl_i(out, "ilvl", i32::from(item.level));
    }
    if let Some(level) = paragraph.props.outline_level {
        ctrl_i(out, "outlinelevel", i32::from(level.saturating_sub(1)));
    }
    let base = ctx.styles.resolve_char(paragraph.props.style);
    write_char_format(out, &resolved_char_format(&base), ctx);
    write_paragraph_content(out, paragraph, &base, ctx);
    ctrl(out, "par");
    out.push(b'}');
}

fn write_paragraph_content(
    out: &mut Vec<u8>,
    paragraph: &Paragraph,
    base: &ResolvedChar,
    ctx: &Context<'_>,
) {
    // Notes, pictures, fields and raw fragments are written where they are anchored, so the
    // text is cut there. An offset that is past the end (or inside a character) is snapped to
    // the nearest position before it, which for a past-the-end offset is the paragraph end.
    let text = paragraph.text();
    let snap = |offset: usize| floor_char_boundary(text, offset);
    let snap_range = |range: &Range<usize>| {
        let (start, end) = (snap(range.start), snap(range.end));
        (start < end).then_some((start, end))
    };
    let snippets = ctx
        .snippets
        .get(&paragraph.id)
        .map_or(&[][..], Vec::as_slice);
    // A cross-reference or a hyperlink is a field whose cached result is the text in its range,
    // so the range ends are boundaries too and the field group wraps the pieces between them.
    let refs: Vec<_> = paragraph
        .cross_refs()
        .iter()
        .filter_map(|cross_ref| Some((snap_range(&cross_ref.range)?, cross_ref)))
        .collect();
    let links: Vec<_> = paragraph
        .links()
        .iter()
        .filter_map(|link| Some((snap_range(&link.range)?, link)))
        .collect();

    let mut boundaries: Vec<usize> = Vec::with_capacity(paragraph.runs().len() * 2 + 4);
    boundaries.extend([0, text.len()]);
    for run in paragraph.runs() {
        boundaries.push(run.range.start.min(text.len()));
        boundaries.push(run.range.end.min(text.len()));
    }
    boundaries.extend(snippets.iter().map(|snippet| snap(snippet.offset)));
    boundaries.extend(paragraph.notes().iter().map(|note| snap(note.offset)));
    boundaries.extend(paragraph.bookmarks().iter().map(|mark| snap(mark.offset)));
    boundaries.extend(paragraph.images().iter().map(|image| snap(image.offset)));
    let ranges = refs
        .iter()
        .map(|(range, _)| *range)
        .chain(links.iter().map(|(range, _)| *range));
    boundaries.extend(ranges.clone().flat_map(|(start, end)| [start, end]));
    boundaries.sort_unstable();
    boundaries.dedup();

    for (index, &start) in boundaries.iter().enumerate() {
        for _ in ranges.clone().filter(|(_, end)| *end == start) {
            put(out, "}}");
        }
        for snippet in snippets.iter().filter(|s| snap(s.offset) == start) {
            out.extend_from_slice(&snippet.raw);
        }
        for note in paragraph.notes().iter().filter(|n| snap(n.offset) == start) {
            write_note(out, note);
        }
        for mark in paragraph
            .bookmarks()
            .iter()
            .filter(|b| snap(b.offset) == start)
        {
            write_bookmark(out, &mark.name);
        }
        for image in paragraph
            .images()
            .iter()
            .filter(|i| snap(i.offset) == start)
        {
            write_picture(out, image);
        }
        for (_, cross_ref) in refs.iter().filter(|((begin, _), _)| *begin == start) {
            write_cross_ref_open(out, cross_ref);
        }
        for (_, link) in links.iter().filter(|((begin, _), _)| *begin == start) {
            write_link_open(out, link);
        }
        let Some(&end) = boundaries.get(index + 1) else {
            break;
        };
        let run = paragraph
            .runs()
            .iter()
            .find(|run| run.range.contains(&start));
        let controls = run.map_or_else(Vec::new, |run| run_controls(&run.format, base, ctx));
        if controls.is_empty() {
            write_text(out, &text[start..end]);
        } else {
            out.push(b'{');
            out.extend_from_slice(&controls);
            write_text(out, &text[start..end]);
            out.push(b'}');
        }
    }
}

/// Opens a `HYPERLINK` field. An internal link (`#name`) is `HYPERLINK \l "name"`.
fn write_link_open(out: &mut Vec<u8>, link: &Link) {
    let instruction = match link.bookmark() {
        Some(name) => format!("HYPERLINK \\l \"{}\"", name.replace('"', "'")),
        None => format!("HYPERLINK \"{}\"", link.url.replace('"', "%22")),
    };
    open_field(out, &instruction);
}

/// Opens a `REF` or `PAGEREF` field.
fn write_cross_ref_open(out: &mut Vec<u8>, cross_ref: &CrossRef) {
    let word = match cross_ref.kind {
        CrossRefKind::Text => "REF",
        CrossRefKind::Page => "PAGEREF",
    };
    let target = &cross_ref.target;
    let needs_quotes =
        target.is_empty() || target.contains(|c: char| c.is_whitespace() || c == '"');
    let quote = if needs_quotes { "\"" } else { "" };
    let target = target.replace('"', "'");
    // `\h` makes the field a link in Word; the backslash is escaped like any text.
    open_field(out, &format!("{word} {quote}{target}{quote} \\h "));
}

/// Writes one picture as a bare `{\pict ...}` group at its anchor. Word, WordPad, LibreOffice
/// and Pages all read this oldest form. `{\*\shppict}` only adds a shape wrapper that older
/// readers need a `\nonshppict` fallback for, which Libertum has no second encoding to put
/// in. The size is written as pixels (`\picw`/`\pich`, for the bytes) and as the displayed
/// size in twips (`\picwgoal`/`\pichgoal`). The scale is 100 %. Alt text and name travel in
/// a `\*\picprop` shape-property group that readers without it skip. The payload is hex, 64
/// bytes per line.
fn write_picture(out: &mut Vec<u8>, image: &InlineImage) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let media = &image.media;
    put(out, r"{\pict");
    put(
        out,
        match media.format() {
            ImageFormat::Png => r"\pngblip",
            ImageFormat::Jpeg => r"\jpegblip",
        },
    );
    ctrl_i(out, "picscalex", 100);
    ctrl_i(out, "picscaley", 100);
    ctrl_i(out, "picw", media.width_px().min(i32::MAX as u32) as i32);
    ctrl_i(out, "pich", media.height_px().min(i32::MAX as u32) as i32);
    ctrl_twips(out, "picwgoal", image.width_pt);
    ctrl_twips(out, "pichgoal", image.height_pt);
    if !image.alt.is_empty() || !image.name.is_empty() {
        put(out, r"{\*\picprop");
        for (key, value) in [("wzName", &image.name), ("wzDescription", &image.alt)] {
            if !value.is_empty() {
                put(out, &format!(r"{{\sp{{\sn {key}}}{{\sv "));
                write_text(out, value);
                put(out, "}}");
            }
        }
        out.push(b'}');
    }
    out.push(b'\n');
    let bytes = media.bytes();
    out.reserve(bytes.len() * 2 + bytes.len() / 32 + 4);
    for line in bytes.chunks(64) {
        for &byte in line {
            out.push(HEX[usize::from(byte >> 4)]);
            out.push(HEX[usize::from(byte & 15)]);
        }
        out.push(b'\n');
    }
    out.push(b'}');
}

/// Writes a bookmark as the adjacent `{\*\bkmkstart Name}` and `{\*\bkmkend Name}` groups
/// that Word uses. Libertum stores a point, so the end group follows the start immediately.
fn write_bookmark(out: &mut Vec<u8>, name: &str) {
    for word in ["bkmkstart", "bkmkend"] {
        put(out, r"{\*");
        ctrl(out, word);
        write_text(out, name);
        out.push(b'}');
    }
}

/// Writes one note as a `{\footnote …}` or `{\endnote …}` destination group. The group marks
/// where the reference sits. The note body is plain text, matching the model.
fn write_note(out: &mut Vec<u8>, note: &Note) {
    out.push(b'{');
    // Word's RTF has no `\endnote` destination: it writes every note as `\footnote` and adds
    // `\ftnalt` for an endnote. That is also what our reader recognises.
    ctrl(out, "footnote");
    if note.kind == NoteKind::Endnote {
        ctrl(out, "ftnalt");
    }
    ctrl(out, "pard");
    ctrl(out, "plain");
    // `\chftn` is the reference mark a reader such as Word expects at the start of the note's
    // first paragraph. Libertum regenerates numbering, so the mark is not stored in the model.
    ctrl(out, "chftn");
    write_text(out, &note.text);
    out.push(b'}');
}

// ---------------------------------------------------------------------- tables in the body

fn write_table(out: &mut Vec<u8>, table: &Table, ctx: &Context<'_>) {
    let columns = table.widths_pt.len().max(1);
    if let Some(style) = &table.style {
        // An ignorable destination before the first row: Word and other readers skip it, and
        // Libertum's reader maps it back to the built-in table style.
        put(out, r"{\*\libertumtblstyle ");
        write_text(out, &style.name);
        out.push(b'}');
    }
    for (row_index, row) in table.rows.iter().enumerate() {
        ctrl(out, "trowd");
        if row_index < usize::from(table.header_rows) {
            ctrl(out, "trhdr");
        }
        if row.keep_together {
            ctrl(out, "trkeep");
        }
        if row.min_height_pt > 0.0 {
            ctrl_twips(out, "trrh", row.min_height_pt);
        }
        write_table_borders(out, &table.borders, ctx);
        // Right edge of every grid column, in twips.
        let mut edge = 0.0f32;
        let edges: Vec<i32> = (0..columns)
            .map(|column| {
                edge += table.widths_pt.get(column).unwrap_or(&MIN_TABLE_COLUMN_PT);
                twips(edge)
            })
            .collect();
        let edge_of = |column: usize| edges.get(column).or(edges.last()).copied().unwrap_or(0);
        // Cell definitions. In RTF each cell's properties (merge, shading) come *before* its
        // `\cellx` edge, and every definition precedes the first cell's content; Word ignores
        // them anywhere else.
        let mut column = 0usize;
        for cell in &row.cells {
            let span = usize::from(cell.col_span.max(1));
            let vertical_first = row_index + 1 < table.rows.len()
                && table
                    .cell_at_column(row_index + 1, column)
                    .is_some_and(|(_, below)| below.merged_into_above);
            if cell.merged_into_above {
                ctrl(out, "clvmrg");
            } else if vertical_first {
                ctrl(out, "clvmgf");
            }
            // The resolved fill is written, so a reader without Libertum's table styles still
            // shows the banding; the style name travels in `\*\libertumtblstyle` instead.
            if let Some(fill) = table.resolved_fill(row_index, cell) {
                ctrl_i(out, "clcbpat", ctx.colours.index(fill));
            }
            ctrl(out, "clvertalt");
            if span > 1 {
                ctrl(out, "clmgf");
            }
            ctrl_i(out, "cellx", edge_of(column));
            // A horizontally merged cell is stored as one model cell covering several grid
            // columns. RTF needs a cell for each covered column: the first carries the text,
            // the rest are empty continuations.
            for covered in 1..span {
                ctrl(out, "clmrg");
                ctrl(out, "clvertalt");
                ctrl_i(out, "cellx", edge_of(column + covered));
            }
            column += span;
        }
        // Grid columns beyond the row's cells keep their edges so the widths survive.
        for trailing in column..columns {
            ctrl_i(out, "cellx", edge_of(trailing));
        }
        for cell in &row.cells {
            for paragraph in &cell.paragraphs {
                write_paragraph(out, paragraph, true, ctx);
            }
            ctrl(out, "cell");
            for _ in 1..usize::from(cell.col_span.max(1)) {
                put(out, "{\\pard\\plain\\intbl\\par }");
                ctrl(out, "cell");
            }
        }
        ctrl(out, "row");
    }
    ctrl(out, "pard");
}

fn write_table_borders(out: &mut Vec<u8>, borders: &TableBorders, ctx: &Context<'_>) {
    if !borders.is_visible() {
        return;
    }
    let width = twips(borders.width_pt).max(1);
    let colour = ctx.colours.index(borders.colour);
    for (side, drawn) in [
        ("trbrdrt", borders.outer),
        ("trbrdrl", borders.outer),
        ("trbrdrb", borders.outer),
        ("trbrdrr", borders.outer),
        ("trbrdrh", borders.inner),
        ("trbrdrv", borders.inner),
    ] {
        if drawn {
            ctrl(out, side);
            ctrl(out, "brdrs");
            ctrl_i(out, "brdrw", width);
            ctrl_i(out, "brdrcf", colour);
        }
    }
}

// ---------------------------------------------------------------------- formatting

fn resolved_char_format(resolved: &ResolvedChar) -> CharFormat {
    CharFormat {
        family: Some(resolved.family.clone()),
        size_pt: Some(resolved.size_pt),
        weight: Some(resolved.weight),
        italic: Some(resolved.italic),
        underline: Some(resolved.underline),
        strikethrough: Some(resolved.strikethrough),
        colour: Some(resolved.colour),
        highlight: resolved.highlight.map(Some),
        vertical: Some(resolved.vertical),
        letter_spacing_pt: Some(resolved.letter_spacing_pt),
        ligatures: Some(resolved.ligatures),
    }
}

fn resolved_para_format(resolved: &ResolvedPara) -> ParaFormat {
    ParaFormat {
        align: Some(resolved.align),
        indent_left_pt: Some(resolved.indent_left_pt),
        indent_right_pt: Some(resolved.indent_right_pt),
        indent_first_pt: Some(resolved.indent_first_pt),
        space_before_pt: Some(resolved.space_before_pt),
        space_after_pt: Some(resolved.space_after_pt),
        line_spacing: Some(resolved.line_spacing),
        keep_with_next: Some(resolved.keep_with_next),
        keep_together: Some(resolved.keep_together),
        widow_control: Some(resolved.widow_control),
        hyphenate: Some(resolved.hyphenate),
        borders: None,
        tab_stops: resolved.tab_stops,
    }
}

fn write_char_format(out: &mut Vec<u8>, format: &CharFormat, ctx: &Context<'_>) {
    if let Some(family) = format.family.as_deref()
        && !family.is_empty()
    {
        ctrl_i(out, "f", ctx.fonts.index(family));
    }
    if let Some(size) = format.size_pt {
        ctrl_i(out, "fs", (size * 2.0).round().clamp(1.0, 32767.0) as i32);
    }
    if let Some(weight) = format.weight {
        ctrl_flag(out, "b", weight >= 600);
    }
    if let Some(italic) = format.italic {
        ctrl_flag(out, "i", italic);
    }
    if let Some(underline) = format.underline {
        ctrl(out, if underline { "ul" } else { "ulnone" });
    }
    if let Some(strike) = format.strikethrough {
        ctrl_flag(out, "strike", strike);
    }
    match format.vertical {
        Some(VerticalAlign::Baseline) => ctrl(out, "nosupersub"),
        Some(VerticalAlign::Superscript) => ctrl(out, "super"),
        Some(VerticalAlign::Subscript) => ctrl(out, "sub"),
        None => {}
    }
    if let Some(colour) = format.colour {
        ctrl_i(out, "cf", ctx.colours.index(colour));
    }
    if let Some(highlight) = format.highlight {
        let index = highlight.map_or(0, |colour| ctx.colours.index(colour));
        ctrl_i(out, "highlight", index);
    }
    if let Some(spacing) = format.letter_spacing_pt {
        ctrl_i(out, "expnd", (spacing * 20.0).round() as i32);
    }
}

fn write_para_format(out: &mut Vec<u8>, format: &ParaFormat, default_size_pt: f32) {
    if let Some(align) = format.align {
        write_align(out, align);
    }
    for (name, length) in [
        ("li", format.indent_left_pt),
        ("ri", format.indent_right_pt),
        ("fi", format.indent_first_pt),
        ("sb", format.space_before_pt),
        ("sa", format.space_after_pt),
    ] {
        if let Some(points) = length {
            ctrl_twips(out, name, points);
        }
    }
    if let Some(spacing) = format.line_spacing {
        let (height, multiple) = match spacing {
            LineSpacing::Multiple(multiple) => ((multiple * 240.0).round().max(1.0) as i32, 1),
            LineSpacing::Exactly(points) => (twips(points).max(1), 0),
            LineSpacing::AtLeast(points) => (-twips(points).max(1), 0),
            LineSpacing::Leading(extra) => {
                let height = (default_size_pt * 1.2 + extra).max(1.0);
                (twips(height).max(1), 0)
            }
        };
        ctrl_i(out, "sl", height);
        ctrl_i(out, "slmult", multiple);
    }
    if let Some(keep) = format.keep_together {
        ctrl_flag(out, "keep", keep);
    }
    if let Some(keep) = format.keep_with_next {
        ctrl_flag(out, "keepn", keep);
    }
    if let Some(widow) = format.widow_control {
        ctrl(out, if widow { "widctlpar" } else { "nowidctlpar" });
    }
    if let Some(hyphenate) = format.hyphenate {
        ctrl_i(out, "hyphpar", i32::from(hyphenate));
    }
    for stop in format.tab_stops.iter().flat_map(|stops| stops.iter()) {
        ctrl(
            out,
            match stop.kind {
                TabStopKind::Left => "tql",
                TabStopKind::Centre => "tqc",
                TabStopKind::Right => "tqr",
                TabStopKind::Decimal => "tqd",
            },
        );
        ctrl_twips(out, "tx", stop.position_pt);
    }
}

fn write_align(out: &mut Vec<u8>, align: Align) {
    ctrl(
        out,
        match align {
            Align::Start => "ql",
            Align::Centre => "qc",
            Align::End => "qr",
            Align::Justify => "qj",
        },
    );
}

/// The controls for what a run changes from its paragraph's style.
fn run_controls(format: &CharFormat, base: &ResolvedChar, ctx: &Context<'_>) -> Vec<u8> {
    let differs = |value: &f32, inherited: f32| (value - inherited).abs() > 0.001;
    let changed = CharFormat {
        family: format.family.clone().filter(|f| *f != base.family),
        size_pt: format.size_pt.filter(|size| differs(size, base.size_pt)),
        weight: (format.weight).filter(|weight| (*weight >= 600) != base.is_bold()),
        italic: format.italic.filter(|on| *on != base.italic),
        underline: format.underline.filter(|on| *on != base.underline),
        strikethrough: format.strikethrough.filter(|on| *on != base.strikethrough),
        colour: format.colour.filter(|colour| *colour != base.colour),
        highlight: format.highlight.filter(|colour| *colour != base.highlight),
        vertical: format.vertical.filter(|align| *align != base.vertical),
        letter_spacing_pt: (format.letter_spacing_pt)
            .filter(|spacing| differs(spacing, base.letter_spacing_pt)),
        ligatures: None,
    };
    let mut out = Vec::new();
    write_char_format(&mut out, &changed, ctx);
    out
}

// ---------------------------------------------------------------------- text and tokens

/// Appends RTF source as it is.
fn put(out: &mut Vec<u8>, source: &str) {
    out.extend_from_slice(source.as_bytes());
}

fn ctrl(out: &mut Vec<u8>, name: &str) {
    out.push(b'\\');
    put(out, name);
    out.push(b' ');
}

fn ctrl_i(out: &mut Vec<u8>, name: &str, value: i32) {
    out.push(b'\\');
    put(out, name);
    put(out, &value.to_string());
    out.push(b' ');
}

/// A control word whose parameter is a length.
fn ctrl_twips(out: &mut Vec<u8>, name: &str, points: f32) {
    ctrl_i(out, name, twips(points));
}

fn ctrl_flag(out: &mut Vec<u8>, name: &str, on: bool) {
    if on {
        ctrl(out, name);
    } else {
        ctrl_i(out, name, 0);
    }
}

fn twips(points: f32) -> i32 {
    if points.is_finite() {
        (points * 20.0).round() as i32
    } else {
        0
    }
}

fn write_text(out: &mut Vec<u8>, text: &str) {
    for character in text.chars() {
        match character {
            '\t' => put(out, "\\tab "),
            '\n' | '\r' => put(out, "\\line "),
            character => write_char(out, character),
        }
    }
}

/// Writes one character, escaped if RTF needs it. One outside printable ASCII becomes one or
/// two `\uN?` escapes (signed UTF-16 code units).
fn write_char(out: &mut Vec<u8>, character: char) {
    match character {
        '\\' | '{' | '}' => out.extend([b'\\', character as u8]),
        ' '..='\x7F' => out.push(character as u8),
        _ => {
            for unit in character.encode_utf16(&mut [0; 2]) {
                put(out, &format!("\\u{}?", *unit as i16));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(text: &str) -> String {
        let mut out = Vec::new();
        write_text(&mut out, text);
        String::from_utf8(out).expect("ASCII RTF")
    }

    #[test]
    fn escapes_braces_and_backslashes() {
        assert_eq!(written(r"a{b}c\d"), r"a\{b\}c\\d");
    }

    #[test]
    fn tabs_become_control_words() {
        assert_eq!(written("a\tb"), "a\\tab b");
    }

    #[test]
    fn non_ascii_is_written_as_signed_unicode_units() {
        assert_eq!(written("é"), "\\u233?");
        assert_eq!(written("•"), "\\u8226?");
    }

    #[test]
    fn a_surrogate_pair_uses_two_unicode_units() {
        assert_eq!(written("😀"), "\\u-10179?\\u-8704?");
    }

    #[test]
    fn run_controls_only_write_what_differs_from_the_style() {
        let styles = StyleSheet::with_defaults("Georgia", 12.0);
        let ctx = Context {
            styles: &styles,
            fonts: FontTable::collect(&Document::new()),
            colours: ColourTable::collect(&Document::new()),
            lists: ListPlan::collect(&Document::new()),
            snippets: &HashMap::new(),
            header_snippets: &HashMap::new(),
            stylesheet_extras: &[],
        };
        let base = styles.resolve_char(StyleId::BODY);
        let controls = run_controls(&CharFormat::bold(), &base, &ctx);
        assert_eq!(String::from_utf8(controls).expect("ASCII"), "\\b ");
        let controls = run_controls(
            &CharFormat {
                size_pt: Some(18.0),
                ..CharFormat::default()
            },
            &base,
            &ctx,
        );
        assert_eq!(String::from_utf8(controls).expect("ASCII"), "\\fs36 ");
    }
}
