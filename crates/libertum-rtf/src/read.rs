//! Reading an RTF stream into the model (PLAN §6.5).
//!
//! The reader walks the byte tokens once. It never builds a tree for the whole stream: a
//! paragraph is accumulated as it arrives, then added to the block list (or the current table
//! cell) and forgotten. Groups save and restore the formatting state, as RTF specifies.
//!
//! Unknown groups and control words are copied as raw bytes. A fragment met inside body text
//! is attached to the paragraph being built at the byte offset where it appeared. A fragment
//! met at top level goes to the document preamble. A fragment inside a header or footer is
//! attached to that furniture variant.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::{Arc, LazyLock};

use libertum_model::{
    Align, Block, BlockId, Bookmark, CharFormat, CrossRef, CrossRefKind, Document, HeaderFooter,
    HeadersFooters, HfKind, HfVariant, InlineImage, LineSpacing, Link, ListItem, ListStyle,
    MAX_LIST_LEVEL, MIN_TABLE_COLUMN_PT, Media, Note, NoteKind, Orientation, ParaFormat, ParaProps,
    Paragraph, ParagraphStyle, ResolvedChar, Run, Section, StyleId, StyleSheet, TabStop,
    TabStopKind, Table, TableBorders, TableCell, TableRow, TableStyle, VerticalAlign,
};

use crate::encoding::TextDecoder;
use crate::token::{Token, Tokenizer, hex_value};
use crate::{HeaderKey, Rtf, RtfError, Snippet};

/// Deepest group nesting accepted. RTF has no limit. This keeps a malicious or broken file
/// from exhausting the stack and is far deeper than any real document.
const MAX_GROUP_DEPTH: u32 = 128;

pub(crate) fn read(bytes: &[u8]) -> Result<Rtf, RtfError> {
    let mut reader = Reader {
        tokenizer: Tokenizer::new(bytes),
        uc: 1,
        next_id: 1,
        ..Reader::default()
    };
    reader.run()?;
    Ok(reader.finish())
}

/// Where text currently goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Sink {
    #[default]
    Body,
    Header,
    /// Inside a `\footnote`/`\endnote` destination: text goes to the note being built.
    Note,
}

/// A note destination being accumulated as plain text.
struct NoteBuilder {
    kind: NoteKind,
    /// Byte offset in the paragraph text where the reference was met.
    offset: usize,
    text: String,
    /// Whether the source applied formatting to the note. That is flattened away.
    styled: bool,
}

/// The paragraph properties the reader tracks. They persist across `\par`, as RTF paragraph
/// formatting does. `\pard` resets them.
#[derive(Clone, Debug, Default)]
struct ParaState {
    format: ParaFormat,
    style: StyleId,
    outline_level: Option<u8>,
    list: Option<ListItem>,
}

/// Paragraph controls that only mean something together with another one: `\sl` with
/// `\slmult`, and a tab kind with the `\tx` after it.
#[derive(Default)]
struct PendingControls {
    sl_twips: Option<i32>,
    sl_mult: i32,
    tab_kind: TabStopKind,
}

impl PendingControls {
    fn set_line_spacing(&self, format: &mut ParaFormat) {
        let Some(twips) = self.sl_twips else {
            return;
        };
        format.line_spacing = Some(if self.sl_mult != 0 {
            LineSpacing::Multiple((twips.abs() as f32 / 240.0).max(0.1))
        } else if twips < 0 {
            LineSpacing::AtLeast((-twips) as f32 / 20.0)
        } else {
            LineSpacing::Exactly(twips as f32 / 20.0)
        });
    }
}

/// One paragraph being accumulated.
struct PendingParagraph {
    id: BlockId,
    text: String,
    runs: Vec<Run>,
    props: ParaProps,
    snippets: Vec<Snippet>,
    notes: Vec<Note>,
    bookmarks: Vec<Bookmark>,
    images: Vec<InlineImage>,
    cross_refs: Vec<CrossRef>,
    links: Vec<Link>,
}

impl PendingParagraph {
    fn new(id: BlockId, props: ParaProps) -> Self {
        Self {
            id,
            text: String::new(),
            runs: Vec::new(),
            props,
            snippets: Vec::new(),
            notes: Vec::new(),
            bookmarks: Vec::new(),
            images: Vec::new(),
            cross_refs: Vec::new(),
            links: Vec::new(),
        }
    }

    fn append(&mut self, text: &str, format: CharFormat) {
        let start = self.text.len();
        self.text.push_str(text);
        self.runs.push(Run {
            range: start..self.text.len(),
            format,
        });
    }

    fn into_paragraph(self) -> Paragraph {
        let mut paragraph =
            Paragraph::with_runs(self.id, self.text, self.runs).with_props(self.props);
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
        if !self.links.is_empty() {
            paragraph.set_links(self.links);
        }
        paragraph
    }
}

/// A header or footer being accumulated as plain text (the model's furniture is one paragraph).
struct HeaderBuilder {
    text: String,
    align: Align,
    paragraphs: usize,
    target: (HfKind, HfVariant),
}

/// A style definition from `\stylesheet`.
#[derive(Clone, Debug, Default)]
struct StyleDef {
    index: i32,
    name: String,
    based_on: Option<i32>,
    next: Option<i32>,
    char: CharFormat,
    para: ParaFormat,
    outline: Option<u8>,
}

/// Table cell merge flags from `\clmgf`/`\clmrg`/`\clvmgf`/`\clvmrg`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct MergeFlags {
    h_first: bool,
    h_continue: bool,
    v_first: bool,
    v_continue: bool,
    fill: Option<[u8; 4]>,
}

/// Table border state from `\trbrdr*`, `\brdrw` and `\brdrcf`.
#[derive(Clone, Copy, Debug, Default)]
struct BorderFlags {
    outer: bool,
    inner: bool,
    width_twips: Option<i32>,
    colour: Option<[u8; 4]>,
}

#[derive(Default)]
struct TableBuilder {
    rows: Vec<TableRow>,
    widths: Vec<f32>,
    /// The row between `\trowd` and `\row`.
    row: Option<RowBuilder>,
    /// A row without `\trhdr` was read, so later rows are not header rows.
    past_header: bool,
    header_rows: u8,
    borders: BorderFlags,
    /// Name from a `{\*\libertumtblstyle ...}` group that preceded the first row.
    style_name: Option<String>,
}

impl TableBuilder {
    /// Adds columns until there are at least `columns`, sharing the width out equally.
    fn ensure_columns(&mut self, columns: usize) {
        if self.widths.len() < columns {
            let total = self.widths.iter().sum::<f32>().max(72.0 * columns as f32);
            let each = (total / columns as f32).max(MIN_TABLE_COLUMN_PT);
            self.widths.resize(columns, each);
        }
    }
}

#[derive(Default)]
struct RowBuilder {
    cellx: Vec<f32>,
    left: f32,
    cells: Vec<TableCell>,
    /// The paragraphs of the cell being read.
    paragraphs: Vec<Paragraph>,
    header: bool,
    /// `\trkeep` seen.
    keep: bool,
    min_height_pt: f32,
    /// Properties set since the last `\cellx` or `\cell`.
    merge: MergeFlags,
    /// The cell definitions of the row: the properties that preceded each `\cellx`.
    defs: Vec<MergeFlags>,
    /// `\cell` marks seen.
    cells_done: usize,
    merge_open: bool,
}

impl RowBuilder {
    /// The properties of the next cell. RTF puts them before the cell's `\cellx` (recorded in
    /// `defs`). Files written by earlier Libertum versions put them just before the cell's
    /// content instead, which is `merge`.
    fn next_cell_flags(&mut self) -> MergeFlags {
        let defined = self.defs.get(self.cells_done).copied().unwrap_or_default();
        self.cells_done += 1;
        let pending = std::mem::take(&mut self.merge);
        if defined == MergeFlags::default() {
            pending
        } else {
            defined
        }
    }

    /// Adds a cell holding the paragraphs read since the last one.
    fn push_cell(&mut self, flags: MergeFlags) {
        self.cells.push(TableCell {
            col_span: 1,
            merged_into_above: flags.v_continue,
            paragraphs: std::mem::take(&mut self.paragraphs),
            fill: flags.fill,
        });
    }
}

/// Plain text gathered from a metadata group, and how many fallback bytes of the last `\uN`
/// are still to be skipped.
#[derive(Default)]
struct PlainText {
    text: String,
    fallback: usize,
}

#[derive(Default)]
struct Reader<'a> {
    tokenizer: Tokenizer<'a>,
    decoder: TextDecoder,
    uc: u32,
    fallback: u32,
    fonts: HashMap<i32, String>,
    deff: i32,
    colours: Vec<[u8; 4]>,
    styles: Vec<StyleDef>,
    stylesheet_extras: Vec<Vec<u8>>,
    style_ids: HashMap<i32, StyleId>,
    lists: HashMap<i32, ListStyle>,
    overrides: HashMap<i32, i32>,
    blocks: Vec<Block>,
    sections: Vec<Section>,
    section: Section,
    paper_w: Option<f32>,
    paper_h: Option<f32>,
    landscape: Option<bool>,
    pending_section_start: bool,
    pending_page_break: bool,
    section_touched: bool,
    para: ParaState,
    list_level: u8,
    char_state: CharFormat,
    pending_controls: PendingControls,
    current: Option<PendingParagraph>,
    table: Option<TableBuilder>,
    sink: Sink,
    note: Option<NoteBuilder>,
    header: Option<HeaderBuilder>,
    field_instruction: String,
    /// A table style name read ahead of the table it belongs to.
    pending_table_style: Option<String>,
    /// Pictures read so far (to tell whether a `\shppict` group held one).
    pictures_read: usize,
    /// A `\shppict` group just produced a picture, so a directly following `\nonshppict`
    /// fallback is skipped.
    shppict_done: bool,
    preamble: Vec<Vec<u8>>,
    snippets: HashMap<BlockId, Vec<Snippet>>,
    header_snippets: HashMap<HeaderKey, Vec<Vec<u8>>>,
    warnings: Vec<String>,
    next_id: u64,
}

impl<'a> Reader<'a> {
    fn alloc_id(&mut self) -> BlockId {
        let id = BlockId(self.next_id);
        self.next_id += 1;
        id
    }

    // ------------------------------------------------------------------ groups

    fn run(&mut self) -> Result<(), RtfError> {
        let start = self.tokenizer.position();
        match self.tokenizer.next_token()? {
            Some(Token::GroupStart) => self.parse_contents(0),
            Some(token) => {
                self.handle_token(token, start, 0)?;
                self.parse_until_eof()
            }
            None => Ok(()),
        }
    }

    /// Parses a stream that has no root group.
    fn parse_until_eof(&mut self) -> Result<(), RtfError> {
        loop {
            let start = self.tokenizer.position();
            match self.tokenizer.next_token()? {
                None => return Ok(()),
                Some(Token::GroupEnd) => {
                    return Err(RtfError::parse(start, "unexpected closing brace"));
                }
                Some(Token::GroupStart) => self.parse_nested_group(1)?,
                Some(token) => self.handle_token(token, start, 0)?,
            }
        }
    }

    /// Parses inside a group until its closing brace. `depth` is the nesting depth of the
    /// group being parsed (0 for the root).
    fn parse_contents(&mut self, depth: u32) -> Result<(), RtfError> {
        check_depth(depth, self.tokenizer.position())?;
        loop {
            let start = self.tokenizer.position();
            match self.tokenizer.next_token()? {
                None => {
                    return Err(RtfError::parse(
                        self.tokenizer.position(),
                        "unexpected end of the stream inside a group",
                    ));
                }
                Some(Token::GroupEnd) => return Ok(()),
                Some(Token::GroupStart) => self.parse_nested_group(depth + 1)?,
                Some(token) => self.handle_token(token, start, depth)?,
            }
        }
    }

    fn parse_nested_group(&mut self, depth: u32) -> Result<(), RtfError> {
        // The group starts one byte behind the cursor. The offset before its token may point
        // at white space instead, because the tokeniser skips CR/LF between tokens.
        let group_start = self.tokenizer.position().saturating_sub(1);
        check_depth(depth, group_start)?;
        let first_start = self.tokenizer.position();
        let Some(first) = self.tokenizer.next_token()? else {
            return Err(RtfError::parse(group_start, "unterminated group"));
        };
        match first {
            Token::GroupEnd => Ok(()),
            Token::ControlSymbol(b'*') => match self.tokenizer.next_token()? {
                Some(Token::ControlWord { name, .. }) => self.destination(name, group_start, depth),
                _ => self.preserve_raw_group(group_start),
            },
            Token::ControlWord { name, .. } if DESTINATIONS.contains(name) => {
                self.destination(name, group_start, depth)
            }
            token => {
                // A formatting group such as `{\b bold}` or `{\{`.
                let saved = (self.char_state.clone(), self.para.clone());
                self.handle_token(token, first_start, depth)?;
                self.parse_contents(depth)?;
                (self.char_state, self.para) = saved;
                Ok(())
            }
        }
    }

    fn destination(&mut self, name: &str, group_start: usize, depth: u32) -> Result<(), RtfError> {
        if name != "nonshppict" {
            self.shppict_done = false;
        }
        let depth = depth + 1;
        match name {
            "fonttbl" => self.parse_table("unterminated font table", Self::parse_font_entry),
            "colortbl" => self.parse_colour_table(),
            "stylesheet" => {
                self.parse_table("unterminated style sheet", Self::parse_style_entry)?;
                self.assign_style_ids();
                Ok(())
            }
            "listtable" => self.parse_table("unterminated list table", Self::parse_list_entry),
            "listoverridetable" => {
                let message = "unterminated list override table";
                self.parse_table(message, Self::parse_list_override)
            }
            "header" | "headerr" | "headerl" | "headerf" => {
                self.parse_header_group(HfKind::Header, &name["header".len()..], depth)
            }
            "footer" | "footerr" | "footerl" | "footerf" => {
                self.parse_header_group(HfKind::Footer, &name["footer".len()..], depth)
            }
            "field" => self.parse_field_group(group_start, depth),
            "pict" => self.parse_picture(group_start, depth),
            "shppict" => {
                let before = self.pictures_read;
                self.parse_contents(depth)?;
                self.shppict_done = self.pictures_read > before;
                Ok(())
            }
            // The fallback of a `\shppict` group: when that group gave a picture, this
            // one shows the same image in another encoding and is skipped.
            "nonshppict" if self.shppict_done => {
                self.shppict_done = false;
                self.skip_group(group_start)
            }
            "nonshppict" => self.parse_contents(depth),
            "libertumtblstyle" => self.parse_table_style_group(),
            "shp" | "shpinst" | "shprslt" | "object" | "objdata" => {
                Err(RtfError::unsupported("a drawing object or shape"))
            }
            "footnote" => self.parse_note_group(NoteKind::Footnote, depth),
            "endnote" => self.parse_note_group(NoteKind::Endnote, depth),
            "bkmkstart" => self.parse_bookmark_group(depth),
            "bkmkend" => self.skip_group(group_start),
            "annotation" | "atnid" | "atnauthor" | "atnref" | "atndate" | "comment" => {
                Err(RtfError::unsupported("an annotation or comment"))
            }
            _ => self.preserve_raw_group(group_start),
        }
    }

    /// Skips the group whose opening brace is at `start` (or after white space there).
    fn skip_group(&mut self, start: usize) -> Result<(), RtfError> {
        self.tokenizer.take_raw_group(start).map(drop)
    }

    /// The next token and the offset before it. The end of the stream is an error saying
    /// `message`.
    fn expect_token(&mut self, message: &str) -> Result<(usize, Token<'a>), RtfError> {
        let start = self.tokenizer.position();
        match self.tokenizer.next_token()? {
            Some(token) => Ok((start, token)),
            None => Err(RtfError::parse(start, message)),
        }
    }

    /// The next token of a group whose nested groups do not matter: they are skipped. `None`
    /// at the closing brace.
    fn flat_token(&mut self, message: &str) -> Result<Option<Token<'a>>, RtfError> {
        loop {
            match self.expect_token(message)? {
                (_, Token::GroupEnd) => return Ok(None),
                (start, Token::GroupStart) => self.skip_group(start)?,
                (_, token) => return Ok(Some(token)),
            }
        }
    }

    /// Reads a table destination, whose entries are groups: `parse_entry` is called after each
    /// opening brace with the brace's offset.
    fn parse_table(
        &mut self,
        message: &str,
        parse_entry: fn(&mut Self, usize) -> Result<(), RtfError>,
    ) -> Result<(), RtfError> {
        loop {
            match self.expect_token(message)? {
                (_, Token::GroupEnd) => return Ok(()),
                (start, Token::GroupStart) => parse_entry(self, start)?,
                _ => {}
            }
        }
    }

    // ------------------------------------------------------------------ fonts and colours

    fn parse_font_entry(&mut self, _start: usize) -> Result<(), RtfError> {
        let mut index = None;
        let mut text = String::new();
        while let Some(token) = self.flat_token("unterminated font entry")? {
            match token {
                Token::ControlWord { name: "f", param } => index = param,
                Token::HexByte(byte) => text.push_str(&self.metadata_text(&[byte])),
                Token::Text(bytes) => text.push_str(&self.metadata_text(bytes)),
                _ => {}
            }
        }
        let name = entry_name(&text);
        if let Some(index) = index
            && !name.is_empty()
        {
            self.fonts.insert(index, name);
        }
        Ok(())
    }

    fn parse_colour_table(&mut self) -> Result<(), RtfError> {
        const BLACK: [u8; 4] = [0, 0, 0, 255];
        let mut colour = BLACK;
        let mut have = false;
        while let Some(token) = self.flat_token("unterminated colour table")? {
            match token {
                Token::ControlWord { name, param } => {
                    let channel = match name {
                        "red" => 0,
                        "green" => 1,
                        "blue" => 2,
                        _ => continue,
                    };
                    colour[channel] = param.unwrap_or(0).clamp(0, 255) as u8;
                    have = true;
                }
                Token::Text(bytes) => {
                    for _ in bytes.iter().filter(|byte| **byte == b';') {
                        self.colours.push(colour);
                        colour = BLACK;
                        have = false;
                    }
                }
                _ => {}
            }
        }
        if have {
            self.colours.push(colour);
        }
        Ok(())
    }

    // ------------------------------------------------------------------ styles

    /// Maps RTF `\s` indices to model style ids. Built-in names map to the model's fixed ids,
    /// other styles are appended in encounter order after them.
    fn assign_style_ids(&mut self) {
        self.style_ids = HashMap::from([(0, StyleId::BODY)]);
        // Custom styles start after the built-ins; Heading 4 is the last of them.
        let mut next_custom = StyleId::HEADING_4.0 + 1;
        for style in &self.styles {
            if style.index == 0 {
                continue;
            }
            if let Some(id) = builtin_style(&style.name) {
                self.style_ids.insert(style.index, id);
            } else if let Entry::Vacant(entry) = self.style_ids.entry(style.index) {
                entry.insert(StyleId(next_custom));
                next_custom += 1;
            }
        }
    }

    fn parse_style_entry(&mut self, group_start: usize) -> Result<(), RtfError> {
        let entry_start = self.tokenizer.position();
        match self.tokenizer.next_token()? {
            None => return Err(RtfError::parse(group_start, "unterminated style entry")),
            // Character and table styles (`{\*\cs15 ...;}`, `{\*\ts11 ...;}`) are not modelled;
            // keep the raw group so a save can put it back inside the generated style sheet.
            Some(Token::ControlSymbol(b'*')) => {
                let raw = self.tokenizer.take_raw_group(group_start)?.to_vec();
                self.stylesheet_extras.push(raw);
                return Ok(());
            }
            // An entry that opens with a group is malformed: this expects one more brace.
            Some(Token::GroupStart) => self.skip_group(self.tokenizer.position())?,
            Some(_) => self.tokenizer.set_position(entry_start),
        }
        let mut def = StyleDef::default();
        let mut pending = PendingControls::default();
        let mut text = String::new();
        while let Some(token) = self.flat_token("unterminated style entry")? {
            match token {
                Token::ControlWord { name, param } => match name {
                    "s" => def.index = param.unwrap_or(0),
                    "sbasedon" => def.based_on = param,
                    "snext" => def.next = param,
                    "outlinelevel" => def.outline = outline_level(param),
                    "plain" => def.char = CharFormat::default(),
                    "pard" => def.para = ParaFormat::default(),
                    _ => {
                        if !self.apply_char_control(name, param, &mut def.char) {
                            apply_para_control(name, param, &mut def.para, &mut pending);
                        }
                    }
                },
                Token::HexByte(byte) => text.push_str(&self.metadata_text(&[byte])),
                Token::Text(bytes) => text.push_str(&self.metadata_text(bytes)),
                _ => {}
            }
        }
        def.name = entry_name(&text);
        if def.index == 0 && def.name.is_empty() {
            def.name = "Normal".to_owned();
        }
        match self.styles.iter_mut().find(|s| s.index == def.index) {
            Some(style) => *style = def,
            None => self.styles.push(def),
        }
        Ok(())
    }

    // ------------------------------------------------------------------ lists

    fn parse_list_entry(&mut self, _start: usize) -> Result<(), RtfError> {
        let mut list_id = None;
        let mut first_format = None;
        loop {
            match self.expect_token("unterminated list")? {
                (_, Token::GroupEnd) => break,
                (start, Token::GroupStart) => match self.expect_token("unterminated list")?.1 {
                    Token::ControlWord {
                        name: "listlevel", ..
                    } => {
                        let format = self.parse_list_level()?;
                        first_format.get_or_insert(format);
                    }
                    _ => self.skip_group(start)?,
                },
                (
                    _,
                    Token::ControlWord {
                        name: "listid",
                        param,
                    },
                ) => list_id = param,
                _ => {}
            }
        }
        if let Some(list_id) = list_id {
            let style = match first_format {
                Some(23) => ListStyle::Bullet,
                Some(3 | 4) => ListStyle::Lettered,
                Some(1 | 2) => ListStyle::Harvard,
                _ => ListStyle::Numbered,
            };
            self.lists.insert(list_id, style);
        }
        Ok(())
    }

    /// Reads one `\listlevel` group and gives its number format (`\levelnfc`).
    fn parse_list_level(&mut self) -> Result<i32, RtfError> {
        const UNTERMINATED: &str = "unterminated list level";
        let mut format = 0;
        loop {
            match self.expect_token(UNTERMINATED)? {
                (_, Token::GroupEnd) => return Ok(format),
                (start, Token::GroupStart) => match self.expect_token(UNTERMINATED)?.1 {
                    // The model has its own level texts, so this one is only checked.
                    Token::ControlWord {
                        name: "leveltext", ..
                    } => while self.flat_token("unterminated level text")?.is_some() {},
                    _ => self.skip_group(start)?,
                },
                (
                    _,
                    Token::ControlWord {
                        name: "levelnfc",
                        param,
                    },
                ) => format = param.unwrap_or(0),
                _ => {}
            }
        }
    }

    fn parse_list_override(&mut self, _start: usize) -> Result<(), RtfError> {
        let mut list_id = None;
        let mut ls = None;
        while let Some(token) = self.flat_token("unterminated list override")? {
            if let Token::ControlWord { name, param } = token {
                match name {
                    "listid" => list_id = param,
                    "ls" => ls = param,
                    _ => {}
                }
            }
        }
        if let (Some(list_id), Some(ls)) = (list_id, ls) {
            self.overrides.insert(ls, list_id);
        }
        Ok(())
    }

    // ------------------------------------------------------------------ fields

    fn parse_field_group(&mut self, group_start: usize, depth: u32) -> Result<(), RtfError> {
        check_depth(depth, group_start)?;
        self.field_instruction.clear();
        let mut instruction_seen = false;
        loop {
            let start = self.tokenizer.position();
            match self.tokenizer.next_token()? {
                None => return Err(RtfError::parse(group_start, "unterminated field")),
                Some(Token::GroupEnd) => break,
                Some(Token::GroupStart) => {
                    let mut first = self.tokenizer.next_token()?;
                    if first == Some(Token::ControlSymbol(b'*')) {
                        first = self.tokenizer.next_token()?;
                    }
                    match first {
                        None => return Err(RtfError::parse(start, "unterminated field")),
                        Some(Token::ControlWord {
                            name: "fldinst", ..
                        }) => {
                            self.parse_instruction()?;
                            instruction_seen = true;
                        }
                        Some(Token::ControlWord {
                            name: "fldrslt", ..
                        }) => self.parse_field_result(start, depth + 1)?,
                        Some(_) => self.skip_group(start)?,
                    }
                }
                Some(_) => {}
            }
        }
        if !instruction_seen {
            self.warnings
                .push("a field without an instruction became its cached text".to_owned());
        }
        Ok(())
    }

    fn parse_instruction(&mut self) -> Result<(), RtfError> {
        let mut out = PlainText::default();
        while let Some(token) = self.flat_token("unterminated field instruction")? {
            match token {
                Token::Text(bytes) => self.push_bytes(&mut out, bytes),
                Token::HexByte(byte) => self.push_bytes(&mut out, &[byte]),
                Token::ControlWord { name: "u", param } => self.push_unit(&mut out, param),
                Token::ControlWord { .. } => out.fallback = 0,
                // An escaped backslash starts a field switch (`\\h`); other symbols carry
                // no instruction text.
                Token::ControlSymbol(b'\\') => out.text.push('\\'),
                _ => {}
            }
        }
        self.field_instruction.push_str(&out.text);
        Ok(())
    }

    fn parse_field_result(&mut self, group_start: usize, depth: u32) -> Result<(), RtfError> {
        let kind = field_type(&self.field_instruction);
        match (self.sink, kind.as_str()) {
            (Sink::Header, "PAGE") => {
                self.skip_group(group_start)?;
                self.append_text("{page}");
                Ok(())
            }
            (Sink::Header, "NUMPAGES") => {
                self.skip_group(group_start)?;
                self.append_text("{pages}");
                Ok(())
            }
            // A field inside a note becomes its cached result as plain text; a note has no
            // field node to keep the instruction in.
            (Sink::Header | Sink::Note, _) => self.parse_contents(depth),
            (Sink::Body, "PAGE" | "NUMPAGES") => {
                self.warnings.push(format!(
                    "a {kind} field in body text became its cached number as plain text"
                ));
                self.parse_contents(depth)
            }
            (Sink::Body, "REF") => self.parse_cross_ref_result(CrossRefKind::Text, depth),
            (Sink::Body, "PAGEREF") => self.parse_cross_ref_result(CrossRefKind::Page, depth),
            (Sink::Body, "HYPERLINK") => self.parse_hyperlink_result(depth),
            (Sink::Body, _) => Err(RtfError::unsupported(format!(
                "a body field ({}); only PAGE, NUMPAGES, REF and PAGEREF are supported",
                self.field_instruction.trim()
            ))),
        }
    }

    /// Reads a field's cached result as ordinary paragraph text and gives its byte range. A
    /// result that is empty, or that spans a paragraph break, has no single range: `None`.
    fn parse_result_range(&mut self, depth: u32) -> Result<Option<Range<usize>>, RtfError> {
        self.flush_decoder_text();
        let current = self.paragraph();
        let (id, start) = (current.id, current.text.len());
        let saved = (self.char_state.clone(), self.para.clone());
        self.parse_contents(depth)?;
        (self.char_state, self.para) = saved;
        self.flush_decoder_text();
        Ok(self
            .current
            .as_ref()
            .filter(|current| current.id == id && current.text.len() > start)
            .map(|current| start..current.text.len()))
    }

    /// The cached result of a body `REF` or `PAGEREF` field. The text becomes ordinary
    /// paragraph text and its byte range becomes a [`CrossRef`] to the named bookmark. A result
    /// that has no single range is kept as plain text with a warning.
    fn parse_cross_ref_result(&mut self, kind: CrossRefKind, depth: u32) -> Result<(), RtfError> {
        let target = cross_ref_target(&self.field_instruction);
        let instruction = self.field_instruction.trim().to_owned();
        let range = self.parse_result_range(depth)?;
        if let (Some(range), Some(target)) = (range, target) {
            if target.starts_with('_') {
                self.warnings.push(format!(
                    "the cross-reference {instruction} points at a hidden bookmark, which is not imported"
                ));
            }
            self.paragraph().cross_refs.push(CrossRef {
                range,
                target,
                kind,
            });
        } else {
            self.warnings.push(format!(
                "the field {instruction} has no bookmark name, no result text or a result that spans paragraphs; it became plain text"
            ));
        }
        Ok(())
    }

    /// The cached result of a body `HYPERLINK` field: ordinary text whose byte range becomes a
    /// [`Link`]. A field with no address or no result stays plain text.
    fn parse_hyperlink_result(&mut self, depth: u32) -> Result<(), RtfError> {
        let url = hyperlink_target(&self.field_instruction);
        let range = self.parse_result_range(depth)?;
        if let (Some(range), Some(url)) = (range, url) {
            self.paragraph().links.push(Link::new(range, url));
        } else {
            self.warnings
                .push("a hyperlink with no address or result became plain text".to_owned());
        }
        Ok(())
    }

    // ------------------------------------------------------------------ pictures

    /// Reads a `{\pict ...}` group into an inline image at the current paragraph offset.
    ///
    /// Only `\pngblip` and `\jpegblip` pictures are modelled. Metafiles and bitmaps, cropped
    /// pictures and damaged data are refused with an error, never dropped. The payload is hex
    /// text (decoded in one linear pass, without a per-byte string) or `\binN` raw bytes.
    fn parse_picture(&mut self, group_start: usize, depth: u32) -> Result<(), RtfError> {
        check_depth(depth, group_start)?;
        match self.sink {
            Sink::Header => {
                return Err(RtfError::unsupported("a picture in a header or footer"));
            }
            Sink::Note => return Err(RtfError::unsupported("a picture in a note")),
            Sink::Body => {}
        }
        let mut is_blip = false;
        let (mut goal_w, mut goal_h) = (None, None);
        let (mut scale_x, mut scale_y) = (None, None);
        let mut cropped = false;
        let mut data: Vec<u8> = Vec::new();
        let mut high: Option<u8> = None;
        let mut alt = String::new();
        let mut name = String::new();
        loop {
            let start = self.tokenizer.position();
            match self.tokenizer.next_token()? {
                None => return Err(RtfError::parse(group_start, "unterminated picture")),
                Some(Token::GroupEnd) => break,
                Some(Token::GroupStart) => {
                    let starred = self.tokenizer.next_token()? == Some(Token::ControlSymbol(b'*'));
                    if starred
                        && let Some(Token::ControlWord {
                            name: "picprop", ..
                        }) = self.tokenizer.next_token()?
                    {
                        self.parse_picture_properties(&mut alt, &mut name)?;
                    } else {
                        // Picture metadata such as `\*\blipuid` is regenerated on save.
                        self.skip_group(start)?;
                    }
                }
                Some(Token::ControlWord { name: word, param }) => match word {
                    "pngblip" | "jpegblip" => is_blip = true,
                    "wmetafile" | "emfblip" | "pmmetafile" | "macpict" | "dibitmap" | "wbitmap" => {
                        return Err(RtfError::unsupported(
                            "a metafile or bitmap picture (only PNG and JPEG pictures are supported)",
                        ));
                    }
                    "picwgoal" => goal_w = param,
                    "pichgoal" => goal_h = param,
                    "picscalex" => scale_x = param,
                    "picscaley" => scale_y = param,
                    "piccropl" | "piccropr" | "piccropt" | "piccropb" => {
                        cropped |= param.unwrap_or(0) != 0;
                    }
                    "bin" => {
                        let length = usize::try_from(param.unwrap_or(0)).unwrap_or(0);
                        data.extend_from_slice(self.tokenizer.take_binary(length)?);
                    }
                    _ => {}
                },
                Some(Token::Text(bytes)) => {
                    decode_hex_into(bytes, &mut data, &mut high).map_err(|at| {
                        RtfError::parse(
                            start + at,
                            "a picture holds a character that is not a hex digit",
                        )
                    })?;
                }
                Some(Token::HexByte(_) | Token::ControlSymbol(_)) => {}
            }
        }
        if !is_blip {
            return Err(RtfError::unsupported(
                "a picture that is not a PNG or JPEG (no pngblip or jpegblip)",
            ));
        }
        if cropped {
            return Err(RtfError::unsupported(
                "a cropped picture (the model has no crop)",
            ));
        }
        if high.is_some() {
            return Err(RtfError::parse(
                group_start,
                "a picture holds an odd number of hex digits",
            ));
        }
        let media = Media::new(data).map_err(|error| {
            RtfError::parse(
                group_start,
                format!("the picture data is not usable: {error}"),
            )
        })?;
        let (natural_w, natural_h) = media.natural_size_pt();
        let displayed = |goal: Option<i32>, natural: f32, scale: Option<i32>| {
            let size = goal
                .filter(|goal| *goal > 0)
                .map_or(natural, |goal| goal as f32 / 20.0);
            let percent = scale.filter(|scale| *scale > 0).unwrap_or(100);
            size * percent as f32 / 100.0
        };
        self.flush_decoder_text();
        let current = self.paragraph();
        let mut image = InlineImage {
            offset: current.text.len(),
            media: Arc::new(media),
            width_pt: displayed(goal_w, natural_w, scale_x),
            height_pt: displayed(goal_h, natural_h, scale_y),
            alt,
            name,
        };
        image.clamp_size();
        current.images.push(image);
        self.pictures_read += 1;
        Ok(())
    }

    /// `{\*\picprop ...}` inside a picture: shape properties, of which the name and the
    /// description (alt text) are kept. Everything else is ignored.
    fn parse_picture_properties(
        &mut self,
        alt: &mut String,
        name: &mut String,
    ) -> Result<(), RtfError> {
        loop {
            match self.expect_token("unterminated picture properties")? {
                (_, Token::GroupEnd) => return Ok(()),
                (start, Token::GroupStart) => match self.tokenizer.next_token()? {
                    Some(Token::ControlWord { name: "sp", .. }) => {
                        let (key, value) = self.parse_shape_property()?;
                        match key.as_str() {
                            "wzDescription" => *alt = value,
                            "wzName" => *name = value,
                            _ => {}
                        }
                    }
                    _ => self.skip_group(start)?,
                },
                _ => {}
            }
        }
    }

    /// One `{\sp{\sn key}{\sv value}}` pair (the `\sp` word is already read).
    fn parse_shape_property(&mut self) -> Result<(String, String), RtfError> {
        let mut key = String::new();
        let mut value = String::new();
        loop {
            match self.expect_token("unterminated shape property")? {
                (_, Token::GroupEnd) => return Ok((key, value)),
                (start, Token::GroupStart) => match self.tokenizer.next_token()? {
                    Some(Token::ControlWord { name: "sn", .. }) => key = self.read_group_text()?,
                    Some(Token::ControlWord { name: "sv", .. }) => {
                        value = self.read_group_text()?
                    }
                    _ => self.skip_group(start)?,
                },
                _ => {}
            }
        }
    }

    /// The plain text of the group whose start has been read, up to and including its closing
    /// brace. Nested groups are skipped.
    fn read_group_text(&mut self) -> Result<String, RtfError> {
        let mut out = PlainText::default();
        while let Some(token) = self.flat_token("unterminated group")? {
            match token {
                Token::Text(bytes) => self.push_bytes(&mut out, bytes),
                Token::HexByte(byte) => self.push_bytes(&mut out, &[byte]),
                Token::ControlSymbol(symbol @ (b'\\' | b'{' | b'}')) => {
                    out.text.push(char::from(symbol));
                }
                Token::ControlWord { name: "u", param } => self.push_unit(&mut out, param),
                Token::ControlWord { name: "tab", .. } => out.text.push('\t'),
                _ => {}
            }
        }
        Ok(out.text)
    }

    /// Adds raw bytes to a metadata text, less the ones that are the fallback of a `\uN`.
    fn push_bytes(&self, out: &mut PlainText, bytes: &[u8]) {
        let skip = out.fallback.min(bytes.len());
        out.fallback -= skip;
        out.text.push_str(&self.metadata_text(&bytes[skip..]));
    }

    /// Adds the character of a `\uN` to a metadata text. Half a surrogate pair is dropped.
    fn push_unit(&self, out: &mut PlainText, param: Option<i32>) {
        if let Some(value) = param {
            out.text.extend(unit_char(value));
            out.fallback = self.uc as usize;
        }
    }

    /// Decodes bytes outside the body text, which do not touch the body's decoder.
    fn metadata_text(&self, bytes: &[u8]) -> String {
        let (mut decoder, _) = TextDecoder::new(self.decoder.codepage());
        let mut text = decoder.decode(bytes);
        text.push_str(&decoder.finish());
        text
    }

    /// `{\*\libertumtblstyle Name}`: the table style of the table whose first row follows.
    fn parse_table_style_group(&mut self) -> Result<(), RtfError> {
        let text = self.read_group_text()?;
        let name = text.trim();
        if self.sink == Sink::Body && !name.is_empty() {
            self.pending_table_style = Some(name.to_owned());
        }
        Ok(())
    }

    // ------------------------------------------------------------------ bookmarks and notes

    /// Parses `{\*\bkmkstart Name}`. The group holds the anchor's name. The bookmark is
    /// recorded at the current paragraph offset. `bkmkend` groups are consumed separately.
    fn parse_bookmark_group(&mut self, depth: u32) -> Result<(), RtfError> {
        check_depth(depth, self.tokenizer.position())?;
        let mut name = String::new();
        // The next token is the fallback of a `\uN`.
        let mut fallback = false;
        while let Some(token) = self.flat_token("unterminated bookmark")? {
            match token {
                Token::Text(_) | Token::HexByte(_) if fallback => fallback = false,
                Token::Text(bytes) => name.push_str(&String::from_utf8_lossy(bytes)),
                Token::HexByte(byte) => name.push(char::from(byte)),
                Token::ControlWord {
                    name: "u",
                    param: Some(value),
                } => {
                    name.extend(unit_char(value));
                    fallback = true;
                }
                _ => {}
            }
        }
        let name = name.trim();
        if !name.is_empty() && !name.starts_with('_') {
            let current = self.paragraph();
            current.bookmarks.push(Bookmark {
                name: name.to_owned(),
                offset: current.text.len(),
            });
        }
        Ok(())
    }

    /// Parses the body of a `\footnote` or `\endnote` destination as plain text and attaches
    /// it to the paragraph being built, anchored where the reference appeared (the current
    /// paragraph text length). Formatting inside the note is flattened. A note in a header or
    /// footer has nowhere to go in the model and is dropped with a warning.
    fn parse_note_group(&mut self, kind: NoteKind, depth: u32) -> Result<(), RtfError> {
        if self.note.is_some() {
            // A note inside a note: flatten its text into the enclosing note.
            return self.parse_contents(depth);
        }
        let outer_sink = std::mem::replace(&mut self.sink, Sink::Note);
        let offset = match outer_sink {
            Sink::Body => self.paragraph().text.len(),
            Sink::Header | Sink::Note => 0,
        };
        self.note = Some(NoteBuilder {
            kind,
            offset,
            text: String::new(),
            styled: false,
        });
        self.parse_contents(depth)?;
        self.flush_decoder_text();
        self.sink = outer_sink;
        let Some(note) = self.note.take() else {
            return Ok(());
        };
        if note.styled {
            self.warnings
                .push("note formatting was flattened to plain text".to_owned());
        }
        if outer_sink == Sink::Header {
            self.warnings
                .push("a note in a header or footer was dropped".to_owned());
        } else if let Some(current) = &mut self.current {
            // A destination usually ends with the paragraph break that closes the note's last
            // paragraph; it is structure, not content.
            let text = note.text.trim_end_matches('\n');
            current
                .notes
                .push(Note::plain(note.kind, note.offset, text.to_owned()));
        }
        Ok(())
    }

    // ------------------------------------------------------------------ headers

    /// Parses a header or footer. `side` is the letter that ends its control word: `f` for
    /// the first page, `l` for even pages, `r` for right-hand pages, or nothing.
    fn parse_header_group(&mut self, kind: HfKind, side: &str, depth: u32) -> Result<(), RtfError> {
        let variant = match side {
            "f" => HfVariant::First,
            "l" => HfVariant::Even,
            _ => HfVariant::Default,
        };
        let saved_sink = std::mem::replace(&mut self.sink, Sink::Header);
        let saved_char = std::mem::take(&mut self.char_state);
        let saved_para = std::mem::take(&mut self.para);
        let saved_header = self.header.replace(HeaderBuilder {
            text: String::new(),
            align: Align::Start,
            paragraphs: 0,
            target: (kind, variant),
        });
        self.parse_contents(depth)?;
        let builder = std::mem::replace(&mut self.header, saved_header);
        let last_align = self.para.format.align.unwrap_or_default();
        self.sink = saved_sink;
        self.char_state = saved_char;
        self.para = saved_para;
        let Some(builder) = builder else {
            return Ok(());
        };
        self.section_touched = true;
        let header = HeaderFooter {
            text: builder.text.trim_end().to_owned(),
            align: if builder.paragraphs == 0 {
                last_align
            } else {
                builder.align
            },
            ..HeaderFooter::default()
        };
        let set = match kind {
            HfKind::Header => &mut self.section.headers,
            HfKind::Footer => &mut self.section.footers,
        };
        match variant {
            // The right-hand variant only stands in for a missing default.
            HfVariant::Default if side == "r" => {
                set.default.get_or_insert(header);
            }
            HfVariant::Default => set.default = Some(header),
            HfVariant::First => {
                set.first = Some(header);
                set.different_first = true;
            }
            HfVariant::Even => {
                set.even = Some(header);
                set.different_even_odd = true;
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------------ token handling

    fn handle_token(
        &mut self,
        token: Token<'a>,
        token_start: usize,
        depth: u32,
    ) -> Result<(), RtfError> {
        self.shppict_done = false;
        match token {
            Token::GroupStart => return self.parse_nested_group(depth + 1),
            Token::GroupEnd => {}
            Token::Text(bytes) => self.handle_text(bytes),
            Token::HexByte(byte) => self.handle_text(&[byte]),
            Token::ControlSymbol(symbol) => match symbol {
                b'\\' => self.append_text("\\"),
                b'{' => self.append_text("{"),
                b'}' => self.append_text("}"),
                b'~' => self.append_text("\u{00A0}"),
                b'_' => self.append_text("\u{2011}"),
                b'-' | b'*' | b'\n' | b'\r' => {}
                _ => self.preserve_raw(token_start, token_start + 2),
            },
            Token::ControlWord { name, param } => {
                return self.handle_control_word(name, param, token_start);
            }
        }
        Ok(())
    }

    /// Raw text bytes, less the ones that are the fallback of a `\uN`.
    fn handle_text(&mut self, bytes: &[u8]) {
        let skip = (self.fallback as usize).min(bytes.len());
        self.fallback -= skip as u32;
        if skip == bytes.len() {
            return;
        }
        if let Some(character) = self.decoder.take_pending() {
            self.append_text(&character.to_string());
        }
        let text = self.decoder.decode(&bytes[skip..]);
        self.append_text(&text);
    }

    fn handle_control_word(
        &mut self,
        name: &str,
        param: Option<i32>,
        token_start: usize,
    ) -> Result<(), RtfError> {
        if name != "u" {
            self.fallback = 0;
        }
        match (name, self.sink) {
            ("u" | "uc" | "ansicpg", _) => self.handle_encoding_control(name, param),
            ("tab", _) => self.append_text("\t"),
            (_, Sink::Note) => self.handle_note_control(name, param),
            (_, Sink::Header) => return self.handle_header_control(name, param, token_start),
            (_, Sink::Body) => return self.handle_body_control(name, param, token_start),
        }
        Ok(())
    }

    fn handle_body_control(
        &mut self,
        name: &str,
        param: Option<i32>,
        token_start: usize,
    ) -> Result<(), RtfError> {
        match name {
            "stshfdbch" | "stshfloch" | "stshfhich" | "stshfbi" | "cpg" => {}
            "deff" => self.deff = param.unwrap_or(0),
            "par" => {
                self.paragraph();
                self.finish_paragraph();
            }
            "page" => {
                self.finish_paragraph();
                self.pending_page_break = true;
            }
            "line" => self.append_text(" "),
            "sect" => {
                self.finish_paragraph();
                self.finalise_section();
                self.pending_section_start = true;
            }
            "sectd" => self.reset_section(),
            "pard" => {
                self.para = ParaState::default();
                self.pending_controls = PendingControls::default();
                self.list_level = 0;
                if let Some(current) = &mut self.current {
                    current.props.format = ParaFormat::default();
                    current.props.style = StyleId::BODY;
                    current.props.list = None;
                    current.props.outline_level = None;
                }
            }
            "plain" => self.char_state = CharFormat::default(),
            "pagebb" => {
                self.pending_page_break = true;
                if let Some(current) = &mut self.current {
                    current.props.page_break_before = true;
                }
            }
            "header" | "headerr" | "headerl" | "headerf" | "footer" | "footerr" | "footerl"
            | "footerf" | "field" => {}
            // A note is a destination group; a bare control word has no group to consume,
            // so drop it rather than treating its text as body text.
            "footnote" | "endnote" => self
                .warnings
                .push("a note control word outside its group was ignored".to_owned()),
            "pict" => return Err(RtfError::unsupported("a picture")),
            "shp" | "shpinst" | "object" => {
                return Err(RtfError::unsupported("a drawing object or shape"));
            }
            "annotation" => return Err(RtfError::unsupported("an annotation or comment")),
            "nesttableprops" | "nestrow" => return Err(RtfError::unsupported("a nested table")),
            "itap" => {
                if param.unwrap_or(0) > 1 {
                    return Err(RtfError::unsupported("a nested table"));
                }
            }
            "trowd" => self.start_table_row()?,
            "cellx" => self.with_row(|row| {
                row.cellx.push(points(param));
                row.defs.push(std::mem::take(&mut row.merge));
            }),
            "trleft" => self.with_row(|row| row.left = points(param)),
            "trrh" => self.with_row(|row| row.min_height_pt = points(param).max(0.0)),
            "trkeep" => self.with_row(|row| row.keep = true),
            "trhdr" => self.with_row(|row| row.header = true),
            "cell" => self.finish_cell(),
            "row" => self.finish_row(),
            "clmgf" => self.with_row(|row| row.merge.h_first = true),
            "clmrg" => self.with_row(|row| row.merge.h_continue = true),
            "clvmgf" => self.with_row(|row| row.merge.v_first = true),
            "clvmrg" => self.with_row(|row| row.merge.v_continue = true),
            "clcbpat" => {
                let fill = self.colour_of(param);
                self.with_row(|row| row.merge.fill = fill);
            }
            "trbrdrt" | "trbrdrb" | "trbrdrl" | "trbrdrr" => {
                self.with_borders(|borders| borders.outer = true);
            }
            "trbrdrh" | "trbrdrv" => self.with_borders(|borders| borders.inner = true),
            "brdrw" => self.with_borders(|borders| borders.width_twips = param),
            "brdrcf" => {
                let colour = self.colour_of(param);
                self.with_borders(|borders| borders.colour = colour);
            }
            "paperw" => {
                self.paper_w = Some(points(param));
                self.apply_paper();
            }
            "paperh" => {
                self.paper_h = Some(points(param));
                self.apply_paper();
            }
            "landscape" | "portrait" => {
                self.landscape = Some(name == "landscape");
                self.apply_paper();
            }
            "margl" => self.section.page.margins.left = points(param),
            "margr" => self.section.page.margins.right = points(param),
            "margt" => self.section.page.margins.top = points(param),
            "margb" => self.section.page.margins.bottom = points(param),
            "cols" => self
                .section
                .set_columns(param.unwrap_or(1).clamp(1, 255) as u8),
            "colsx" => self.section.set_column_gutter(points(param)),
            "headery" => self.section.header_distance_pt = points(param).max(0.0),
            "footery" => self.section.footer_distance_pt = points(param).max(0.0),
            // The first-page switch is applied to the header or footer that actually
            // defines a first-page variant; setting both here would lose the model's
            // independent `different_first` flags.
            "titlepg" => {}
            "pgnstart" | "pgnstarts" => {
                self.section.first_page_number = Some(param.unwrap_or(0).max(0) as u32);
            }
            "s" => {
                let index = param.unwrap_or(0);
                self.para.style = self.style_ids.get(&index).copied().unwrap_or_default();
                if let Some(current) = &mut self.current {
                    current.props.style = self.para.style;
                }
            }
            "outlinelevel" => {
                self.para.outline_level = outline_level(param);
                if let Some(current) = &mut self.current {
                    current.props.outline_level = self.para.outline_level;
                }
            }
            "ls" => self.set_list(param.unwrap_or(0)),
            "ilvl" => {
                self.list_level = param.unwrap_or(0).clamp(0, i32::from(MAX_LIST_LEVEL)) as u8;
                if let Some(list) = &mut self.para.list {
                    list.level = self.list_level;
                }
                if let Some(current) = &mut self.current {
                    current.props.list = self.para.list;
                }
            }
            "cs" | "deleted" | "revised" | "revauth" | "revdttm" => {
                self.preserve_raw(token_start, self.tokenizer.position());
            }
            _ => {
                if self.set_char_state(name, param) {
                    return Ok(());
                }
                if self.set_para_state(name, param) {
                    if let Some(current) = &mut self.current {
                        current.props.format = self.para.format;
                        if current.props.list.is_some() {
                            clear_indents(&mut current.props.format);
                        }
                    }
                } else if !is_ignored_control(name) {
                    self.preserve_raw(token_start, self.tokenizer.position());
                }
            }
        }
        Ok(())
    }

    /// The controls that say how text is encoded, the same in the body, furniture and notes.
    /// `\u` (a UTF-16 unit), `\uc` (how many fallback characters follow one) and `\ansicpg`.
    fn handle_encoding_control(&mut self, name: &str, param: Option<i32>) {
        match name {
            "u" => {
                let mut text = self.decoder.flush_bytes();
                text.push_str(&self.decoder.push_unit(utf16_unit(param.unwrap_or(0))));
                self.append_text(&text);
                self.fallback = self.uc;
            }
            "uc" => self.uc = param.unwrap_or(1).clamp(0, 32) as u32,
            _ => {
                let code_page = param.unwrap_or(1252).clamp(0, 65535) as u16;
                if let Some(fallback) = self.decoder.set_codepage(code_page) {
                    self.warnings.push(format!(
                        "code page {code_page} is not known; CP{fallback} was used instead"
                    ));
                }
            }
        }
    }

    /// A control word inside `\header`/`\footer`. Furniture is plain text, so character
    /// formatting is tracked only to keep `\u` and alignment right.
    fn handle_header_control(
        &mut self,
        name: &str,
        param: Option<i32>,
        token_start: usize,
    ) -> Result<(), RtfError> {
        match name {
            "par" => {
                self.flush_decoder_text();
                if let Some(header) = &mut self.header {
                    if header.paragraphs == 0 {
                        header.align = self.para.format.align.unwrap_or_default();
                    }
                    if !header.text.is_empty() && !header.text.ends_with(' ') {
                        header.text.push(' ');
                    }
                    header.paragraphs += 1;
                }
            }
            "line" => self.append_text(" "),
            "plain" => self.char_state = CharFormat::default(),
            "pard" => {
                self.para = ParaState::default();
                self.pending_controls = PendingControls::default();
            }
            "field" | "header" | "footer" | "headerf" | "footerf" | "headerl" | "footerl"
            | "headerr" | "footerr" => {}
            "pict" | "shppict" | "nonshppict" => {
                return Err(RtfError::unsupported("a picture in a header or footer"));
            }
            // Normally a note is a destination group and is dropped there; this covers the
            // malformed bare form inside furniture.
            "footnote" | "endnote" => self
                .warnings
                .push("a note in a header or footer was dropped".to_owned()),
            "shp" | "shpinst" | "object" => {
                return Err(RtfError::unsupported("a drawing object or shape"));
            }
            _ => {
                if !self.set_char_state(name, param)
                    && !self.set_para_state(name, param)
                    && !is_ignored_control(name)
                {
                    self.preserve_raw(token_start, self.tokenizer.position());
                }
            }
        }
        Ok(())
    }

    /// A control word inside a `\footnote`/`\endnote` destination. The model stores a note as
    /// plain text, so formatting controls are noticed (for a warning) and dropped. Line and
    /// paragraph breaks become newlines.
    fn handle_note_control(&mut self, name: &str, param: Option<i32>) {
        if matches!(name, "par" | "line") {
            self.flush_decoder_text();
        }
        // Reference marks (`\chftn`), field controls, revision marks and unknown control words
        // carry no note text; they are dropped rather than preserved as raw snippets.
        let styled = self.apply_char_control(name, param, &mut CharFormat::default())
            || apply_para_control(
                name,
                param,
                &mut ParaFormat::default(),
                &mut PendingControls::default(),
            );
        let Some(note) = &mut self.note else {
            return;
        };
        match name {
            "par" | "line" => {
                if !note.text.is_empty() && !note.text.ends_with('\n') {
                    note.text.push('\n');
                }
            }
            // Word writes an endnote as `\footnote\ftnalt`; the RTF specification has no
            // separate `\endnote` destination, but some writers emit one and this reader
            // accepts both.
            "ftnalt" => note.kind = NoteKind::Endnote,
            _ => note.styled |= styled,
        }
    }

    fn with_row(&mut self, change: impl FnOnce(&mut RowBuilder)) {
        if let Some(row) = self.table.as_mut().and_then(|table| table.row.as_mut()) {
            change(row);
        }
    }

    fn with_borders(&mut self, change: impl FnOnce(&mut BorderFlags)) {
        if let Some(table) = &mut self.table {
            change(&mut table.borders);
        }
    }

    /// Puts the paragraph in the list of `\lsN`, or in no list for 0.
    fn set_list(&mut self, ls: i32) {
        self.para.list = (ls > 0).then(|| {
            let list_id = self.overrides.get(&ls).unwrap_or(&ls);
            ListItem {
                style: (self.lists.get(list_id).copied()).unwrap_or(ListStyle::Numbered),
                level: self.list_level,
                group: u64::from(ls as u32) + 1,
            }
        });
        if ls > 0 {
            clear_indents(&mut self.para.format);
        }
        if let Some(current) = &mut self.current {
            current.props.list = self.para.list;
            if ls > 0 {
                clear_indents(&mut current.props.format);
            }
        }
    }

    // ------------------------------------------------------------------ char/para controls

    /// Applies a character formatting control to the current state. `false` for any other word.
    fn set_char_state(&mut self, name: &str, param: Option<i32>) -> bool {
        let mut format = std::mem::take(&mut self.char_state);
        let known = self.apply_char_control(name, param, &mut format);
        self.char_state = format;
        known
    }

    /// Applies a paragraph formatting control to the current state. `false` for any other word.
    fn set_para_state(&mut self, name: &str, param: Option<i32>) -> bool {
        apply_para_control(
            name,
            param,
            &mut self.para.format,
            &mut self.pending_controls,
        )
    }

    fn apply_char_control(&self, name: &str, param: Option<i32>, format: &mut CharFormat) -> bool {
        let on = param != Some(0);
        match name {
            "b" => format.weight = Some(if on { 700 } else { 400 }),
            "i" => format.italic = Some(on),
            "ul" | "uld" | "uldash" | "uldashd" | "uldashdd" | "uldb" | "ulhwave" | "ulldash"
            | "ulth" | "ulthd" | "ulthdash" | "ulthdashd" | "ulthdashdd" | "ulthldash"
            | "ululdbwave" | "ulw" | "ulwave" => format.underline = Some(on),
            "ulnone" => format.underline = Some(false),
            "strike" | "striked" => format.strikethrough = Some(on),
            "super" => format.vertical = Some(VerticalAlign::Superscript),
            "sub" => format.vertical = Some(VerticalAlign::Subscript),
            "nosupersub" => format.vertical = Some(VerticalAlign::Baseline),
            "fs" => {
                if let Some(value) = param {
                    format.size_pt = Some((value as f32 / 2.0).max(0.5));
                }
            }
            "f" => {
                if let Some(family) = param.and_then(|index| self.fonts.get(&index)) {
                    format.family = Some(family.clone().into());
                }
            }
            "cf" => format.colour = self.colour_of(param),
            "cb" | "highlight" => format.highlight = Some(self.colour_of(param)),
            "expnd" | "expndtw" => {
                if let Some(value) = param {
                    format.letter_spacing_pt = Some(value as f32 / 20.0);
                }
            }
            "caps" | "scaps" | "outl" | "shad" | "embo" | "impr" | "v" | "up" | "dn"
            | "charscale" | "chshdng" | "chcbpat" | "chcfpat" | "lang" | "langfe" | "langnp"
            | "noproof" | "fcs" | "af" | "loch" | "hich" | "dbch" | "ltrch" | "rtlch" | "fbias"
            | "fcharset" | "cchs" => {}
            _ => return false,
        }
        true
    }

    // ------------------------------------------------------------------ paragraph building

    fn append_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        match self.sink {
            Sink::Note => {
                if let Some(note) = &mut self.note {
                    note.text.push_str(text);
                }
            }
            Sink::Header => {
                if let Some(header) = &mut self.header {
                    header.text.push_str(text);
                }
            }
            Sink::Body => {
                let format = self.char_state.clone();
                self.paragraph().append(text, format);
            }
        }
    }

    /// The paragraph being built, started now if there is none.
    fn paragraph(&mut self) -> &mut PendingParagraph {
        let current = match self.current.take() {
            Some(current) => current,
            None => self.start_paragraph(),
        };
        self.current.insert(current)
    }

    fn start_paragraph(&mut self) -> PendingParagraph {
        if self.table.as_ref().is_some_and(|table| table.row.is_none()) {
            self.flush_table();
        }
        let list = self.para.list;
        let mut format = self.para.format;
        if list.is_some() {
            clear_indents(&mut format);
        }
        let props = ParaProps {
            style: self.para.style,
            format,
            page_break_before: std::mem::take(&mut self.pending_page_break),
            section_start: std::mem::take(&mut self.pending_section_start),
            outline_level: self.para.outline_level,
            toc_target: None,
            list,
        };
        PendingParagraph::new(self.alloc_id(), props)
    }

    fn finish_paragraph(&mut self) {
        self.flush_decoder_text();
        let Some(mut pending) = self.current.take() else {
            return;
        };
        if !pending.snippets.is_empty() {
            let snippets = std::mem::take(&mut pending.snippets);
            self.snippets.insert(pending.id, snippets);
        }
        let paragraph = pending.into_paragraph();
        if let Some(row) = self.table.as_mut().and_then(|table| table.row.as_mut()) {
            row.paragraphs.push(paragraph);
        } else {
            self.blocks.push(Block::Paragraph(paragraph));
            self.section_touched = true;
        }
    }

    // ------------------------------------------------------------------ tables

    fn start_table_row(&mut self) -> Result<(), RtfError> {
        if self.current.is_some() {
            self.finish_paragraph();
        }
        let style_name = self.pending_table_style.take();
        let table = self.table.get_or_insert_with(|| TableBuilder {
            style_name,
            ..TableBuilder::default()
        });
        if table.row.is_some() {
            return Err(RtfError::unsupported("a nested table"));
        }
        table.row = Some(RowBuilder::default());
        self.para = ParaState::default();
        Ok(())
    }

    fn finish_cell(&mut self) {
        if self.current.is_some() {
            self.finish_paragraph();
        }
        let Some(row) = self.table.as_mut().and_then(|table| table.row.as_mut()) else {
            return;
        };
        if row.paragraphs.is_empty() {
            let id = BlockId(self.next_id);
            self.next_id += 1;
            row.paragraphs.push(Paragraph::new(id, ""));
        }
        let flags = row.next_cell_flags();
        match row.cells.last_mut() {
            Some(last) if flags.h_continue && row.merge_open => {
                last.col_span = last.col_span.saturating_add(1);
                row.paragraphs.clear();
            }
            _ => {
                row.push_cell(flags);
                row.merge_open = flags.h_first;
            }
        }
        self.para = ParaState::default();
    }

    fn finish_row(&mut self) {
        let in_row = self.table.as_ref().is_some_and(|table| table.row.is_some());
        if in_row && self.current.is_some() {
            self.finish_paragraph();
        }
        let Some(table) = &mut self.table else {
            return;
        };
        let Some(mut row) = table.row.take() else {
            return;
        };
        if !row.paragraphs.is_empty() {
            // The last cell has no `\cell` mark.
            let flags = row.next_cell_flags();
            row.push_cell(flags);
        }
        if !row.cells.is_empty() {
            if row.cellx.len() > table.widths.len() {
                let mut left = row.left;
                table.widths.clear();
                for edge in row.cellx {
                    table.widths.push((edge - left).max(MIN_TABLE_COLUMN_PT));
                    left = edge;
                }
            }
            let built = TableRow {
                cells: row.cells,
                min_height_pt: row.min_height_pt,
                keep_together: row.keep,
            };
            table.ensure_columns(built.span());
            table.rows.push(built);
            table.past_header |= !row.header;
            if !table.past_header {
                table.header_rows = table.header_rows.saturating_add(1);
            }
        }
        self.para = ParaState::default();
    }

    fn flush_table(&mut self) {
        let Some(mut table) = self.table.take() else {
            return;
        };
        if table.rows.is_empty() {
            return;
        }
        let columns = table.rows.iter().map(TableRow::span).max().unwrap_or(1);
        table.ensure_columns(columns.max(1));
        let mut built = Table {
            style: None,
            id: self.alloc_id(),
            widths_pt: table.widths,
            rows: table.rows,
            header_rows: table.header_rows,
            borders: table_borders(&table.borders),
        };
        built.normalise();
        if let Some(name) = &table.style_name {
            self.apply_table_style(&mut built, name);
        }
        self.blocks.push(Block::Table(built));
        self.section_touched = true;
    }

    /// Sets a built-in table style named by `{\*\libertumtblstyle}` and removes the cell
    /// fills the style itself resolves to (the writer put them in each cell for readers that
    /// have no table styles). A cell whose own fill equals the style's comes back as `None`.
    fn apply_table_style(&mut self, table: &mut Table, name: &str) {
        let Some((style, _borders)) = TableStyle::builtin(name) else {
            self.warnings.push(format!(
                "the table style {name} is not a built-in one; its fills stay on the cells"
            ));
            return;
        };
        table.style = Some(style);
        for row in 0..table.rows.len() {
            let fill = table.style_fill(row);
            for cell in &mut table.rows[row].cells {
                if cell.fill == fill {
                    cell.fill = None;
                }
            }
        }
    }

    // ------------------------------------------------------------------ sections

    fn apply_paper(&mut self) {
        let (Some(width), Some(height)) = (self.paper_w, self.paper_h) else {
            return;
        };
        let landscape = self.landscape.unwrap_or(width > height);
        self.section.page.orientation = if landscape {
            Orientation::Landscape
        } else {
            Orientation::Portrait
        };
        let (best, best_delta) = libertum_formats_common::units::nearest_paper(width, height);
        if best_delta > 8.0 {
            self.warnings.push(format!(
                "page size {width:.0}x{height:.0} pt is not a standard paper; using {best:?}"
            ));
        }
        self.section.page.paper = best;
    }

    fn finalise_section(&mut self) {
        self.apply_paper();
        let next = Section {
            headers: HeadersFooters::default(),
            footers: HeadersFooters::default(),
            page_numbers: None,
            first_page_number: None,
            hide_first_page: false,
            ..self.section.clone()
        };
        self.sections
            .push(std::mem::replace(&mut self.section, next));
        self.section_touched = false;
    }

    fn reset_section(&mut self) {
        self.section = Section::default();
        self.paper_w = None;
        self.paper_h = None;
        self.landscape = None;
        self.section_touched = true;
    }

    // ------------------------------------------------------------------ preservation

    fn preserve_raw_group(&mut self, group_start: usize) -> Result<(), RtfError> {
        self.shppict_done = false;
        let raw = self.tokenizer.take_raw_group(group_start)?.to_vec();
        self.attach_raw(raw);
        Ok(())
    }

    fn preserve_raw(&mut self, start: usize, end: usize) {
        let raw = self.tokenizer.input()[start..end].to_vec();
        self.attach_raw(raw);
    }

    fn attach_raw(&mut self, raw: Vec<u8>) {
        match self.sink {
            // A note holds plain text only; a raw group inside one has nowhere to be written
            // back, so it is dropped (the note's text is kept).
            Sink::Note => {}
            Sink::Header => {
                if let Some(header) = &self.header {
                    let (kind, variant) = header.target;
                    self.header_snippets
                        .entry((self.sections.len(), kind, variant))
                        .or_default()
                        .push(raw);
                }
            }
            Sink::Body if self.current.is_some() || self.table.is_some() => {
                let current = self.paragraph();
                let offset = current.text.len();
                current.snippets.push(Snippet { offset, raw });
            }
            Sink::Body => self.preamble.push(raw),
        }
    }

    // ------------------------------------------------------------------ finishing

    fn flush_decoder_text(&mut self) {
        let text = self.decoder.finish();
        self.append_text(&text);
    }

    fn colour_of(&self, index: Option<i32>) -> Option<[u8; 4]> {
        let index = usize::try_from(index?).ok().filter(|index| *index > 0)?;
        self.colours.get(index).copied()
    }

    fn finish(mut self) -> Rtf {
        self.finish_paragraph();
        self.flush_table();
        self.apply_paper();
        if self.sections.is_empty() || self.section_touched {
            self.sections.push(std::mem::take(&mut self.section));
        }
        let styles = self.build_styles();
        for block in &mut self.blocks {
            match block {
                Block::Paragraph(paragraph) => normalise_paragraph_runs(paragraph, &styles),
                Block::Table(table) => {
                    let cells = table.rows.iter_mut().flat_map(|row| &mut row.cells);
                    for paragraph in cells.flat_map(|cell| &mut cell.paragraphs) {
                        normalise_paragraph_runs(paragraph, &styles);
                    }
                }
            }
        }
        let mut document = Document::from_blocks(self.blocks);
        document.styles = styles;
        document.sections = self.sections;
        Rtf {
            document,
            preamble: self.preamble,
            snippets: self.snippets,
            header_snippets: self.header_snippets,
            stylesheet_extras: self.stylesheet_extras,
            warnings: self.warnings,
        }
    }

    fn build_styles(&mut self) -> StyleSheet {
        if self.style_ids.is_empty() {
            self.assign_style_ids();
        }
        let normal = self
            .styles
            .iter()
            .find(|style| is_normal_name(&style.name) || style.index == 0);
        let family = normal
            .and_then(|style| style.char.family.as_deref())
            .or_else(|| self.fonts.get(&self.deff).map(String::as_str))
            .unwrap_or("Cambria");
        let size = normal.and_then(|style| style.char.size_pt).unwrap_or(12.0);
        let mut sheet = StyleSheet::with_defaults(family, size);
        if let Some(normal) = normal {
            sheet.defaults = sheet.defaults.apply(&normal.char);
            sheet.para_defaults = sheet.para_defaults.apply(&normal.para);
        }
        let model_id = |index: i32| self.style_ids.get(&index).copied();
        let highest = self
            .styles
            .iter()
            .filter_map(|style| model_id(style.index))
            .map(|id| id.0 as usize)
            .max()
            .unwrap_or(5);
        while sheet.paragraph.len() <= highest {
            sheet.paragraph.push(ParagraphStyle {
                name: format!("Style {}", sheet.paragraph.len()),
                base: None,
                char: CharFormat::default(),
                para: ParaFormat::default(),
                next: None,
                outline_level: None,
            });
        }
        for def in &self.styles {
            let Some(id) = model_id(def.index) else {
                continue;
            };
            if id == StyleId::BODY && (def.index == 0 || is_normal_name(&def.name)) {
                continue;
            }
            let Some(slot) = sheet.paragraph.get_mut(id.0 as usize) else {
                continue;
            };
            let base = def.based_on.and_then(model_id);
            let next = def.next.and_then(model_id);
            slot.char = def.char.clone();
            slot.para = def.para;
            if builtin_style(&def.name).is_some() {
                // What the file leaves out keeps the built-in style's own value.
                slot.base = base.filter(|base| *base != id).or(slot.base);
                if next.is_some() {
                    slot.next = next.filter(|next| *next != id);
                }
                slot.outline_level = def.outline.or(slot.outline_level);
            } else {
                slot.name = if def.name.is_empty() {
                    format!("Style {}", id.0)
                } else {
                    def.name.clone()
                };
                slot.base = base;
                slot.next = next.filter(|next| *next != id);
                slot.outline_level = def.outline;
            }
        }
        sheet
    }
}

// ---------------------------------------------------------------------- helpers

/// Control words that open a destination. A group that starts with any other word is a
/// formatting group.
static DESTINATIONS: LazyLock<HashSet<&str>> = LazyLock::new(|| {
    include_str!("destinations.txt")
        .split_whitespace()
        .collect()
});

/// Control words that are neither read nor kept when they are met outside their own place.
static IGNORED_CONTROLS: LazyLock<HashSet<&str>> = LazyLock::new(|| {
    include_str!("ignored_controls.txt")
        .split_whitespace()
        .collect()
});

fn is_ignored_control(name: &str) -> bool {
    let has_prefix = |prefix: &str| {
        name.get(..prefix.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
    };
    IGNORED_CONTROLS.contains(name) || has_prefix("rsid") || has_prefix("lang")
}

fn check_depth(depth: u32, offset: usize) -> Result<(), RtfError> {
    if depth > MAX_GROUP_DEPTH {
        return Err(RtfError::parse(offset, "groups are nested too deeply"));
    }
    Ok(())
}

fn apply_para_control(
    name: &str,
    param: Option<i32>,
    format: &mut ParaFormat,
    pending: &mut PendingControls,
) -> bool {
    match name {
        "ql" => format.align = Some(Align::Start),
        "qc" => format.align = Some(Align::Centre),
        "qr" => format.align = Some(Align::End),
        "qj" | "qd" => format.align = Some(Align::Justify),
        "li" | "lin" => format.indent_left_pt = Some(points(param)),
        "ri" | "rin" => format.indent_right_pt = Some(points(param)),
        "fi" | "fin" => format.indent_first_pt = Some(points(param)),
        "sb" => format.space_before_pt = Some(points(param)),
        "sa" => format.space_after_pt = Some(points(param)),
        "sl" => {
            pending.sl_twips = param;
            pending.set_line_spacing(format);
        }
        "slmult" => {
            pending.sl_mult = param.unwrap_or(0);
            pending.set_line_spacing(format);
        }
        "keep" => format.keep_together = Some(param != Some(0)),
        "keepn" => format.keep_with_next = Some(param != Some(0)),
        "widctlpar" => format.widow_control = Some(true),
        "nowidctlpar" => format.widow_control = Some(false),
        "hyphpar" => format.hyphenate = Some(param != Some(0)),
        "tql" => pending.tab_kind = TabStopKind::Left,
        "tqc" => pending.tab_kind = TabStopKind::Centre,
        "tqr" => pending.tab_kind = TabStopKind::Right,
        "tqd" => pending.tab_kind = TabStopKind::Decimal,
        "tx" => {
            let _ = format.tab_stops.get_or_insert_default().push(TabStop {
                position_pt: points(param),
                kind: pending.tab_kind,
            });
        }
        "intbl" | "itap" | "aspalpha" | "aspnum" | "faauto" | "adjustright" | "indentfirst"
        | "listtext" | "pn" | "pnlvl" | "pnf" | "pnindent" | "pnstart" | "pnsp" | "pntxta"
        | "pntxtb" | "jclisttab" => {}
        _ => return false,
    }
    true
}

/// The type of a field: the first word of its instruction, in capitals.
fn field_type(instruction: &str) -> String {
    let first = instruction.split_whitespace().next().unwrap_or("");
    first.trim_matches('"').to_ascii_uppercase()
}

/// The address of a `HYPERLINK` instruction: the quoted text after the type, or `#name` for a
/// `\l` (location) switch. `None` when there is nothing to open.
fn hyperlink_target(instruction: &str) -> Option<String> {
    let rest = instruction.trim_start();
    let rest = &rest[rest.find(char::is_whitespace)?..];
    let mut words = rest.split_whitespace();
    let internal = words.clone().any(|word| word.eq_ignore_ascii_case("\\l"));
    let quoted = rest.split('"').nth(1).map(str::trim);
    let target = quoted
        .filter(|target| !target.is_empty())
        .or_else(|| words.find(|word| !word.starts_with('\\')))?;
    Some(if internal {
        format!("#{target}")
    } else {
        target.to_owned()
    })
}

/// The bookmark a `REF` or `PAGEREF` instruction names: the first word after the field type,
/// optionally in double quotes. Switches (`\h`, `\p`) are ignored, and an instruction
/// without a name gives `None`.
fn cross_ref_target(instruction: &str) -> Option<String> {
    let rest = instruction.trim_start();
    let rest = rest[rest.find(char::is_whitespace)?..].trim_start();
    if let Some(quoted) = rest.strip_prefix('"') {
        let name = quoted[..quoted.find('"')?].trim();
        return (!name.is_empty()).then(|| name.to_owned());
    }
    let name = rest.split_whitespace().next()?;
    (!name.starts_with('\\')).then(|| name.to_owned())
}

/// Appends the bytes spelled by hex digits in `text` to `out`, in one pass. `high` carries a
/// half-read byte from one chunk to the next (the tokeniser splits text at line breaks).
/// White space between digits is allowed. Another byte returns its index as the error.
fn decode_hex_into(text: &[u8], out: &mut Vec<u8>, high: &mut Option<u8>) -> Result<(), usize> {
    out.reserve(text.len() / 2);
    for (index, &byte) in text.iter().enumerate() {
        if byte == b' ' || byte == b'\t' {
            continue;
        }
        let value = hex_value(byte).ok_or(index)?;
        match high.take() {
            Some(upper) => out.push((upper << 4) | value),
            None => *high = Some(value),
        }
    }
    Ok(())
}

/// A length parameter in twips, as points. A missing one is 0.
fn points(param: Option<i32>) -> f32 {
    param.unwrap_or(0) as f32 / 20.0
}

/// The model's outline level (1 to 9) for an `\outlinelevel` parameter (0 to 8).
fn outline_level(param: Option<i32>) -> Option<u8> {
    param.map(|level| level.clamp(0, 8) as u8 + 1)
}

/// The UTF-16 unit of a `\uN` parameter, which is written as a signed 16-bit number.
fn utf16_unit(value: i32) -> u16 {
    value.min(65535) as u16
}

/// The character of a `\uN` parameter. `None` for half a surrogate pair.
fn unit_char(value: i32) -> Option<char> {
    char::from_u32(u32::from(utf16_unit(value)))
}

fn table_borders(flags: &BorderFlags) -> TableBorders {
    if !flags.outer && !flags.inner {
        return TableBorders::none();
    }
    TableBorders {
        width_pt: flags
            .width_twips
            .map_or(0.75, |twips| (twips as f32 / 20.0).max(0.25)),
        colour: flags.colour.unwrap_or([0, 0, 0, 255]),
        outer: flags.outer,
        inner: flags.inner,
    }
}

fn clear_indents(format: &mut ParaFormat) {
    format.indent_left_pt = None;
    format.indent_first_pt = None;
}

fn is_normal_name(name: &str) -> bool {
    builtin_style(name) == Some(StyleId::BODY)
}

fn builtin_style(name: &str) -> Option<StyleId> {
    Some(match name.trim().to_ascii_lowercase().as_str() {
        "normal" | "body" | "standard" => StyleId::BODY,
        "title" => StyleId::TITLE,
        "heading 1" | "heading1" => StyleId::HEADING_1,
        "heading 2" | "heading2" => StyleId::HEADING_2,
        "heading 3" | "heading3" => StyleId::HEADING_3,
        "heading 4" | "heading4" => StyleId::HEADING_4,
        "quote" | "quotation" => StyleId::QUOTE,
        _ => return None,
    })
}

/// The name in a font or style entry, which ends at the first semicolon.
fn entry_name(text: &str) -> String {
    text.split(';').next().unwrap_or("").trim().to_owned()
}

fn normalise_paragraph_runs(paragraph: &mut Paragraph, styles: &StyleSheet) {
    let style = styles.resolve_char(paragraph.props.style);
    let runs = paragraph.runs().iter().map(|run| Run {
        range: run.range.clone(),
        format: subtract_style(&run.format, &style),
    });
    paragraph.set_runs(runs.collect());
}

/// The parts of `format` that differ from what the style already gives.
fn subtract_style(format: &CharFormat, style: &ResolvedChar) -> CharFormat {
    fn unless<T: PartialEq>(value: Option<T>, inherited: &T) -> Option<T> {
        value.filter(|value| value != inherited)
    }
    CharFormat {
        family: unless(format.family.clone(), &style.family),
        size_pt: unless(format.size_pt, &style.size_pt),
        weight: unless(format.weight, &style.weight),
        italic: unless(format.italic, &style.italic),
        underline: unless(format.underline, &style.underline),
        strikethrough: unless(format.strikethrough, &style.strikethrough),
        colour: unless(format.colour, &style.colour),
        highlight: unless(format.highlight, &style.highlight),
        vertical: unless(format.vertical, &style.vertical),
        letter_spacing_pt: unless(format.letter_spacing_pt, &style.letter_spacing_pt),
        ligatures: unless(format.ligatures, &style.ligatures),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Rtf;

    #[test]
    fn paragraphs_and_runs_map() {
        let rtf = Rtf::parse(
            br"{\rtf1\ansi\deff0{\fonttbl{\f0\fcharset0 Georgia;}}\fs24\pard Hello {\b bold} world\par Second\par}",
        )
        .expect("parse");
        let doc = rtf.document();
        assert_eq!(doc.len(), 2);
        let first = doc.paragraph_at(0).expect("paragraph");
        assert_eq!(first.text(), "Hello bold world");
        assert_eq!(first.runs().len(), 1);
        assert_eq!(first.runs()[0].range, 6..10);
        assert_eq!(first.runs()[0].format.weight, Some(700));
        assert_eq!(doc.styles.defaults.family.as_ref(), "Georgia");
        assert_eq!(doc.styles.defaults.size_pt, 12.0);
    }

    #[test]
    fn cp1252_and_unicode_are_decoded() {
        let rtf =
            Rtf::parse(br"{\rtf1\ansi\ansicpg1252 caf\'e9 \u8226? and \u-10179?\u-8704? done\par}")
                .expect("parse");
        let text = rtf.document().paragraph_at(0).expect("paragraph").text();
        assert_eq!(text, "caf\u{e9} \u{2022} and \u{1F600} done");
    }

    #[test]
    fn page_setup_and_sections_map() {
        let rtf = Rtf::parse(
            br"{\rtf1\ansi\deff0\paperw11906\paperh16838\margl1440\margr720\margt1080\margb900\cols2\colsx720\headery720\footery1440 One\par\sect\paperw16838\paperh11906\landscape\margl720\margr720\margt720\margb720 Two\par}",
        )
        .expect("parse");
        let doc = rtf.document();
        assert_eq!(doc.sections.len(), 2);
        assert_eq!(doc.sections[0].page.paper, libertum_model::PaperSize::A4);
        assert_eq!(doc.sections[0].columns, 2);
        assert!((doc.sections[0].column_gutter_pt - 36.0).abs() < 0.01);
        assert!((doc.sections[0].page.margins.left - 72.0).abs() < 0.01);
        assert_eq!(doc.sections[1].page.orientation, Orientation::Landscape);
        assert!(doc.paragraph_at(1).expect("paragraph").props.section_start);
    }

    #[test]
    fn unknown_groups_are_preserved() {
        let rtf = Rtf::parse(br"{\rtf1\ansi {\*\unknownlib keep me} Text\par}").expect("parse");
        let saved = String::from_utf8_lossy(&rtf.to_bytes().expect("write")).into_owned();
        assert!(saved.contains(r"{\*\unknownlib keep me}"), "{saved}");
    }

    #[test]
    fn a_header_page_field_becomes_a_token() {
        let rtf = Rtf::parse(
            br"{\rtf1\ansi {\footer \pard\plain\ql Page {\field{\*\fldinst PAGE}{\fldrslt 1}} of {\field{\*\fldinst NUMPAGES}{\fldrslt 1}}\par}}",
        )
        .expect("parse");
        let footer = rtf.document().sections[0]
            .footers
            .default
            .as_ref()
            .expect("footer");
        assert_eq!(footer.text, "Page {page} of {pages}");
    }

    #[test]
    fn line_tab_and_page_controls_map() {
        let rtf = Rtf::parse(br"{\rtf1\ansi One\line A\tab B\page Two\par}").expect("parse");
        let document = rtf.document();
        assert_eq!(document.len(), 2);
        assert_eq!(
            document.paragraph_at(0).expect("paragraph").text(),
            "One A\tB"
        );
        let second = document.paragraph_at(1).expect("paragraph");
        assert_eq!(second.text(), "Two");
        assert!(second.props.page_break_before);
    }

    #[test]
    fn a_table_reads_its_column_widths() {
        let rtf = Rtf::parse(
            br"{\rtf1\ansi\trowd\cellx2400\cellx6000 \pard\intbl A\cell B\cell\row\pard}",
        )
        .expect("parse");
        let table = rtf
            .document()
            .body()
            .iter()
            .find_map(|block| block.as_table())
            .expect("table");
        assert_eq!(table.widths_pt, vec![120.0, 180.0]);
    }

    #[test]
    fn a_nested_table_is_refused() {
        let error = Rtf::parse(br"{\rtf1\ansi\trowd\cellx1000\trowd\cellx500 x\cell\row}")
            .expect_err("nested table");
        assert!(matches!(error, RtfError::Unsupported { .. }), "{error:?}");
    }
}
