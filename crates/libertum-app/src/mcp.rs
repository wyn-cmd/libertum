//! The application's side of the MCP server (dev mode): answers its questions from the open
//! document, and owns the server's lifetime.
//!
//! Everything here runs on the UI thread and only on a client's request, so it adds nothing to
//! the keystroke path. Edits are applied by [`apply_edit`] only after the app has checked the
//! Allow edits switch and the writer's approval (see `App::answer_mcp`).

use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iced::futures::channel::mpsc::{UnboundedReceiver, unbounded};

use libertum_editor::{DocPosition, EditorError, SearchOptions, matches_in};
use libertum_mcp::{
    ChannelHost, DocumentInfo, Heading, HostError, HostResult, Pending, Position, Reply, Request,
    RunningServer, SearchMatch, SearchResults, SelectionInfo, StyleInfo, TextSlice,
};
use libertum_model::StyleId;

use crate::docview::DocView;
use crate::mcp_format;
use crate::strings as s;

/// How long the server waits for the UI thread before telling the client Libertum is busy.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);

/// How long an edit may wait for the writer to approve it before the client is told it failed.
const EDIT_TIMEOUT: Duration = Duration::from_secs(120);

/// What the app knows about the open document that the model does not hold.
pub struct DocMeta<'a> {
    pub title: &'a str,
    pub path: Option<&'a Path>,
    pub format: &'a str,
    pub dirty: bool,
}

/// Answer one request from the open document (`None` when no document is open).
pub fn answer(request: &Request, view: Option<&DocView>, meta: &DocMeta<'_>) -> HostResult {
    if request.is_edit() {
        // Edits never come through here: they need the switch and the writer's approval.
        return Err(HostError::Other("edits are not read requests".into()));
    }
    if matches!(request, Request::ListDocuments) {
        return Ok(Reply::Documents(
            view.map(|view| info(view, meta)).into_iter().collect(),
        ));
    }
    let view = view.ok_or(HostError::NoDocument)?;
    if let Some(id) = request.document()
        && id != view.id()
    {
        return Err(HostError::UnknownDocument(id));
    }
    let document = view.document();
    let id = view.id();
    match request {
        Request::ListDocuments => unreachable!("handled above"),
        Request::ReplaceRange { .. }
        | Request::FormatRange { .. }
        | Request::SetParagraphStyle { .. }
        | Request::FormatParagraphs { .. }
        | Request::SetList { .. }
        | Request::SetHeaderFooter { .. }
        | Request::SetPageSetup { .. }
        | Request::SetLink { .. } => unreachable!("edits are refused above"),
        Request::GetFormat {
            start_paragraph,
            count,
            ..
        } => Ok(mcp_format::get_format(
            document,
            id,
            *start_paragraph,
            *count,
        )),
        Request::GetPageLayout { .. } => Ok(mcp_format::get_page_layout(document, id)),
        Request::ReadText {
            start_paragraph,
            count,
            ..
        } => {
            let total = document.paragraph_count();
            let start = (*start_paragraph).min(total);
            let end = start.saturating_add(*count).min(total);
            let paragraphs = (start..end)
                .filter_map(|i| document.paragraph_at(i))
                .map(|p| p.text().to_owned())
                .collect();
            Ok(Reply::Text(TextSlice {
                document: id,
                start_paragraph: start,
                paragraphs,
                total_paragraphs: total,
                truncated: end < total,
            }))
        }
        Request::Outline { .. } => {
            let headings = document
                .paragraphs()
                .enumerate()
                .filter_map(|(index, paragraph)| {
                    paragraph.props.outline_level.map(|level| Heading {
                        paragraph: index,
                        level,
                        text: paragraph.text().to_owned(),
                    })
                })
                .collect();
            Ok(Reply::Outline {
                document: id,
                headings,
            })
        }
        Request::Styles { .. } => {
            let sheet = &document.styles;
            let styles = sheet
                .paragraph
                .iter()
                .map(|style| StyleInfo {
                    id: style.name.clone(),
                    name: style.name.clone(),
                    base: style
                        .base
                        .and_then(|base| sheet.get(base))
                        .map(|base| base.name.clone()),
                })
                .collect();
            Ok(Reply::Styles {
                document: id,
                styles,
            })
        }
        Request::Selection { .. } => {
            let editor = view.editor();
            let selection = editor.selection();
            let text = editor.selected_text();
            Ok(Reply::Selection(SelectionInfo {
                document: id,
                anchor: position(view, selection.anchor),
                head: position(view, selection.head),
                is_empty: !editor.has_selection(),
                text: text.unwrap_or_default(),
                truncated: false,
            }))
        }
        Request::Search {
            query,
            case_sensitive,
            limit,
            ..
        } => {
            let options = SearchOptions {
                match_case: *case_sensitive,
                whole_word: false,
            };
            let mut matches = Vec::new();
            let mut truncated = false;
            'paragraphs: for (index, paragraph) in document.paragraphs().enumerate() {
                for range in matches_in(paragraph.text(), query, options) {
                    if matches.len() >= *limit {
                        truncated = true;
                        break 'paragraphs;
                    }
                    matches.push(SearchMatch {
                        paragraph: index,
                        offset: range.start,
                        context: context_around(paragraph.text(), range.start, range.end),
                    });
                }
            }
            Ok(Reply::Search(SearchResults {
                document: id,
                matches,
                truncated,
            }))
        }
    }
}

fn host_error(error: EditorError) -> HostError {
    HostError::Other(error.to_string())
}

fn no_such_paragraph(view: &DocView, paragraph: usize) -> HostError {
    HostError::Other(format!(
        "paragraph {paragraph} does not exist: the document has {} paragraphs, numbered from 0",
        view.document().paragraph_count()
    ))
}

/// A paragraph number as the model's position, or an error naming the document's size.
fn resolve(view: &DocView, at: Position) -> Result<DocPosition, HostError> {
    view.document()
        .paragraph_at(at.paragraph)
        .map(|p| DocPosition {
            block: p.id,
            offset: at.offset,
        })
        .ok_or_else(|| no_such_paragraph(view, at.paragraph))
}

fn place(position: Position) -> String {
    format!(
        "paragraph {}, offset {}",
        position.paragraph, position.offset
    )
}

/// Make an edit a client asked for, as one undo step. The caller has already checked that edits
/// are allowed and that the writer approved this client; this only validates and applies. A
/// bad range or style is an error and leaves the document untouched.
pub fn apply_edit(request: &Request, view: Option<&mut DocView>) -> HostResult {
    let view = view.ok_or(HostError::NoDocument)?;
    if let Some(id) = request.document()
        && id != view.id()
    {
        return Err(HostError::UnknownDocument(id));
    }
    let id = view.id();
    let message = match request {
        Request::ReplaceRange {
            start, end, text, ..
        } => {
            let (from, to) = (resolve(view, *start)?, resolve(view, *end)?);
            view.edit(|editor| editor.replace_range(from, to, text))
                .map_err(host_error)?;
            if text.is_empty() {
                format!("Deleted the text from {} to {}", place(*start), place(*end))
            } else if start == end {
                format!("Inserted {} bytes at {}", text.len(), place(*start))
            } else {
                format!(
                    "Replaced the text from {} to {} with {} bytes",
                    place(*start),
                    place(*end),
                    text.len()
                )
            }
        }
        Request::FormatRange {
            start, end, format, ..
        } => {
            let (from, to) = (resolve(view, *start)?, resolve(view, *end)?);
            let patch = mcp_format::char_format(format);
            view.edit(|editor| editor.format_range(from, to, &patch))
                .map_err(host_error)?;
            format!(
                "Changed the formatting from {} to {}",
                place(*start),
                place(*end)
            )
        }
        Request::SetParagraphStyle {
            paragraph, style, ..
        } => {
            let (style_id, name) = find_style(view, style)?;
            if view.document().paragraph_at(*paragraph).is_none() {
                return Err(no_such_paragraph(view, *paragraph));
            }
            view.edit(|editor| editor.set_paragraph_style_at(*paragraph, style_id))
                .map_err(host_error)?;
            format!("Gave paragraph {paragraph} the style \"{name}\"")
        }
        Request::FormatParagraphs {
            first_paragraph,
            last_paragraph,
            patch,
            ..
        } => {
            check_paragraphs(view, *first_paragraph, *last_paragraph)?;
            let format = mcp_format::para_format(patch);
            let page_break = patch.page_break_before;
            view.edit(|editor| {
                editor.format_paragraphs_at(*first_paragraph, *last_paragraph, &format, page_break)
            })
            .map_err(host_error)?;
            format!(
                "Changed the formatting of {}",
                paragraphs_phrase(*first_paragraph, *last_paragraph)
            )
        }
        Request::SetList {
            first_paragraph,
            last_paragraph,
            list,
            ..
        } => {
            check_paragraphs(view, *first_paragraph, *last_paragraph)?;
            let style = mcp_format::model_list(*list);
            view.edit(|editor| editor.set_list_at(*first_paragraph, *last_paragraph, style))
                .map_err(host_error)?;
            match style {
                Some(_) => format!(
                    "Made {} a list",
                    paragraphs_phrase(*first_paragraph, *last_paragraph)
                ),
                None => format!(
                    "Took {} out of lists",
                    paragraphs_phrase(*first_paragraph, *last_paragraph)
                ),
            }
        }
        Request::SetHeaderFooter {
            section,
            part,
            which,
            patch,
            ..
        } => {
            let edit = mcp_format::header_footer_edit(patch);
            let (kind, variant) = (
                mcp_format::model_part(*part),
                mcp_format::model_variant(*which),
            );
            view.edit(|editor| editor.edit_header_footer(*section, kind, variant, &edit))
                .map_err(host_error)?;
            format!(
                "Changed the {} of section {section}",
                match part {
                    libertum_mcp::HfPart::Header => "header",
                    libertum_mcp::HfPart::Footer => "footer",
                }
            )
        }
        Request::SetPageSetup { patch, .. } => {
            let current = view.editor().page_setup();
            let setup = mcp_format::page_setup(current, patch);
            view.edit(|editor| editor.set_page_setup(setup))
                .map_err(host_error)?;
            "Changed the page setup".to_owned()
        }
        Request::SetLink {
            start, end, url, ..
        } => {
            let (from, to) = (resolve(view, *start)?, resolve(view, *end)?);
            view.edit(|editor| editor.set_link_at(from, to, url))
                .map_err(host_error)?;
            if url.is_empty() {
                format!("Removed the link from {} to {}", place(*start), place(*end))
            } else {
                format!("Linked the text from {} to {}", place(*start), place(*end))
            }
        }
        _ => return Err(HostError::Other("that is not an edit".into())),
    };
    Ok(Reply::Edited {
        document: id,
        message,
    })
}

/// Checks that `first..=last` are paragraphs of the document.
fn check_paragraphs(view: &DocView, first: usize, last: usize) -> Result<(), HostError> {
    if last < first {
        return Err(HostError::Other(
            "the last paragraph is before the first".into(),
        ));
    }
    for paragraph in [first, last] {
        if view.document().paragraph_at(paragraph).is_none() {
            return Err(no_such_paragraph(view, paragraph));
        }
    }
    Ok(())
}

fn paragraphs_phrase(first: usize, last: usize) -> String {
    if first == last {
        format!("paragraph {first}")
    } else {
        format!("paragraphs {first} to {last}")
    }
}

/// The paragraph style called `wanted` (ignoring case), with its proper name.
fn find_style(view: &DocView, wanted: &str) -> Result<(StyleId, String), HostError> {
    let styles = &view.document().styles.paragraph;
    styles
        .iter()
        .enumerate()
        .find(|(_, style)| style.name.eq_ignore_ascii_case(wanted))
        .and_then(|(index, style)| {
            u32::try_from(index)
                .ok()
                .map(|i| (StyleId(i), style.name.clone()))
        })
        .ok_or_else(|| {
            HostError::Other(format!(
                "no paragraph style is called \"{wanted}\"; get_styles lists them"
            ))
        })
}

/// What the approval prompt shows about an edit: a one-line action and the text involved.
pub struct EditSummary {
    pub action: String,
    pub detail: String,
}

/// Cut `text` to about `max` characters for display, marking the cut.
fn shorten(text: &str, max: usize) -> String {
    let mut out: String = text.chars().take(max).collect();
    if text.chars().count() > max {
        out.push('…');
    }
    out
}

fn span(verb: &str, start: &Position, end: &Position) -> String {
    format!(
        "{verb} {} {}, {} {} {} {}, {} {}",
        s::MCP_EDIT_FROM,
        start.paragraph,
        s::MCP_EDIT_OFFSET,
        start.offset,
        s::MCP_EDIT_TO,
        end.paragraph,
        s::MCP_EDIT_OFFSET,
        end.offset
    )
}

/// Describe an edit for the writer, with the text it would replace when that is in one paragraph.
pub fn describe(request: &Request, view: Option<&DocView>) -> EditSummary {
    match request {
        Request::ReplaceRange {
            start, end, text, ..
        } => {
            let old = view.and_then(|view| {
                if start.paragraph != end.paragraph || start.offset >= end.offset {
                    return None;
                }
                let paragraph = view.document().paragraph_at(start.paragraph)?;
                paragraph
                    .text()
                    .get(start.offset..end.offset)
                    .map(|t| shorten(t, 200))
            });
            let action = if start == end {
                format!(
                    "{} {} {}, {} {}",
                    s::MCP_EDIT_INSERT,
                    s::MCP_EDIT_AT,
                    start.paragraph,
                    s::MCP_EDIT_OFFSET,
                    start.offset
                )
            } else {
                let verb = if text.is_empty() {
                    s::MCP_EDIT_DELETE
                } else {
                    s::MCP_EDIT_REPLACE
                };
                span(verb, start, end)
            };
            let mut detail = String::new();
            if let Some(old) = old {
                detail.push_str(&format!("{} {old}\n", s::MCP_EDIT_OLD_TEXT));
            }
            if !text.is_empty() {
                detail.push_str(&format!("{} {}", s::MCP_EDIT_NEW_TEXT, shorten(text, 300)));
            }
            EditSummary { action, detail }
        }
        Request::FormatRange {
            start, end, format, ..
        } => {
            let mut parts: Vec<String> = [
                ("bold", format.bold),
                ("italic", format.italic),
                ("underline", format.underline),
                ("strikethrough", format.strikethrough),
            ]
            .into_iter()
            .filter_map(|(name, value)| {
                value.map(|on| format!("{name} {}", if on { "on" } else { "off" }))
            })
            .collect();
            if let Some(family) = &format.font_family {
                parts.push(format!("font {}", shorten(family, 60)));
            }
            if let Some(size) = format.font_size_pt {
                parts.push(format!("size {size} pt"));
            }
            if let Some([r, g, b]) = format.colour {
                parts.push(format!("colour #{r:02X}{g:02X}{b:02X}"));
            }
            match format.highlight {
                Some(Some([r, g, b])) => parts.push(format!("highlight #{r:02X}{g:02X}{b:02X}")),
                Some(None) => parts.push("highlight off".to_owned()),
                None => {}
            }
            if let Some(vertical) = format.vertical {
                parts.push(
                    match vertical {
                        libertum_mcp::Vertical::Normal => "normal position",
                        libertum_mcp::Vertical::Superscript => "superscript",
                        libertum_mcp::Vertical::Subscript => "subscript",
                    }
                    .to_owned(),
                );
            }
            if let Some(spacing) = format.letter_spacing_pt {
                parts.push(format!("letter spacing {spacing} pt"));
            }
            EditSummary {
                action: span(s::MCP_EDIT_FORMAT, start, end),
                detail: parts.join(", "),
            }
        }
        Request::SetParagraphStyle {
            paragraph, style, ..
        } => EditSummary {
            action: format!("{} {} {paragraph}", s::MCP_EDIT_STYLE, s::MCP_EDIT_AT),
            detail: format!("{} {}", s::MCP_EDIT_STYLE_NAMED, shorten(style, 80)),
        },
        Request::FormatParagraphs {
            first_paragraph,
            last_paragraph,
            patch,
            ..
        } => {
            let mut parts = Vec::new();
            if let Some(align) = patch.align {
                parts.push(format!(
                    "align {}",
                    mcp_format::align_name(mcp_format::model_align(align))
                ));
            }
            for (name, value) in [
                ("left indent", patch.indent_left_pt),
                ("right indent", patch.indent_right_pt),
                ("first-line indent", patch.first_line_indent_pt),
                ("space before", patch.space_before_pt),
                ("space after", patch.space_after_pt),
            ] {
                if let Some(pt) = value {
                    parts.push(format!("{name} {pt} pt"));
                }
            }
            if let Some(multiple) = patch.line_spacing {
                parts.push(format!("line spacing {multiple}"));
            }
            for (name, value) in [
                ("keep with next", patch.keep_with_next),
                ("keep together", patch.keep_together),
                ("page break before", patch.page_break_before),
            ] {
                if let Some(on) = value {
                    parts.push(format!("{name} {}", if on { "on" } else { "off" }));
                }
            }
            EditSummary {
                action: format!(
                    "{} ({})",
                    s::MCP_EDIT_PARAGRAPHS,
                    paragraphs_phrase(*first_paragraph, *last_paragraph)
                ),
                detail: parts.join(", "),
            }
        }
        Request::SetList {
            first_paragraph,
            last_paragraph,
            list,
            ..
        } => EditSummary {
            action: format!(
                "{} ({})",
                s::MCP_EDIT_LIST,
                paragraphs_phrase(*first_paragraph, *last_paragraph)
            ),
            detail: match list {
                libertum_mcp::ListKind::None => "no list".to_owned(),
                libertum_mcp::ListKind::Bullet => "bulleted".to_owned(),
                libertum_mcp::ListKind::Numbered => "numbered".to_owned(),
                libertum_mcp::ListKind::Lettered => "lettered".to_owned(),
                libertum_mcp::ListKind::Outline => "outline".to_owned(),
            },
        },
        Request::SetHeaderFooter {
            section,
            part,
            patch,
            ..
        } => {
            let mut parts = Vec::new();
            if let Some(text) = &patch.text {
                parts.push(format!("{} {}", s::MCP_EDIT_NEW_TEXT, shorten(text, 200)));
            }
            if let Some(align) = patch.align {
                parts.push(format!(
                    "align {}",
                    mcp_format::align_name(mcp_format::model_align(align))
                ));
            }
            for (name, value) in [
                ("shown", patch.enabled),
                ("different first page", patch.different_first),
                ("different odd and even", patch.different_even_odd),
            ] {
                if let Some(on) = value {
                    parts.push(format!("{name} {}", if on { "on" } else { "off" }));
                }
            }
            EditSummary {
                action: format!(
                    "{} {section}",
                    match part {
                        libertum_mcp::HfPart::Header => s::MCP_EDIT_HEADER,
                        libertum_mcp::HfPart::Footer => s::MCP_EDIT_FOOTER,
                    }
                ),
                detail: parts.join("\n"),
            }
        }
        Request::SetPageSetup { patch, .. } => {
            let mut parts = Vec::new();
            if let Some(paper) = patch.paper {
                parts.push(format!("paper {paper:?}"));
            }
            if let Some(orientation) = patch.orientation {
                parts.push(format!("{orientation:?}"));
            }
            for (name, value) in [
                ("top margin", patch.margin_top_pt),
                ("right margin", patch.margin_right_pt),
                ("bottom margin", patch.margin_bottom_pt),
                ("left margin", patch.margin_left_pt),
            ] {
                if let Some(pt) = value {
                    parts.push(format!("{name} {pt} pt"));
                }
            }
            EditSummary {
                action: s::MCP_EDIT_PAGE.to_owned(),
                detail: parts.join(", "),
            }
        }
        Request::SetLink {
            start, end, url, ..
        } => EditSummary {
            action: span(s::MCP_EDIT_LINK, start, end),
            detail: if url.is_empty() {
                "remove the link".to_owned()
            } else {
                shorten(url, 300)
            },
        },
        _ => EditSummary {
            action: String::new(),
            detail: String::new(),
        },
    }
}

/// A client's self-declared name made safe to show and to remember: control characters out,
/// whitespace tidied and the length bounded.
pub fn display_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let tidy = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if tidy.is_empty() {
        "an unnamed tool".to_owned()
    } else {
        shorten(&tidy, 60)
    }
}

fn info(view: &DocView, meta: &DocMeta<'_>) -> DocumentInfo {
    DocumentInfo {
        id: view.id(),
        title: meta.title.to_owned(),
        path: meta.path.map(|p| p.display().to_string()),
        format: meta.format.to_owned(),
        paragraphs: view.document().paragraph_count(),
        dirty: meta.dirty,
        active: true,
    }
}

fn position(view: &DocView, at: DocPosition) -> Position {
    Position {
        paragraph: view.document().index_of(at.block).unwrap_or(0),
        offset: at.offset,
    }
}

/// Up to about 60 bytes either side of a match, cut on character boundaries.
fn context_around(text: &str, start: usize, end: usize) -> String {
    const SIDE: usize = 60;
    let from = text.floor_char_boundary(start.saturating_sub(SIDE));
    let to = text.ceil_char_boundary((end + SIDE).min(text.len()));
    text[from..to].to_owned()
}

/// One question from a client, handed to the UI thread. Cloneable because Iced messages are;
/// only the first `take` gets it.
#[derive(Clone)]
pub struct McpRequest(Arc<Mutex<Option<Pending>>>);

impl McpRequest {
    pub fn new(pending: Pending) -> Self {
        Self(Arc::new(Mutex::new(Some(pending))))
    }

    pub fn take(&self) -> Option<Pending> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).take()
    }
}

impl std::fmt::Debug for McpRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("McpRequest")
    }
}

/// Where the UI thread's subscription reads the server's questions from. Two feeds are the
/// same subscription when their ids match.
#[derive(Clone)]
pub struct McpFeed {
    id: u64,
    receiver: Arc<Mutex<Option<Receiver<Pending>>>>,
}

impl Hash for McpFeed {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

impl McpFeed {
    /// The stream for `Subscription::run_with`: a thread moves each question from the server's
    /// queue into the UI's message stream, and ends when the server stops.
    pub fn stream(&self) -> UnboundedReceiver<McpRequest> {
        let (tx, rx) = unbounded();
        let taken = self
            .receiver
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(queue) = taken {
            let spawned = std::thread::Builder::new()
                .name("libertum-mcp-feed".into())
                .spawn(move || {
                    while let Ok(pending) = queue.recv() {
                        let request = McpRequest::new(pending);
                        if tx.unbounded_send(request).is_err() {
                            return;
                        }
                    }
                });
            if let Err(error) = spawned {
                tracing::warn!(%error, "could not start the MCP request feed");
            }
        }
        rx
    }
}

static NEXT_FEED_ID: AtomicU64 = AtomicU64::new(1);

/// The running server and the feed the UI thread drains. Dropping it stops the server.
pub struct McpService {
    server: RunningServer,
    feed: McpFeed,
}

impl McpService {
    /// Start the server with `token` on the default port, or on any free port if that one is
    /// taken.
    pub fn start(token: &str) -> Result<Self, libertum_mcp::ServerError> {
        let (host, receiver): (Arc<ChannelHost>, _) =
            libertum_mcp::channel(ANSWER_TIMEOUT, EDIT_TIMEOUT);
        // Tests run in parallel, and each starts its own server: on the one default port they would
        // take it from each other, so a test that closed its server and checked the port was
        // closed could find another test's server on it. Each test gets its own free port.
        let first_port = if cfg!(test) {
            0
        } else {
            libertum_mcp::DEFAULT_PORT
        };
        let server =
            match RunningServer::start_with_token(host.clone(), first_port, token.to_owned()) {
                Ok(server) => server,
                Err(libertum_mcp::ServerError::Bind(error)) => {
                    tracing::info!(%error, "the default MCP port is busy; using a free one");
                    RunningServer::start_with_token(host, 0, token.to_owned())?
                }
                Err(error) => return Err(error),
            };
        let feed = McpFeed {
            id: NEXT_FEED_ID.fetch_add(1, Ordering::Relaxed),
            receiver: Arc::new(Mutex::new(Some(receiver))),
        };
        Ok(Self { server, feed })
    }

    pub fn feed(&self) -> McpFeed {
        self.feed.clone()
    }

    pub fn url(&self) -> String {
        self.server.url()
    }

    pub fn token(&self) -> &str {
        self.server.token()
    }

    /// The command that adds this server to Claude Code.
    pub fn claude_code_command(&self) -> String {
        claude_code_command(&self.url(), self.token())
    }

    /// A `mcpServers` entry for clients that connect to a web address with a header (Claude
    /// Code's `.mcp.json`, Cursor and others).
    pub fn json_config(&self) -> String {
        json_config(&self.url(), self.token())
    }

    /// A `claude_desktop_config.json` entry that starts `libertum --mcp-stdio`. It holds no
    /// token and no address (the program reads both from Libertum's own files), so it stays
    /// right across restarts, a busy port and a new token.
    pub fn desktop_config(&self) -> String {
        let program = std::env::current_exe()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|_| "libertum".to_owned());
        desktop_config(&program)
    }
}

/// The file, next to `settings.toml`, where the running Libertum writes the address its server
/// listens on, so `libertum --mcp-stdio` finds it even when the usual port was busy.
pub const ENDPOINT_FILE: &str = "mcp-endpoint.txt";

/// The name the server goes by in a client's list.
const SERVER_NAME: &str = "libertum";

fn claude_code_command(url: &str, token: &str) -> String {
    format!(
        "claude mcp add --transport http {SERVER_NAME} {url} --header \"Authorization: Bearer {token}\""
    )
}

fn json_config(url: &str, token: &str) -> String {
    serde_json::to_string_pretty(&serde_json::json!({
        "mcpServers": {
            SERVER_NAME: {
                "type": "http",
                "url": url,
                "headers": { "Authorization": format!("Bearer {token}") }
            }
        }
    }))
    .unwrap_or_default()
}

/// Claude Desktop starts programs rather than calling web addresses, so it starts Libertum
/// itself in its bridge mode (`--mcp-stdio`).
fn desktop_config(program: &str) -> String {
    serde_json::to_string_pretty(&serde_json::json!({
        "mcpServers": {
            SERVER_NAME: { "command": program, "args": ["--mcp-stdio"] }
        }
    }))
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use libertum_model::{BlockId, Document, Paragraph};

    fn meta() -> DocMeta<'static> {
        DocMeta {
            title: "Book",
            path: None,
            format: "odt",
            dirty: true,
        }
    }

    fn view(lines: &[&str]) -> DocView {
        // Ids of 0 are reallocated by `from_paragraphs`.
        let paragraphs = lines
            .iter()
            .map(|t| Paragraph::new(BlockId(0), *t))
            .collect();
        DocView::open(Document::from_paragraphs(paragraphs)).0
    }

    #[test]
    fn with_no_document_listing_is_empty_and_the_rest_fail() {
        let Ok(Reply::Documents(documents)) = answer(&Request::ListDocuments, None, &meta()) else {
            panic!("listing works without a document");
        };
        assert!(documents.is_empty());
        let outline = answer(&Request::Outline { document: None }, None, &meta());
        assert_eq!(outline, Err(HostError::NoDocument));
    }

    #[test]
    fn lists_the_open_document_with_its_own_id() {
        let a = view(&["one", "two", "three"]);
        let b = view(&["x"]);
        assert_ne!(a.id(), b.id(), "each open document has its own id");
        let Ok(Reply::Documents(documents)) = answer(&Request::ListDocuments, Some(&a), &meta())
        else {
            panic!("a listing");
        };
        assert_eq!(documents.len(), 1);
        assert_eq!(documents[0].id, a.id());
        assert_eq!(documents[0].paragraphs, 3);
        assert!(documents[0].dirty && documents[0].active);
    }

    #[test]
    fn a_stale_document_id_is_refused() {
        let a = view(&["one"]);
        let result = answer(
            &Request::ReadText {
                document: Some(a.id() + 1000),
                start_paragraph: 0,
                count: 5,
            },
            Some(&a),
            &meta(),
        );
        assert_eq!(result, Err(HostError::UnknownDocument(a.id() + 1000)));
    }

    #[test]
    fn reads_a_window_of_paragraphs_and_says_when_more_follow() {
        let a = view(&["p0", "p1", "p2", "p3", "p4"]);
        let read = |start, count| {
            let Ok(Reply::Text(slice)) = answer(
                &Request::ReadText {
                    document: None,
                    start_paragraph: start,
                    count,
                },
                Some(&a),
                &meta(),
            ) else {
                panic!("text");
            };
            slice
        };
        let middle = read(1, 2);
        assert_eq!(middle.paragraphs, vec!["p1", "p2"]);
        assert!(middle.truncated);
        assert_eq!(middle.total_paragraphs, 5);
        let tail = read(3, 50);
        assert_eq!(tail.paragraphs, vec!["p3", "p4"]);
        assert!(!tail.truncated);
        let past = read(99, 5);
        assert!(past.paragraphs.is_empty());
        assert_eq!(past.start_paragraph, 5, "clamped to the end");
    }

    #[test]
    fn the_outline_lists_headings_with_their_paragraph_numbers() {
        let mut document = Document::from_paragraphs(vec![
            Paragraph::new(BlockId(0), "Chapter One"),
            Paragraph::new(BlockId(0), "Some text."),
            Paragraph::new(BlockId(0), "Section"),
        ]);
        for (index, level) in [(0usize, 1u8), (2, 2)] {
            let id = document.paragraph_ids().nth(index).expect("paragraph");
            let mut props = document.para_props(id).expect("props");
            props.outline_level = Some(level);
            document
                .apply(libertum_model::Operation::SetParaProps { block: id, props })
                .expect("set the level");
        }
        let (view, _events) = DocView::open(document);
        let Ok(Reply::Outline { headings, .. }) =
            answer(&Request::Outline { document: None }, Some(&view), &meta())
        else {
            panic!("an outline");
        };
        assert_eq!(headings.len(), 2);
        assert_eq!((headings[0].paragraph, headings[0].level), (0, 1));
        assert_eq!(headings[0].text, "Chapter One");
        assert_eq!((headings[1].paragraph, headings[1].level), (2, 2));
    }

    #[test]
    fn styles_name_their_base() {
        let a = view(&["x"]);
        let Ok(Reply::Styles { styles, .. }) =
            answer(&Request::Styles { document: None }, Some(&a), &meta())
        else {
            panic!("styles");
        };
        assert!(!styles.is_empty());
        let heading = styles
            .iter()
            .find(|s| s.name.starts_with("Heading"))
            .expect("a heading style");
        assert!(styles.iter().all(|s| !s.name.is_empty()), "{heading:?}");
    }

    #[test]
    fn the_selection_is_reported_with_its_text() {
        let mut a = view(&["hello world", "second"]);
        let first = a.document().first_id().expect("first");
        a.move_caret(|editor| {
            editor.set_selection(
                DocPosition {
                    block: first,
                    offset: 0,
                },
                DocPosition {
                    block: first,
                    offset: 5,
                },
            );
        });
        let Ok(Reply::Selection(selection)) =
            answer(&Request::Selection { document: None }, Some(&a), &meta())
        else {
            panic!("a selection");
        };
        assert!(!selection.is_empty);
        assert_eq!(selection.text, "hello");
        assert_eq!(
            selection.anchor,
            Position {
                paragraph: 0,
                offset: 0
            }
        );
        assert_eq!(
            selection.head,
            Position {
                paragraph: 0,
                offset: 5
            }
        );
    }

    #[test]
    fn search_finds_matches_and_honours_case_and_limit() {
        let a = view(&["Apple pie", "apple tart", "cherry"]);
        let search = |case_sensitive, limit| {
            let Ok(Reply::Search(results)) = answer(
                &Request::Search {
                    document: None,
                    query: "apple".into(),
                    case_sensitive,
                    limit,
                },
                Some(&a),
                &meta(),
            ) else {
                panic!("results");
            };
            results
        };
        let loose = search(false, 10);
        assert_eq!(loose.matches.len(), 2);
        assert_eq!(loose.matches[1].paragraph, 1);
        assert!(!loose.truncated);
        let exact = search(true, 10);
        assert_eq!(exact.matches.len(), 1, "capital A does not match");
        let limited = search(false, 1);
        assert_eq!(limited.matches.len(), 1);
        assert!(limited.truncated);
    }

    #[test]
    fn context_stays_on_character_boundaries() {
        let text = format!("{}needle{}", "é".repeat(100), "ü".repeat(100));
        let start = "é".len() * 100;
        let context = context_around(&text, start, start + 6);
        assert!(context.contains("needle"));
        assert!(context.len() < text.len());
    }

    #[test]
    fn the_connection_snippets_carry_the_address_and_token() {
        let url = "http://127.0.0.1:49821/mcp";
        let token = "abc123";
        let command = claude_code_command(url, token);
        assert_eq!(
            command,
            "claude mcp add --transport http libertum http://127.0.0.1:49821/mcp --header \"Authorization: Bearer abc123\""
        );
        let json: serde_json::Value =
            serde_json::from_str(&json_config(url, token)).expect("valid JSON");
        let entry = &json["mcpServers"]["libertum"];
        assert_eq!(entry["type"], "http");
        assert_eq!(entry["url"], url);
        assert_eq!(entry["headers"]["Authorization"], "Bearer abc123");
        let config = desktop_config("/opt/Libertum/libertum");
        assert!(
            !config.contains(token),
            "the Desktop config holds no secret"
        );
        let json: serde_json::Value = serde_json::from_str(&config).expect("valid JSON");
        let entry = &json["mcpServers"]["libertum"];
        assert_eq!(entry["command"], "/opt/Libertum/libertum");
        assert_eq!(entry["args"], serde_json::json!(["--mcp-stdio"]));
    }

    #[test]
    fn a_saved_token_survives_a_restart_of_the_server() {
        let token = libertum_mcp::new_token().expect("token");
        let first = McpService::start(&token).expect("start");
        assert_eq!(first.token(), token);
        drop(first);
        let second = McpService::start(&token).expect("start");
        assert_eq!(second.token(), token);
        assert!(
            McpService::start("short").is_err(),
            "a weak token is refused"
        );
    }

    fn position_at(paragraph: usize, offset: usize) -> Position {
        Position { paragraph, offset }
    }

    fn details(view: &DocView, request: Request) -> serde_json::Value {
        let Ok(Reply::Details(value)) = answer(&request, Some(view), &meta()) else {
            panic!("details");
        };
        value
    }

    #[test]
    fn character_formatting_is_applied_and_reported() {
        let mut v = view(&["Hello world"]);
        let format = libertum_mcp::FormatPatch {
            bold: Some(true),
            font_family: Some("Georgia".into()),
            font_size_pt: Some(18.0),
            colour: Some([0xC0, 0, 0]),
            vertical: Some(libertum_mcp::Vertical::Superscript),
            ..Default::default()
        };
        let request = Request::FormatRange {
            document: None,
            start: position_at(0, 0),
            end: position_at(0, 5),
            format,
        };
        apply_edit(&request, Some(&mut v)).expect("formatted");
        let report = details(
            &v,
            Request::GetFormat {
                document: None,
                start_paragraph: 0,
                count: 5,
            },
        );
        let run = &report["paragraphs"][0]["runs"][0];
        assert_eq!(run["text"], "Hello");
        assert_eq!(run["bold"], true);
        assert_eq!(run["font_family"], "Georgia");
        assert_eq!(run["font_size_pt"], 18.0);
        assert_eq!(run["colour"], "#C00000");
        assert_eq!(run["vertical"], "superscript");
        // One undo step takes all of it back.
        assert!(v.undo().expect("undo"));
        let report = details(
            &v,
            Request::GetFormat {
                document: None,
                start_paragraph: 0,
                count: 1,
            },
        );
        assert_eq!(report["paragraphs"][0]["runs"], serde_json::json!([]));
    }

    #[test]
    fn paragraph_formatting_lists_and_links_are_applied_to_the_right_paragraphs() {
        let mut v = view(&["one", "two", "three"]);
        apply_edit(
            &Request::FormatParagraphs {
                document: None,
                first_paragraph: 0,
                last_paragraph: 1,
                patch: libertum_mcp::ParaPatch {
                    align: Some(libertum_mcp::ParaAlign::Centre),
                    space_after_pt: Some(12.0),
                    line_spacing: Some(2.0),
                    page_break_before: Some(true),
                    ..Default::default()
                },
            },
            Some(&mut v),
        )
        .expect("formatted");
        apply_edit(
            &Request::SetList {
                document: None,
                first_paragraph: 1,
                last_paragraph: 2,
                list: libertum_mcp::ListKind::Numbered,
            },
            Some(&mut v),
        )
        .expect("listed");
        apply_edit(
            &Request::SetLink {
                document: None,
                start: position_at(2, 0),
                end: position_at(2, 5),
                url: "https://example.com".into(),
            },
            Some(&mut v),
        )
        .expect("linked");
        let report = details(
            &v,
            Request::GetFormat {
                document: None,
                start_paragraph: 0,
                count: 3,
            },
        );
        let p = &report["paragraphs"];
        assert_eq!(p[0]["align"], "centre");
        assert_eq!(p[1]["align"], "centre");
        assert_eq!(p[2]["align"], "left");
        assert_eq!(p[0]["space_after_pt"], 12.0);
        assert_eq!(p[0]["line_spacing"]["multiple"], 2.0);
        assert_eq!(p[0]["page_break_before"], true);
        assert_eq!(p[2]["page_break_before"], false);
        assert!(p[0]["list"].is_null());
        assert_eq!(p[1]["list"]["kind"], "numbered");
        assert_eq!(p[2]["list"]["kind"], "numbered");
        assert_eq!(p[2]["links"][0]["url"], "https://example.com");
        // Taking paragraph 2 out of the list leaves 1 in it.
        apply_edit(
            &Request::SetList {
                document: None,
                first_paragraph: 2,
                last_paragraph: 2,
                list: libertum_mcp::ListKind::None,
            },
            Some(&mut v),
        )
        .expect("unlisted");
        let report = details(
            &v,
            Request::GetFormat {
                document: None,
                start_paragraph: 1,
                count: 2,
            },
        );
        assert_eq!(report["paragraphs"][0]["list"]["kind"], "numbered");
        assert!(report["paragraphs"][1]["list"].is_null());
        // A bad paragraph or link range is an error and changes nothing.
        let before = v.document().paragraph_at(0).cloned();
        assert!(
            apply_edit(
                &Request::FormatParagraphs {
                    document: None,
                    first_paragraph: 0,
                    last_paragraph: 9,
                    patch: libertum_mcp::ParaPatch {
                        align: Some(libertum_mcp::ParaAlign::Right),
                        ..Default::default()
                    },
                },
                Some(&mut v),
            )
            .is_err()
        );
        assert_eq!(v.document().paragraph_at(0).cloned(), before);
        assert!(
            apply_edit(
                &Request::SetLink {
                    document: None,
                    start: position_at(0, 0),
                    end: position_at(1, 1),
                    url: "https://example.com".into(),
                },
                Some(&mut v),
            )
            .is_err(),
            "a link cannot span paragraphs"
        );
    }

    #[test]
    fn headers_footers_and_the_page_are_edited_and_reported() {
        let mut v = view(&["one"]);
        apply_edit(
            &Request::SetHeaderFooter {
                document: None,
                section: 0,
                part: libertum_mcp::HfPart::Header,
                which: libertum_mcp::HfWhich::Default,
                patch: libertum_mcp::HeaderFooterPatch {
                    text: Some("My Book".into()),
                    align: Some(libertum_mcp::ParaAlign::Centre),
                    ..Default::default()
                },
            },
            Some(&mut v),
        )
        .expect("header");
        apply_edit(
            &Request::SetHeaderFooter {
                document: None,
                section: 0,
                part: libertum_mcp::HfPart::Footer,
                which: libertum_mcp::HfWhich::First,
                patch: libertum_mcp::HeaderFooterPatch {
                    text: Some("Title page".into()),
                    ..Default::default()
                },
            },
            Some(&mut v),
        )
        .expect("first-page footer");
        apply_edit(
            &Request::SetPageSetup {
                document: None,
                patch: libertum_mcp::PagePatch {
                    paper: Some(libertum_mcp::Paper::Letter),
                    orientation: Some(libertum_mcp::Orient::Landscape),
                    margin_left_pt: Some(54.0),
                    ..Default::default()
                },
            },
            Some(&mut v),
        )
        .expect("page");
        let layout = details(&v, Request::GetPageLayout { document: None });
        assert_eq!(layout["page"]["paper"], "letter");
        assert_eq!(layout["page"]["orientation"], "landscape");
        assert_eq!(layout["page"]["margin_left_pt"], 54.0);
        assert_eq!(layout["page"]["margin_top_pt"], 72.0);
        let section = &layout["sections"][0];
        assert_eq!(section["header"]["default"]["text"], "My Book");
        assert_eq!(section["header"]["default"]["align"], "centre");
        assert_eq!(section["footer"]["first"]["text"], "Title page");
        assert_eq!(
            section["footer"]["different_first_page"], true,
            "text in the first-page variant turns that variant on"
        );
        // A section that does not exist is an error.
        assert!(
            apply_edit(
                &Request::SetHeaderFooter {
                    document: None,
                    section: 7,
                    part: libertum_mcp::HfPart::Header,
                    which: libertum_mcp::HfWhich::Default,
                    patch: libertum_mcp::HeaderFooterPatch {
                        text: Some("x".into()),
                        ..Default::default()
                    },
                },
                Some(&mut v),
            )
            .is_err()
        );
    }

    #[test]
    fn the_approval_prompt_describes_the_new_edits() {
        let v = view(&["one", "two"]);
        let summary = describe(
            &Request::FormatParagraphs {
                document: None,
                first_paragraph: 0,
                last_paragraph: 1,
                patch: libertum_mcp::ParaPatch {
                    align: Some(libertum_mcp::ParaAlign::Right),
                    space_after_pt: Some(6.0),
                    ..Default::default()
                },
            },
            Some(&v),
        );
        assert!(
            summary.action.contains("paragraphs 0 to 1"),
            "{}",
            summary.action
        );
        assert!(summary.detail.contains("align right"), "{}", summary.detail);
        assert!(
            summary.detail.contains("space after 6 pt"),
            "{}",
            summary.detail
        );
        let summary = describe(
            &Request::SetLink {
                document: None,
                start: position_at(0, 0),
                end: position_at(0, 3),
                url: "https://example.com".into(),
            },
            Some(&v),
        );
        assert_eq!(summary.detail, "https://example.com");
    }
}
