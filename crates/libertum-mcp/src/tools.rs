//! The tools, their schemas, argument checking and output limits.
//!
//! Everything here is independent of the network and of rmcp's handler types, so it is tested
//! with a fake [`Host`].

use serde_json::{Map, Value, json};

use crate::host::Host;
use crate::protocol::{
    ClientInfo, FormatPatch, HeaderFooterPatch, HfPart, HfWhich, HostError, ListKind, Orient,
    PagePatch, Paper, ParaAlign, ParaPatch, Position, Reply, Request, Vertical,
};

/// Most paragraphs one `read_text` call returns.
pub const MAX_PARAGRAPHS: usize = 200;
/// Most bytes of text one call returns, whatever the paragraph count.
pub const MAX_TEXT_BYTES: usize = 200_000;
/// Most matches one `search_text` call returns.
pub const MAX_MATCHES: usize = 200;
/// Longest search query accepted.
pub const MAX_QUERY_CHARS: usize = 1_000;

/// Most paragraphs one `get_format` call describes.
pub const MAX_FORMAT_PARAGRAPHS: usize = 50;
/// Longest header or footer text accepted.
pub const MAX_HEADER_FOOTER_CHARS: usize = 2_000;

/// Most bytes of text one edit may insert.
pub const MAX_EDIT_BYTES: usize = 100_000;

const DEFAULT_PARAGRAPHS: usize = 50;
const DEFAULT_MATCHES: usize = 50;

/// A tool as plain data; the server turns it into rmcp's `Tool`.
pub struct ToolDef {
    pub name: &'static str,
    pub description: &'static str,
    pub schema: Value,
    /// Whether the tool changes a document. These only work with Allow edits on, and each
    /// client's first edit needs the writer's approval.
    pub writes: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    /// The caller got the arguments wrong (a protocol-level error).
    #[error("{0}")]
    InvalidParams(String),
    /// No such tool.
    #[error("unknown tool: {0}")]
    UnknownTool(String),
    /// The tool ran but the application could not do it (shown to the caller as a tool error).
    #[error(transparent)]
    Host(#[from] HostError),
}

fn object(properties: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": properties, "required": required })
}

fn document_property() -> Value {
    json!({
        "type": "integer",
        "minimum": 0,
        "description": "A document id from list_documents. Leave out for the document the writer is looking at."
    })
}

/// Every tool the server offers. The ones with `writes` need the writer's permission.
pub fn definitions() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: "list_documents",
            description: "List the documents open in Libertum: id, title, path, format, paragraph count, whether there are unsaved changes, and which one is active.",
            schema: object(json!({}), &[]),
            writes: false,
        },
        ToolDef {
            name: "read_text",
            description: "Read a run of paragraphs as plain text. Paragraphs are numbered from 0. At most 200 paragraphs or 200,000 bytes are returned; `truncated` says whether more follow.",
            schema: object(
                json!({
                    "document": document_property(),
                    "start_paragraph": { "type": "integer", "minimum": 0, "description": "First paragraph to read (default 0)." },
                    "count": { "type": "integer", "minimum": 1, "maximum": MAX_PARAGRAPHS, "description": "How many paragraphs (default 50, at most 200)." }
                }),
                &[],
            ),
            writes: false,
        },
        ToolDef {
            name: "get_outline",
            description: "List the headings (paragraph number, level 1 to 9 and text), which is the document's structure.",
            schema: object(json!({ "document": document_property() }), &[]),
            writes: false,
        },
        ToolDef {
            name: "get_styles",
            description: "List the paragraph styles the document defines, with the style each one is based on.",
            schema: object(json!({ "document": document_property() }), &[]),
            writes: false,
        },
        ToolDef {
            name: "get_selection",
            description: "Report the writer's selection or caret: both ends as paragraph number and UTF-8 byte offset, and the selected text (cut at a size limit).",
            schema: object(json!({ "document": document_property() }), &[]),
            writes: false,
        },
        ToolDef {
            name: "search_text",
            description: "Find text in the document. Returns the paragraph number, byte offset and the surrounding text of each match, in document order.",
            schema: object(
                json!({
                    "document": document_property(),
                    "query": { "type": "string", "minLength": 1, "maxLength": MAX_QUERY_CHARS, "description": "The text to find." },
                    "case_sensitive": { "type": "boolean", "description": "Default false." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": MAX_MATCHES, "description": "Most matches to return (default 50, at most 200)." }
                }),
                &["query"],
            ),
            writes: false,
        },
        ToolDef {
            name: "insert_text",
            description: "Insert text at a position (paragraph number and UTF-8 byte offset). A newline in the text starts a new paragraph. Needs the writer's permission; one undo step.",
            schema: object(
                json!({
                    "document": document_property(),
                    "paragraph": { "type": "integer", "minimum": 0, "description": "Paragraph to insert into." },
                    "offset": { "type": "integer", "minimum": 0, "description": "Byte offset in that paragraph, on a character boundary." },
                    "text": { "type": "string", "minLength": 1, "maxLength": MAX_EDIT_BYTES, "description": "The text to insert." }
                }),
                &["paragraph", "offset", "text"],
            ),
            writes: true,
        },
        ToolDef {
            name: "replace_range",
            description: "Replace the text from one position to another with new text; an empty `text` deletes the range. Positions are paragraph number and UTF-8 byte offset, and the range cannot cross a table cell. Needs the writer's permission; one undo step.",
            schema: object(
                json!({
                    "document": document_property(),
                    "start_paragraph": { "type": "integer", "minimum": 0 },
                    "start_offset": { "type": "integer", "minimum": 0 },
                    "end_paragraph": { "type": "integer", "minimum": 0 },
                    "end_offset": { "type": "integer", "minimum": 0 },
                    "text": { "type": "string", "maxLength": MAX_EDIT_BYTES, "description": "The replacement; empty deletes." }
                }),
                &[
                    "start_paragraph",
                    "start_offset",
                    "end_paragraph",
                    "end_offset",
                    "text",
                ],
            ),
            writes: true,
        },
        ToolDef {
            name: "format_range",
            description: "Change character formatting over a range (give at least one property): bold, italic, underline, strikethrough, font family, font size in points, text colour, highlight, superscript or subscript, and letter spacing. Needs the writer's permission; one undo step.",
            schema: object(
                json!({
                    "document": document_property(),
                    "start_paragraph": { "type": "integer", "minimum": 0 },
                    "start_offset": { "type": "integer", "minimum": 0 },
                    "end_paragraph": { "type": "integer", "minimum": 0 },
                    "end_offset": { "type": "integer", "minimum": 0 },
                    "bold": { "type": "boolean" },
                    "italic": { "type": "boolean" },
                    "underline": { "type": "boolean" },
                    "strikethrough": { "type": "boolean" },
                    "font_family": { "type": "string", "minLength": 1, "maxLength": 100, "description": "A font family name, for example Georgia." },
                    "font_size_pt": { "type": "number", "minimum": 1, "maximum": 400 },
                    "colour": { "type": "string", "pattern": "^#?[0-9A-Fa-f]{6}$", "description": "A colour as six hex digits, for example #C00000." },
                    "highlight": { "type": "string", "description": "A highlight colour as six hex digits, or \"none\" to remove it." },
                    "vertical": { "type": "string", "enum": ["normal", "superscript", "subscript"] },
                    "letter_spacing_pt": { "type": "number", "minimum": -10, "maximum": 50 }
                }),
                &[
                    "start_paragraph",
                    "start_offset",
                    "end_paragraph",
                    "end_offset",
                ],
            ),
            writes: true,
        },
        ToolDef {
            name: "set_paragraph_style",
            description: "Give one paragraph a paragraph style, by the id or name that get_styles lists (for example a heading style). Needs the writer's permission; one undo step.",
            schema: object(
                json!({
                    "document": document_property(),
                    "paragraph": { "type": "integer", "minimum": 0 },
                    "style": { "type": "string", "minLength": 1, "maxLength": 200, "description": "A style id or name from get_styles." }
                }),
                &["paragraph", "style"],
            ),
            writes: true,
        },
        ToolDef {
            name: "format_paragraphs",
            description: "Change paragraph formatting over whole paragraphs (give at least one property): alignment, left, right and first-line indents and spacing before and after in points, line spacing as a multiple (1 single, 2 double), keep with next, keep together, and a page break before. Needs the writer's permission; one undo step.",
            schema: object(
                json!({
                    "document": document_property(),
                    "first_paragraph": { "type": "integer", "minimum": 0 },
                    "last_paragraph": { "type": "integer", "minimum": 0, "description": "Defaults to first_paragraph." },
                    "align": { "type": "string", "enum": ["left", "centre", "right", "justify"] },
                    "indent_left_pt": { "type": "number", "minimum": 0, "maximum": 720 },
                    "indent_right_pt": { "type": "number", "minimum": 0, "maximum": 720 },
                    "first_line_indent_pt": { "type": "number", "minimum": -720, "maximum": 720, "description": "Extra indent of the first line; negative hangs it." },
                    "space_before_pt": { "type": "number", "minimum": 0, "maximum": 720 },
                    "space_after_pt": { "type": "number", "minimum": 0, "maximum": 720 },
                    "line_spacing": { "type": "number", "minimum": 0.5, "maximum": 5, "description": "A multiple of the line height." },
                    "keep_with_next": { "type": "boolean" },
                    "keep_together": { "type": "boolean" },
                    "page_break_before": { "type": "boolean" }
                }),
                &["first_paragraph"],
            ),
            writes: true,
        },
        ToolDef {
            name: "set_list",
            description: "Make paragraphs a bulleted, numbered, lettered or outline list, or take them out of lists with \"none\". Paragraphs next to each other of the same kind join one list. Needs the writer's permission; one undo step.",
            schema: object(
                json!({
                    "document": document_property(),
                    "first_paragraph": { "type": "integer", "minimum": 0 },
                    "last_paragraph": { "type": "integer", "minimum": 0, "description": "Defaults to first_paragraph." },
                    "list": { "type": "string", "enum": ["none", "bullet", "numbered", "lettered", "outline"] }
                }),
                &["first_paragraph", "list"],
            ),
            writes: true,
        },
        ToolDef {
            name: "set_header_footer",
            description: "Change a section's header or footer (get_page_layout shows what is there now). Give any of: text (`{page}` is the page number, `{pages}` the page count), align, enabled (show or hide it on ordinary pages), different_first_page, different_odd_even. `which` picks ordinary pages, the first page or even pages. Needs the writer's permission; one undo step.",
            schema: object(
                json!({
                    "document": document_property(),
                    "section": { "type": "integer", "minimum": 0, "description": "Section number from 0 (default 0)." },
                    "part": { "type": "string", "enum": ["header", "footer"] },
                    "which": { "type": "string", "enum": ["default", "first", "even"], "description": "Default: ordinary pages." },
                    "text": { "type": "string", "maxLength": MAX_HEADER_FOOTER_CHARS },
                    "align": { "type": "string", "enum": ["left", "centre", "right", "justify"] },
                    "enabled": { "type": "boolean" },
                    "different_first_page": { "type": "boolean" },
                    "different_odd_even": { "type": "boolean" }
                }),
                &["part"],
            ),
            writes: true,
        },
        ToolDef {
            name: "set_page_setup",
            description: "Change the page for the whole document (give at least one): paper (a4, letter, a5, legal), orientation, and margins in points (72 is an inch). Needs the writer's permission; one undo step.",
            schema: object(
                json!({
                    "document": document_property(),
                    "paper": { "type": "string", "enum": ["a4", "letter", "a5", "legal"] },
                    "orientation": { "type": "string", "enum": ["portrait", "landscape"] },
                    "margin_top_pt": { "type": "number", "minimum": 0, "maximum": 720 },
                    "margin_right_pt": { "type": "number", "minimum": 0, "maximum": 720 },
                    "margin_bottom_pt": { "type": "number", "minimum": 0, "maximum": 720 },
                    "margin_left_pt": { "type": "number", "minimum": 0, "maximum": 720 }
                }),
                &[],
            ),
            writes: true,
        },
        ToolDef {
            name: "set_link",
            description: "Make text within one paragraph a hyperlink to an http, https or mailto address; an empty `url` removes the link. Needs the writer's permission; one undo step.",
            schema: object(
                json!({
                    "document": document_property(),
                    "start_paragraph": { "type": "integer", "minimum": 0 },
                    "start_offset": { "type": "integer", "minimum": 0 },
                    "end_paragraph": { "type": "integer", "minimum": 0 },
                    "end_offset": { "type": "integer", "minimum": 0 },
                    "url": { "type": "string", "maxLength": 2000, "description": "http://, https:// or mailto: address; empty removes the link." }
                }),
                &[
                    "start_paragraph",
                    "start_offset",
                    "end_paragraph",
                    "end_offset",
                    "url",
                ],
            ),
            writes: true,
        },
        ToolDef {
            name: "get_format",
            description: "Report how paragraphs are formatted: style, alignment, indents, spacing, list, and for each run of text its own formatting (bold, italic, font, size, colour and so on) and links. Runs show direct formatting only; the paragraph style supplies the rest.",
            schema: object(
                json!({
                    "document": document_property(),
                    "start_paragraph": { "type": "integer", "minimum": 0, "description": "First paragraph (default 0)." },
                    "count": { "type": "integer", "minimum": 1, "maximum": MAX_FORMAT_PARAGRAPHS, "description": "How many paragraphs (default 10, at most 50)." }
                }),
                &[],
            ),
            writes: false,
        },
        ToolDef {
            name: "get_page_layout",
            description: "Report the page setup (paper, orientation, margins) and each section's headers and footers, so set_header_footer and set_page_setup can be used with the current values in view.",
            schema: object(json!({ "document": document_property() }), &[]),
            writes: false,
        },
    ]
}

fn optional_uint(args: &Map<String, Value>, key: &str) -> Result<Option<u64>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value.as_u64().map(Some).ok_or_else(|| {
            ToolError::InvalidParams(format!("`{key}` must be a non-negative whole number"))
        }),
    }
}

fn optional_usize(
    args: &Map<String, Value>,
    key: &str,
    default: usize,
    max: usize,
) -> Result<usize, ToolError> {
    match optional_uint(args, key)? {
        None => Ok(default),
        Some(0) if key != "start_paragraph" => Err(ToolError::InvalidParams(format!(
            "`{key}` must be at least 1"
        ))),
        Some(n) => Ok(usize::try_from(n).unwrap_or(usize::MAX).min(max)),
    }
}

/// Cut `text` to at most `max` bytes on a character boundary.
fn cut(text: &str, max: usize) -> &str {
    &text[..text.floor_char_boundary(max)]
}

fn required_usize(args: &Map<String, Value>, key: &str) -> Result<usize, ToolError> {
    match args.get(key) {
        Some(value) => value
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| {
                ToolError::InvalidParams(format!("`{key}` must be a non-negative whole number"))
            }),
        None => Err(ToolError::InvalidParams(format!("`{key}` is required"))),
    }
}

fn required_text<'a>(
    args: &'a Map<String, Value>,
    key: &str,
    allow_empty: bool,
) -> Result<&'a str, ToolError> {
    match args.get(key) {
        Some(Value::String(text)) if allow_empty || !text.is_empty() => {
            if text.len() > MAX_EDIT_BYTES {
                return Err(ToolError::InvalidParams(format!(
                    "`{key}` is longer than {MAX_EDIT_BYTES} bytes"
                )));
            }
            Ok(text)
        }
        _ => Err(ToolError::InvalidParams(if allow_empty {
            format!("`{key}` is required and must be a string")
        } else {
            format!("`{key}` is required and must be a non-empty string")
        })),
    }
}

fn range(args: &Map<String, Value>) -> Result<(Position, Position), ToolError> {
    Ok((
        Position {
            paragraph: required_usize(args, "start_paragraph")?,
            offset: required_usize(args, "start_offset")?,
        },
        Position {
            paragraph: required_usize(args, "end_paragraph")?,
            offset: required_usize(args, "end_offset")?,
        },
    ))
}

fn optional_flag(args: &Map<String, Value>, key: &str) -> Result<Option<bool>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(ToolError::InvalidParams(format!(
            "`{key}` must be true or false"
        ))),
    }
}

fn optional_number(
    args: &Map<String, Value>,
    key: &str,
    min: f32,
    max: f32,
) -> Result<Option<f32>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => match value.as_f64() {
            Some(n) if n.is_finite() && n >= f64::from(min) && n <= f64::from(max) => {
                Ok(Some(n as f32))
            }
            _ => Err(ToolError::InvalidParams(format!(
                "`{key}` must be a number from {min} to {max}"
            ))),
        },
    }
}

fn optional_string<'a>(
    args: &'a Map<String, Value>,
    key: &str,
    max_chars: usize,
) -> Result<Option<&'a str>, ToolError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.chars().count() <= max_chars => Ok(Some(text)),
        Some(_) => Err(ToolError::InvalidParams(format!(
            "`{key}` must be a string of at most {max_chars} characters"
        ))),
    }
}

/// A word from `choices`, ignoring case, mapped to its value.
fn optional_choice<T: Copy>(
    args: &Map<String, Value>,
    key: &str,
    choices: &[(&str, T)],
) -> Result<Option<T>, ToolError> {
    let Some(text) = optional_string(args, key, 40)? else {
        return Ok(None);
    };
    choices
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(text.trim()))
        .map(|(_, value)| Some(*value))
        .ok_or_else(|| {
            let names: Vec<&str> = choices.iter().map(|(name, _)| *name).collect();
            ToolError::InvalidParams(format!("`{key}` must be one of: {}", names.join(", ")))
        })
}

fn parse_colour(text: &str) -> Option<[u8; 3]> {
    let hex = text.trim().strip_prefix('#').unwrap_or(text.trim());
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

fn optional_colour(args: &Map<String, Value>, key: &str) -> Result<Option<[u8; 3]>, ToolError> {
    match optional_string(args, key, 20)? {
        None => Ok(None),
        Some(text) => parse_colour(text).map(Some).ok_or_else(|| {
            ToolError::InvalidParams(format!("`{key}` must be six hex digits, like #C00000"))
        }),
    }
}

/// Paragraph numbers `first_paragraph` and (optionally) `last_paragraph`.
fn paragraph_span(args: &Map<String, Value>) -> Result<(usize, usize), ToolError> {
    let first = required_usize(args, "first_paragraph")?;
    let last = match optional_uint(args, "last_paragraph")? {
        Some(n) => usize::try_from(n).unwrap_or(usize::MAX),
        None => first,
    };
    if last < first {
        return Err(ToolError::InvalidParams(
            "`last_paragraph` is before `first_paragraph`".into(),
        ));
    }
    Ok((first, last))
}

const ALIGNS: [(&str, ParaAlign); 6] = [
    ("left", ParaAlign::Left),
    ("centre", ParaAlign::Centre),
    ("center", ParaAlign::Centre),
    ("right", ParaAlign::Right),
    ("justify", ParaAlign::Justify),
    ("justified", ParaAlign::Justify),
];

/// A link address the tools accept: web or mail, nothing that opens a file or runs a program.
fn safe_link(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    ["http://", "https://", "mailto:"]
        .iter()
        .any(|scheme| lower.starts_with(scheme))
        && !url.chars().any(char::is_control)
}

/// Run a tool as `client` and return its result as JSON text.
pub fn call(
    host: &dyn Host,
    client: &ClientInfo,
    name: &str,
    args: &Map<String, Value>,
) -> Result<String, ToolError> {
    let request = match name {
        "list_documents" => Request::ListDocuments,
        "read_text" => Request::ReadText {
            document: optional_uint(args, "document")?,
            start_paragraph: optional_usize(args, "start_paragraph", 0, usize::MAX)?,
            count: optional_usize(args, "count", DEFAULT_PARAGRAPHS, MAX_PARAGRAPHS)?,
        },
        "get_outline" => Request::Outline {
            document: optional_uint(args, "document")?,
        },
        "get_styles" => Request::Styles {
            document: optional_uint(args, "document")?,
        },
        "get_selection" => Request::Selection {
            document: optional_uint(args, "document")?,
        },
        "search_text" => {
            let query = match args.get("query") {
                Some(Value::String(q)) if !q.is_empty() => q.clone(),
                _ => {
                    return Err(ToolError::InvalidParams(
                        "`query` is required and must be a non-empty string".into(),
                    ));
                }
            };
            if query.chars().count() > MAX_QUERY_CHARS {
                return Err(ToolError::InvalidParams(format!(
                    "`query` is longer than {MAX_QUERY_CHARS} characters"
                )));
            }
            Request::Search {
                document: optional_uint(args, "document")?,
                query,
                case_sensitive: optional_flag(args, "case_sensitive")?.unwrap_or(false),
                limit: optional_usize(args, "limit", DEFAULT_MATCHES, MAX_MATCHES)?,
            }
        }
        "insert_text" => {
            let at = Position {
                paragraph: required_usize(args, "paragraph")?,
                offset: required_usize(args, "offset")?,
            };
            Request::ReplaceRange {
                document: optional_uint(args, "document")?,
                start: at,
                end: at,
                text: required_text(args, "text", false)?.to_owned(),
            }
        }
        "replace_range" => {
            let (start, end) = range(args)?;
            Request::ReplaceRange {
                document: optional_uint(args, "document")?,
                start,
                end,
                text: required_text(args, "text", true)?.to_owned(),
            }
        }
        "format_range" => {
            let (start, end) = range(args)?;
            let format = FormatPatch {
                bold: optional_flag(args, "bold")?,
                italic: optional_flag(args, "italic")?,
                underline: optional_flag(args, "underline")?,
                strikethrough: optional_flag(args, "strikethrough")?,
                font_family: match optional_string(args, "font_family", 100)? {
                    Some(name) if name.trim().is_empty() || name.chars().any(char::is_control) => {
                        return Err(ToolError::InvalidParams(
                            "`font_family` must be a font name".into(),
                        ));
                    }
                    other => other.map(|name| name.trim().to_owned()),
                },
                font_size_pt: optional_number(args, "font_size_pt", 1.0, 400.0)?,
                colour: optional_colour(args, "colour")?,
                highlight: match optional_string(args, "highlight", 20)? {
                    None => None,
                    Some(text) if text.trim().eq_ignore_ascii_case("none") => Some(None),
                    Some(text) => Some(Some(parse_colour(text).ok_or_else(|| {
                        ToolError::InvalidParams(
                            "`highlight` must be six hex digits or \"none\"".into(),
                        )
                    })?)),
                },
                vertical: optional_choice(
                    args,
                    "vertical",
                    &[
                        ("normal", Vertical::Normal),
                        ("superscript", Vertical::Superscript),
                        ("subscript", Vertical::Subscript),
                    ],
                )?,
                letter_spacing_pt: optional_number(args, "letter_spacing_pt", -10.0, 50.0)?,
            };
            if format.is_empty() {
                return Err(ToolError::InvalidParams(
                    "give at least one formatting property, for example bold or font_size_pt"
                        .into(),
                ));
            }
            Request::FormatRange {
                document: optional_uint(args, "document")?,
                start,
                end,
                format,
            }
        }
        "set_paragraph_style" => Request::SetParagraphStyle {
            document: optional_uint(args, "document")?,
            paragraph: required_usize(args, "paragraph")?,
            style: required_text(args, "style", false)?.to_owned(),
        },
        "format_paragraphs" => {
            let (first, last) = paragraph_span(args)?;
            let patch = ParaPatch {
                align: optional_choice(args, "align", &ALIGNS)?,
                indent_left_pt: optional_number(args, "indent_left_pt", 0.0, 720.0)?,
                indent_right_pt: optional_number(args, "indent_right_pt", 0.0, 720.0)?,
                first_line_indent_pt: optional_number(args, "first_line_indent_pt", -720.0, 720.0)?,
                space_before_pt: optional_number(args, "space_before_pt", 0.0, 720.0)?,
                space_after_pt: optional_number(args, "space_after_pt", 0.0, 720.0)?,
                line_spacing: optional_number(args, "line_spacing", 0.5, 5.0)?,
                keep_with_next: optional_flag(args, "keep_with_next")?,
                keep_together: optional_flag(args, "keep_together")?,
                page_break_before: optional_flag(args, "page_break_before")?,
            };
            if patch.is_empty() {
                return Err(ToolError::InvalidParams(
                    "give at least one paragraph property, for example align or space_after_pt"
                        .into(),
                ));
            }
            Request::FormatParagraphs {
                document: optional_uint(args, "document")?,
                first_paragraph: first,
                last_paragraph: last,
                patch,
            }
        }
        "set_list" => {
            let (first, last) = paragraph_span(args)?;
            let list = optional_choice(
                args,
                "list",
                &[
                    ("none", ListKind::None),
                    ("bullet", ListKind::Bullet),
                    ("numbered", ListKind::Numbered),
                    ("lettered", ListKind::Lettered),
                    ("outline", ListKind::Outline),
                ],
            )?
            .ok_or_else(|| ToolError::InvalidParams("`list` is required".into()))?;
            Request::SetList {
                document: optional_uint(args, "document")?,
                first_paragraph: first,
                last_paragraph: last,
                list,
            }
        }
        "set_header_footer" => {
            let part = optional_choice(
                args,
                "part",
                &[("header", HfPart::Header), ("footer", HfPart::Footer)],
            )?
            .ok_or_else(|| ToolError::InvalidParams("`part` is required".into()))?;
            let which = optional_choice(
                args,
                "which",
                &[
                    ("default", HfWhich::Default),
                    ("first", HfWhich::First),
                    ("even", HfWhich::Even),
                ],
            )?
            .unwrap_or(HfWhich::Default);
            let patch = HeaderFooterPatch {
                text: optional_string(args, "text", MAX_HEADER_FOOTER_CHARS)?.map(str::to_owned),
                align: optional_choice(args, "align", &ALIGNS)?,
                enabled: optional_flag(args, "enabled")?,
                different_first: optional_flag(args, "different_first_page")?,
                different_even_odd: optional_flag(args, "different_odd_even")?,
            };
            if patch.is_empty() {
                return Err(ToolError::InvalidParams(
                    "give at least one of text, align, enabled, different_first_page or different_odd_even"
                        .into(),
                ));
            }
            Request::SetHeaderFooter {
                document: optional_uint(args, "document")?,
                section: optional_usize(args, "section", 0, usize::MAX)?,
                part,
                which,
                patch,
            }
        }
        "set_page_setup" => {
            let patch = PagePatch {
                paper: optional_choice(
                    args,
                    "paper",
                    &[
                        ("a4", Paper::A4),
                        ("letter", Paper::Letter),
                        ("a5", Paper::A5),
                        ("legal", Paper::Legal),
                    ],
                )?,
                orientation: optional_choice(
                    args,
                    "orientation",
                    &[
                        ("portrait", Orient::Portrait),
                        ("landscape", Orient::Landscape),
                    ],
                )?,
                margin_top_pt: optional_number(args, "margin_top_pt", 0.0, 720.0)?,
                margin_right_pt: optional_number(args, "margin_right_pt", 0.0, 720.0)?,
                margin_bottom_pt: optional_number(args, "margin_bottom_pt", 0.0, 720.0)?,
                margin_left_pt: optional_number(args, "margin_left_pt", 0.0, 720.0)?,
            };
            if patch.is_empty() {
                return Err(ToolError::InvalidParams(
                    "give at least one of paper, orientation or a margin".into(),
                ));
            }
            Request::SetPageSetup {
                document: optional_uint(args, "document")?,
                patch,
            }
        }
        "set_link" => {
            let (start, end) = range(args)?;
            let url = optional_string(args, "url", 2000)?
                .ok_or_else(|| ToolError::InvalidParams("`url` is required".into()))?
                .trim()
                .to_owned();
            if !url.is_empty() && !safe_link(&url) {
                return Err(ToolError::InvalidParams(
                    "`url` must start with http://, https:// or mailto:".into(),
                ));
            }
            Request::SetLink {
                document: optional_uint(args, "document")?,
                start,
                end,
                url,
            }
        }
        "get_format" => Request::GetFormat {
            document: optional_uint(args, "document")?,
            start_paragraph: optional_usize(args, "start_paragraph", 0, usize::MAX)?,
            count: optional_usize(args, "count", 10, MAX_FORMAT_PARAGRAPHS)?,
        },
        "get_page_layout" => Request::GetPageLayout {
            document: optional_uint(args, "document")?,
        },
        other => return Err(ToolError::UnknownTool(other.to_owned())),
    };
    let reply = host.request(client, request)?;
    Ok(render(limit(reply)))
}

/// Enforce the output limits on whatever the host returned, so a careless host cannot send an
/// unbounded document to a client.
fn limit(reply: Reply) -> Reply {
    match reply {
        Reply::Text(mut slice) => {
            slice.paragraphs.truncate(MAX_PARAGRAPHS);
            let mut used = 0usize;
            let mut keep = 0usize;
            for paragraph in &slice.paragraphs {
                if used + paragraph.len() > MAX_TEXT_BYTES && keep > 0 {
                    break;
                }
                used += paragraph.len();
                keep += 1;
            }
            slice.paragraphs.truncate(keep);
            if let Some(first) = slice.paragraphs.first_mut()
                && first.len() > MAX_TEXT_BYTES
            {
                *first = cut(first, MAX_TEXT_BYTES).to_owned();
            }
            slice.truncated = slice.truncated
                || slice.start_paragraph + slice.paragraphs.len() < slice.total_paragraphs;
            Reply::Text(slice)
        }
        Reply::Selection(mut selection) => {
            if selection.text.len() > MAX_TEXT_BYTES {
                selection.text = cut(&selection.text, MAX_TEXT_BYTES).to_owned();
                selection.truncated = true;
            }
            Reply::Selection(selection)
        }
        Reply::Search(mut results) => {
            if results.matches.len() > MAX_MATCHES {
                results.matches.truncate(MAX_MATCHES);
                results.truncated = true;
            }
            for found in &mut results.matches {
                if found.context.len() > 400 {
                    found.context = cut(&found.context, 400).to_owned();
                }
            }
            Reply::Search(results)
        }
        other => other,
    }
}

fn render(reply: Reply) -> String {
    let value = match reply {
        Reply::Documents(documents) => json!({ "documents": documents }),
        Reply::Text(slice) => json!(slice),
        Reply::Outline { document, headings } => {
            json!({ "document": document, "headings": headings })
        }
        Reply::Styles { document, styles } => json!({ "document": document, "styles": styles }),
        Reply::Selection(selection) => json!(selection),
        Reply::Search(results) => json!(results),
        Reply::Details(value) => value,
        Reply::Edited { document, message } => json!({ "document": document, "message": message }),
    };
    value.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{
        DocumentInfo, HostResult, Position, SearchMatch, SearchResults, SelectionInfo, TextSlice,
    };
    use std::sync::Mutex;

    /// Records the requests it receives and answers from a closure.
    struct Fake {
        seen: Mutex<Vec<Request>>,
        answer: Box<dyn Fn(&Request) -> HostResult + Send + Sync>,
    }

    impl Fake {
        fn new(answer: impl Fn(&Request) -> HostResult + Send + Sync + 'static) -> Self {
            Self {
                seen: Mutex::new(Vec::new()),
                answer: Box::new(answer),
            }
        }
        fn last(&self) -> Request {
            self.seen
                .lock()
                .expect("lock")
                .last()
                .cloned()
                .expect("a request")
        }
    }

    impl Host for Fake {
        fn request(&self, _client: &ClientInfo, request: Request) -> HostResult {
            let result = (self.answer)(&request);
            self.seen.lock().expect("lock").push(request);
            result
        }
    }

    fn who() -> ClientInfo {
        ClientInfo::new("test client", "1")
    }

    fn args(value: Value) -> Map<String, Value> {
        value.as_object().cloned().expect("an object")
    }

    #[test]
    fn every_tool_has_an_object_schema_and_a_unique_name() {
        let tools = definitions();
        let mut names: Vec<_> = tools.iter().map(|t| t.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), tools.len(), "names are unique");
        for tool in &tools {
            assert_eq!(tool.schema["type"], "object", "{}", tool.name);
            assert!(!tool.description.is_empty());
        }
    }

    #[test]
    fn read_text_defaults_and_clamps() {
        let fake = Fake::new(|_| Err(HostError::NoDocument));
        let _ = call(&fake, &who(), "read_text", &args(json!({})));
        assert_eq!(
            fake.last(),
            Request::ReadText {
                document: None,
                start_paragraph: 0,
                count: 50
            }
        );
        let _ = call(
            &fake,
            &who(),
            "read_text",
            &args(json!({ "document": 3, "start_paragraph": 7, "count": 99999 })),
        );
        assert_eq!(
            fake.last(),
            Request::ReadText {
                document: Some(3),
                start_paragraph: 7,
                count: MAX_PARAGRAPHS
            }
        );
    }

    #[test]
    fn bad_arguments_are_rejected_before_the_host_is_asked() {
        let fake = Fake::new(|_| panic!("the host must not be asked"));
        for (tool, bad) in [
            ("read_text", json!({ "document": "one" })),
            ("read_text", json!({ "count": 0 })),
            ("read_text", json!({ "start_paragraph": -1 })),
            ("search_text", json!({})),
            ("search_text", json!({ "query": "" })),
            ("search_text", json!({ "query": 5 })),
            (
                "search_text",
                json!({ "query": "x", "case_sensitive": "yes" }),
            ),
            (
                "search_text",
                json!({ "query": "x".repeat(MAX_QUERY_CHARS + 1) }),
            ),
        ] {
            let result = call(&fake, &who(), tool, &args(bad.clone()));
            assert!(
                matches!(result, Err(ToolError::InvalidParams(_))),
                "{tool} {bad}"
            );
        }
    }

    #[test]
    fn an_unknown_tool_is_named() {
        let fake = Fake::new(|_| Err(HostError::NoDocument));
        let result = call(&fake, &who(), "delete_everything", &args(json!({})));
        assert!(matches!(result, Err(ToolError::UnknownTool(name)) if name == "delete_everything"));
    }

    #[test]
    fn list_documents_returns_json() {
        let fake = Fake::new(|_| {
            Ok(Reply::Documents(vec![DocumentInfo {
                id: 1,
                title: "Book".into(),
                path: None,
                format: "odt".into(),
                paragraphs: 12,
                dirty: true,
                active: true,
            }]))
        });
        let text = call(&fake, &who(), "list_documents", &args(json!({}))).expect("ok");
        let value: Value = serde_json::from_str(&text).expect("json");
        assert_eq!(value["documents"][0]["title"], "Book");
        assert_eq!(value["documents"][0]["paragraphs"], 12);
    }

    #[test]
    fn a_greedy_host_cannot_exceed_the_text_limits() {
        let big = "x".repeat(MAX_TEXT_BYTES / 2 + 1);
        let fake = Fake::new(move |_| {
            Ok(Reply::Text(TextSlice {
                document: 1,
                start_paragraph: 0,
                paragraphs: vec![big.clone(), big.clone(), big.clone()],
                total_paragraphs: 3,
                truncated: false,
            }))
        });
        let text = call(&fake, &who(), "read_text", &args(json!({}))).expect("ok");
        let value: Value = serde_json::from_str(&text).expect("json");
        assert_eq!(value["paragraphs"].as_array().expect("array").len(), 1);
        assert_eq!(value["truncated"], true, "the cut is reported");

        let many = Fake::new(|_| {
            Ok(Reply::Text(TextSlice {
                document: 1,
                start_paragraph: 0,
                paragraphs: vec!["a".into(); 500],
                total_paragraphs: 500,
                truncated: false,
            }))
        });
        let text = call(&many, &who(), "read_text", &args(json!({}))).expect("ok");
        let value: Value = serde_json::from_str(&text).expect("json");
        assert_eq!(
            value["paragraphs"].as_array().expect("array").len(),
            MAX_PARAGRAPHS
        );
        assert_eq!(value["truncated"], true);
    }

    #[test]
    fn one_huge_paragraph_is_cut_on_a_character_boundary() {
        let fake = Fake::new(|_| {
            Ok(Reply::Text(TextSlice {
                document: 1,
                start_paragraph: 0,
                // Multi-byte characters, so a naive byte cut would split one.
                paragraphs: vec!["é".repeat(MAX_TEXT_BYTES)],
                total_paragraphs: 1,
                truncated: false,
            }))
        });
        let text = call(&fake, &who(), "read_text", &args(json!({}))).expect("ok");
        let value: Value = serde_json::from_str(&text).expect("json");
        let paragraph = value["paragraphs"][0].as_str().expect("string");
        assert!(paragraph.len() <= MAX_TEXT_BYTES);
        assert!(paragraph.chars().all(|c| c == 'é'));
    }

    #[test]
    fn selection_and_search_are_limited() {
        let fake = Fake::new(|_| {
            Ok(Reply::Selection(SelectionInfo {
                document: 1,
                anchor: Position {
                    paragraph: 0,
                    offset: 0,
                },
                head: Position {
                    paragraph: 9,
                    offset: 3,
                },
                is_empty: false,
                text: "y".repeat(MAX_TEXT_BYTES + 10),
                truncated: false,
            }))
        });
        let text = call(&fake, &who(), "get_selection", &args(json!({}))).expect("ok");
        let value: Value = serde_json::from_str(&text).expect("json");
        assert_eq!(value["truncated"], true);
        assert_eq!(
            value["text"].as_str().expect("string").len(),
            MAX_TEXT_BYTES
        );

        let search = Fake::new(|_| {
            Ok(Reply::Search(SearchResults {
                document: 1,
                matches: vec![
                    SearchMatch {
                        paragraph: 0,
                        offset: 0,
                        context: "c".repeat(1000)
                    };
                    MAX_MATCHES + 5
                ],
                truncated: false,
            }))
        });
        let text = call(
            &search,
            &who(),
            "search_text",
            &args(json!({ "query": "c" })),
        )
        .expect("ok");
        let value: Value = serde_json::from_str(&text).expect("json");
        assert_eq!(
            value["matches"].as_array().expect("array").len(),
            MAX_MATCHES
        );
        assert_eq!(value["truncated"], true);
        assert!(
            value["matches"][0]["context"]
                .as_str()
                .expect("string")
                .len()
                <= 400
        );
    }

    #[test]
    fn host_errors_come_back_as_errors() {
        let fake = Fake::new(|_| Err(HostError::UnknownDocument(9)));
        let result = call(
            &fake,
            &who(),
            "get_outline",
            &args(json!({ "document": 9 })),
        );
        assert!(matches!(
            result,
            Err(ToolError::Host(HostError::UnknownDocument(9)))
        ));
    }

    #[test]
    fn edit_tools_become_requests_and_carry_the_client() {
        let fake = Fake::new(|_| {
            Ok(Reply::Edited {
                document: 1,
                message: "ok".into(),
            })
        });
        let at = Position {
            paragraph: 2,
            offset: 5,
        };
        call(
            &fake,
            &who(),
            "insert_text",
            &args(json!({ "paragraph": 2, "offset": 5, "text": "hi" })),
        )
        .expect("ok");
        assert_eq!(
            fake.last(),
            Request::ReplaceRange {
                document: None,
                start: at,
                end: at,
                text: "hi".into()
            }
        );
        // An empty replacement is a deletion, and is allowed.
        call(
            &fake,
            &who(),
            "replace_range",
            &args(json!({
                "document": 4, "start_paragraph": 0, "start_offset": 1,
                "end_paragraph": 1, "end_offset": 2, "text": ""
            })),
        )
        .expect("ok");
        assert!(matches!(
            fake.last(),
            Request::ReplaceRange { document: Some(4), text, .. } if text.is_empty()
        ));
        call(
            &fake,
            &who(),
            "format_range",
            &args(json!({
                "start_paragraph": 0, "start_offset": 0,
                "end_paragraph": 0, "end_offset": 3, "bold": true, "italic": false
            })),
        )
        .expect("ok");
        assert!(matches!(
            fake.last(),
            Request::FormatRange { format, .. }
                if format.bold == Some(true) && format.italic == Some(false) && format.underline.is_none()
        ));
        call(
            &fake,
            &who(),
            "set_paragraph_style",
            &args(json!({ "paragraph": 3, "style": "Heading 1" })),
        )
        .expect("ok");
        assert!(fake.last().is_edit());
    }

    #[test]
    fn bad_edit_arguments_are_rejected_before_the_host_is_asked() {
        let fake = Fake::new(|_| panic!("the host must not be asked"));
        let range = json!({
            "start_paragraph": 0, "start_offset": 0, "end_paragraph": 0, "end_offset": 1
        });
        let with = |extra: Value| {
            let mut m = range.as_object().cloned().expect("object");
            m.extend(extra.as_object().cloned().expect("object"));
            Value::Object(m)
        };
        for (tool, bad) in [
            ("insert_text", json!({ "paragraph": 0, "offset": 0 })),
            (
                "insert_text",
                json!({ "paragraph": 0, "offset": 0, "text": "" }),
            ),
            (
                "insert_text",
                json!({ "paragraph": -1, "offset": 0, "text": "x" }),
            ),
            (
                "insert_text",
                json!({ "paragraph": 0, "offset": 0, "text": "x".repeat(MAX_EDIT_BYTES + 1) }),
            ),
            ("replace_range", json!({})),
            ("replace_range", range.clone()),
            ("replace_range", with(json!({ "text": 5 }))),
            ("format_range", range.clone()),
            ("format_range", with(json!({ "bold": "yes" }))),
            ("set_paragraph_style", json!({ "paragraph": 0 })),
            (
                "set_paragraph_style",
                json!({ "paragraph": 0, "style": "" }),
            ),
        ] {
            let result = call(&fake, &who(), tool, &args(bad.clone()));
            assert!(
                matches!(result, Err(ToolError::InvalidParams(_))),
                "{tool} {bad}"
            );
        }
    }

    #[test]
    fn formatting_tools_become_requests() {
        let fake = Fake::new(|_| {
            Ok(Reply::Edited {
                document: 1,
                message: "ok".into(),
            })
        });
        call(
            &fake,
            &who(),
            "format_range",
            &args(json!({
                "start_paragraph": 0, "start_offset": 0, "end_paragraph": 0, "end_offset": 3,
                "font_family": "Georgia", "font_size_pt": 14.5, "colour": "#c00000",
                "highlight": "none", "vertical": "Superscript", "letter_spacing_pt": 1
            })),
        )
        .expect("ok");
        let Request::FormatRange { format, .. } = fake.last() else {
            panic!("a format request");
        };
        assert_eq!(format.font_family.as_deref(), Some("Georgia"));
        assert_eq!(format.font_size_pt, Some(14.5));
        assert_eq!(format.colour, Some([0xC0, 0, 0]));
        assert_eq!(format.highlight, Some(None));
        assert_eq!(format.vertical, Some(Vertical::Superscript));
        call(
            &fake,
            &who(),
            "format_range",
            &args(json!({
                "start_paragraph": 0, "start_offset": 0, "end_paragraph": 0, "end_offset": 3,
                "highlight": "FFFF00"
            })),
        )
        .expect("ok");
        assert!(matches!(
            fake.last(),
            Request::FormatRange { format, .. } if format.highlight == Some(Some([255, 255, 0]))
        ));

        call(
            &fake,
            &who(),
            "format_paragraphs",
            &args(json!({
                "first_paragraph": 2, "last_paragraph": 4, "align": "center",
                "space_after_pt": 12, "line_spacing": 1.5, "page_break_before": true
            })),
        )
        .expect("ok");
        let Request::FormatParagraphs {
            first_paragraph,
            last_paragraph,
            patch,
            ..
        } = fake.last()
        else {
            panic!("a paragraph request");
        };
        assert_eq!((first_paragraph, last_paragraph), (2, 4));
        assert_eq!(patch.align, Some(ParaAlign::Centre));
        assert_eq!(patch.line_spacing, Some(1.5));
        assert_eq!(patch.page_break_before, Some(true));
        // The last paragraph defaults to the first.
        call(
            &fake,
            &who(),
            "set_list",
            &args(json!({ "first_paragraph": 1, "list": "bullet" })),
        )
        .expect("ok");
        assert!(matches!(
            fake.last(),
            Request::SetList {
                first_paragraph: 1,
                last_paragraph: 1,
                list: ListKind::Bullet,
                ..
            }
        ));
        call(
            &fake,
            &who(),
            "set_header_footer",
            &args(json!({ "part": "footer", "which": "first", "text": "Page {page}", "align": "right" })),
        )
        .expect("ok");
        let Request::SetHeaderFooter {
            section,
            part,
            which,
            patch,
            ..
        } = fake.last()
        else {
            panic!("a header request");
        };
        assert_eq!((section, part, which), (0, HfPart::Footer, HfWhich::First));
        assert_eq!(patch.text.as_deref(), Some("Page {page}"));
        assert_eq!(patch.align, Some(ParaAlign::Right));
        call(
            &fake,
            &who(),
            "set_page_setup",
            &args(json!({ "paper": "letter", "orientation": "landscape", "margin_top_pt": 36 })),
        )
        .expect("ok");
        assert!(matches!(
            fake.last(),
            Request::SetPageSetup { patch, .. }
                if patch.paper == Some(Paper::Letter)
                    && patch.orientation == Some(Orient::Landscape)
                    && patch.margin_top_pt == Some(36.0)
        ));
        call(
            &fake,
            &who(),
            "set_link",
            &args(json!({
                "start_paragraph": 0, "start_offset": 0, "end_paragraph": 0, "end_offset": 4,
                "url": "https://example.com/a"
            })),
        )
        .expect("ok");
        assert!(fake.last().is_edit());
        call(&fake, &who(), "get_format", &args(json!({ "count": 500 }))).expect("ok");
        assert!(matches!(
            fake.last(),
            Request::GetFormat { count, .. } if count == MAX_FORMAT_PARAGRAPHS
        ));
        call(&fake, &who(), "get_page_layout", &args(json!({}))).expect("ok");
        assert!(!fake.last().is_edit());
    }

    #[test]
    fn bad_formatting_arguments_are_rejected_before_the_host_is_asked() {
        let fake = Fake::new(|_| panic!("the host must not be asked"));
        let range = json!({
            "start_paragraph": 0, "start_offset": 0, "end_paragraph": 0, "end_offset": 1
        });
        let with = |extra: Value| {
            let mut m = range.as_object().cloned().expect("object");
            m.extend(extra.as_object().cloned().expect("object"));
            Value::Object(m)
        };
        for (tool, bad) in [
            ("format_range", with(json!({ "colour": "red" }))),
            ("format_range", with(json!({ "colour": "#12345" }))),
            ("format_range", with(json!({ "highlight": "yellow" }))),
            ("format_range", with(json!({ "font_size_pt": 0 }))),
            ("format_range", with(json!({ "font_size_pt": 100000 }))),
            ("format_range", with(json!({ "font_family": "  " }))),
            ("format_range", with(json!({ "vertical": "up" }))),
            ("format_paragraphs", json!({ "first_paragraph": 0 })),
            ("format_paragraphs", json!({ "align": "left" })),
            (
                "format_paragraphs",
                json!({ "first_paragraph": 3, "last_paragraph": 1, "align": "left" }),
            ),
            (
                "format_paragraphs",
                json!({ "first_paragraph": 0, "align": "sideways" }),
            ),
            (
                "format_paragraphs",
                json!({ "first_paragraph": 0, "line_spacing": 40 }),
            ),
            ("set_list", json!({ "first_paragraph": 0 })),
            ("set_list", json!({ "first_paragraph": 0, "list": "roman" })),
            ("set_header_footer", json!({ "text": "x" })),
            ("set_header_footer", json!({ "part": "header" })),
            (
                "set_header_footer",
                json!({ "part": "margin", "text": "x" }),
            ),
            ("set_page_setup", json!({})),
            ("set_page_setup", json!({ "paper": "tabloid" })),
            ("set_page_setup", json!({ "margin_left_pt": -1 })),
            ("set_link", with(json!({}))),
            ("set_link", with(json!({ "url": "javascript:alert(1)" }))),
            ("set_link", with(json!({ "url": "file:///etc/passwd" }))),
        ] {
            let result = call(&fake, &who(), tool, &args(bad.clone()));
            assert!(
                matches!(result, Err(ToolError::InvalidParams(_))),
                "{tool} {bad}"
            );
        }
        // Removing a link is allowed: an empty address.
        let fake = Fake::new(|_| {
            Ok(Reply::Edited {
                document: 1,
                message: "ok".into(),
            })
        });
        assert!(call(&fake, &who(), "set_link", &args(with(json!({ "url": "" })))).is_ok());
    }
}
