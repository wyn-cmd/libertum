//! Application state, messages, update and view.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use iced::advanced::input_method;
use iced::advanced::text::Wrapping;
use iced::futures::channel::mpsc::UnboundedReceiver;
use iced::widget::{button, column, container, mouse_area, row, space, stack, text};
use iced::{
    Center, Element, Event, Length, Padding, Size, Subscription, Task, Theme, border, event,
    keyboard, theme, window,
};
use libertum_docx::Docx;
use libertum_export::{SUGGESTION_LIMIT, Tag, TagCategory, TagSuggestion};
use libertum_html::{Html, HtmlFlavour};
use libertum_layout::PageGeometry;
use libertum_markdown::Markdown;
use libertum_model::{
    Align, BlockId, CharFormat, DateTimeContent, DateTimeFormat, DateTimeSource, Document, HfKind,
    HfVariant, Ligatures, LineSpacing, PageNumbering, PageSetup, ParaFormat, Section,
};
use libertum_native::{Caret, Native, ViewState};
use libertum_odt::Odt;
use libertum_rtf::Rtf;

use crate::canvas::{self, CanvasEvent, CanvasProps, Metrics};
use crate::corrections::{self, Correction, Corrections, Fix};
use crate::docview::{DocEvent, DocView};
use crate::home;
use crate::inspector;
use crate::inspector::bookmarks::BookmarkEntry;
use crate::inspector::characters::CharactersView;
use crate::inspector::checklist::ChecklistView;
use crate::inspector::headers::HeadingEntry;
use crate::inspector::notes::{NoteEntry, NotesPane, NotesTab};
use crate::language::DocLanguage;
use crate::mcp;
use crate::motion::{LiveScroll, Motion};
use crate::perf;
use crate::recovery;
use crate::settings::{
    DefaultFormat, FrameCap, PageQuality, PageTheme, Settings, ThemePreference, UnitsPreference,
    UpdateMute,
};
use crate::shortcuts::{self, Shortcut};
use crate::spell;
use crate::state::{
    Alignment, AppState, Baseline, BorderStyle, DocumentPane, Field, FontName, FontWeight,
    FormatPane, InsertAction, Inspector, Ligature, LineSpacingMode, ListKind, Margin, MarginSide,
    Menu, Mixed, NumberingHorizontal, NumberingVertical, Orientation, PageSize, ParagraphStyle,
    Points, Swatch, SwatchTarget, TableAction, Units, ViewAction, Zoom,
};
use crate::strings as s;
use crate::templates::{self, TemplateFormat, TemplateId, UserTemplate};
use crate::theme::{self as look, Scheme, Tokens};
use crate::toolbar;
use crate::update::CHECK_INTERVAL_SECS;
use crate::widgets::controls::flat;
use crate::widgets::segmented::{self, Content, Look};

mod ao3_post;
mod bench_run;
mod beta_view;
mod character_import;
pub(crate) use character_import::ImportMsg;
mod character_popups;
mod checklist_popups;
mod compare;
mod macro_run;
mod music_player;
mod music_popups;
mod qr_popup;
mod runner;
mod work_tags;
pub use ao3_post::Ao3PostMsg;
pub use compare::CompareMsg;
pub use runner::RunnerMsg;

/// The tag library's file in the data folder.
const TAG_LIBRARY_FILE: &str = "tag-library.json";

/// Unix seconds from the system clock, for date and time fields.
/// The width of the section's text column, points: what a new table or box is as wide as.
fn text_width_pt(document: &libertum_model::Document) -> f32 {
    let setup = document.page_setup();
    let (width, height) = setup.paper.points();
    let page_width = if setup.orientation == libertum_model::Orientation::Landscape {
        height
    } else {
        width
    };
    (page_width - setup.margins.left - setup.margins.right).max(72.0)
}

fn now_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Debug, Clone)]
pub enum FormatMsg {
    Style(ParagraphStyle),
    /// "Update": fold the selection's own formatting into its paragraph style.
    UpdateStyle,
    Family(FontName),
    Weight(FontWeight),
    ToggleBold,
    ToggleItalic,
    ToggleUnderline,
    ToggleStrike,
    Colour(Swatch),
    Highlight(Option<Swatch>),
    Baseline(Baseline),
    /// The gear beside B/I/U/S: show or hide the advanced font options.
    ToggleFontAdvanced,
    Align(Alignment),
    /// Decrease (-1) or increase (+1) the left indent by one step.
    Indent(i8),
    SpacingMode(LineSpacingMode),
    ListKind(ListKind),
    KeepLines(bool),
    KeepWithNext(bool),
    PageBreakBefore(bool),
    WidowOrphan(bool),
    RemoveHyphenation(bool),
    Ligatures(Ligature),
    /// Border box around the selected paragraphs (Layout pane).
    BorderStyle(BorderStyle),
    BorderSides(libertum_model::BorderSides),
    BorderColour([u8; 4]),
}

#[derive(Debug, Clone)]
pub enum DocumentMsg {
    /// Watermark text being typed; applied with `WatermarkApply`.
    WatermarkText(String),
    WatermarkApply,
    WatermarkDiagonal(bool),
    WatermarkRemove,
    /// Sets the page colour (`None` is white paper).
    PageColour(Option<[u8; 4]>),
    /// Page colour hex being typed; applied with `PageColourHexApply`.
    PageColourHex(String),
    PageColourHexApply,
    PageSize(PageSize),
    Orientation(Orientation),
    Header(bool),
    Footer(bool),
    /// Header or footer text for one of the three variants (as the inspector types it).
    HeaderText(HfVariant, String),
    FooterText(HfVariant, String),
    /// The first page of the section has its own header and footer (Word "Different first
    /// page").
    DifferentFirstPage(bool),
    /// Even pages have their own header and footer (Word "Different odd & even pages").
    DifferentEvenOdd(bool),
    Hyphenation(bool),
    Ligatures(bool),
    /// Show or hide the document's page numbers.
    NumberingOn(bool),
    /// Number pages from the page the caret is on (the physical page it sits on).
    NumberingUseCurrentPage,
    /// Apply the "start on page" and "first number" fields.
    NumberingUpdate,
    NumberingVertical(NumberingVertical),
    NumberingHorizontal(NumberingHorizontal),
    /// Book style: mirror the number's side on alternate pages.
    NumberingMirror(bool),
    HideOnFirstPage(bool),
    /// Use the previous section's headers/footers (Word "Link to Previous").
    LinkHeaders(bool),
    LinkFooters(bool),
    /// Edit the caret paragraph's footnote text.
    FootnoteText(String),
    /// The language of this document (Document pane): spelling follows it, and the file
    /// remembers it.
    Language(DocLanguage),
    /// The second language (`None` for one language only).
    Language2(Option<DocLanguage>),
    /// Text direction: vertical text runs down the page in columns from the right.
    Vertical(bool),
}

/// The file formats the app reads and writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    Docx,
    Odt,
    Markdown,
    Rtf,
    /// The native `.lbtd` format.
    Native,
    /// HTML (`.html`, `.htm`): opens pageless.
    Html,
    /// EPUB: imported as a new, unsaved document (never written back).
    Epub,
    /// Word 97-2003 (`.doc`): imported as a new, unsaved document (never written back).
    Doc,
}

impl Format {
    fn for_path(path: &std::path::Path) -> Self {
        let extension = path.extension().and_then(|extension| extension.to_str());
        match extension.map(str::to_ascii_lowercase).as_deref() {
            Some(s::EXT_ODT) => Format::Odt,
            Some(s::EXT_MARKDOWN) => Format::Markdown,
            Some(s::EXT_RTF) => Format::Rtf,
            Some(s::EXT_NATIVE) => Format::Native,
            Some(s::EXT_HTML | "htm" | "xhtml") => Format::Html,
            Some(s::EXT_EPUB) => Format::Epub,
            Some(s::EXT_DOC) => Format::Doc,
            _ => Format::Docx,
        }
    }

    fn from_settings(settings: &Settings) -> Self {
        match settings.default_format {
            DefaultFormat::Docx => Format::Docx,
            DefaultFormat::Odt => Format::Odt,
            DefaultFormat::Rtf => Format::Rtf,
            DefaultFormat::Markdown => Format::Markdown,
            DefaultFormat::Native => Format::Native,
        }
    }

    /// Whether a file of this format stores the page colour (Libertum, Word, OpenDocument
    /// and HTML do; RTF and Markdown do not).
    fn keeps_page_colour(self) -> bool {
        matches!(
            self,
            Format::Native | Format::Docx | Format::Odt | Format::Html
        )
    }

    /// Whether a file of this format stores the document's language. RTF and Markdown do not;
    /// the app remembers theirs by path instead (`Settings::document_languages`).
    fn keeps_language(self) -> bool {
        matches!(
            self,
            Format::Native | Format::Docx | Format::Odt | Format::Html
        )
    }

    /// Whether a file of this format stores vertical text (Libertum, Word and OpenDocument).
    fn keeps_vertical(self) -> bool {
        matches!(self, Format::Native | Format::Docx | Format::Odt)
    }

    /// Whether a file of this format stores ruby (Libertum, Word, OpenDocument and HTML).
    fn keeps_ruby(self) -> bool {
        matches!(
            self,
            Format::Native | Format::Docx | Format::Odt | Format::Html
        )
    }

    /// Whether a file of this format stores the watermark (Libertum, Word and OpenDocument).
    fn keeps_watermark(self) -> bool {
        matches!(self, Format::Native | Format::Docx | Format::Odt)
    }

    fn extension(self) -> &'static str {
        match self {
            Format::Docx => s::EXT_DOCX,
            Format::Odt => s::EXT_ODT,
            Format::Markdown => s::EXT_MARKDOWN,
            Format::Rtf => s::EXT_RTF,
            Format::Native => s::EXT_NATIVE,
            Format::Html => s::EXT_HTML,
            Format::Epub => s::EXT_EPUB,
            Format::Doc => s::EXT_DOC,
        }
    }
}

/// The open document's own package, so a save keeps the parts Libertum does not model.
#[derive(Clone)]
enum FileContext {
    Docx(Docx),
    Odt(Odt),
    Markdown(Markdown),
    Rtf(Rtf),
    Native(Native),
    Html(Html),
}

impl FileContext {
    /// Opens `path` as the format its extension names and returns the package, its warnings
    /// and the parsed document.
    fn open(path: &std::path::Path) -> Result<(Self, Document, Vec<String>), String> {
        match Format::for_path(path) {
            Format::Docx => {
                let docx = Docx::open(path).map_err(|error| error.to_string())?;
                let document = docx.document().clone();
                let warnings = docx.warnings().to_vec();
                Ok((Self::Docx(docx), document, warnings))
            }
            Format::Odt => {
                let odt = Odt::open(path).map_err(|error| error.to_string())?;
                let document = odt.document().clone();
                let warnings = odt.warnings().to_vec();
                Ok((Self::Odt(odt), document, warnings))
            }
            Format::Markdown => {
                let markdown = Markdown::open(path).map_err(|error| error.to_string())?;
                let document = markdown.document().clone();
                let warnings = markdown.warnings().to_vec();
                Ok((Self::Markdown(markdown), document, warnings))
            }
            Format::Rtf => {
                let rtf = Rtf::open(path).map_err(|error| error.to_string())?;
                let document = rtf.document().clone();
                let warnings = rtf.warnings().to_vec();
                Ok((Self::Rtf(rtf), document, warnings))
            }
            Format::Native => {
                let native = Native::open(path).map_err(|error| error.to_string())?;
                let document = native.document().clone();
                Ok((Self::Native(native), document, Vec::new()))
            }
            Format::Html => {
                let html = Html::open(path).map_err(|error| error.to_string())?;
                let document = html.document().clone();
                let warnings = html.warnings().to_vec();
                Ok((Self::Html(html), document, warnings))
            }
            Format::Epub => {
                let (document, warnings) =
                    libertum_html::import_epub(path).map_err(|error| error.to_string())?;
                Ok((Self::Html(Html::new(document.clone())), document, warnings))
            }
            Format::Doc => {
                let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
                let imported = libertum_doc::import(&bytes).map_err(|error| error.to_string())?;
                let document = imported.document;
                // Held as Word so it opens paged; it is never written back (see `imported`).
                Ok((
                    Self::Docx(Docx::new(document.clone())),
                    document,
                    imported.warnings,
                ))
            }
        }
    }

    /// An AO3 download (HTML), which opens as a new document so the download is never
    /// rewritten in Libertum's own HTML.
    fn is_ao3(&self) -> bool {
        matches!(self, Self::Html(html) if html.is_ao3())
    }

    fn format(&self) -> Format {
        match self {
            Self::Docx(_) => Format::Docx,
            Self::Odt(_) => Format::Odt,
            Self::Markdown(_) => Format::Markdown,
            Self::Rtf(_) => Format::Rtf,
            Self::Native(_) => Format::Native,
            Self::Html(_) => Format::Html,
        }
    }

    fn set_document(&mut self, document: Document) {
        match self {
            Self::Docx(docx) => docx.set_document(document),
            Self::Odt(odt) => odt.set_document(document),
            Self::Markdown(markdown) => markdown.set_document(document),
            Self::Rtf(rtf) => rtf.set_document(document),
            Self::Native(native) => *native.document_mut() = document,
            Self::Html(html) => html.set_document(document),
        }
    }

    /// Hands the writer the page each table-of-contents heading is on, for the page numbers
    /// saved beside the entries (DOCX and ODT; the other formats keep none).
    fn set_toc_pages(&mut self, pages: HashMap<libertum_model::BlockId, u32>) {
        match self {
            Self::Docx(docx) => docx.set_toc_pages(pages),
            Self::Odt(odt) => odt.set_toc_pages(pages),
            Self::Markdown(_) | Self::Rtf(_) | Self::Native(_) | Self::Html(_) => {}
        }
    }

    /// The view state an open native document carries (the other formats have none).
    fn view(&self) -> Option<ViewState> {
        match self {
            Self::Native(native) => Some(native.view().clone()),
            _ => None,
        }
    }

    /// The story checklist stored with a document: inside a native file, in a sidecar beside
    /// any other format.
    fn checklist(&self, path: &std::path::Path) -> libertum_model::Checklist {
        match self {
            Self::Native(native) => native.checklist().clone(),
            _ => read_checklist_sidecar(path),
        }
    }

    /// The saved characters of a document: inside a native file, in a sidecar beside any other.
    fn characters(&self, path: &std::path::Path) -> libertum_model::Characters {
        match self {
            Self::Native(native) => native.characters().clone(),
            _ => read_characters_sidecar(path),
        }
    }

    /// The music of a document: inside a native file, links only in a sidecar beside any other.
    fn audio(&self, path: &std::path::Path) -> libertum_model::Soundtrack {
        match self {
            Self::Native(native) => native.audio().clone(),
            _ => read_audio_sidecar(path),
        }
    }

    /// Hands a native save the music to store inside the file.
    fn set_audio(&mut self, audio: libertum_model::Soundtrack) {
        if let Self::Native(native) = self {
            native.set_audio(audio);
        }
    }

    /// Hands a native save the characters to store inside the file.
    fn set_characters(&mut self, characters: libertum_model::Characters) {
        if let Self::Native(native) = self {
            native.set_characters(characters);
        }
    }

    /// Hands a native save the checklist to store inside the file. The other formats get theirs
    /// from [`write_checklist_sidecar`] after the save.
    fn set_checklist(&mut self, checklist: libertum_model::Checklist) {
        if let Self::Native(native) = self {
            native.set_checklist(checklist);
        }
    }

    /// Records the view state before a native save; a no-op for the other formats.
    fn set_view(&mut self, view: ViewState) {
        if let Self::Native(native) = self {
            native.set_view(view);
        }
    }

    /// Saves safely for a synced folder: the file being replaced is first kept in the
    /// document's history, and the new one is written beside it and renamed into place so a
    /// sync client never sees a half-written file. (Markdown also writes pictures beside the
    /// file, so it writes in place.)
    fn save(&self, path: &std::path::Path) -> Result<(), String> {
        let started = Instant::now();
        if let Err(error) = libertum_library::snapshot(path, std::time::SystemTime::now()) {
            tracing::warn!(%error, path = %path.display(), "could not keep the earlier version");
        }
        let snapshot_ms = started.elapsed().as_secs_f64() * 1000.0;
        let write_started = Instant::now();
        let result = if matches!(self, Self::Markdown(_)) {
            self.save_in_place(path)
        } else {
            libertum_library::save_atomic(path, |temporary| self.save_in_place(temporary)).map_err(
                |error| match error {
                    libertum_library::SaveError::Write(message) => message,
                    libertum_library::SaveError::Permissions(error) => error.to_string(),
                    libertum_library::SaveError::Replace(error) => error.to_string(),
                },
            )
        };
        tracing::debug!(
            snapshot_ms,
            save_ms = write_started.elapsed().as_secs_f64() * 1000.0,
            path = %path.display(),
            "document saved"
        );
        result
    }

    fn save_in_place(&self, path: &std::path::Path) -> Result<(), String> {
        match self {
            Self::Docx(docx) => docx.save(path).map_err(|error| error.to_string()),
            Self::Odt(odt) => odt.save(path).map_err(|error| error.to_string()),
            Self::Markdown(markdown) => {
                // Images inserted in the app are written beside the file; what could not be
                // written is reported.
                let warnings = markdown
                    .save_with_report(path)
                    .map_err(|error| error.to_string())?;
                for warning in warnings {
                    tracing::warn!(%warning, path = %path.display(), "Markdown save warning");
                }
                Ok(())
            }
            Self::Rtf(rtf) => rtf.save(path).map_err(|error| error.to_string()),
            Self::Native(native) => native.save(path).map_err(|error| error.to_string()),
            Self::Html(html) => html.save(path).map_err(|error| error.to_string()),
        }
    }

    /// A fresh package for a new document in `format`.
    fn new(format: Format, document: Document) -> Self {
        match format {
            Format::Docx | Format::Doc => Self::Docx(Docx::new(document)),
            Format::Odt => Self::Odt(Odt::new(document)),
            Format::Markdown => Self::Markdown(Markdown::new(document)),
            Format::Rtf => Self::Rtf(Rtf::new(document)),
            Format::Native => Self::Native(Native::new(document)),
            Format::Html | Format::Epub => Self::Html(Html::new(document)),
        }
    }
}

/// The sidecar the checklist of a non-native document is kept in.
const CHECKLIST_SIDECAR: &str = "checklist.json";

/// The checklist kept beside the document at `path`; empty when there is none or it is damaged.
fn read_checklist_sidecar(path: &std::path::Path) -> libertum_model::Checklist {
    libertum_library::load_sidecar(path, CHECKLIST_SIDECAR)
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Keeps the checklist beside the document at `path`, or removes the sidecar when the list is
/// empty. A failure is logged, not reported: the document itself saved.
fn write_checklist_sidecar(path: &std::path::Path, checklist: &libertum_model::Checklist) {
    let bytes = (!checklist.is_empty())
        .then(|| serde_json::to_vec(checklist).ok())
        .flatten();
    if let Err(error) = libertum_library::save_sidecar(path, CHECKLIST_SIDECAR, bytes.as_deref()) {
        tracing::warn!(%error, path = %path.display(), "could not save the story checklist");
    }
}

/// The sidecar the characters of a non-native document are kept in.
const CHARACTERS_SIDECAR: &str = "characters.json";

/// The characters kept beside the document at `path`; empty when there are none or the file is
/// damaged.
fn read_characters_sidecar(path: &std::path::Path) -> libertum_model::Characters {
    libertum_library::load_sidecar(path, CHARACTERS_SIDECAR)
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Keeps the characters beside the document at `path`, or removes the sidecar when there is
/// nothing to keep. A failure is logged, not reported: the document itself saved.
fn write_characters_sidecar(path: &std::path::Path, characters: &libertum_model::Characters) {
    let bytes = (!characters.is_empty())
        .then(|| serde_json::to_vec(characters).ok())
        .flatten();
    if let Err(error) = libertum_library::save_sidecar(path, CHARACTERS_SIDECAR, bytes.as_deref()) {
        tracing::warn!(%error, path = %path.display(), "could not save the characters");
    }
}

/// The sidecar the music links of a non-native document are kept in. Only the links: a kept
/// copy of the audio lives inside a native file.
const AUDIO_SIDECAR: &str = "audio.json";

fn read_audio_sidecar(path: &std::path::Path) -> libertum_model::Soundtrack {
    libertum_library::load_sidecar(path, AUDIO_SIDECAR)
        .map(|bytes| libertum_model::Soundtrack::from_json(&bytes, |_| None))
        .unwrap_or_default()
}

fn write_audio_sidecar(path: &std::path::Path, audio: &libertum_model::Soundtrack) {
    let bytes = (!audio.is_empty()).then(|| audio.to_json());
    if let Err(error) = libertum_library::save_sidecar(path, AUDIO_SIDECAR, bytes.as_deref()) {
        tracing::warn!(%error, path = %path.display(), "could not save the music links");
    }
}

/// A format the Export menu writes a copy in. Exporting never changes the open document,
/// its file or the recent-files list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportFormat {
    Pdf,
    /// PDF/A-2b, the archival variant.
    PdfArchive,
    Epub,
    Rtf,
    Text,
    Markdown,
    /// HTML with the text's structure only (no fonts, colours or layout).
    PlainHtml,
}

impl ExportFormat {
    fn extension(self) -> &'static str {
        match self {
            Self::Pdf | Self::PdfArchive => "pdf",
            Self::Epub => "epub",
            Self::Rtf => s::EXT_RTF,
            Self::Text => "txt",
            Self::Markdown => s::EXT_MARKDOWN,
            Self::PlainHtml => s::EXT_HTML,
        }
    }

    fn filter(self) -> &'static str {
        match self {
            Self::Pdf | Self::PdfArchive => s::FILE_FILTER_PDF,
            Self::Epub => s::FILE_FILTER_EPUB,
            Self::Rtf => s::FILE_FILTER_RTF,
            Self::Text => s::FILE_FILTER_TEXT,
            Self::Markdown => s::FILE_FILTER_MARKDOWN,
            Self::PlainHtml => s::FILE_FILTER_PLAIN_HTML,
        }
    }

    fn archival(self) -> bool {
        self == Self::PdfArchive
    }
}

/// Work that was waiting for an unsaved-changes prompt.
#[derive(Debug, Clone)]
enum Pending {
    Close,
    /// Back to the home screen after the unsaved-changes prompt.
    Home,
    Open(PathBuf),
}

/// The writer's answer when an MCP client first asks to edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpDecision {
    /// Allow this client until Libertum closes.
    AllowSession,
    /// Allow this client from now on (until "Forget approved tools").
    AllowAlways,
    Deny,
}

/// Where the update prompt is.
#[derive(Debug, Clone)]
enum UpdateStage {
    /// Asking whether to update.
    Ask,
    /// Downloading and checking.
    Working,
    /// The automatic route failed; the release page is the way on.
    Failed(String),
    /// A package was downloaded; the writer runs `command` in a terminal.
    Command { command: String, file: PathBuf },
}

/// A prompt over the document.
#[derive(Debug, Clone)]
enum Modal {
    /// An MCP client wants to edit. The request itself waits in `App::mcp_approvals`; this
    /// holds what the prompt shows.
    McpApproval {
        client: String,
        action: String,
        detail: String,
    },
    /// The document has unsaved changes; `pending` runs after Save or Don't Save.
    Unsaved { pending: Pending },
    /// An open or save failed. The message is already user-facing.
    Error(String),
    /// Something the writer should know about a document that did open; OK acknowledges it.
    Notice { title: String, detail: String },
    /// A newer release exists; the prompt follows it through the download.
    UpdateAvailable {
        release: crate::update::Release,
        stage: UpdateStage,
    },
    /// The file at `path` changed on disk since it was opened (another device, a sync service);
    /// Overwrite saves anyway, Save a Copy asks for another name.
    ChangedOnDisk { path: PathBuf },
    /// Saving `path` as Markdown would drop the listed formatting; Save writes it anyway.
    MarkdownLoss {
        path: PathBuf,
        losses: Vec<String>,
        /// The prompt's title (Markdown or HTML).
        title: &'static str,
    },
    /// A snapshot from the last session is waiting: restore or discard it.
    Recovery,
    /// Documents are being picked and ordered for stitching.
    Stitch,
    /// The library folder's documents, with their histories and any sync conflict copies.
    Library {
        entries: Vec<libertum_library::LibraryEntry>,
    },
    /// The earlier versions of the document at `path`; `from_library` returns to the Library.
    History {
        path: PathBuf,
        versions: Vec<libertum_library::Version>,
        from_library: bool,
    },
    /// Choosing which chapters a new checklist point is for.
    ChecklistScope(checklist_popups::ScopeDraft),
    /// Editing a checklist point's wording and extra words.
    ChecklistEdit(checklist_popups::EditDraft),
    /// Adding or editing one saved character.
    CharacterEdit(character_popups::CharacterDraft),
    /// Adding or editing one track of music, and keeping a copy of it.
    MusicEdit(music_popups::MusicDraft),
    /// Inserting or editing a QR code.
    QrEdit(qr_popup::QrDraft),
    /// Importing characters from a wiki or a typed list.
    CharacterImport(character_import::ImportState),
    /// Adding an online picture or video by its address.
    LinkedMedia {
        url: String,
        alt: String,
        video: bool,
        /// Download a preview picture when inserting.
        preview: bool,
        /// The kind was chosen by hand, so typing the address no longer guesses it.
        kind_chosen: bool,
        /// A download is under way.
        busy: bool,
        error: Option<String>,
    },
    /// Insert > Link: make the selected text, or new text, open an address.
    Link {
        /// The text to show; used only when nothing was selected.
        text: String,
        /// The link covers selected text, so the text cannot be changed here.
        has_text: bool,
        url: String,
        title: String,
        /// The selection or caret is already in a link.
        existing: bool,
        error: Option<String>,
    },
    /// Choosing what to insert for Date & Time.
    DateTime {
        updated: bool,
        format: DateTimeFormat,
    },
    /// One AO3 chapter's HTML, ready to copy, with the tags the vocabulary suggests.
    Ao3Chapter {
        /// Index into [`AppState::ao3_chapters`], so a vocabulary change can re-rank it.
        chapter: usize,
        title: String,
        html: String,
        copied: bool,
        suggestions: Vec<TagSuggestion>,
        /// One flag per suggestion: what the writer ticked.
        selected: Vec<bool>,
        tags_copied: bool,
        /// The chapter has a heading to use as AO3's chapter title (the whole-document chapter
        /// does not: its name is a label, not a title).
        has_title: bool,
        title_copied: bool,
        /// Words in the chapter text being copied (its heading left out).
        words: usize,
        /// The chapter's summary, notes and end notes, each copied from its own button.
        items: Vec<libertum_export::ChapterItem>,
        /// The item whose Copy button was last pressed.
        item_copied: Option<libertum_model::BoxKind>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalChoice {
    Save,
    Discard,
    Cancel,
    /// Put the recovered document back.
    Restore,
}

/// The state of the last update check, for the Settings window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum UpdateCheck {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Failed,
}

#[derive(Debug, Clone)]
pub enum Message {
    ToggleMenu(Menu),
    CloseMenu,
    View(ViewAction),
    ZoomSelected(Zoom),
    /// Change the zoom by this many percentage points (menu: 10, stepper arrows: 1).
    ZoomStep(i16),
    /// Set an exact zoom percentage (1 to 800).
    ZoomSet(u16),
    /// Typing into the toolbar's zoom field.
    ZoomText(String),
    ZoomCommit,
    Insert(InsertAction),
    /// Open the Find & Replace bar (Cmd/Ctrl+F).
    OpenFind,
    CloseFind,
    /// Text typed into the Find bar.
    FindQuery(String),
    ReplaceQuery(String),
    FindNext,
    FindPrevious,
    ToggleFindCase,
    ToggleFindWord,
    /// Replace the match Replace acts on, then find the next one.
    ReplaceOne,
    /// Replace every match in the document, in one undo step.
    ReplaceAll,
    /// A recent file chosen on the home screen.
    OpenRecent(PathBuf),
    /// Back to the home screen, closing the current document (Cmd/Ctrl+W or three Escapes).
    GoHome,
    /// Stitching: pick files to combine, reorder the list, then join them into one document.
    OpenStitch,
    StitchAdd(Vec<PathBuf>),
    StitchMove(usize, i8),
    StitchRemove(usize),
    StitchGo,
    CloseStitch,
    /// The Library window (chooses the folder first when none is set).
    OpenLibrary,
    ChooseLibraryFolder,
    CloseLibrary,
    /// Compare mode (View > Compare with Posted) and its bar.
    Compare(compare::CompareMsg),
    /// The chapter window's Mark as Posted.
    Ao3Post(ao3_post::Ao3PostMsg),
    /// Version history of a library document, or of the open document when `None`.
    OpenHistory(Option<PathBuf>),
    HistoryBack,
    /// Opens a past version as an unsaved copy.
    HistoryOpenCopy(PathBuf),
    HistoryRestore {
        original: PathBuf,
        version: PathBuf,
    },
    UseConflictCopy {
        original: PathBuf,
        copy: PathBuf,
    },
    KeepOriginal {
        original: PathBuf,
        copy: PathBuf,
    },
    /// A file dropped on the window.
    FileDropped(PathBuf),
    /// Clipboard commands, from the right-click menu (the keyboard has the same ones).
    Cut,
    Copy,
    Paste,
    /// Paste as plain text: the clipboard's text without the copied formatting.
    PastePlain,
    SelectAll,
    /// The Settings window.
    OpenSettings,
    CloseSettings,
    /// Open the Date & Time chooser (Insert menu).
    OpenDateTime,
    /// Insert > Link (Ctrl/Cmd+K) and its dialog.
    OpenLink,
    CloseLink,
    LinkText(String),
    LinkAddress(String),
    LinkTip(String),
    ApplyLink,
    RemoveLink,
    /// Open a link's address in the browser or mail program (Ctrl/Cmd+click, or Open in the
    /// dialog).
    OpenLinkAddress(String),
    /// Insert > Linked Image or Video.
    OpenLinkedMedia,
    CloseLinkedMedia,
    LinkedUrl(String),
    LinkedAlt(String),
    LinkedVideo(bool),
    LinkedPreview(bool),
    LinkedInsert,
    /// The preview for a new link arrived (or failed); the link is inserted either way.
    LinkedInserted {
        link: libertum_model::MediaLink,
        alt: String,
        preview: Result<std::sync::Arc<libertum_model::Media>, String>,
    },
    /// Fetch Preview in the Image group: download the picture for image `index` of a block.
    FetchPreview(libertum_model::BlockId, usize),
    PreviewFetched(
        libertum_model::BlockId,
        usize,
        Result<std::sync::Arc<libertum_model::Media>, String>,
    ),
    /// Close the chooser without inserting anything.
    CloseDateTime,
    /// The chooser: show the moment of insertion or the document's last save.
    DateTimeUpdated(bool),
    /// The chooser: which written form to use.
    DateTimeFormat(DateTimeFormat),
    /// Insert the chosen date and time at the caret.
    DateTimeInsert,
    SetTheme(ThemePreference),
    SetDefaultFormat(DefaultFormat),
    /// The autosave period in seconds (0 turns autosave off).
    SetAutosave(u32),
    SetScriptMemory(u32),
    SetScriptTotalMemory(u32),
    SetUnits(UnitsPreference),
    OpenBeta,
    BetaClose,
    BetaSettingsToggle,
    /// Pick the QR web service in Settings (`None` for the text block). This only picks: the
    /// service is not used until `AcknowledgeQrService`, and picking another switches the
    /// current one off.
    SelectQrService(Option<libertum_qr::Service>),
    /// The writer has read the notice for the picked service and agrees to use it.
    AcknowledgeQrService,
    SetBetaBrowser(crate::beta::Browser),
    SetBetaWidth(crate::beta::ReaderWidth),
    BetaHighlight(Option<[u8; 4]>),
    BetaCorrectOpen,
    BetaCorrectText(String),
    BetaCorrectApply,
    BetaCorrectCancel,
    SetNewPaper(crate::settings::NewPaper),
    SetNewOrientation(crate::settings::NewOrientation),
    SetNewMargins(crate::settings::NewMargins),
    /// Show or hide the frame-rate and frame-time overlay (Settings).
    SetShowPerformance(bool),
    SetAntialiasing(bool),
    SetPagePreviews(bool),
    SetFrameCap(FrameCap),
    SetPageQuality(PageQuality),
    SetPageTheme(PageTheme),
    /// Automatic update checks on or off (Settings).
    SetCheckForUpdates(bool),
    SetSpellcheck(bool),
    /// Make corrections of one kind while typing, or not (Settings, right-click menu).
    SetCorrects(corrections::Kind, bool),
    /// Give a word corrected while typing its own spelling back.
    CorrectionUndo(Correction),
    /// A client of the MCP server asked a question (dev mode); answer it from the open document.
    McpRequest(mcp::McpRequest),
    /// Copy the MCP server's token to the clipboard (Settings).
    CopyMcpToken,
    CopyMcpClaudeCode,
    CopyMcpJson,
    CopyMcpDesktop,
    ResetMcpToken,
    /// Developer mode on or off (Settings). Turning it off also turns MCP off.
    SetDevMode(bool),
    /// MCP connectors on or off (Settings); only reachable while developer mode is on.
    SetMcpEnabled(bool),
    /// Allow MCP clients to edit, or not (Settings); only reachable while MCP is on.
    SetMcpAllowEdits(bool),
    /// "Forget approved tools" in Settings: every client asks again.
    ForgetMcpClients,
    /// The writer's answer to an MCP client's request to edit.
    McpDecision(McpDecision),
    /// The MCP tool runner window (developer mode).
    Runner(RunnerMsg),
    SetSpellLanguage(spell::Language),
    /// "Check now" in Settings, even while automatic checks are off.
    CheckForUpdatesNow,
    /// The background update check finished.
    UpdateChecked {
        /// True when the writer asked for it in Settings; false for the daily check.
        manual: bool,
        result: Result<Option<crate::update::Release>, String>,
    },
    /// Download and install the available release (or open its page where that is all
    /// this installation can do).
    UpdateNow,
    /// The download finished (or failed).
    UpdatePrepared(Result<crate::install::Prepared, String>),
    /// Copy the install command shown for a downloaded package.
    CopyUpdateCommand,
    /// Open the available release's page in the browser.
    OpenUpdatePage,
    /// Close the update prompt without changing anything.
    DismissUpdate,
    /// Ignore this release for the given number of seconds.
    MuteUpdate(u64),
    /// Ignore this release until a newer one appears.
    MuteUpdateVersion,
    /// Turn automatic update checks off from the prompt.
    DisableUpdates,
    /// A frame was rendered.
    FpsFrame(Instant),
    /// The screenshot hook's delay is over: capture the window.
    ScreenshotDue,
    /// The captured window; save it and exit.
    Screenshot(window::Screenshot),
    /// The autosave timer fired.
    AutosaveTick,
    /// Deferred thumbnail refresh after a typing pause when spellcheck is off.
    ThumbTick,
    /// The recovery snapshot was written (or failed to be).
    Autosaved {
        doc_id: u64,
        revision: u64,
        result: Result<(), String>,
    },
    /// A command in the Table toolbar menu.
    Table(TableAction),
    /// Full screen on or off (toolbar button, View menu, F11 / Ctrl+Cmd+F).
    ToggleFullScreen,
    /// Page thumbnails column on or off (View menu).
    ToggleThumbnails,
    /// The thumbnails column scrolled: its offset and visible height, logical pixels.
    ThumbScrolled(f32, f32),
    /// Show page `index` (0-based) at the top of the view (a thumbnail was clicked).
    GoToPage(usize),
    /// A click on the Find bar outside its controls.
    FindBarPressed,
    /// The Find query has not changed for a moment: search for it (the generation it was
    /// scheduled for).
    FindTyped(u64),
    /// Apply the built-in table style with this index to the caret's table (`None` removes
    /// the style).
    TableStyle(Option<usize>),
    /// Make image `index` of a paragraph one step smaller (-1) or larger (+1).
    ImageStep(libertum_model::BlockId, usize, i8),
    /// Alternative text typed for an image in the Format inspector.
    ImageAlt(libertum_model::BlockId, usize, String),
    /// The Ruby group's reading changed.
    RubyEdit(String),
    ImageRemove(libertum_model::BlockId, usize),
    /// Insert > QR Code.
    OpenQr,
    /// Edit the text of the QR code at this paragraph and image index.
    OpenQrEdit(libertum_model::BlockId, usize),
    QrText(String),
    QrSave,
    QrCancel,
    /// Insert a reference to the named bookmark at the caret (Bookmarks pane).
    InsertCrossRef(String, libertum_model::CrossRefKind),
    /// Bring every cross-reference's text up to date.
    RefreshCrossRefs,
    /// Jump the caret to a heading from the Headers pane.
    GoToHeading(libertum_model::BlockId),
    /// Fold or unfold the children of a heading in the Headers pane.
    ToggleHeading(libertum_model::BlockId),
    /// Edit note `index` in a paragraph from the Notes pane.
    NoteText(libertum_model::BlockId, usize, String),
    /// Jump the caret to a note from the Notes pane.
    GoToNote(libertum_model::BlockId, usize),
    /// Switch the Notes pane between footnotes, endnotes and the story checklist.
    NotesTab(NotesTab),
    /// The text of a new checklist point being typed.
    ChecklistDraft(String),
    /// Add the typed point: opens the pop-up that asks which chapters it is for.
    ChecklistAdd,
    /// The pop-up's choice between This Chapter, Story and Chapters.
    ChecklistScopeKind(checklist_popups::ScopeKind),
    /// Tick or untick one chapter in the pop-up's list.
    ChecklistScopeToggle(usize),
    /// Whether the point also covers every chapter after the last one ticked.
    ChecklistScopeOnward(bool),
    ChecklistScopeConfirm,
    ChecklistScopeCancel,
    /// Open the pop-up for editing a point (from its right-click menu).
    ChecklistEditOpen(u64),
    ChecklistEditText(String),
    ChecklistEditAliases(String),
    ChecklistEditSave,
    ChecklistEditCancel,
    ChecklistRemove(u64),
    /// Tick a point off for the chapter being written, or untick it.
    ChecklistDone(u64, bool),
    /// Cross a point off the timeline (true), or undo it (false).
    ChecklistHappened(u64, bool),
    /// Open a point's pop-up on its timeline placement.
    ChecklistPlaceOpen(u64),
    ChecklistPlaceOn(bool),
    ChecklistPlaceTime(String),
    ChecklistPlaceChapter(Option<usize>),
    ChecklistPlaceSpot(libertum_model::TimelineSpot),
    /// Scroll the sidebar's timeline to the next point that has not happened.
    TimelineScroll,
    /// The sidebar's edge was pressed: the width follows the pointer until it is let go.
    SidebarDragStart,
    /// The pointer moved while the edge is held, to this x in the window.
    SidebarDrag(f32),
    SidebarDragEnd,
    /// Least covered first, or most relevant first.
    ChecklistOrder(libertum_model::ChecklistOrder),
    /// Right-click on a point: open its Delete menu at the pointer.
    ChecklistContext(u64),
    /// The document has been quiet: score the chapter again.
    ChecklistTick,
    /// The Characters tab's Import pop-up.
    Import(character_import::ImportMsg),
    /// Insert > Music: open the pop-up for a player.
    MusicAdd,
    MusicTitle(String),
    MusicUrl(String),
    MusicCredit(String),
    /// The writer says they may keep a copy.
    MusicPermission,
    /// Fetch the audio once and keep a copy in the document.
    MusicKeep,
    /// The fetch for this link finished.
    MusicFetched(
        String,
        Result<libertum_model::AudioCopy, crate::wiki_fetch::AudioFetchError>,
    ),
    /// Stop a fetch in progress.
    MusicStop,
    /// Drop the copy but keep the link.
    MusicDropCopy,
    /// Insert the player at the caret.
    MusicSave,
    MusicCancel,
    /// A click on a player's button or bar (page points inside the player).
    PlayerClick {
        url: String,
        title: String,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    },
    /// A player's audio was fetched to play it.
    MusicLoaded(
        String,
        Result<libertum_model::AudioCopy, crate::wiki_fetch::AudioFetchError>,
    ),
    /// Refresh the players while one plays.
    MusicTick,
    /// The Characters tab's search box.
    CharactersSearch(String),
    /// Open or close a character's plot points.
    CharacterToggle(u64),
    /// Open the pop-up to add a character.
    CharacterAdd,
    /// Open the pop-up to edit a character.
    CharacterEditOpen(u64),
    CharacterName(String),
    CharacterAge(String),
    CharacterDetails(String),
    /// Link or unlink a plot point in the pop-up.
    CharacterPoint(u64),
    CharacterSave,
    CharacterCancel,
    CharacterRemove(u64),
    /// Add a bookmark at the caret from the Bookmarks pane.
    AddBookmark,
    /// A bookmark name being typed in the Bookmarks pane.
    BookmarkName(libertum_model::BlockId, usize, String),
    /// Commit the typed name on Return.
    BookmarkNameCommit(libertum_model::BlockId, usize),
    /// Jump the caret to a bookmark.
    GoToBookmark(libertum_model::BlockId, usize),
    /// Delete a bookmark.
    RemoveBookmark(libertum_model::BlockId, usize),
    /// Toolbar Format / Document / Headers buttons.
    ToggleInspector(Inspector),
    FormatPane(FormatPane),
    DocumentPane(DocumentPane),
    ToggleSwatch(SwatchTarget),
    Format(FormatMsg),
    Document(DocumentMsg),
    /// Stepper arrow: step a field up (+1) or down (-1).
    Step(Field, i8),
    FieldText(Field, String),
    /// Enter in a stepper field.
    FieldCommit,
    Shortcut(Shortcut),
    /// Text-editing keys that are not shortcuts.
    Keyboard(keyboard::Event),
    /// IME composition events (Opened / Preedit / Commit / Closed).
    Ime(input_method::Event),
    /// Result of an asynchronous clipboard read. Pastes the last clip when the text is its own.
    PasteText(Option<String>),
    /// Result of a clipboard read for Paste as plain text: the text alone, whatever was copied.
    PasteTextPlain(Option<String>),
    /// Insert > Chapter from File: pick a file and insert its text after the caret.
    ImportChapterFile,
    /// Insert > Chapter from Copied HTML: read the clipboard as HTML.
    ImportChapterClipboard,
    ImportChapterPasted(Option<String>),
    SystemTheme(theme::Mode),
    /// What the desktop itself says when the system gave no light or dark answer (see `sysmode`).
    FallbackTheme(Option<bool>),
    Canvas(CanvasEvent),
    Doc(DocEvent),
    /// Home screen: select a template, or create a document from one.
    SelectTemplate(TemplateId),
    CreateDocument(TemplateId),
    /// Home screen: an added template (index into `user_templates`).
    SelectUserTemplate(usize),
    CreateUserTemplate(usize),
    /// Add an ODT, DOCX or Libertum document as a template.
    AddTemplate,
    /// Delete the selected added template's copy.
    RemoveSelectedTemplate,
    /// A spelling check finished. Results from an older generation are ignored.
    /// The spell-check timer fired: typing, scrolling or layout went quiet.
    SpellTick,
    /// Test hook `LIBERTUM_TYPE`: types the next character.
    TypeHookTick,
    SpellChecked {
        generation: u64,
        result: Result<Vec<spell::Span>, String>,
    },
    /// Replace one misspelt word with a suggestion.
    SpellReplace {
        span: spell::Span,
        replacement: String,
    },
    /// Ignore this occurrence, in this session only.
    SpellIgnoreOnce(spell::Span),
    /// Ignore this word throughout the open document, in this session only.
    SpellIgnoreDocument(String),
    /// Add this word to the personal dictionary.
    SpellAddWord(String),
    /// Open a document from a file (home screen, Cmd/Ctrl+O).
    OpenFile,
    /// A background save finished.
    Saved {
        path: PathBuf,
        result: Result<(), String>,
    },
    /// Export a copy in another format (never changes the open file).
    Export(ExportFormat),
    /// A background export finished.
    Exported(Result<PathBuf, String>),
    /// Open the AO3 chapter list beside the Export menu.
    OpenAo3Chapters,
    /// Insert > Chapter Items: show the submenu, with no click.
    OpenChapterItems,
    CloseChapterItems,
    /// Insert a text box or one of the chapter items at the caret.
    InsertBox(libertum_model::BoxKind),
    /// Copy one chapter item's fragment from the AO3 chapter window.
    CopyAo3Item(libertum_model::BoxKind),
    /// Put the AO3 chapter list away (the pointer moved to another row of the Export menu).
    CloseAo3List,
    /// Show one chapter's AO3 HTML (index into [`AppState::ao3_chapters`]).
    Ao3Chapter(usize),
    /// Copy the HTML shown in the AO3 chapter window.
    CopyAo3,
    /// Copy the chapter's title, as plain text, for AO3's chapter title field.
    CopyAo3Title,
    CloseAo3,
    /// Tick or untick one suggested tag (index into the window's suggestions).
    ToggleSuggestedTag(usize),
    /// Copy the ticked tags, comma separated, for AO3's tag field.
    CopySuggestedTags,
    /// The tag library: use the starter list, import a file, forget learned tags.
    SetStarterTags(bool),
    ImportTagFile,
    TagFileImported(Result<Vec<libertum_export::Tag>, String>),
    ForgetLearnedTags,
    /// The – button: hide an unrelated suggestion for this work.
    DismissSuggestedTag(usize),
    /// Show the tags hidden for this work (copied or removed) again.
    ShowHiddenTags,
    /// Turn the suggestions drawn from the chapter's own text on or off.
    SetAutoTags(bool),
    /// Settings: try AO3 before the wikis (`true`) or use the wikis only.
    SetAo3First(bool),
    /// Open the local AO3 tag vocabulary window.
    OpenTagVocabulary,
    CloseTagVocabulary,
    /// The tag name being typed in that window.
    TagDraft(String),
    /// The category a new tag gets.
    TagCategoryPicked(TagCategory),
    /// A name picked from AO3's fixed list for the rating or the warnings.
    FixedTagPicked(&'static str),
    /// Add the typed name to the vocabulary (ignored when it is blank or already there).
    AddTag,
    /// Remove the vocabulary tag at this index.
    RemoveTag(usize),
    /// A chapter heading level was switched in Settings (1-based, on or off).
    SetChapterHeading(u8, bool),
    /// The window manager asked to close the window.
    CloseRequested,
    /// A button in the unsaved-changes or error prompt.
    ModalChoice(ModalChoice),
    ScaleFactor(f32),
    WindowResized(Size),
    /// The operating system gave the window focus (`true`) or took it away (`false`).
    WindowFocus(bool),
    Frame(Instant),
    /// Caret blink timer (only runs for [`BLINK_TIMEOUT`] after caret activity).
    BlinkTick(Instant),
    // The macOS merged title bar: empty toolbar space drags, double-click maximises.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    DragWindow,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    ToggleMaximise,
    /// Settings: start the benchmark.
    RunBenchmark,
    CancelBenchmark,
    CloseBenchmarkReport,
    ShowBenchmarkReport,
    CopyBenchmarkReport,
    /// Settings > About: show a licence text, or hide it when it is already showing.
    ShowAbout(crate::about::AboutText),
}

/// `LIBERTUM_AUTOSCROLL=1`: scroll from page 1 to the last page at a steady speed, then exit
/// (Phase 0 frame-time measurement, see `perf.rs`).
struct AutoScroll {
    /// Logical pixels per second (`LIBERTUM_AUTOSCROLL_SPEED`, default 4000).
    speed: f32,
    phase: AutoPhase,
}

enum AutoPhase {
    /// Waiting for pagination to finish, a viewport and a scale factor, plus a settling time.
    Waiting {
        ready_since: Option<Instant>,
    },
    Running {
        last: Instant,
    },
    Done,
}

impl AutoScroll {
    fn from_env() -> Option<Self> {
        if !std::env::var("LIBERTUM_AUTOSCROLL").is_ok_and(|v| v != "0" && !v.is_empty()) {
            return None;
        }
        let speed = std::env::var("LIBERTUM_AUTOSCROLL_SPEED")
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
            .filter(|v| *v > 0.0)
            .unwrap_or(4000.0);
        Some(Self {
            speed,
            phase: AutoPhase::Waiting { ready_since: None },
        })
    }

    fn active(&self) -> bool {
        !matches!(self.phase, AutoPhase::Done)
    }
}

/// Test hook: `LIBERTUM_ZOOM=150` or `LIBERTUM_ZOOM=fit` sets the initial zoom (used for
/// screenshots and the autoscroll runs at other zoom levels).
fn initial_zoom() -> Zoom {
    match std::env::var("LIBERTUM_ZOOM").ok().as_deref() {
        Some("fit") => Zoom::FitWidth,
        Some(v) => v
            .parse::<u16>()
            .ok()
            .filter(|p| (1..=800).contains(p))
            .map_or(Zoom::Percent(100), Zoom::Percent),
        None => Zoom::Percent(100),
    }
}

/// Caret blink half-period (on, then off). 530 ms is the long-standing Windows default.
const BLINK_INTERVAL: std::time::Duration = std::time::Duration::from_millis(530);
/// The caret blinks this long after the last keystroke, click or edit, then stays solid and
/// the timer stops, so an idle document costs no CPU (PLAN §2; the Windows caret does the
/// same). Agreed 2026-11-09.
/// An autosave tick that falls within this long of the last keystroke or click waits for the
/// next tick (once), so a snapshot is not taken mid-sentence.
const AUTOSAVE_QUIET: Duration = Duration::from_secs(2);
const AUTOSAVE_QUIET_LARGE: Duration = Duration::from_secs(8);
const AUTOSAVE_DEFOCUS_COOLDOWN_LARGE: Duration = Duration::from_secs(30);
const LARGE_DOC_BATTERY_AUTOSAVE_MIN_SECS: u64 = 120;
const BLINK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// When the caret blink timer should wake next. One thread sleeps on `wake` until a blink
/// transition is actually due, and parks indefinitely once [`BLINK_TIMEOUT`] passes after
/// the last keystroke, click or edit.
struct BlinkTimer {
    deadline: std::sync::Mutex<Option<Instant>>,
    activity: std::sync::Mutex<Instant>,
    wake: std::sync::Condvar,
    epoch: std::sync::atomic::AtomicU64,
}

fn blink_timer() -> &'static BlinkTimer {
    static TIMER: std::sync::OnceLock<BlinkTimer> = std::sync::OnceLock::new();
    TIMER.get_or_init(|| BlinkTimer {
        deadline: std::sync::Mutex::new(None),
        activity: std::sync::Mutex::new(Instant::now()),
        wake: std::sync::Condvar::new(),
        epoch: std::sync::atomic::AtomicU64::new(0),
    })
}

fn note_caret_activity(now: Instant) {
    let timer = blink_timer();
    {
        let mut activity = timer
            .activity
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *activity = now;
    }
    let due = now + BLINK_INTERVAL;
    let mut deadline = timer
        .deadline
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let was_idle = deadline.is_none();
    if deadline.is_none_or(|existing| due < existing) {
        *deadline = Some(due);
    }
    drop(deadline);
    if was_idle {
        timer.wake.notify_all();
    }
}

/// A stream of caret blink ticks from a single condvar-backed thread. While typing, it
/// sleeps past the quiet window instead of waking the UI every half second to keep the caret
/// solid, and parks with zero wake-ups once [`BLINK_TIMEOUT`] expires.
fn blink_ticks() -> UnboundedReceiver<Instant> {
    use std::sync::atomic::Ordering;
    let timer = blink_timer();
    let (tx, rx) = iced::futures::channel::mpsc::unbounded();
    let epoch = timer.epoch.fetch_add(1, Ordering::SeqCst) + 1;
    timer.wake.notify_all();
    let spawned = std::thread::Builder::new()
        .name("libertum-blink".into())
        .spawn(move || {
            loop {
                let mut deadline = timer
                    .deadline
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let now = loop {
                    if timer.epoch.load(Ordering::SeqCst) != epoch {
                        return;
                    }
                    match *deadline {
                        None => {
                            deadline = timer
                                .wake
                                .wait(deadline)
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                        }
                        Some(due) => {
                            let now = Instant::now();
                            if now >= due {
                                let last_activity = *timer
                                    .activity
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                                let since = now.saturating_duration_since(last_activity);
                                if since >= BLINK_TIMEOUT {
                                    *deadline = None;
                                    // One last tick, so a caret that had just blinked off
                                    // comes back before the timer parks.
                                    break now;
                                }
                                if since < BLINK_INTERVAL {
                                    *deadline = Some(last_activity + BLINK_INTERVAL);
                                    continue;
                                }
                                *deadline = Some(now + BLINK_INTERVAL);
                                break now;
                            }
                            deadline = timer
                                .wake
                                .wait_timeout(deadline, due - now)
                                .unwrap_or_else(|poisoned| poisoned.into_inner())
                                .0;
                        }
                    }
                };
                drop(deadline);
                if tx.unbounded_send(now).is_err() {
                    return;
                }
            }
        });
    if let Err(error) = spawned {
        // The caret simply stays solid.
        tracing::warn!(%error, "could not start the caret blink timer");
    }
    rx
}

/// One tick, 550 ms after typing deferred a thumbnail refresh while spellcheck is off.
fn thumb_ticks() -> UnboundedReceiver<()> {
    let (tx, rx) = iced::futures::channel::mpsc::unbounded();
    let _ = std::thread::Builder::new()
        .name("libertum-thumb-tick".into())
        .spawn(move || {
            std::thread::sleep(Duration::from_millis(550));
            let _ = tx.unbounded_send(());
        });
    rx
}

/// One tick, [`CHECKLIST_QUIET`] after a rescore of the checklist was put off, and then the
/// thread ends: nothing wakes the machine up again until the next edit.
fn checklist_ticks() -> UnboundedReceiver<()> {
    let (tx, rx) = iced::futures::channel::mpsc::unbounded();
    let _ = std::thread::Builder::new()
        .name("libertum-checklist".into())
        .spawn(move || {
            std::thread::sleep(CHECKLIST_QUIET);
            let _ = tx.unbounded_send(());
        });
    rx
}

/// The `LIBERTUM_TYPE` hook's typing speed: about eight characters a second.
fn type_ticks() -> UnboundedReceiver<()> {
    let (tx, rx) = iced::futures::channel::mpsc::unbounded();
    let _ = std::thread::Builder::new()
        .name("libertum-type-hook".into())
        .spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(120));
                if tx.unbounded_send(()).is_err() {
                    return;
                }
            }
        });
    rx
}

/// How long after the last keystroke, scroll or layout change spelling is checked: a short
/// pause in the activity (slightly longer on battery to batch edits).
const SPELL_QUIET: Duration = Duration::from_millis(450);
const SPELL_QUIET_BATTERY: Duration = Duration::from_millis(750);
const SPELL_QUIET_BATTERY_LARGE: Duration = Duration::from_millis(1_000);
/// How long before a failed or out-of-date check is tried again.
const SPELL_RETRY: Duration = Duration::from_secs(2);

/// When the next spell check is due. The timer thread sleeps on `wake` until there is a
/// deadline, so a document with nothing to check wakes nothing: no polling, no fallback tick.
struct SpellTimer {
    deadline: std::sync::Mutex<Option<Instant>>,
    wake: std::sync::Condvar,
    /// The newest timer thread's number; an older thread that finds it changed ends.
    epoch: std::sync::atomic::AtomicU64,
}

fn spell_timer() -> &'static SpellTimer {
    static TIMER: std::sync::OnceLock<SpellTimer> = std::sync::OnceLock::new();
    TIMER.get_or_init(|| SpellTimer {
        deadline: std::sync::Mutex::new(None),
        wake: std::sync::Condvar::new(),
        epoch: std::sync::atomic::AtomicU64::new(0),
    })
}

impl SpellTimer {
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Instant>> {
        self.deadline
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Sets the deadline; `sooner_only` keeps an earlier one that is already waiting. The
    /// thread is only woken when it was idle: otherwise it is already sleeping towards an
    /// earlier deadline and re-reads the new one when that passes, so a scroll or a burst
    /// of typing costs no extra wake-ups.
    fn set(&self, delay: Duration, sooner_only: bool) {
        let due = Instant::now() + delay;
        let mut deadline = self.lock();
        let was_idle = deadline.is_none();
        match *deadline {
            Some(existing) if sooner_only && existing <= due => {}
            _ => *deadline = Some(due),
        }
        drop(deadline);
        if was_idle {
            self.wake.notify_all();
        }
    }
}

/// Something that can change what needs checking happened (an edit, a scroll, a layout
/// pass, the caret moving): check spelling once it has been quiet for [`SPELL_QUIET`].
fn note_spell_edit() {
    note_spell_edit_for(false);
}

fn note_spell_edit_for(large_doc: bool) {
    let quiet = if crate::power::on_battery() {
        if large_doc {
            SPELL_QUIET_BATTERY_LARGE
        } else {
            SPELL_QUIET_BATTERY
        }
    } else {
        SPELL_QUIET
    };
    spell_timer().set(quiet, false);
}

/// A check failed or came back out of date: look again after [`SPELL_RETRY`], unless a
/// sooner check is already due.
fn retry_spell_later() {
    spell_timer().set(SPELL_RETRY, true);
}

/// Whether a spell check is waiting for its quiet period.
#[cfg(test)]
fn spell_check_pending() -> bool {
    spell_timer().lock().is_some()
}

/// Ticks for the spell check on a small thread that sleeps until a check is due
/// ([`note_spell_edit`], [`retry_spell_later`]) and then sends one tick.
fn spell_ticks() -> UnboundedReceiver<()> {
    spell_ticks_for(spell_timer())
}

fn spell_ticks_for(timer: &'static SpellTimer) -> UnboundedReceiver<()> {
    use std::sync::atomic::Ordering;
    let (tx, rx) = iced::futures::channel::mpsc::unbounded();
    // Any thread left from an earlier subscription ends instead of competing for ticks.
    let epoch = timer.epoch.fetch_add(1, Ordering::SeqCst) + 1;
    timer.wake.notify_all();
    let spawned = std::thread::Builder::new()
        .name("libertum-spell".into())
        .spawn(move || {
            loop {
                let mut deadline = timer.lock();
                loop {
                    if timer.epoch.load(Ordering::SeqCst) != epoch {
                        return;
                    }
                    match *deadline {
                        None => {
                            deadline = timer
                                .wake
                                .wait(deadline)
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                        }
                        Some(due) => {
                            let now = Instant::now();
                            if now >= due {
                                *deadline = None;
                                break;
                            }
                            deadline = timer
                                .wake
                                .wait_timeout(deadline, due - now)
                                .unwrap_or_else(|poisoned| poisoned.into_inner())
                                .0;
                        }
                    }
                }
                drop(deadline);
                if tx.unbounded_send(()).is_err() {
                    return;
                }
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "could not start the spell-check timer");
    }
    rx
}

/// One tick every `seconds` on a small thread, for the autosave timer (the same shape as the
/// caret blink timer, because no async runtime feature is linked).
fn autosave_ticks(seconds: &u64) -> UnboundedReceiver<()> {
    let (tx, rx) = iced::futures::channel::mpsc::unbounded();
    let period = Duration::from_secs((*seconds).max(1));
    let spawned = std::thread::Builder::new()
        .name("libertum-autosave".into())
        .spawn(move || {
            loop {
                std::thread::sleep(period);
                if tx.unbounded_send(()).is_err() {
                    return;
                }
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "could not start the autosave timer");
    }
    rx
}

/// Settling time after pagination completes before the scripted scroll starts.
const AUTOSCROLL_SETTLE: std::time::Duration = std::time::Duration::from_millis(1500);

/// The story checklist, the chapter it is being scored against and the ranked result.
///
/// Scoring is split so typing stays cheap: the chapter is summarised into a word profile only
/// when the document or the caret's chapter changed (and, while typing, at most once per
/// [`CHECKLIST_QUIET`]); ranking the list against that profile is a handful of lookups and runs
/// whenever the list, the order or the profile changes.
#[derive(Default)]
struct ChecklistPane {
    list: libertum_model::Checklist,
    tab: NotesTab,
    order: libertum_model::ChecklistOrder,
    /// A new point being typed.
    draft: String,
    chapter: Option<libertum_model::ChapterRef>,
    /// Every chapter of the document, as last looked at: what "has happened" on the timeline is
    /// worked out against.
    chapters: Vec<libertum_model::ChapterRef>,
    profile: libertum_model::ChapterProfile,
    /// What the profile was built from: revision, chapter start, chapter end, chapter index.
    stamp: Option<(u64, usize, usize, usize)>,
    rows: Vec<libertum_model::Ranked>,
    /// The document changed after the profile was built and a rescore is waiting for quiet.
    waiting: bool,
    /// The revision the waiting rescore was deferred at, so a scroll or caret move that does
    /// not change it need not look again.
    pending: Option<u64>,
    last_profile: Option<Instant>,
}

/// The saved characters and what the Characters tab is showing of them.
#[derive(Default)]
struct CharactersPane {
    list: libertum_model::Characters,
    search: String,
    /// The characters whose plot points are open.
    expanded: HashSet<u64>,
}

/// The music of the story: what is known about each linked track, and the one player that
/// plays them (one clip at a time, on its own thread, with the sound device open only while
/// a clip is actually playing).
#[derive(Default)]
struct MusicPane {
    list: libertum_model::Soundtrack,
    player: libertum_audio::Player,
    /// What the player last reported. Refreshed by a timer that runs only while a clip plays.
    snap: libertum_audio::Snapshot,
    /// Audio fetched to be played (not kept in the document), by link, for this session.
    fetched: std::collections::HashMap<String, std::sync::Arc<Vec<u8>>>,
    /// The link being fetched so it can be played.
    loading: Option<String>,
    /// Keep refreshing until then, so a click's effect shows before the first tick is due.
    watch_until: Option<Instant>,
}

/// How often the players redraw while one plays (1 Hz on battery, since the clock shows whole
/// seconds; 2 Hz when plugged in).
const MUSIC_TICK: Duration = Duration::from_millis(500);
const MUSIC_TICK_BATTERY: Duration = Duration::from_millis(1000);

/// The number a link goes by in the player.
fn clip_id(url: &str) -> u64 {
    libertum_model::audio_hash(url.trim().as_bytes())
}

/// Ticks from a single sleeping thread while a clip plays and is visible. The thread ends at
/// its next tick once the subscription (and so the receiver) is dropped.
fn music_ticks() -> UnboundedReceiver<()> {
    let (tx, rx) = iced::futures::channel::mpsc::unbounded();
    let _ = std::thread::Builder::new()
        .name("libertum-music-tick".into())
        .spawn(move || {
            crate::power::lower_current_thread(crate::power::Level::Utility);
            loop {
                let interval = if crate::power::on_battery() {
                    MUSIC_TICK_BATTERY
                } else {
                    MUSIC_TICK
                };
                std::thread::sleep(interval);
                if tx.unbounded_send(()).is_err() {
                    return;
                }
            }
        });
    rx
}

/// While the writer types in a chapter, it is scored again at most this often. Rescoring is
/// cheap, but each one redraws the pane and costs a wake-up, and a ranking that shifts under the
/// writer's eyes every fraction of a second is more distracting than useful.
const CHECKLIST_QUIET: std::time::Duration = std::time::Duration::from_millis(1500);
const CHECKLIST_QUIET_LARGE: std::time::Duration = std::time::Duration::from_secs(3);

/// Document id, revision, pages known, layout generation and whether pagination is complete:
/// what a list built from the text and its page numbers is valid for.
type PaneStamp = (u64, u64, usize, u64, bool);

struct WordRectEntry {
    block: BlockId,
    start: usize,
    end: usize,
    page_hashes: Vec<(usize, u64)>,
    rects: Vec<libertum_layout::SelectionRect>,
}

/// The rectangles of underlined words (misspellings, corrections).
struct WordRectCache {
    doc_id: u64,
    generation: u64,
    epoch: u64,
    entries: Vec<WordRectEntry>,
    flat: std::sync::Arc<[libertum_layout::SelectionRect]>,
}

/// Per-paragraph spellcheck cache shared with the background spell worker so typing in one
/// paragraph never re-runs the dictionary over untouched paragraphs on screen.
#[derive(Default)]
struct SpellParaCache {
    /// Hash of `(languages, personal, ignored)`. Changing any clears the map.
    key: u64,
    entries: std::collections::HashMap<BlockId, (u64, Vec<spell::Span>)>,
}

pub struct App {
    /// A downloaded update, installed as Libertum quits.
    staged_update: Option<crate::install::Staged>,
    pub state: AppState,
    pub settings: Settings,
    /// Where settings are persisted. `None` disables persistence (used by tests).
    settings_path: Option<PathBuf>,
    system_mode: theme::Mode,
    /// Light or dark as read from the desktop when `system_mode` is `None`.
    fallback_dark: Option<bool>,
    /// The theme setting, or the `LIBERTUM_THEME` test override.
    theme_preference: ThemePreference,
    /// The scheme whose logo the window icon shows now.
    icon_scheme: Scheme,
    /// Window width in logical pixels (anchors the toolbar menus).
    window_width: f32,
    /// Window height in logical pixels (sizes the scrollable Settings card).
    window_height: f32,
    /// The open document; `None` while the home screen (template chooser) is shown.
    doc: Option<DocView>,
    /// The template selected on the home screen.
    home_selection: TemplateId,
    /// The added template selected on the home screen, if any.
    home_user: Option<usize>,
    /// Where added templates are stored (a `templates` folder in the data directory).
    templates_dir: PathBuf,
    /// The added templates, loaded from `templates_dir`.
    user_templates: Vec<UserTemplate>,
    /// Misspellings in the paragraphs last checked.
    spell_errors: Vec<spell::Span>,
    /// Test hook `LIBERTUM_TYPE=<text>`: characters still to type, one per tick, through the
    /// same path as a real key press (for reproducing typing problems with a screenshot).
    type_hook: std::collections::VecDeque<char>,
    /// When the hook starts typing (`LIBERTUM_TYPE_AFTER=<seconds>` after start-up).
    type_hook_from: Instant,
    /// Compare mode, while it is on (the document view is then read-only).
    compare: Option<compare::CompareMode>,
    /// The writer's tag library: learned and imported tags (`tag-library.json` in the data
    /// folder; in memory only when settings are not persisted).
    tag_cache: libertum_export::TagCache,
    tag_cache_path: Option<PathBuf>,
    /// What the tag library last did (an import's result), shown in the vocabulary window.
    tag_cache_notice: Option<String>,
    /// Tags this work no longer needs suggested (copied, or removed as unrelated), and which
    /// document (view id, file) they belong to.
    work_tags: work_tags::WorkTags,
    work_tags_for: (Option<u64>, Option<PathBuf>),
    /// What the chapter window's Mark as Posted last did.
    ao3_post_notice: Option<String>,
    /// The QR web service picked in Settings but not yet acknowledged: unused until it is.
    qr_pending: Option<libertum_qr::Service>,
    /// Bumped whenever `spell_errors` changes, so the underline rectangles are recomputed.
    spell_errors_epoch: u64,
    /// Cached underline rectangles, keyed per error against page hashes so untouched pages
    /// avoid recomputing `range_rects` on every keystroke.
    spell_rect_cache: std::sync::Mutex<Option<WordRectCache>>,
    /// Words corrected while typing.
    corrections: Corrections,
    correction_rect_cache: std::sync::Mutex<Option<WordRectCache>>,
    /// Per-paragraph spellcheck cache shared with the worker thread.
    spell_para_cache: std::sync::Arc<std::sync::Mutex<SpellParaCache>>,
    /// Bumped for every check; a slower, older result must not replace a newer one.
    spell_generation: u64,
    /// Fingerprint of what the last check covered, so a tick with nothing new does no work.
    spell_signature: Option<u64>,
    /// The personal word list, lowercased.
    spell_personal: HashSet<String>,
    /// Single occurrences ignored for this session.
    spell_ignored_once: HashSet<(BlockId, usize, usize, String)>,
    /// Where the personal list lives; `None` in tests that do not use a file.
    spell_path: Option<PathBuf>,
    /// Scroll offset of the page strip, physical pixels.
    scroll: (f32, f32),
    /// Canvas size in logical pixels, once the widget has reported it.
    viewport: Option<Size>,
    /// Page-strip metrics for the viewport size, shared by the update path.
    metrics_cache: canvas::MetricsCache,
    /// Page-strip metrics for the canvas widget's own bounds; the widget caches them between
    /// draws and pointer events.
    canvas_metrics_cache: std::sync::Arc<canvas::MetricsCache>,
    /// Bumped by every change to the Find query; a pending search-as-you-type runs only if
    /// the query has not changed since it was scheduled.
    find_generation: u64,
    /// Rendered page thumbnails by page index: the page's content hash and the image.
    thumb_cache: std::collections::HashMap<usize, (u64, iced::widget::image::Handle)>,
    /// Offset and visible height of the thumbnails column, logical pixels.
    thumb_scroll: (f32, f32),
    /// A cached thumbnail refresh was deferred mid-typing and needs a follow-up tick when
    /// spellcheck is off.
    thumb_refresh_pending: bool,
    /// Deferred inspector refresh flags (flushed when the Format or Document pane is shown).
    format_dirty: bool,
    document_dirty: bool,
    /// Tracks nested `App::update` calls and whether the top-level message was a no-op so
    /// `iced_winit` skips rebuilding the UI and presenting a redundant frame.
    update_depth: u32,
    skip_this_update: bool,
    /// Window scale factor (device pixels per logical pixel).
    scale_factor: f32,
    scale_factor_known: bool,
    /// The canvas last received a click; inspector controls do not take document keystrokes.
    canvas_focused: bool,
    /// What was last copied inside Libertum, with its formatting. Pasted in place of the
    /// clipboard's plain text while that text is still what this clip wrote there.
    clip: Option<libertum_editor::Clip>,
    /// The window has operating-system focus. An unfocused window blinks no caret and ticks
    /// no autosave while there is nothing to save.
    window_focused: bool,
    /// The selection's word count, kept for the same document, selection and revision so a
    /// scroll or drag over a large selection does not copy and split its text every event.
    selection_words_cache: Option<(
        u64,
        libertum_editor::DocPosition,
        libertum_editor::DocPosition,
        u64,
        usize,
    )>,
    /// The story's full character names (a scan of the whole document's text), kept with the
    /// document id and revision they were read at. The AO3 chapter window asks for tag
    /// suggestions on every click and every re-rank; this scan does not depend on the chapter,
    /// so it is redone only when the text changes. Behind a mutex because the suggestions are
    /// built through `&self`.
    name_book_cache: std::sync::Mutex<Option<(u64, u64, libertum_export::NameBook)>>,
    /// Current IME composition string, drawn inline until committed.
    ime_preedit: Option<String>,
    /// `LIBERTUM_PREEDIT` (screenshots): a composition shown whatever the platform's input
    /// method reports, which would otherwise clear it.
    preedit_hook: Option<String>,
    autoscroll: Option<AutoScroll>,
    /// Last keystroke, click or edit: the caret blinks for [`BLINK_TIMEOUT`] after it.
    caret_activity: Instant,
    /// The last autosave tick fell while the writer was typing and was put off to the next one.
    /// A second tick saves regardless, so nonstop typing still gets a snapshot every two periods.
    autosave_deferred: bool,
    /// Caret drawn in this blink phase.
    caret_on: bool,
    /// File the document was opened from or last saved to.
    file: Option<PathBuf>,
    /// The package the open document came from, so a save keeps parts Libertum does not
    /// model. `None` for a document that has never been opened or saved.
    file_context: Option<FileContext>,
    /// Unsaved changes since the last open or save.
    dirty: bool,
    /// Document revision whose snapshot is being written, and the last one written. An
    /// unchanged dirty document skips autosave instead of deep-cloning itself every minute.
    autosave_pending: Option<u64>,
    autosave_done: Option<u64>,
    last_autosave_at: Option<Instant>,
    /// The MCP server, while dev mode and MCP are both on (`docs/mcp-plan.md`).
    mcp: Option<mcp::McpService>,
    /// Why the server could not start, shown in Settings.
    mcp_error: Option<String>,
    /// Edit requests waiting for the writer's answer; the first is the one the prompt shows.
    mcp_approvals: std::collections::VecDeque<libertum_mcp::Pending>,
    /// Clients the writer allowed "this session": gone when Libertum closes.
    mcp_session_trusted: HashSet<String>,
    /// The tool runner window, open only while MCP is on. Closing it stops its program.
    runner: Option<crate::mcp_runner::Runner>,
    /// A prompt over the document (unsaved changes, or an error).
    modal: Option<Modal>,
    /// What to do when a save finishes (close the window, open another file).
    after_save: Option<Pending>,
    /// Cached headings for the Headers pane (refreshed while that pane is visible).
    headings: Vec<HeadingEntry>,
    /// Headings whose children are folded in the Headers pane.
    collapsed_headings: HashSet<BlockId>,
    /// Cached notes for the Notes pane.
    notes: Vec<NoteEntry>,
    /// The story checklist and what it is scored against.
    checklist: ChecklistPane,
    /// The saved characters.
    characters: CharactersPane,
    /// The music linked to the story.
    music: MusicPane,
    /// Cached bookmarks for the Bookmarks pane.
    bookmarks: Vec<BookmarkEntry>,
    /// What the headings, notes and bookmarks were last listed for. Listing walks every
    /// paragraph, which is milliseconds in a long book, so a scroll must not repeat it.
    pane_stamps: [Option<PaneStamp>; 3],
    /// The pages of the chapter and contents headings, for the document as stamped.
    chapter_pages: Option<(PaneStamp, Vec<usize>)>,
    /// Cached chapter and contents target block ids `(doc_id, outline_epoch, style_epoch, levels, ids)`
    /// so `update_pins` skips walking every paragraph on plain body edits.
    chapter_ids_cache: Option<(u64, u64, u64, libertum_export::ChapterLevels, HashSet<u64>)>,
    /// A bookmark name being typed in the pane; committed on Return.
    bookmark_draft: Option<(libertum_model::BlockId, usize, String)>,
    /// Where autosave snapshots live (the platform data directory; tests point it elsewhere).
    recovery_dir: PathBuf,
    /// What the open file looked like when it was opened or last saved, to notice a change made
    /// by another device or program (a synced folder).
    disk_stamp: Option<libertum_library::DiskStamp>,
    /// How the open `.lbtd` file says it was last read (pageless or not, and zoom). A view
    /// that differs when the document is left is written back quietly; see
    /// [`App::persist_view`].
    saved_view: Option<ViewState>,
    /// The caret was restored on opening and the view has yet to scroll to it.
    reveal_caret_pending: bool,
    /// A snapshot waiting for the user's Restore or Discard choice.
    pending_recovery: Option<(libertum_model::Document, recovery::Meta)>,
    /// The Settings window is over the document.
    settings_open: bool,
    /// The licence text open in Settings > About.
    about_text: Option<crate::about::AboutText>,
    /// The AO3 beta reader, while it is open.
    beta: Option<beta_view::BetaState>,
    /// A benchmark in progress (the user's document is set aside meanwhile).
    bench: Option<bench_run::Run>,
    /// The last finished benchmark, and whether its window is showing.
    bench_report: Option<crate::bench::Report>,
    bench_report_open: bool,
    bench_copied: bool,
    /// Where finished results are kept (none in tests unless a test sets one).
    bench_dir: Option<PathBuf>,
    /// Where the shown result is saved, or why it is not.
    bench_save_note: Option<String>,
    /// The state of the last update check, shown in Settings.
    update_check: UpdateCheck,
    /// The AO3 tag vocabulary window is over the document (from Settings or a chapter).
    vocabulary_open: bool,
    /// The tag name being typed in that window.
    tag_draft: String,
    /// The category a newly added tag gets.
    tag_category: TagCategory,
    /// The frame-rate counter behind the performance overlay.
    fps: crate::fps::FrameCounter,
    /// Picks how sharp pages are rastered from the frame rate while scrolling.
    quality: crate::quality::Governor,
    /// Picks the frame rate limit while it is on Auto.
    auto_cap: crate::autocap::AutoCap,
    /// The refresh rate the frame cap was last worked out for.
    display_fps: Option<f32>,
    /// Measures the frame rate for `auto_cap`.
    cap_sampler: crate::quality::Sampler,
    /// The right-click menu, if one is open.
    context_menu: Option<ContextMenuState>,
    /// Distance a mouse wheel has asked for that the view has not travelled yet, physical
    /// pixels: the view glides to it over the next frames instead of jumping.
    scroll_pending: (f32, f32),
    /// Trackpad inertia: the velocity (physical pixels per second) measured from the finger's
    /// motion, which carries the page on after the events stop, and when the last trackpad
    /// event arrived.
    fling: (f32, f32),
    /// The fling has been launched (it passed the flick-speed check) and is easing out; it
    /// then runs on until it is nearly still instead of being judged against the flick speed
    /// again, which would stop it dead while still moving.
    fling_gliding: bool,
    trackpad_at: Option<Instant>,
    /// Trackpad movement received since the last frame, physical pixels. It is applied in
    /// [`App::coast`] on the next vsync, so the page moves once per displayed frame however
    /// unevenly the pad's events arrive.
    trackpad_pending: (f32, f32),
    last_frame: Option<Instant>,
    /// The same motion, shared with the canvas, which carries it on frame by frame without a
    /// message (and so without rebuilding the toolbar and sidebar). See `motion.rs`.
    live_scroll: std::sync::Arc<LiveScroll>,
    /// The power source the frame cap was last worked out for.
    on_battery: bool,
    /// Consecutive Escape presses and when the last one arrived: three in a row go home.
    escape_presses: (u8, Instant),
    /// Documents chosen for stitching, in order.
    stitch_sources: Vec<crate::stitch::Source>,
}

/// An open right-click menu: where it is (window logical pixels) and what it acts on.
struct ContextMenuState {
    x: f32,
    y: f32,
    target: crate::toolbar::ContextMenuTarget,
    /// The word under the pointer was corrected while typing.
    correction: Option<Correction>,
}

impl App {
    /// Test constructor: a tiny document, so tests stay fast.
    #[cfg(test)]
    pub fn new(settings: Settings, settings_path: Option<PathBuf>) -> Self {
        let (doc, _rx) = DocView::open(libertum_layout::spike::generate_model_document(3, 1));
        Self::with_doc(settings, settings_path, Some(doc))
    }

    fn with_doc(settings: Settings, settings_path: Option<PathBuf>, doc: Option<DocView>) -> Self {
        let saved_auto_fps = settings.auto_fps;
        let saved_tier = settings.render_tier.map(crate::quality::Tier::from_index);
        let mut state = AppState {
            sidebar_visible: !settings.sidebar_collapsed,
            sidebar_width: settings.clamped_sidebar_width(),
            inspector: settings.inspector,
            show_word_count: settings.show_word_count,
            units: settings.units(),
            open_menu: menu_hook(),
            zoom: initial_zoom(),
            booklet: booklet_hook(),
            thumbnails: thumbnails_hook(),
            page_count: doc.as_ref().map_or(0, DocView::page_total),
            current_page: 1,
            word_count: doc.as_ref().map_or(0, DocView::word_count),
            ..AppState::default()
        };
        if let Some(doc) = &doc {
            state.fonts = installed_fonts(doc);
        }
        apply_inspector_hook(&mut state);
        state.settle_sidebar();
        let theme_preference = theme_override().unwrap_or(settings.theme);
        #[cfg(test)]
        let templates_dir =
            std::env::temp_dir().join(format!("libertum-templates-test-{}", std::process::id()));
        #[cfg(not(test))]
        let templates_dir = templates::default_dir().unwrap_or_else(std::env::temp_dir);
        let user_templates = templates::load(&templates_dir);
        #[cfg(test)]
        let spell_path = None;
        #[cfg(not(test))]
        let spell_path = spell::personal_path();
        let spell_personal = spell_path
            .as_deref()
            .map(spell::load_personal)
            .unwrap_or_default();
        let mut app = Self {
            state,
            settings,
            settings_path,
            system_mode: theme::Mode::None,
            fallback_dark: None,
            theme_preference,
            icon_scheme: Scheme::Light,
            window_width: 1200.0,
            window_height: 680.0,
            doc,
            home_selection: TemplateId::default(),
            home_user: None,
            templates_dir,
            user_templates,
            spell_errors: Vec::new(),
            compare: None,
            type_hook_from: Instant::now()
                + Duration::from_secs(
                    std::env::var("LIBERTUM_TYPE_AFTER")
                        .ok()
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(0),
                ),
            type_hook: std::env::var("LIBERTUM_TYPE")
                .map(|text| text.replace("\\n", "\n").chars().collect())
                .unwrap_or_default(),
            ao3_post_notice: None,
            qr_pending: None,
            tag_cache: libertum_export::TagCache::default(),
            tag_cache_path: None,
            tag_cache_notice: None,
            work_tags: work_tags::WorkTags::default(),
            work_tags_for: (None, None),
            spell_errors_epoch: 0,
            spell_rect_cache: std::sync::Mutex::new(None),
            corrections: Corrections::default(),
            correction_rect_cache: std::sync::Mutex::new(None),
            spell_para_cache: std::sync::Arc::new(std::sync::Mutex::new(SpellParaCache::default())),
            spell_generation: 0,
            spell_signature: None,
            spell_personal,
            spell_ignored_once: HashSet::new(),
            spell_path,
            scroll: (0.0, 0.0),
            viewport: None,
            metrics_cache: canvas::MetricsCache::default(),
            canvas_metrics_cache: std::sync::Arc::new(canvas::MetricsCache::default()),
            scale_factor: 1.0,
            scale_factor_known: false,
            canvas_focused: false,
            clip: None,
            window_focused: true,
            selection_words_cache: None,
            name_book_cache: std::sync::Mutex::new(None),
            ime_preedit: None,
            preedit_hook: None,
            autoscroll: AutoScroll::from_env(),
            caret_activity: Instant::now(),
            autosave_deferred: false,
            caret_on: true,
            file: None,
            file_context: None,
            dirty: false,
            autosave_pending: None,
            autosave_done: None,
            last_autosave_at: None,
            mcp: None,
            mcp_error: None,
            mcp_approvals: std::collections::VecDeque::new(),
            mcp_session_trusted: HashSet::new(),
            runner: None,
            modal: None,
            after_save: None,
            headings: Vec::new(),
            collapsed_headings: HashSet::new(),
            notes: Vec::new(),
            checklist: ChecklistPane {
                order: if timeline_hook() {
                    libertum_model::ChecklistOrder::Timeline
                } else {
                    libertum_model::ChecklistOrder::default()
                },
                ..ChecklistPane::default()
            },
            characters: CharactersPane::default(),
            music: MusicPane::default(),
            bookmarks: Vec::new(),
            pane_stamps: [None; 3],
            chapter_pages: None,
            chapter_ids_cache: None,
            bookmark_draft: None,
            thumb_cache: std::collections::HashMap::new(),
            find_generation: 0,
            thumb_scroll: (0.0, 0.0),
            thumb_refresh_pending: false,
            format_dirty: false,
            document_dirty: false,
            update_depth: 0,
            skip_this_update: false,
            recovery_dir: recovery::data_dir().unwrap_or_else(std::env::temp_dir),
            disk_stamp: None,
            saved_view: None,
            reveal_caret_pending: false,
            pending_recovery: None,
            settings_open: false,
            about_text: None,
            beta: None,
            bench: None,
            bench_report: None,
            bench_report_open: false,
            bench_copied: false,
            bench_dir: if cfg!(test) {
                None
            } else {
                crate::bench::results_dir()
            },
            bench_save_note: None,
            update_check: UpdateCheck::Idle,
            staged_update: None,
            vocabulary_open: false,
            tag_draft: String::new(),
            tag_category: TagCategory::Freeform,
            scroll_pending: (0.0, 0.0),
            fling: (0.0, 0.0),
            fling_gliding: false,
            trackpad_at: None,
            trackpad_pending: (0.0, 0.0),
            last_frame: None,
            live_scroll: std::sync::Arc::default(),
            on_battery: crate::power::on_battery(),
            escape_presses: (0, Instant::now()),
            stitch_sources: Vec::new(),
            fps: crate::fps::FrameCounter::default(),
            quality: crate::quality::Governor::new(saved_tier),
            auto_cap: crate::autocap::AutoCap::resuming(saved_auto_fps),
            display_fps: None,
            cap_sampler: crate::quality::Sampler::default(),
            context_menu: None,
        };
        // The dictionary loads in the background now, not on the first check.
        if app.settings.spellcheck {
            spell::warm(app.settings.spellcheck_language);
        }
        // The tag library lives beside the other data, and only when settings persist (tests
        // keep it in memory).
        if app.settings_path.is_some() {
            app.tag_cache_path = recovery::data_dir().map(|dir| dir.join(TAG_LIBRARY_FILE));
            if let Some(path) = &app.tag_cache_path {
                app.tag_cache = std::fs::read(path)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                    .unwrap_or_default();
            }
        }
        app.refresh_document();
        app.headings = app.headings();
        app.notes = app.notes();
        app.bookmarks = app.bookmarks();
        app.sync_mcp();
        app
    }

    /// Writes the address of the running server next to the settings, for `--mcp-stdio`.
    fn write_mcp_endpoint(&self, url: &str) {
        if let Some(path) = &self.settings_path
            && let Err(error) = std::fs::write(path.with_file_name(mcp::ENDPOINT_FILE), url)
        {
            tracing::warn!(%error, "could not write the MCP address file");
        }
    }

    fn remove_mcp_endpoint(&self) {
        if let Some(path) = &self.settings_path {
            let _ = std::fs::remove_file(path.with_file_name(mcp::ENDPOINT_FILE));
        }
    }

    /// Start or stop the MCP server so it matches the settings: running only while developer
    /// mode and MCP are both on.
    fn sync_mcp(&mut self) {
        if self.settings.mcp_active() {
            if self.mcp.is_none() {
                let token = match self.settings.mcp_token.clone() {
                    Some(token) if libertum_mcp::token_is_valid(&token) => token,
                    _ => match libertum_mcp::new_token() {
                        Ok(token) => {
                            self.settings.mcp_token = Some(token.clone());
                            self.save_settings();
                            token
                        }
                        Err(error) => {
                            tracing::warn!(%error, "could not make an MCP token");
                            self.mcp_error = Some(error.to_string());
                            return;
                        }
                    },
                };
                match mcp::McpService::start(&token) {
                    Ok(service) => {
                        self.write_mcp_endpoint(&service.url());
                        self.mcp = Some(service);
                        self.mcp_error = None;
                    }
                    Err(error) => {
                        tracing::warn!(%error, "could not start the MCP server");
                        self.mcp_error = Some(error.to_string());
                    }
                }
            }
        } else {
            // Dropping the service closes the port and ends its threads.
            self.mcp = None;
            self.remove_mcp_endpoint();
            self.mcp_error = None;
            self.mcp_session_trusted.clear();
            // The runner is part of MCP: its program stops with it.
            self.close_runner();
        }
        // Switching editing (or MCP, or dev mode) off answers anything still waiting.
        if !self.settings.mcp_edits_allowed() {
            self.drain_mcp_approvals();
        }
    }

    /// Refuse every edit that is waiting for the writer, and close the prompt for it.
    fn drain_mcp_approvals(&mut self) {
        for pending in std::mem::take(&mut self.mcp_approvals) {
            pending.respond(Err(libertum_mcp::HostError::EditsDisabled));
        }
        if matches!(self.modal, Some(Modal::McpApproval { .. })) {
            self.modal = None;
        }
    }

    /// Work through the queued edit requests: refuse them when editing is off, make them for a
    /// client the writer already trusts, and otherwise ask (one prompt at a time).
    fn process_mcp_approvals(&mut self) -> Task<Message> {
        let mut tasks = Vec::new();
        while let Some(front) = self.mcp_approvals.front() {
            if front.is_abandoned() {
                // The client was already told it timed out; never make that edit now.
                self.mcp_approvals.pop_front();
                continue;
            }
            let name = mcp::display_name(&front.client().name);
            let trusted =
                self.settings.mcp_trusts(&name) || self.mcp_session_trusted.contains(&name);
            if !self.settings.mcp_edits_allowed() || trusted {
                if let Some(pending) = self.mcp_approvals.pop_front() {
                    tasks.push(self.apply_mcp_edit(pending));
                }
                continue;
            }
            if self.modal.is_none() {
                let summary = mcp::describe(front.request(), self.doc.as_ref());
                self.modal = Some(Modal::McpApproval {
                    client: name,
                    action: summary.action,
                    detail: summary.detail,
                });
            }
            break;
        }
        Task::batch(tasks)
    }

    /// Make one approved edit (or refuse it when editing has been switched off since).
    fn apply_mcp_edit(&mut self, pending: libertum_mcp::Pending) -> Task<Message> {
        if !self.settings.mcp_edits_allowed() {
            pending.respond(Err(libertum_mcp::HostError::EditsDisabled));
            return Task::none();
        }
        // The server may have given up on this request while it waited for the writer; if it
        // did, the client believes the edit failed, so it must not happen.
        if !pending.claim() {
            return Task::none();
        }
        let result = mcp::apply_edit(pending.request(), self.doc.as_mut());
        let edited = result.is_ok();
        pending.respond(result);
        if edited {
            self.dirty = true;
            self.after_edit();
        }
        Task::none()
    }

    /// The writer's answer to the prompt for the first queued edit.
    fn decide_mcp(&mut self, decision: McpDecision) -> Task<Message> {
        if matches!(self.modal, Some(Modal::McpApproval { .. })) {
            self.modal = None;
        }
        let Some(pending) = self.mcp_approvals.pop_front() else {
            return Task::none();
        };
        let name = mcp::display_name(&pending.client().name);
        let task = match decision {
            McpDecision::Deny => {
                pending.respond(Err(libertum_mcp::HostError::Denied));
                Task::none()
            }
            McpDecision::AllowSession => {
                self.mcp_session_trusted.insert(name);
                self.apply_mcp_edit(pending)
            }
            McpDecision::AllowAlways => {
                self.settings.trust_mcp_client(&name);
                self.save_settings();
                self.apply_mcp_edit(pending)
            }
        };
        Task::batch([task, self.process_mcp_approvals()])
    }

    /// Answer a question from an MCP client: reads from the open document at once, edits after
    /// the checks and the writer's approval.
    fn answer_mcp(&mut self, request: &mcp::McpRequest) -> Task<Message> {
        let Some(pending) = request.take() else {
            return Task::none();
        };
        if pending.request().is_edit() {
            self.mcp_approvals.push_back(pending);
            return self.process_mcp_approvals();
        }
        let title = self
            .file
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| s::UNTITLED.to_owned());
        let format = match self.file.as_ref().and_then(|path| path.extension()) {
            Some(extension) => extension.to_string_lossy().to_lowercase(),
            None => Format::from_settings(&self.settings).extension().to_owned(),
        };
        let meta = mcp::DocMeta {
            title: &title,
            path: self.file.as_deref(),
            format: &format,
            dirty: self.dirty,
        };
        let result = mcp::answer(pending.request(), self.doc.as_ref(), &meta);
        pending.respond(result);
        Task::none()
    }

    /// Starts on the home screen, or on the generated 500-page demo document when
    /// `LIBERTUM_DEMO=1` or `LIBERTUM_AUTOSCROLL=1` is set (the performance runs need it).
    // TODO(Phase 7): open a Markdown file passed on the command line.
    pub fn boot(
        settings: Settings,
        path: Option<PathBuf>,
        open: Option<PathBuf>,
    ) -> (Self, Task<Message>) {
        crate::docview::set_antialias(settings.antialiasing);
        crate::docview::set_previews(settings.page_previews);
        // Auto starts at 60; the display is not known yet.
        iced_winit::frame_cap::set_max_fps(match settings.frame_cap {
            FrameCap::Auto => Some(crate::autocap::AutoCap::default().cap(None)),
            cap => cap.max_fps(),
        });
        crate::quality::set_tier(
            settings
                .render_tier
                .map_or_else(Default::default, crate::quality::Tier::from_index),
        );
        crate::docview::set_page_theme(settings.page_theme);
        // macOS ignores Iced's window icon and this build has no .app bundle: the Dock icon
        // is set here, once the event loop exists (see src/macos_icon.rs).
        #[cfg(all(target_os = "macos", not(test)))]
        crate::macos_icon::set_dock_icon(Scheme::Light);
        let mut tasks = vec![
            iced::system::theme().map(Message::SystemTheme),
            Self::detect_fallback_theme(),
            Self::query_scale_factor(),
        ];
        // Test hook: `LIBERTUM_OPEN=<path>` starts with a file instead of the home screen,
        // so screenshots and the save/close checks do not need a native dialog.
        if let Some(open) = std::env::var_os("LIBERTUM_OPEN").map(PathBuf::from) {
            return match FileContext::open(&open) {
                Ok((context, document, warnings)) => {
                    for warning in &warnings {
                        tracing::info!(%warning, "import warning");
                    }
                    let toc_notice = warnings
                        .iter()
                        .any(|w| w == libertum_formats_common::toc::TOC_REBUILT_WARNING);
                    let view = context.view();
                    let (mut doc, events) = match context.format() {
                        Format::Markdown => DocView::open_markdown(document),
                        // RTF has no reliable page model of its own, so it reads pageless.
                        Format::Rtf => DocView::open_pageless(document),
                        Format::Html | Format::Epub => DocView::open_pageless(document),
                        // A native document remembers whether it was read pageless.
                        Format::Native if view.as_ref().is_some_and(|view| view.pageless) => {
                            DocView::open_pageless(document)
                        }
                        Format::Native | Format::Odt | Format::Docx | Format::Doc => {
                            DocView::open(document)
                        }
                    };
                    tasks.push(Task::run(events, Message::Doc));
                    let restored = Self::restore_caret(&mut doc, view.as_ref());
                    let mut app = Self::with_doc(settings, path, Some(doc));
                    app.reveal_caret_pending = restored;
                    if let Some(view) = &view {
                        app.state.zoom = Zoom::Percent(view.zoom_percent.clamp(1, 800));
                    }
                    let checklist = context.checklist(&open);
                    let characters = context.characters(&open);
                    let audio = context.audio(&open);
                    app.saved_view = app.opened_view(view.as_ref());
                    app.file = Some(open);
                    app.file_context = Some(context);
                    app.set_checklist(checklist);
                    app.set_characters(characters);
                    app.set_audio(audio);
                    app.dirty = false;
                    if let Some(doc) = app.doc.as_mut() {
                        let _ = doc.edit(|ed| ed.refresh_table_of_contents());
                    }
                    if toc_notice {
                        app.modal = Some(Modal::Notice {
                            title: s::TOC_NOTICE_TITLE.to_owned(),
                            detail: s::TOC_NOTICE_DETAIL.to_owned(),
                        });
                    }
                    app.refresh_format();
                    app.refresh_section();
                    app.apply_start_hooks(&mut tasks);
                    tasks.push(app.update_check_task());
                    (app, Task::batch(tasks))
                }
                Err(error) => {
                    tracing::warn!(%error, path = %open.display(), "LIBERTUM_OPEN failed");
                    let mut app = Self::with_doc(settings, path, None);
                    app.modal = Some(Modal::Error(format!("{} {error}", s::OPEN_FAILED)));
                    tasks.push(app.update_check_task());
                    (app, Task::batch(tasks))
                }
            };
        }
        let doc = if demo_requested() {
            let (doc, events): (DocView, UnboundedReceiver<DocEvent>) = DocView::open_demo();
            tasks.push(Task::run(events, Message::Doc));
            Some(doc)
        } else {
            None
        };
        let mut app = Self::with_doc(settings, path, doc);
        // A document given on the command line (a double-clicked file) opens straight into
        // the editor; an error shows over the home screen instead.
        if let Some(open) = open.filter(|_| app.doc.is_none()) {
            tasks.push(app.open_path(open));
        }
        // A crash snapshot is offered on the home screen only (see `check_recovery`).
        app.check_recovery();
        app.apply_start_hooks(&mut tasks);
        tasks.push(app.update_check_task());
        (app, Task::batch(tasks))
    }

    /// Schedules the once-a-day update check when automatic checks are on and it is due.
    fn update_check_task(&mut self) -> Task<Message> {
        if !self.settings.check_for_updates {
            return Task::none();
        }
        let now = now_seconds().max(0) as u64;
        if self
            .settings
            .last_update_check
            .is_some_and(|last| now.saturating_sub(last) < CHECK_INTERVAL_SECS)
        {
            return Task::none();
        }
        self.settings.last_update_check = Some(now);
        self.save_settings();
        Task::perform(async { crate::update::check() }, |result| {
            Message::UpdateChecked {
                manual: false,
                result: result.map_err(|error| error.to_string()),
            }
        })
    }

    /// The start-up screenshot hooks, shared by every way `boot` can finish so they also work
    /// over a document opened with `LIBERTUM_OPEN`.
    fn apply_start_hooks(&mut self, tasks: &mut Vec<Task<Message>>) {
        // `LIBERTUM_COMPARE=1` starts in Compare with Posted, and `=next` also steps to the
        // first change, so a screenshot can show the compare bar and its marks.
        if let Ok(value) = std::env::var("LIBERTUM_COMPARE")
            && !value.is_empty()
            && value != "0"
            && self.doc.is_some()
        {
            tasks.push(self.update(Message::Compare(compare::CompareMsg::Toggle)));
            if value == "next" {
                self.compare_now();
                tasks.push(self.update(Message::Compare(compare::CompareMsg::Next)));
            }
        }
        // `LIBERTUM_TAG_SEED=1` fills an empty vocabulary with example tags, in memory only
        // (nothing is written to the settings file), so a screenshot can show the feature.
        if std::env::var("LIBERTUM_TAG_SEED").is_ok_and(|v| v != "0" && !v.is_empty())
            && self.settings.tags.is_empty()
        {
            self.settings.tags = vec![
                Tag::new("Dragons", TagCategory::Character),
                Tag::new("Slow Burn", TagCategory::Freeform),
                Tag::new("Keep", TagCategory::Freeform),
                Tag::new("Teen And Up Audiences", TagCategory::Rating),
            ];
        }
        // `LIBERTUM_AO3=1` opens the Export menu's chapter list at start-up.
        if std::env::var("LIBERTUM_AO3").is_ok_and(|v| v != "0" && !v.is_empty())
            && let Some(doc) = self.doc.as_ref()
        {
            self.state.ao3_chapters =
                libertum_export::chapters(doc.document(), self.settings.chapter_headings);
            self.state.ao3_open = true;
            self.state.open_menu = Some(Menu::Export);
        }
        // `LIBERTUM_AO3_PICK=<n>` opens that chapter's window at start-up.
        if let Ok(index) = std::env::var("LIBERTUM_AO3_PICK")
            && let Ok(index) = index.parse::<usize>()
        {
            self.state.ao3_chapters = self.doc.as_ref().map_or_else(Vec::new, |doc| {
                libertum_export::chapters(doc.document(), self.settings.chapter_headings)
            });
            tasks.push(self.update(Message::Ao3Chapter(index)));
            // `LIBERTUM_AO3_TICK=1` also ticks every suggested tag (for screenshots).
            if std::env::var("LIBERTUM_AO3_TICK").is_ok_and(|v| v != "0" && !v.is_empty())
                && let Some(Modal::Ao3Chapter { suggestions, .. }) = &self.modal
            {
                for index in 0..suggestions.len() {
                    let _ = self.update(Message::ToggleSuggestedTag(index));
                }
            }
        }
        // `LIBERTUM_TAGS=1` opens the AO3 tag vocabulary window at start-up; `rating` or
        // `warning` opens it on that category (for screenshots of the fixed-name picker).
        if let Ok(value) = std::env::var("LIBERTUM_TAGS")
            && value != "0"
            && !value.is_empty()
        {
            self.vocabulary_open = true;
            match value.as_str() {
                "rating" => self.tag_category = TagCategory::Rating,
                "warning" => self.tag_category = TagCategory::Warning,
                _ => {}
            }
        }
        // `LIBERTUM_IMPORT=consent|sources|pick|typed` opens the Characters tab with the Import
        // pop-up at that step (for screenshots; `pick` fills it with made-up names).
        if let Ok(step) = std::env::var("LIBERTUM_IMPORT")
            && self.doc.is_some()
        {
            self.state.inspector = Inspector::Notes;
            self.state.sidebar_visible = true;
            self.checklist.tab = NotesTab::Characters;
            let _ = self.update(Message::Import(ImportMsg::Open));
            if let Some(Modal::CharacterImport(state)) = &mut self.modal {
                state.fandoms = vec!["Harry Potter".to_owned()];
                state.stage = match step.as_str() {
                    "consent" => character_import::Stage::Consent,
                    "typed" => character_import::Stage::Offline,
                    "pick" => {
                        state.found = (1..=80)
                            .map(|i| libertum_wiki::Candidate {
                                name: format!("Example Person {i:02} (Harry Potter)"),
                                fandom: "Harry Potter".to_owned(),
                                site: "Fandom".to_owned(),
                                title: String::new(),
                                uses: 80 - i,
                            })
                            .collect();
                        state.report =
                            vec!["Harry Potter, Miraheze: no wiki by that name".to_owned()];
                        character_import::Stage::Pick
                    }
                    _ => character_import::Stage::Sources,
                };
            }
        }
        // `LIBERTUM_QR=<text>` opens the Insert QR code pop-up with that text; with
        // `LIBERTUM_QR_INSERT=1` the code is inserted at the caret instead. For screenshots.
        if let Ok(text) = std::env::var("LIBERTUM_QR")
            && self.doc.is_some()
        {
            let _ = self.update(Message::OpenQr);
            let _ = self.update(Message::QrText(text));
            if std::env::var("LIBERTUM_QR_INSERT").is_ok_and(|v| v != "0" && !v.is_empty()) {
                let _ = self.update(Message::QrSave);
            }
        }
        // `LIBERTUM_MUSIC=player|popup` inserts a player at the start of the document (or opens
        // the Insert music pop-up filled in), for screenshots.
        if let Ok(step) = std::env::var("LIBERTUM_MUSIC")
            && self.doc.is_some()
        {
            let _ = self.update(Message::MusicAdd);
            let _ = self.update(Message::MusicTitle("Harbour theme".into()));
            let _ = self.update(Message::MusicUrl(
                "https://example.org/audio/harbour.mp3".into(),
            ));
            let _ = self.update(Message::MusicCredit("Ana Reyes".into()));
            if step == "player" {
                let _ = self.update(Message::MusicSave);
            } else {
                let _ = self.update(Message::MusicPermission);
            }
        }
        // `LIBERTUM_PREEDIT=<text>` shows that text as an input-method composition at the
        // caret (for screenshots; a real composition comes from the platform's input method,
        // which this hook does not depend on).
        if let Ok(text) = std::env::var("LIBERTUM_PREEDIT")
            && !text.is_empty()
            && self.doc.is_some()
        {
            self.canvas_focused = true;
            self.preedit_hook = Some(text);
        }
        // `LIBERTUM_BETA=1|settings` opens the AO3 beta reader (and its settings) at start-up
        // (for screenshots).
        if let Ok(step) = std::env::var("LIBERTUM_BETA")
            && self.doc.is_some()
            && step != "0"
            && !step.is_empty()
        {
            tasks.push(self.beta_open());
            if step == "settings"
                && let Some(beta) = self.beta.as_mut()
            {
                beta.settings_open = true;
            }
        }
        // `LIBERTUM_SETTINGS=1` opens the Settings window at start-up (for screenshots).
        if std::env::var("LIBERTUM_SETTINGS").is_ok_and(|v| v != "0" && !v.is_empty()) {
            self.settings_open = true;
        }
        // `LIBERTUM_SCREENSHOT=<file.png>` saves a picture of the window and exits (see shot.rs).
        if let Some(task) = crate::shot::start() {
            tasks.push(task);
        }
        // `LIBERTUM_BENCHMARK=1` runs the benchmark at start-up, prints its report to the log
        // and exits; `=show` keeps the results window open instead (for screenshots).
        if bench_run::start_requested() {
            tasks.push(self.bench_start());
        }
        // `LIBERTUM_MCP_RUNNER=1` opens the MCP tool runner at start-up (for screenshots); it
        // still needs developer mode and MCP switched on in the settings.
        if std::env::var("LIBERTUM_MCP_RUNNER").is_ok_and(|v| v != "0" && !v.is_empty())
            && self.settings.mcp_active()
        {
            self.runner = Some(crate::mcp_runner::Runner::default());
            self.load_macros();
        }
        // `LIBERTUM_UPDATE=<version>` shows the update prompt at start-up (for screenshots).
        if let Ok(version) = std::env::var("LIBERTUM_UPDATE")
            && !version.is_empty()
        {
            self.modal = Some(Modal::UpdateAvailable {
                release: crate::update::Release {
                    version,
                    url: "https://github.com/wyn-cmd/libertum/releases/tag/v0.1.4".to_owned(),
                    assets: Vec::new(),
                },
                stage: UpdateStage::Ask,
            });
        }
        // `LIBERTUM_LIBRARY=<folder>` opens the Library window on that folder at start-up
        // (not saved as the setting unless another setting change writes the file), and
        // `LIBERTUM_HISTORY=<file>` opens that document's version history.
        if let Ok(folder) = std::env::var("LIBERTUM_LIBRARY")
            && !folder.is_empty()
        {
            self.settings.library_folder = Some(PathBuf::from(folder));
            self.show_library();
        }
        if let Ok(file) = std::env::var("LIBERTUM_HISTORY")
            && !file.is_empty()
        {
            self.show_history(PathBuf::from(file), false);
        }
        // `LIBERTUM_TEMPLATES=<folder>` uses that folder for added templates (for
        // screenshots and tests; nothing is written unless a template is added).
        if let Ok(folder) = std::env::var("LIBERTUM_TEMPLATES")
            && !folder.is_empty()
        {
            self.templates_dir = PathBuf::from(folder);
            self.reload_templates();
        }
    }

    /// Replaces the home screen with a new document built from `template`. The caret starts
    /// at the end of the document (the empty body paragraph), ready to type.
    fn create_document(&mut self, template: TemplateId) -> Task<Message> {
        self.persist_view();
        self.saved_view = None;
        self.reveal_caret_pending = false;
        let mut new = template.build_with(self.state.units, &self.settings.new_document);
        self.stamp_default_language(&mut new.document);
        let (doc, events) = DocView::open_with(new.document, new.options);
        self.show_new_document(doc, events, None)
    }

    /// Shows a document that was just made and has no file yet, with the caret at its end.
    fn show_new_document(
        &mut self,
        mut doc: DocView,
        events: UnboundedReceiver<DocEvent>,
        context: Option<FileContext>,
    ) -> Task<Message> {
        doc.move_caret(|ed| ed.move_doc_end(false));
        self.state.fonts = installed_fonts(&doc);
        self.state.word_count = doc.word_count();
        self.state.page_count = doc.page_total();
        self.state.current_page = 1;
        self.reset_focus();
        self.doc = Some(doc);
        self.file = None;
        self.file_context = context;
        self.set_checklist(libertum_model::Checklist::default());
        self.set_characters(libertum_model::Characters::default());
        self.set_audio(libertum_model::Soundtrack::default());
        self.dirty = false;
        self.autosave_pending = None;
        self.autosave_done = None;
        self.last_autosave_at = None;
        self.modal = None;
        self.after_save = None;
        self.scroll = (0.0, 0.0);
        self.canvas_focused = true;
        self.ime_preedit = None;
        self.refresh_document();
        self.refresh_view();
        self.refresh_format();
        Task::run(events, Message::Doc)
    }

    /// Creates a new unsaved document from one of the writer's added templates.
    fn create_user_template(&mut self, index: usize) -> Task<Message> {
        let Some(template) = self.user_templates.get(index).cloned() else {
            return Task::none();
        };
        let (context, document, warnings) = match FileContext::open(&template.path) {
            Ok(opened) => opened,
            Err(error) => {
                self.modal = Some(Modal::Error(format!("{} {error}", s::TEMPLATE_OPEN_FAILED)));
                return Task::none();
            }
        };
        for warning in warnings {
            tracing::info!(%warning, path = %template.path.display(), "template import warning");
        }
        let view = context.view();
        let mut document = document;
        self.stamp_default_language(&mut document);
        let (doc, events) = match template.format {
            TemplateFormat::Native if view.as_ref().is_some_and(|view| view.pageless) => {
                DocView::open_pageless(document)
            }
            _ => DocView::open(document),
        };
        // Keep the template's package so a save in the same format keeps the parts the
        // model does not hold (headers, unknown parts).
        self.show_new_document(doc, events, Some(context))
    }

    /// Copies a document into the template folder and returns its index.
    fn import_template(&mut self, source: &std::path::Path) -> Result<usize, String> {
        if TemplateFormat::from_path(source).is_none() {
            return Err(s::TEMPLATE_UNSUPPORTED.to_owned());
        }
        // A template that cannot be read would only fail when it is used; check it now.
        FileContext::open(source)?;
        let template = templates::add(&self.templates_dir, source)?;
        self.reload_templates();
        self.user_templates
            .iter()
            .position(|item| item.path == template.path)
            .ok_or_else(|| s::TEMPLATE_ADD_FAILED.to_owned())
    }

    fn reload_templates(&mut self) {
        self.user_templates = templates::load(&self.templates_dir);
        if self
            .home_user
            .is_some_and(|index| index >= self.user_templates.len())
        {
            self.home_user = None;
        }
    }

    /// Toolbar Table button and Insert > Table: a fresh 3x3 table, as wide as the section's
    /// text column.
    fn insert_table(&mut self) -> Task<Message> {
        let Some(doc) = self.doc.as_mut() else {
            return Task::none();
        };
        let content = text_width_pt(doc.document());
        let result = doc.edit(|ed| ed.insert_table(3, 3, content));
        self.finish_edit(result)
    }

    /// Insert > Text Box and Insert > Chapter Items: a box as wide as the text column, below
    /// the caret, with the caret in its body.
    fn insert_box(&mut self, kind: libertum_model::BoxKind) -> Task<Message> {
        let Some(doc) = self.doc.as_mut() else {
            return Task::none();
        };
        let content = text_width_pt(doc.document());
        let result = doc.edit(|ed| ed.insert_box(kind, content));
        self.finish_edit(result)
    }

    fn table_action(&mut self, action: TableAction) -> Task<Message> {
        if action == TableAction::InsertTable {
            return self.insert_table();
        }
        let Some(doc) = self.doc.as_mut() else {
            return Task::none();
        };
        let result = match action {
            TableAction::InsertTable => unreachable!(),
            TableAction::InsertRowAbove => doc.edit(|ed| ed.insert_row_above()),
            TableAction::InsertRowBelow => doc.edit(|ed| ed.insert_row_below()),
            TableAction::InsertColumnLeft => doc.edit(|ed| ed.insert_column_left()),
            TableAction::InsertColumnRight => doc.edit(|ed| ed.insert_column_right()),
            TableAction::DeleteRow => doc.edit(|ed| ed.delete_row()),
            TableAction::DeleteColumn => doc.edit(|ed| ed.delete_column()),
            TableAction::DeleteTable => doc.edit(|ed| ed.delete_table()),
            TableAction::MergeRight => doc.edit(|ed| ed.merge_cell_right()),
            TableAction::MergeBelow => doc.edit(|ed| ed.merge_cell_below()),
            TableAction::SplitCell => doc.edit(|ed| ed.split_cell()),
            TableAction::ColumnNarrower | TableAction::ColumnWider => {
                // A quarter of a centimetre (or a tenth of an inch) per press.
                let step = match self.state.units {
                    Units::Inches => 7.2,
                    Units::Centimetres => 72.0 / 2.54 * 0.25,
                };
                let direction = if action == TableAction::ColumnWider {
                    1.0
                } else {
                    -1.0
                };
                doc.edit(|ed| {
                    let width = ed.caret_column_width().unwrap_or(0.0);
                    ed.set_caret_column_width(width + direction * step)
                })
            }
            TableAction::EqualiseColumns => doc.edit(|ed| ed.equalise_table_columns()),
        };
        let task = self.finish_edit(result);
        self.refresh_format();
        task
    }

    /// Table menu: a built-in style for the caret's table, or none.
    fn set_table_style(&mut self, index: Option<usize>) -> Task<Message> {
        let Some(doc) = self.doc.as_mut() else {
            return Task::none();
        };
        let name = index.and_then(|index| {
            libertum_model::TableStyle::builtins()
                .into_iter()
                .nth(index)
                .map(|(style, _)| style.name)
        });
        if index.is_some() && name.is_none() {
            return Task::none();
        }
        let result = doc.edit(|ed| ed.set_table_style(name.as_deref()));
        let task = self.finish_edit(result);
        self.refresh_format();
        task
    }

    /// Switches the window between full screen and its normal size.
    fn toggle_full_screen(&mut self) -> Task<Message> {
        self.state.open_menu = None;
        self.state.fullscreen = !self.state.fullscreen;
        let mode = if self.state.fullscreen {
            window::Mode::Fullscreen
        } else {
            window::Mode::Windowed
        };
        window::oldest().and_then(move |id| window::set_mode(id, mode))
    }

    /// Renders the thumbnails in view that are missing or out of date. Only pages in the
    /// visible part of the column (plus one either side) are rendered, a few milliseconds
    /// each, and far-away ones are dropped so the cache stays small.
    fn refresh_thumbnails(&mut self) {
        if !self.state.thumbnails || self.state.pageless || self.state.focus {
            return;
        }
        let Some(doc) = self.doc.as_mut() else {
            return;
        };
        let total = doc.page_total();
        let height = if self.thumb_scroll.1 > 0.0 {
            self.thumb_scroll.1
        } else {
            self.viewport.map_or(800.0, |v| v.height)
        };
        let (first, last) = thumb_range(self.thumb_scroll.0, height, total);
        let width_px = (THUMB_W * self.scale_factor).round() as u32;
        // Skip re-rasterising an already-cached thumbnail mid-typing regardless of whether
        // spellcheck is enabled: `SpellTick` (when spellcheck is on) or `ThumbTick` (when off)
        // refreshes it once typing pauses.
        let defer_cached = Instant::now().saturating_duration_since(self.caret_activity)
            < Duration::from_millis(500);
        let mut deferred_any = false;
        for page in first..last {
            let Some(hash) = doc.page_content_hash(page) else {
                continue;
            };
            if let Some((cached, _)) = self.thumb_cache.get(&page) {
                if *cached == hash {
                    continue;
                }
                if defer_cached {
                    deferred_any = true;
                    continue;
                }
            }
            if let Some((w, h, pixels)) = doc.render_thumbnail(page, width_px) {
                let handle = iced::widget::image::Handle::from_rgba(w, h, pixels);
                self.thumb_cache.insert(page, (hash, handle));
            }
        }
        self.thumb_refresh_pending = deferred_any && !self.settings.spellcheck;
        if self.thumb_cache.len() > THUMB_CACHE_PAGES {
            let keep = first.saturating_sub(THUMB_CACHE_PAGES / 2)..last + THUMB_CACHE_PAGES / 2;
            self.thumb_cache
                .retain(|page, _| keep.contains(page) && *page < total);
        }
    }

    /// The page thumbnails column: only the rows in view are built, with spacers for the
    /// rest, so a thousand-page document costs the same as a short one.
    fn thumbnails_panel(&self, total: usize, t: Tokens) -> Element<'_, Message> {
        let height = if self.thumb_scroll.1 > 0.0 {
            self.thumb_scroll.1
        } else {
            self.viewport.map_or(800.0, |v| v.height)
        };
        let (first, last) = thumb_range(self.thumb_scroll.0, height, total);
        let current = self.state.current_page.saturating_sub(1);
        let mut list = column![space().height(Length::Fixed(first as f32 * THUMB_ROW_H))];
        for page in first..last {
            let picture: Element<'_, Message> = match self.thumb_cache.get(&page) {
                Some((_, handle)) => iced::widget::image(handle.clone())
                    .width(Length::Fixed(THUMB_W))
                    .height(Length::Fixed(THUMB_BOX_H))
                    .content_fit(iced::ContentFit::Contain)
                    .into(),
                // Not paginated or rendered yet: a blank page.
                None => container(space())
                    .width(Length::Fixed(THUMB_W))
                    .height(Length::Fixed(THUMB_BOX_H * 0.95))
                    .style(|_| container::background(iced::Color::WHITE))
                    .into(),
            };
            let selected = page == current;
            let frame = container(picture)
                .padding(2)
                .style(move |_| container::Style {
                    border: iced::Border {
                        color: if selected { t.accent } else { t.divider },
                        width: if selected { 2.0 } else { 1.0 },
                        radius: 3.0.into(),
                    },
                    ..container::Style::default()
                });
            let label = text((page + 1).to_string()).size(11).color(if selected {
                t.accent
            } else {
                t.text_secondary
            });
            // The page and its number sit in the middle of the row: the same space on the
            // left and the right, whatever the column's width.
            list = list.push(
                button(
                    container(column![frame, label].spacing(4).align_x(Center))
                        .center_x(Length::Fill),
                )
                .padding(0)
                .style(button::text)
                .on_press(Message::GoToPage(page))
                .height(Length::Fixed(THUMB_ROW_H))
                .width(Length::Fill),
            );
        }
        list = list.push(space().height(Length::Fixed(
            total.saturating_sub(last) as f32 * THUMB_ROW_H,
        )));
        let scroll = iced::widget::scrollable(list.align_x(Center).width(Length::Fill))
            .id(THUMB_LIST_ID)
            // A thin scrollbar floating over the right-hand padding, as in the inspector, so
            // it takes no width from the thumbnails and they stay centred.
            .direction(iced::widget::scrollable::Direction::Vertical(
                iced::widget::scrollable::Scrollbar::new()
                    .width(6)
                    .scroller_width(6)
                    .margin(2),
            ))
            .on_scroll(|viewport| {
                Message::ThumbScrolled(viewport.absolute_offset().y, viewport.bounds().height)
            })
            .height(Length::Fill);
        let edge = container(space().width(Length::Fixed(1.0)).height(Length::Fill))
            .style(move |_| container::background(t.chrome_border));
        container(row![
            container(scroll)
                .padding(Padding {
                    top: 12.0,
                    ..Padding::ZERO
                })
                .width(Length::Fixed(THUMB_PANEL_W - 1.0)),
            edge
        ])
        .height(Length::Fill)
        .style(move |_| container::background(t.inspector))
        .into()
    }

    /// Width of the text column of the page setup, points (new images are fitted to it).
    fn text_column_width(&self) -> f32 {
        let Some(doc) = self.doc.as_ref() else {
            return 451.0;
        };
        let setup = doc.document().page_setup();
        let (width, height) = setup.paper.points();
        let page_width = if setup.orientation == libertum_model::Orientation::Landscape {
            height
        } else {
            width
        };
        (page_width - setup.margins.left - setup.margins.right).max(72.0)
    }

    /// Toolbar Image button and Insert > Image: pick a file and place it at the caret.
    fn pick_image(&mut self) -> Task<Message> {
        if self.doc.is_none() {
            return Task::none();
        }
        let picked = rfd::FileDialog::new()
            .add_filter(s::FILE_FILTER_IMAGES, s::IMAGE_EXTENSIONS)
            .set_title(s::IMAGE_PICK_TITLE)
            .pick_file();
        match picked {
            Some(path) => self.insert_image_from(&path),
            None => Task::none(),
        }
    }

    /// Reads an image file and inserts it at the caret, fitted to the text column. PNG and
    /// JPEG are kept as they are; GIF and BMP are converted to PNG. A file that cannot be
    /// read or decoded shows the error prompt and changes nothing.
    fn insert_image_from(&mut self, path: &std::path::Path) -> Task<Message> {
        let media = std::fs::read(path)
            .map_err(|error| error.to_string())
            .and_then(|bytes| {
                libertum_formats_common::media::media_from_bytes(bytes)
                    .map_err(|error| error.to_string())
            });
        let media = match media {
            Ok(media) => media,
            Err(error) => {
                tracing::warn!(%error, path = %path.display(), "could not insert the image");
                self.modal = Some(Modal::Error(format!("{} {error}", s::IMAGE_FAILED)));
                return Task::none();
            }
        };
        let width = self.text_column_width();
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let Some(doc) = self.doc.as_mut() else {
            return Task::none();
        };
        let result = doc.edit(|ed| ed.insert_image(media, width, &name));
        let task = self.finish_edit(result);
        self.refresh_format();
        task
    }

    /// Page number of every paragraph that holds a bookmark, for cross-references. Read
    /// before an edit, because the layout cannot be asked while the editor is borrowed.
    fn bookmark_pages(&self) -> std::collections::HashMap<libertum_model::BlockId, u32> {
        let Some(doc) = self.doc.as_ref() else {
            return std::collections::HashMap::new();
        };
        doc.editor()
            .bookmarks()
            .into_iter()
            .filter_map(|(block, _, _)| doc.page_number_of_block(block).map(|page| (block, page)))
            .collect()
    }

    /// Brings every cross-reference up to date. Returns whether anything changed.
    fn refresh_cross_refs(&mut self) -> bool {
        let pages = self.bookmark_pages();
        let Some(doc) = self.doc.as_mut() else {
            return false;
        };
        let mut changed = false;
        let result = doc.edit(|ed| {
            let set = ed.refresh_cross_refs(&|block| pages.get(&block).copied())?;
            changed = !set.is_empty();
            Ok(set)
        });
        if let Err(error) = result {
            tracing::warn!(%error, "could not update the cross-references");
            return false;
        }
        if changed {
            self.dirty = true;
            self.after_edit();
        }
        changed
    }

    /// Toolbar Page Break, Insert > Page Break and Cmd/Ctrl+Enter.
    fn insert_page_break(&mut self) -> Task<Message> {
        let Some(doc) = self.doc.as_mut() else {
            return Task::none();
        };
        let result = doc.edit(|ed| ed.insert_page_break());
        self.finish_edit(result)
    }

    /// Toolbar Insert > Section Break: starts a new section at the caret, one undo step.
    fn insert_section_break(&mut self) -> Task<Message> {
        let Some(doc) = self.doc.as_mut() else {
            return Task::none();
        };
        let result = doc.edit(|ed| ed.insert_section_break());
        self.finish_edit(result)
    }

    /// Insert > Page Number: turns the document's page numbers on (keeping their place, or
    /// bottom centre when they never had one) or off. One undo step.
    fn toggle_page_numbers(&mut self) {
        let Some(doc) = self.doc.as_mut() else {
            return;
        };
        let numbering = doc.document().page_numbering();
        let result = doc.edit(|ed| {
            ed.set_page_numbering(PageNumbering {
                show: !numbering.show,
                ..numbering
            })
        });
        let _ = self.finish_edit(result);
        self.refresh_document();
        self.refresh_section();
    }

    /// Changes the whole-document page numbering as one undo step. The editor mirrors it into
    /// every section (the exporter's page-number setting), and `refresh_section` reads it back.
    fn apply_numbering(&mut self, change: impl FnOnce(&mut PageNumbering)) {
        let Some(doc) = self.doc.as_mut() else {
            return;
        };
        let mut numbering = doc.document().page_numbering();
        change(&mut numbering);
        let result = doc.edit(|ed| ed.set_page_numbering(numbering));
        let _ = self.finish_edit(result);
        self.refresh_document();
        self.refresh_section();
    }

    fn on_home_key(&mut self, key: &keyboard::Key) -> Task<Message> {
        use keyboard::key::Named;
        match key.as_ref() {
            keyboard::Key::Named(Named::Enter) => {
                if let Some(index) = self.home_user {
                    self.create_user_template(index)
                } else {
                    self.create_document(self.home_selection)
                }
            }
            keyboard::Key::Named(Named::ArrowLeft) => {
                self.home_user = None;
                self.home_selection = self.home_selection.step(-1);
                Task::none()
            }
            keyboard::Key::Named(Named::ArrowRight) => {
                self.home_user = None;
                self.home_selection = self.home_selection.step(1);
                Task::none()
            }
            _ => Task::none(),
        }
    }

    /// Asks the desktop for light or dark on its own thread (it may run `gsettings` or `busctl`).
    fn detect_fallback_theme() -> Task<Message> {
        let (tx, rx) = iced::futures::channel::oneshot::channel();
        let spawned = std::thread::Builder::new()
            .name("libertum-system-theme".into())
            .spawn(move || {
                let _ = tx.send(crate::sysmode::detect());
            });
        if spawned.is_err() {
            return Task::none();
        }
        Task::perform(
            async move { rx.await.ok().flatten() },
            Message::FallbackTheme,
        )
    }

    fn query_scale_factor() -> Task<Message> {
        window::oldest()
            .and_then(window::scale_factor)
            .map(Message::ScaleFactor)
    }

    // ------------------------------------------------------------ canvas geometry

    fn metrics(&self) -> std::sync::Arc<Metrics> {
        let (geometry, pages, geometries, used_heights) = if let Some(doc) = self.doc.as_ref() {
            let (geometries, used) = doc.page_views();
            (doc.geometry, doc.page_total(), geometries, used)
        } else {
            (
                PageGeometry::a4(),
                1,
                std::sync::Arc::<[PageGeometry]>::default(),
                std::sync::Arc::<[f32]>::default(),
            )
        };
        canvas::cached_metrics(
            &self.metrics_cache,
            &geometry,
            self.state.zoom,
            self.scale_factor,
            self.viewport.map_or(1000.0, |v| v.width),
            self.viewport.map_or(700.0, |v| v.height),
            pages,
            self.state.booklet,
            self.doc.as_ref().is_some_and(|doc| doc.pageless),
            &geometries,
            &used_heights,
        )
    }

    /// The pages on screen plus one either side: the part of a selection worth highlighting.
    fn pages_near_view(&self) -> std::ops::Range<usize> {
        if self.viewport.is_none() {
            return 0..4;
        }
        let vp = self.viewport_physical();
        let visible = self.metrics().visible_pages(self.scroll.1, vp.height);
        visible.start.saturating_sub(1)..visible.end + 1
    }

    /// Canvas size in physical pixels.
    fn viewport_physical(&self) -> Size {
        let v = self.viewport.unwrap_or(Size::new(1000.0, 700.0));
        Size::new(v.width * self.scale_factor, v.height * self.scale_factor)
    }

    fn clamp_scroll(&mut self) {
        let (mx, my) = self.metrics().max_scroll(self.viewport_physical());
        self.scroll = (self.scroll.0.clamp(0.0, mx), self.scroll.1.clamp(0.0, my));
    }

    /// Keeps the viewport middle on the same spot of the document when the page scale
    /// changes (zoom, fit-width resize, display scale change). `old` and `old_viewport` are
    /// the metrics and physical viewport from before the change.
    fn reanchor(&mut self, old: std::sync::Arc<Metrics>, old_viewport: Size) {
        let new = self.metrics();
        let viewport = self.viewport_physical();
        if (old.scale - new.scale).abs() < f32::EPSILON && (old.sf - new.sf).abs() < f32::EPSILON {
            return;
        }
        let anchor = old.anchor_of(self.scroll.1, old_viewport.height);
        let old_cx =
            (self.scroll.0 + old_viewport.width * 0.5) / old.content_width(old_viewport.width);
        self.scroll.1 = new.scroll_for_anchor(anchor, viewport.height);
        self.scroll.0 = old_cx * new.content_width(viewport.width) - viewport.width * 0.5;
    }

    /// The page indices of the headings a reader can jump to: the chapters (the levels the
    /// chapter setting names) and whatever a table of contents lists. Smaller headings that
    /// neither lists are left out. Uses cached heading ids when document outline/styles
    /// have not changed.
    fn chapter_page_indices(&mut self) -> Vec<usize> {
        let Some(doc) = self.doc.as_ref() else {
            return Vec::new();
        };
        let doc_id = doc.id();
        let outline_epoch = doc.document().outline_epoch();
        let style_epoch = doc.style_epoch();
        let levels = self.settings.chapter_headings;
        let cache_hit =
            self.chapter_ids_cache
                .as_ref()
                .is_some_and(|(id, oe, se, cached_levels, _)| {
                    *id == doc_id
                        && *oe == outline_epoch
                        && *se == style_epoch
                        && *cached_levels == levels
                });
        if !cache_hit {
            let mut ids = HashSet::new();
            for paragraph in doc.document().paragraphs() {
                if let Some(target) = paragraph.props.toc_target {
                    ids.insert(target.0);
                } else if paragraph
                    .props
                    .outline_level
                    .is_some_and(|level| levels.includes(level))
                {
                    ids.insert(paragraph.id.0);
                }
            }
            self.chapter_ids_cache = Some((doc_id, outline_epoch, style_epoch, levels, ids));
        }
        let ids = &self.chapter_ids_cache.as_ref().expect("populated above").4;
        let mut pages = doc.page_indices_of_blocks(ids);
        pages.sort_unstable();
        pages.dedup();
        pages
    }

    /// Tells the page cache which chapter pages to keep ready, nearest the reader first.
    /// Called once the view has been still, never per scroll frame: the headings are only
    /// listed again when the text or the pagination changed.
    fn is_large_doc(&self) -> bool {
        self.doc
            .as_ref()
            .is_some_and(|d| d.page_total() >= crate::docview::LARGE_DOC_PAGES)
    }

    fn update_pins(&mut self) {
        let Some(stamp) = self.pane_stamp() else {
            return;
        };
        let large_doc = self.is_large_doc();
        if large_doc
            && (self
                .doc
                .as_ref()
                .is_some_and(|doc| !doc.source.pages.is_complete())
                || self.caret_activity.elapsed() < Duration::from_secs(2))
        {
            return;
        }
        if self.chapter_pages.as_ref().is_none_or(|(s, _)| *s != stamp) {
            let pages = perf::timed("pins.chapter_pages", || self.chapter_page_indices());
            self.chapter_pages = Some((stamp, pages));
        }
        let Some((_, pages)) = &self.chapter_pages else {
            return;
        };
        let current = self.state.current_page.saturating_sub(1);
        let mut near = if self.state.focus {
            Vec::new()
        } else {
            pages.clone()
        };
        near.sort_by_key(|page| page.abs_diff(current));
        let cap = if large_doc && crate::power::on_battery() {
            crate::docview::LARGE_DOC_PIN_CHAPTERS
        } else {
            crate::docview::PIN_CHAPTERS
        };
        near.truncate(cap);
        if let Some(doc) = &self.doc {
            doc.source.set_chapter_pins(near);
        }
    }

    /// What the Headers, Notes and Bookmarks lists depend on: the document, its revision and
    /// how far it is paginated (the lists carry page numbers).
    fn pane_stamp(&self) -> Option<PaneStamp> {
        let doc = self.doc.as_ref()?;
        Some((
            doc.id(),
            doc.document().revision(),
            doc.page_total(),
            doc.source.pages.generation(),
            doc.source.pages.is_complete(),
        ))
    }

    /// Called after anything that can change what is visible: clamps the scroll offset,
    /// refreshes the status bar and asks the render worker for the visible pages plus one
    /// page either side (PLAN §4.4).
    /// Every heading in document order, for the Headers pane. Scanning is O(paragraphs), so
    /// it is only done while that pane is visible; page numbers come from the layout cache.
    pub fn headings(&self) -> Vec<HeadingEntry> {
        let Some(doc) = &self.doc else {
            return Vec::new();
        };
        let document = doc.editor().document();
        document
            .paragraphs()
            .filter_map(|paragraph| {
                let level = paragraph.props.outline_level?;
                let text = paragraph.text().trim();
                (!text.is_empty()).then(|| HeadingEntry {
                    block: paragraph.id,
                    level,
                    text: text.to_owned(),
                    page: doc.page_number_of_block(paragraph.id),
                })
            })
            .collect()
    }

    /// Every footnote and endnote in document order, for the Notes pane.
    /// Every plot point (checklist item), for choosing which ones a character is linked to.
    fn plot_point_choices(&self) -> Vec<(u64, String)> {
        self.checklist
            .list
            .items()
            .iter()
            .map(|item| (item.id, item.text.clone()))
            .collect()
    }

    /// The checklist changed: it needs saving with the document, and the order may differ.
    fn checklist_changed(&mut self) {
        self.dirty = true;
        self.rank_checklist();
    }

    /// The timeline part of the pop-up that is open, if it is one of the checklist's.
    fn placement_draft_mut(&mut self) -> Option<&mut checklist_popups::PlacementDraft> {
        match &mut self.modal {
            Some(Modal::ChecklistScope(draft)) => Some(&mut draft.placement),
            Some(Modal::ChecklistEdit(draft)) => Some(&mut draft.placement),
            _ => None,
        }
    }

    /// Opens the edit pop-up for a point. `place` turns "put on the timeline" on when the point
    /// is not on it yet.
    fn open_checklist_edit(&mut self, id: u64, place: bool) {
        let Some(item) = self.checklist.list.get(id) else {
            return;
        };
        let chapters = self
            .checklist_chapters()
            .map(|(chapters, _)| chapters)
            .unwrap_or_default();
        let placed = self.checklist.list.is_placed(id);
        let mut placement =
            checklist_popups::PlacementDraft::new(chapters, placed || place, placed);
        placement.time = item.time.clone();
        placement.chapter = item.chapter.as_ref().and_then(|label| {
            placement
                .chapters
                .iter()
                .position(|chapter| chapter == label)
                .or_else(|| {
                    placement
                        .chapters
                        .iter()
                        .position(|c| c.title == label.title)
                })
        });
        self.modal = Some(Modal::ChecklistEdit(checklist_popups::EditDraft {
            id,
            text: item.text.clone(),
            aliases: item.aliases.clone(),
            placement,
        }));
    }

    /// Applies what a pop-up chose about the timeline to a point.
    fn apply_placement(&mut self, id: u64, placement: &checklist_popups::PlacementDraft) {
        let list = &mut self.checklist.list;
        list.set_when(id, &placement.time, placement.chapter_ref());
        if placement.on {
            list.place(id, placement.spot);
        } else {
            list.unplace(id);
        }
    }

    /// Scrolls the timeline once the sidebar has been redrawn with it. A scroll asked for in the
    /// same step as the change would run against the sidebar as it was.
    fn scroll_timeline_later(&self) -> Task<Message> {
        if self.timeline_showing() {
            Task::done(Message::TimelineScroll)
        } else {
            Task::none()
        }
    }

    fn timeline_showing(&self) -> bool {
        self.checklist.tab == NotesTab::Checklist
            && self.checklist.order == libertum_model::ChecklistOrder::Timeline
            && self.state.inspector == Inspector::Notes
    }

    /// Scrolls the sidebar so the next point that has not happened is near the top, the ones
    /// before it still just above. The whole line stays scrollable. When every point has
    /// happened it goes to the end. Row heights are estimated from the text length, so the
    /// landing is close rather than exact.
    fn scroll_timeline(&self) -> Task<Message> {
        if !self.timeline_showing() {
            return Task::none();
        }
        let list = &self.checklist.list;
        let width = self.state.sidebar_width - 1.0 - 28.0 - 18.0 - 8.0;
        let per_line = (width / 6.2).floor().max(8.0) as usize;
        let next = list.next_on_timeline(&self.checklist.chapters);
        let mut above = TIMELINE_TOP;
        let mut any = false;
        let mut target = None;
        for item in list.timeline() {
            any = true;
            if Some(item.id) == next {
                target = Some(above);
                break;
            }
            let lines = item.text.chars().count().div_ceil(per_line).max(1) as f32;
            let meta = if item.time.is_empty() && item.chapter.is_none() {
                0.0
            } else {
                TIMELINE_META
            };
            above += meta + lines * TIMELINE_LINE + TIMELINE_GAP;
        }
        if !any {
            return Task::none();
        }
        match target {
            Some(y) => iced::widget::operation::scroll_to(
                inspector::SCROLL_ID,
                iced::widget::scrollable::AbsoluteOffset {
                    x: None,
                    y: Some((y - TIMELINE_PEEK).max(0.0)),
                },
            ),
            None => iced::widget::operation::snap_to(
                inspector::SCROLL_ID,
                iced::widget::scrollable::RelativeOffset {
                    x: None,
                    y: Some(1.0),
                },
            ),
        }
    }

    /// A character linked to a point lends it their name as a keyword, so the list is scored
    /// as a copy that carries those names; the writer's own list is not changed.
    fn rank_checklist(&mut self) {
        let scored = self.characters.list.lend_names(&self.checklist.list);
        let pane = &mut self.checklist;
        pane.rows = match &pane.chapter {
            Some(chapter) => libertum_model::rank(&scored, &pane.profile, chapter, pane.order),
            None => libertum_model::rank(
                &scored,
                &pane.profile,
                &libertum_model::ChapterRef::new(0, ""),
                pane.order,
            ),
        };
    }

    /// The position of the chapter the caret is in. Text before the first heading belongs to
    /// the first chapter.
    fn caret_chapter(doc: &DocView, chapters: &[libertum_export::Chapter]) -> usize {
        let caret_block = doc
            .document()
            .location_of(doc.editor().caret().block)
            .map_or(0, |location| location.block);
        chapters
            .iter()
            .rposition(|chapter| chapter.start <= caret_block)
            .unwrap_or(0)
    }

    /// Every chapter of the document and the position of the one the caret is in.
    fn checklist_chapters(&self) -> Option<(Vec<libertum_model::ChapterRef>, usize)> {
        let doc = self.doc.as_ref()?;
        let chapters = libertum_export::chapters(doc.document(), self.settings.chapter_headings);
        let current = Self::caret_chapter(doc, &chapters);
        let refs = chapters
            .iter()
            .enumerate()
            .map(|(index, chapter)| libertum_model::ChapterRef::new(index, chapter.title.clone()))
            .collect();
        Some((refs, current))
    }

    /// Scores the chapter the caret is in against every checklist point.
    ///
    /// This runs after every edit, caret move and scroll while the Story tab is showing, so it
    /// is built to cost almost nothing when nothing relevant changed:
    ///
    /// - If the document has not changed and the caret is still inside the chapter last scored
    ///   (a scroll, a click, an arrow key), it returns after a lookup and a comparison.
    /// - If the caret has gone to another chapter, the new chapter is counted at once.
    /// - While the writer types in the same chapter it rescores at most once per
    ///   [`CHECKLIST_QUIET`]: the scores stay as they were and one wake-up, scheduled for when
    ///   the quiet period is over, catches the last edit. Nothing is polled while idle.
    /// - A rescore only reads the paragraphs whose text changed
    ///   ([`ChapterProfile::sync`](libertum_model::ChapterProfile::sync)) and only re-ranks if
    ///   the word counts moved.
    ///
    /// `force` skips the shortcuts (the tab was just opened or the sidebar shown).
    fn refresh_checklist(&mut self, force: bool) {
        let shown = self.state.sidebar_visible
            && self.state.inspector == Inspector::Notes
            && self.checklist.tab == NotesTab::Checklist;
        let Some(doc) = self.doc.as_ref().filter(|_| shown) else {
            // Nothing to draw: no rescore is owed, and the timer can stop.
            self.checklist.waiting = false;
            return;
        };
        let document = doc.document();
        let revision = document.revision();
        let caret_block = document
            .location_of(doc.editor().caret().block)
            .map_or(0, |location| location.block);

        let checklist_quiet = if doc.page_total() >= crate::docview::LARGE_DOC_PAGES {
            CHECKLIST_QUIET_LARGE
        } else {
            CHECKLIST_QUIET
        };
        if !force && let Some((scored, start, end, _)) = self.checklist.stamp {
            let in_chapter = (start..end).contains(&caret_block);
            let pending = self.checklist.waiting && self.checklist.pending == Some(revision);
            if in_chapter && (scored == revision || pending) {
                if scored == revision {
                    self.checklist.waiting = false;
                }
                return;
            }
            let recent = self
                .checklist
                .last_profile
                .is_some_and(|at| Instant::now().saturating_duration_since(at) < checklist_quiet);
            if in_chapter && recent {
                // Typing in the same chapter within the quiet window: defer without scanning
                // every paragraph for chapter headings on each keystroke.
                self.checklist.waiting = true;
                self.checklist.pending = Some(revision);
                return;
            }
        }

        let chapters = libertum_export::chapters(document, self.settings.chapter_headings);
        let index = Self::caret_chapter(doc, &chapters);
        let Some(chapter) = chapters.get(index) else {
            return;
        };
        let stamp = (revision, chapter.start, chapter.end, index);
        let reference = libertum_model::ChapterRef::new(index, chapter.title.clone());
        let all: Vec<libertum_model::ChapterRef> = chapters
            .iter()
            .enumerate()
            .map(|(at, chapter)| libertum_model::ChapterRef::new(at, chapter.title.clone()))
            .collect();
        let pane = &mut self.checklist;
        let same_chapter = pane.chapter.as_ref() == Some(&reference)
            && pane
                .stamp
                .is_some_and(|(_, start, end, i)| (start, end, i) == (stamp.1, stamp.2, stamp.3));
        if !force && same_chapter && pane.stamp == Some(stamp) {
            pane.waiting = false;
            return;
        }
        let now = Instant::now();
        let recent = pane
            .last_profile
            .is_some_and(|at| now.saturating_duration_since(at) < checklist_quiet);
        if !force && same_chapter && recent {
            // Typing in the same chapter: leave the last scores up and rescore once quiet.
            pane.waiting = true;
            pane.pending = Some(revision);
            return;
        }
        if !same_chapter {
            pane.profile = libertum_model::ChapterProfile::default();
        }
        let paragraphs = document
            .body()
            .iter()
            .skip(chapter.start)
            .take(chapter.end.saturating_sub(chapter.start))
            .filter_map(|block| block.as_paragraph())
            .map(|paragraph| (paragraph.id.0, paragraph.text()));
        let changed = pane.profile.sync(paragraphs);
        pane.stamp = Some(stamp);
        pane.chapter = Some(reference);
        pane.chapters = all;
        pane.last_profile = Some(now);
        pane.waiting = false;
        pane.pending = None;
        if changed || !same_chapter || force {
            self.rank_checklist();
        }
    }

    /// The characters changed: they need saving with the document, and the points they are
    /// linked to are scored with their names.
    fn characters_changed(&mut self) {
        self.dirty = true;
        self.rank_checklist();
    }

    /// Replaces the music when a document is opened or closed. Whatever was playing stops with
    /// the old document, and the sound device is let go.
    fn set_audio(&mut self, list: libertum_model::Soundtrack) {
        self.music.player.stop();
        self.music.snap = libertum_audio::Snapshot::default();
        self.music.fetched.clear();
        self.music.loading = None;
        self.music.watch_until = None;
        self.music.list = list;
    }

    /// Replaces the saved characters when a document is opened or closed.
    fn set_characters(&mut self, list: libertum_model::Characters) {
        self.characters = CharactersPane {
            list,
            ..CharactersPane::default()
        };
        self.rank_checklist();
    }

    /// Replaces the checklist when a document is opened or closed.
    fn set_checklist(&mut self, list: libertum_model::Checklist) {
        let tab = self.checklist.tab;
        let order = self.checklist.order;
        self.checklist = ChecklistPane {
            list,
            tab,
            order,
            ..ChecklistPane::default()
        };
        self.rank_checklist();
    }

    pub fn notes(&self) -> Vec<NoteEntry> {
        let Some(doc) = &self.doc else {
            return Vec::new();
        };
        let mut footnotes = 0u32;
        let mut endnotes = 0u32;
        let mut out = Vec::new();
        for paragraph in doc.editor().document().paragraphs() {
            for (index, note) in paragraph.notes().iter().enumerate() {
                let number = match note.kind {
                    libertum_model::NoteKind::Footnote => {
                        footnotes += 1;
                        footnotes
                    }
                    libertum_model::NoteKind::Endnote => {
                        endnotes += 1;
                        endnotes
                    }
                };
                out.push(NoteEntry {
                    block: paragraph.id,
                    index,
                    offset: note.offset,
                    kind: note.kind,
                    number,
                    text: note.text.clone(),
                });
            }
        }
        out
    }

    /// Every bookmark in document order, for the Bookmarks pane.
    pub fn bookmarks(&self) -> Vec<BookmarkEntry> {
        let Some(doc) = &self.doc else {
            return Vec::new();
        };
        doc.editor()
            .bookmarks()
            .into_iter()
            .map(|(block, index, bookmark)| BookmarkEntry {
                block,
                index,
                offset: bookmark.offset,
                name: bookmark.name,
                page: doc.page_number_of_block(block),
            })
            .collect()
    }

    /// Words in the selection, `None` for a caret. Cached by document, selection and
    /// revision: the text is only copied and counted when one of them changes.
    fn selection_word_count(&mut self) -> Option<usize> {
        let doc = self.doc.as_ref()?;
        let (start, end) = doc.editor().ordered_selection()?;
        if start == end {
            return None;
        }
        let key = (doc.id(), start, end, doc.document().revision());
        if let Some((id, s, e, revision, words)) = self.selection_words_cache
            && (id, s, e, revision) == key
        {
            return Some(words);
        }
        let words = doc
            .editor()
            .selected_text()
            .map_or(0, |text| libertum_model::count_words(&text));
        self.selection_words_cache = Some((key.0, key.1, key.2, key.3, words));
        Some(words)
    }

    /// Feeds a frame drawn during a scroll to the page-sharpness governor, and applies and saves
    /// the tier it settles on. Frames from other animations, an unfocused window or a document
    /// still paginating (which competes for the CPU) are not samples.
    fn sample_quality(&mut self, now: Instant) {
        let scrolling = self.scroll_pending != (0.0, 0.0)
            || self.fling != (0.0, 0.0)
            || self.trackpad_active(now)
            || self.autoscroll.as_ref().is_some_and(AutoScroll::active);
        let ready = self
            .doc
            .as_ref()
            .is_some_and(|doc| doc.source.pages.is_complete());
        if !scrolling || !ready || !self.window_focused || self.state.sidebar_animating() {
            self.quality.pause();
            self.cap_sampler.pause();
            return;
        }
        if self.settings.frame_cap == FrameCap::Auto
            // Held to 60 on battery: nothing to learn, and Auto's step is kept for mains power.
            && !self.on_battery
            && let Some(rate) = self.cap_sampler.frame(now)
            && self
                .auto_cap
                .window(rate, iced_winit::frame_cap::display_fps())
        {
            self.apply_frame_cap();
            self.settings.auto_fps = Some(self.auto_cap.cap(iced_winit::frame_cap::display_fps()));
            self.save_settings();
            // The limit just changed: the sharpness sample in progress mixes two limits.
            self.quality.pause();
        }
        if self.settings.page_quality == PageQuality::Sharp {
            return;
        }
        let limit = self.frame_limit();
        let Some(update) = self.quality.frame(now, limit) else {
            return;
        };
        crate::quality::set_tier(update.tier);
        let saved = update.calibrated.then(|| update.tier.index());
        if saved != self.settings.render_tier {
            self.settings.render_tier = saved;
            self.save_settings();
        }
        self.refresh_view();
    }

    /// Gives the window its frame cap: the chosen one, or Auto's current step (capped at 60 fps
    /// on battery so 120/144 Hz laptops do not burn power on routine scrolling).
    fn apply_frame_cap(&self) {
        iced_winit::frame_cap::set_max_fps(self.effective_cap());
    }

    /// The frame cap in force, either a fixed setting as it is, or Auto's current step, which is held
    /// to 60 fps while running on battery.
    fn effective_cap(&self) -> Option<u32> {
        match self.settings.frame_cap {
            FrameCap::Auto => {
                let display = iced_winit::frame_cap::display_fps();
                Some(if self.on_battery {
                    crate::autocap::steps(display)[0]
                } else {
                    self.auto_cap.cap(display)
                })
            }
            cap => cap.max_fps(),
        }
    }

    /// The most frames per second the window can deliver now, when known: what the frame cap
    /// leaves of the display's refresh rate (see `quality::deliverable_fps`), or the refresh rate
    /// itself with no cap.
    fn frame_limit(&self) -> Option<f32> {
        let display = iced_winit::frame_cap::display_fps();
        match self.effective_cap() {
            Some(cap) => Some(crate::quality::deliverable_fps(cap, display)),
            None => display,
        }
    }

    fn refresh_view(&mut self) {
        if self.doc.is_none() {
            return;
        }
        perf::timed("refresh.reveal_caret", || self.reveal_restored_caret(false));
        if let Some(doc) = &self.doc {
            let caret = doc.editor().caret();
            self.corrections.open(doc.id());
            self.corrections.caret_at(caret.block, caret.offset);
        }
        self.state.selection_words =
            perf::timed("refresh.selection_words", || self.selection_word_count());
        perf::timed("refresh.thumbnails", || self.refresh_thumbnails());
        // The lists only change with the text or the pagination, never with a scroll.
        let stamp = self.pane_stamp();
        // Focus mode has no sidebar, so there is nothing to keep up to date; leaving it catches up.
        let sidebar_lists = !self.state.focus;
        perf::timed("refresh.panes", || {
            if !sidebar_lists {
                return;
            }
            if self.state.inspector == Inspector::Headers && self.pane_stamps[0] != stamp {
                self.headings = self.headings();
                self.pane_stamps[0] = stamp;
            }
            if self.state.inspector == Inspector::Notes {
                if self.pane_stamps[1] != stamp {
                    self.notes = self.notes();
                    self.pane_stamps[1] = stamp;
                }
                self.refresh_checklist(false);
            }
            if self.state.inspector == Inspector::Bookmarks && self.pane_stamps[2] != stamp {
                self.bookmarks = self.bookmarks();
                self.pane_stamps[2] = stamp;
            }
        });
        self.state.page_count = self.doc.as_ref().map_or(0, DocView::page_total);
        perf::timed("refresh.clamp_scroll", || self.clamp_scroll());
        let m = perf::timed("refresh.metrics", || self.metrics());
        let vp = self.viewport_physical();
        let current = perf::timed("refresh.current_page", || {
            m.current_page(self.scroll.1, vp.height, vp.width)
        });
        let prev_page = self.state.current_page;
        self.state.current_page = current + 1;
        // A scroll across pages moves what is near the view: recheck spellcheck once quiet,
        // without resetting the timer on every pixel of a scroll within the same page.
        if self.state.current_page != prev_page {
            let large_doc = self.is_large_doc();
            perf::timed("refresh.note_spell", || note_spell_edit_for(large_doc));
            // Refresh the audio snapshot when crossing pages while playing so a player
            // scrolling back into view immediately shows the current timestamp.
            if self.music.snap.playing {
                self.music.snap = self.music.player.snapshot();
            }
        }
        if self.viewport.is_none() {
            return;
        }
        let visible = perf::timed("refresh.visible", || {
            m.visible_pages(self.scroll.1, vp.height)
        });
        // Two pages either side, nearest first: the worker renders ahead of the viewport so a
        // page is already a bitmap when it scrolls in, and behind it so scrolling back is
        // instant. One either side was not enough to hide the raster time at speed.
        let first = visible.start.saturating_sub(2);
        let last = (visible.end + 2).min(m.pages);
        let mut wanted: Vec<usize> = (first..last).collect();
        wanted.sort_by_key(|&p| (p as isize - current as isize).unsigned_abs());
        if let Some(doc) = &self.doc {
            // Pages in view are always sharp; only the ring around them is rastered at the
            // governor's tier.
            perf::timed("refresh.request", || {
                doc.source.request_tiered(
                    &wanted,
                    m.scale,
                    visible.clone(),
                    if self.settings.page_quality == PageQuality::Sharp {
                        m.scale
                    } else {
                        crate::quality::raster_scale(m.scale)
                    },
                )
            });
        }
    }

    fn on_canvas_event(&mut self, event: CanvasEvent) -> Task<Message> {
        let sf = self.scale_factor;
        match event {
            CanvasEvent::Wheel { dx, dy, stepped } => {
                let now = Instant::now();
                self.with_motion(|motion, max| {
                    motion.wheel((dx * sf, dy * sf), stepped, now, max);
                });
                if !stepped && dx == 0.0 && dy == 0.0 {
                    return Task::none();
                }
            }
            // The canvas moved the page itself: `pull_scroll` has already taken it over, and
            // the refresh below asks for the pages now in view.
            CanvasEvent::Scrolled => {}
            CanvasEvent::ScrollTo { x, y } => {
                self.scroll_pending = (0.0, 0.0);
                self.trackpad_pending = (0.0, 0.0);
                self.fling = (0.0, 0.0);
                self.scroll.0 = x.unwrap_or(self.scroll.0);
                self.scroll.1 = y.unwrap_or(self.scroll.1);
            }
            CanvasEvent::Pointer {
                page,
                x_pt,
                y_pt,
                extend,
                clicks,
                command,
            } => {
                // In the AO3 reader, the "no provider" placeholder is a link to the setting that
                // fixes it: a plain click opens that setting.
                if clicks == 1
                    && !extend
                    && self.beta.is_some()
                    && self
                        .doc
                        .as_ref()
                        .and_then(|doc| doc.link_at_pointer(page, x_pt, y_pt))
                        .is_some_and(|link| link.url == crate::beta::QR_PROVIDER_LINK)
                {
                    if let Some(beta) = self.beta.as_mut() {
                        beta.settings_open = true;
                    }
                    return Task::none();
                }
                // Ctrl/Cmd+click on a link opens it; it does not move the caret.
                if clicks == 1
                    && command
                    && !extend
                    && let Some(link) = self
                        .doc
                        .as_ref()
                        .and_then(|doc| doc.link_at_pointer(page, x_pt, y_pt))
                    && (link.is_openable() || link.bookmark().is_some())
                {
                    return self.update(Message::OpenLinkAddress(link.url));
                }
                // A click on a player's button or bar plays, pauses or seeks; it does not move
                // the caret.
                if clicks == 1
                    && !extend
                    && let Some(spot) = self
                        .doc
                        .as_ref()
                        .and_then(|doc| doc.player_at(page, x_pt, y_pt))
                    && music_player::zone(x_pt - spot.x, y_pt - spot.y, spot.width, spot.height)
                        != music_player::Zone::Elsewhere
                {
                    return self.update(Message::PlayerClick {
                        url: spot.url,
                        title: spot.title,
                        x: x_pt - spot.x,
                        y: y_pt - spot.y,
                        width: spot.width,
                        height: spot.height,
                    });
                }
                let Some(doc) = self.doc.as_mut() else {
                    return Task::none();
                };
                self.canvas_focused = true;
                let moved = match clicks {
                    3 => doc.select_paragraph_from_pointer(page, x_pt, y_pt),
                    2 => doc.select_word_from_pointer(page, x_pt, y_pt),
                    _ => doc.set_caret_from_pointer(page, x_pt, y_pt, extend),
                };
                if moved {
                    self.ensure_caret_visible();
                    self.refresh_section_if_visible();
                }
            }
            CanvasEvent::ContextMenu {
                page,
                x_pt,
                y_pt,
                x,
                y,
            } => {
                let Some(doc) = self.doc.as_mut() else {
                    return Task::none();
                };
                self.canvas_focused = true;
                // A right-click on selected text keeps the selection, so the menu can act on
                // it; anywhere else it places the caret first, as a click would.
                if !doc.pointer_in_selection(page, x_pt, y_pt)
                    && doc.set_caret_from_pointer(page, x_pt, y_pt, false)
                {
                    self.ensure_caret_visible();
                    self.refresh_section_if_visible();
                }
                if self.beta.is_some() {
                    self.state.open_menu = None;
                    self.context_menu = Some(ContextMenuState {
                        x,
                        y,
                        target: crate::toolbar::ContextMenuTarget::Reader,
                        correction: None,
                    });
                    return Task::none();
                }
                self.refresh_format_now();
                // The picture under the pointer, not just the first one in the paragraph.
                let picture = self
                    .doc
                    .as_ref()
                    .and_then(|doc| doc.image_at(page, x_pt, y_pt));
                let target = if self.state.in_table {
                    crate::toolbar::ContextMenuTarget::Table {
                        merge_right: self.state.can_merge_right,
                        merge_below: self.state.can_merge_below,
                        split: self.state.can_split_cell,
                    }
                } else if let Some((block, index)) = picture {
                    crate::toolbar::ContextMenuTarget::Image { block, index }
                } else {
                    crate::toolbar::ContextMenuTarget::Text {
                        spelling: self.spelling_at(page, x_pt, y_pt),
                    }
                };
                self.state.open_menu = None;
                let correction = self
                    .doc
                    .as_ref()
                    .and_then(|doc| doc.hit_test(page, x_pt, y_pt))
                    .and_then(|(block, offset)| self.corrections.at(block, offset))
                    .cloned();
                self.context_menu = Some(ContextMenuState {
                    x,
                    y,
                    target,
                    correction,
                });
            }
            CanvasEvent::PointerDrag { page, x_pt, y_pt } => {
                self.canvas_focused = true;
                // Extend from the anchor set by the press; the drag never moves it.
                if let Some(doc) = self.doc.as_mut() {
                    doc.set_caret_from_pointer(page, x_pt, y_pt, true);
                }
                return Task::none();
            }
            CanvasEvent::Blur => {
                self.canvas_focused = false;
                self.ime_preedit = None;
                return Task::none();
            }
            CanvasEvent::Zoom {
                factor,
                page,
                x_pt,
                y_pt,
                cursor,
            } => {
                self.canvas_focused = true;
                self.state.zoom_edit = None;
                let current = f32::from(self.metrics().percent());
                let percent = (current * factor).round().clamp(1.0, 800.0) as u16;
                self.zoom_at(Zoom::Percent(percent), page, x_pt, y_pt, cursor);
                return Task::none();
            }
            CanvasEvent::Viewport(size) => {
                self.with_reanchor(|this| this.viewport = Some(size));
                return if self.scale_factor_known {
                    Task::none()
                } else {
                    Self::query_scale_factor()
                };
            }
        }
        self.refresh_view();
        Task::none()
    }

    // ------------------------------------------------------------ text editing

    fn on_keyboard(&mut self, event: keyboard::Event) -> Task<Message> {
        let keyboard::Event::KeyPressed {
            key,
            physical_key,
            text,
            modifiers,
            ..
        } = event
        else {
            return Task::none();
        };
        // Ctrl+C, V, Z and the others by position, so they work on a Cyrillic layout too.
        let key = shortcuts::latin_key(&key, &physical_key, modifiers);
        // An inspector field owns the keyboard while it is being edited.
        if self.state.editing.is_some() {
            return Task::none();
        }
        let Some(doc) = self.doc.as_mut() else {
            return self.on_home_key(&key);
        };
        let command = modifiers.command();
        let shift = modifiers.shift();
        // Text in an upright table cell is horizontal even on a vertical page.
        let vertical = doc.is_vertical() && !doc.caret_in_upright_cell();
        use keyboard::key::Named;

        // Ctrl+Backspace and Ctrl+Delete remove a word (Option on a Mac). Only while the page has
        // the keyboard, like the plain keys below.
        let by_word = if cfg!(target_os = "macos") {
            modifiers.alt() && !command
        } else {
            modifiers.control() && !modifiers.alt()
        };
        if by_word && self.canvas_focused {
            let result = match key.as_ref() {
                keyboard::Key::Named(Named::Backspace) => {
                    Some(doc.edit(|ed| ed.delete_word_backward()))
                }
                keyboard::Key::Named(Named::Delete) => {
                    Some(doc.edit(|ed| ed.delete_word_forward()))
                }
                _ => None,
            };
            if let Some(result) = result {
                return self.finish_edit(result);
            }
        }

        if command {
            if let keyboard::Key::Character(c) = key.as_ref() {
                if c.eq_ignore_ascii_case("z") {
                    return if shift { self.redo() } else { self.undo() };
                }
                if c.eq_ignore_ascii_case("y") {
                    return self.redo();
                }
                if c.eq_ignore_ascii_case("a") {
                    doc.select_all();
                    return self.after_move();
                }
                if c.eq_ignore_ascii_case("c") {
                    return self.copy();
                }
                if c.eq_ignore_ascii_case("x") {
                    return self.cut();
                }
                if c.eq_ignore_ascii_case("v") {
                    // Ctrl/Cmd+Shift+V pastes the text alone, without the copied formatting.
                    return if shift {
                        iced::clipboard::read().map(Message::PasteTextPlain)
                    } else {
                        iced::clipboard::read().map(Message::PasteText)
                    };
                }
                if c.eq_ignore_ascii_case("k") {
                    return self.update(Message::OpenLink);
                }
            }
            // In vertical text Up and Down run along the column, so Ctrl+Up and Ctrl+Down move
            // by word; Left and Right cross between columns and have no word step.
            if vertical {
                match key.as_ref() {
                    keyboard::Key::Named(Named::ArrowUp) => {
                        doc.move_caret(|ed| ed.move_word_left(shift));
                        return self.after_move();
                    }
                    keyboard::Key::Named(Named::ArrowDown) => {
                        doc.move_caret(|ed| ed.move_word_right(shift));
                        return self.after_move();
                    }
                    keyboard::Key::Named(Named::ArrowLeft | Named::ArrowRight) => {
                        return Task::none();
                    }
                    _ => {}
                }
            }
            match key.as_ref() {
                keyboard::Key::Named(Named::ArrowLeft) => {
                    doc.move_caret(|ed| ed.move_word_left(shift));
                    return self.after_move();
                }
                keyboard::Key::Named(Named::ArrowRight) => {
                    doc.move_caret(|ed| ed.move_word_right(shift));
                    return self.after_move();
                }
                keyboard::Key::Named(Named::Home) => {
                    doc.move_caret(|ed| ed.move_doc_start(shift));
                    return self.after_move();
                }
                keyboard::Key::Named(Named::End) => {
                    doc.move_caret(|ed| ed.move_doc_end(shift));
                    return self.after_move();
                }
                _ => return Task::none(),
            }
        }
        if modifiers.alt() || !self.canvas_focused {
            return Task::none();
        }

        // Vertical text reads down a column and the columns follow from the right, so the
        // arrows turn with it: Up and Down step along the column, Left goes to the next
        // column (the one on the left) and Right to the previous one.
        if vertical {
            match key.as_ref() {
                keyboard::Key::Named(Named::ArrowUp) => {
                    doc.move_caret(|ed| ed.move_left(shift));
                    return self.after_move();
                }
                keyboard::Key::Named(Named::ArrowDown) => {
                    doc.move_caret(|ed| ed.move_right(shift));
                    return self.after_move();
                }
                keyboard::Key::Named(Named::ArrowLeft) => {
                    doc.move_vertical(1, shift);
                    return self.after_move();
                }
                keyboard::Key::Named(Named::ArrowRight) => {
                    doc.move_vertical(-1, shift);
                    return self.after_move();
                }
                _ => {}
            }
        }

        match key.as_ref() {
            keyboard::Key::Named(Named::Backspace) => {
                let result = doc.edit(|ed| ed.delete_backward());
                self.finish_edit(result)
            }
            keyboard::Key::Named(Named::Delete) => {
                let result = doc.edit(|ed| ed.delete_forward());
                self.finish_edit(result)
            }
            keyboard::Key::Named(Named::Enter) => self.type_text("\n"),
            // Tab and Shift+Tab change a list item's level (at the start of an item, or with
            // list items selected), and with any text selected they indent or outdent the
            // selected paragraphs instead of replacing the selection (Word, Pages). With a
            // plain caret outside a list, Tab inserts a tab character and Shift+Tab does
            // nothing.
            keyboard::Key::Named(Named::Tab) => {
                if doc.editor().in_table() {
                    // Tab moves to the next cell; in the last cell it adds a row (Word).
                    let result = doc.edit(|ed| ed.tab_in_table(shift));
                    self.finish_edit(result)
                } else if doc.editor().has_selection() || doc.editor().tab_changes_list_level() {
                    let result = doc.edit(|ed| ed.indent(if shift { -1 } else { 1 }));
                    self.finish_edit(result)
                } else if shift {
                    Task::none()
                } else {
                    self.type_text("\t")
                }
            }
            keyboard::Key::Named(Named::ArrowLeft) => {
                doc.move_caret(|ed| ed.move_left(shift));
                self.after_move()
            }
            keyboard::Key::Named(Named::ArrowRight) => {
                doc.move_caret(|ed| ed.move_right(shift));
                self.after_move()
            }
            keyboard::Key::Named(Named::ArrowUp) => {
                doc.move_vertical(-1, shift);
                self.after_move()
            }
            keyboard::Key::Named(Named::ArrowDown) => {
                doc.move_vertical(1, shift);
                self.after_move()
            }
            keyboard::Key::Named(Named::Home) => {
                doc.move_caret(|ed| ed.move_line_start(shift));
                self.after_move()
            }
            keyboard::Key::Named(Named::End) => {
                doc.move_caret(|ed| ed.move_line_end(shift));
                self.after_move()
            }
            keyboard::Key::Named(Named::PageUp) => {
                doc.move_caret(|ed| ed.move_paragraph(-10, shift));
                self.after_move()
            }
            keyboard::Key::Named(Named::PageDown) => {
                doc.move_caret(|ed| ed.move_paragraph(10, shift));
                self.after_move()
            }
            _ => {
                let Some(text) = text else {
                    return Task::none();
                };
                if text.is_empty() || text.chars().all(char::is_control) {
                    return Task::none();
                }
                self.type_text(&text)
            }
        }
    }

    fn on_ime(&mut self, event: input_method::Event) -> Task<Message> {
        tracing::debug!(?event, focused = self.canvas_focused, "input method event");
        match event {
            input_method::Event::Commit(text) => {
                self.ime_preedit = None;
                if text.is_empty() || !self.canvas_focused {
                    return Task::none();
                }
                let text = text.replace("\r\n", "\n").replace('\r', "\n");
                self.type_text(&text)
            }
            input_method::Event::Preedit(text, _) => {
                self.ime_preedit = (!text.is_empty()).then_some(text);
                Task::none()
            }
            input_method::Event::Opened | input_method::Event::Closed => {
                self.ime_preedit = None;
                Task::none()
            }
        }
    }

    /// Inserts text the writer typed. When it ends a word that one of the `corrections` rules has
    /// something to say about, that word is corrected along with it.
    fn type_text(&mut self, text: &str) -> Task<Message> {
        let fix = self.correction_for(text);
        let Some(doc) = self.doc.as_mut() else {
            return Task::none();
        };
        let mut made = None;
        let result = doc.edit(|ed| {
            let mut change = ed.insert_text(text)?;
            if let Some((block, fix)) = fix {
                let original = ed
                    .document()
                    .paragraph(block)
                    .and_then(|p| p.text().get(fix.range.clone()))
                    .unwrap_or_default()
                    .to_owned();
                match ed.correct_word(block, fix.range.clone(), &fix.replacement) {
                    Ok(corrected) => {
                        change.merge(corrected);
                        made = Some((block, fix, original));
                    }
                    Err(error) => tracing::warn!(%error, "correction failed"),
                }
            }
            Ok(change)
        });
        if let Some((block, fix, original)) = made {
            self.corrections.open(doc.id());
            // Earlier corrections first: this one is noted with the text as it is now.
            self.corrections.follow(doc.document());
            self.corrections.note(doc.document(), block, fix, original);
        }
        self.finish_edit(result)
    }

    /// The correction for the word before the caret, if typing `text` finishes one.
    fn correction_for(&self, text: &str) -> Option<(BlockId, Fix)> {
        let mut chars = text.chars();
        let typed = chars.next().filter(|c| corrections::ends_word(*c))?;
        if chars.next().is_some() {
            return None;
        }
        let doc = self.doc.as_ref().filter(|doc| !doc.read_only)?;
        let editor = doc.editor();
        if editor.has_selection() {
            return None;
        }
        let caret = editor.caret();
        let paragraph = doc.document().paragraph(caret.block)?;
        let before = paragraph.text().get(..caret.offset)?;
        let place = corrections::Place {
            language: editor.language(),
            is_item: paragraph.props.list.is_some() || editor.in_table(),
        };
        let fix = corrections::check(before, typed, place, |kind| self.settings.corrects(kind))?;
        let is_refused =
            self.corrections
                .is_refused(caret.block, fix.range.start, &before[fix.range.clone()]);
        (!is_refused).then_some((caret.block, fix))
    }

    fn finish_edit(&mut self, result: Result<(), libertum_editor::EditorError>) -> Task<Message> {
        match result {
            // Compare mode is read-only: a blocked edit changed nothing.
            Ok(()) if self.doc.as_ref().is_some_and(|doc| doc.read_only) => {}
            Ok(()) => {
                self.dirty = true;
                self.after_edit();
            }
            Err(error) => tracing::warn!(%error, "edit failed"),
        }
        Task::none()
    }

    fn after_edit(&mut self) {
        let Some(doc) = &self.doc else {
            return;
        };
        // Check spelling as soon as typing pauses, and meanwhile drop underlines whose word
        // is no longer at their place: an edit moved or changed it.
        note_spell_edit_for(doc.page_total() >= crate::docview::LARGE_DOC_PAGES);
        let document = doc.document();
        let before = self.spell_errors.len();
        let typing = Self::typing_span(doc);
        self.spell_errors.retain(|error| {
            !Self::touches_caret(error, typing)
                && document
                    .paragraph(error.block)
                    .and_then(|p| p.text().get(error.start..error.end))
                    .is_some_and(|word| word == error.word)
        });
        if self.spell_errors.len() != before {
            self.spell_errors_epoch = self.spell_errors_epoch.wrapping_add(1);
        }
        self.corrections.follow(document);
        self.state.word_count = doc.word_count();
        self.state.page_count = doc.page_total();
        self.ime_preedit = None;
        self.ensure_caret_visible();
        self.refresh_view();
        self.refresh_document_if_visible();
    }

    fn after_move(&mut self) -> Task<Message> {
        self.ensure_caret_visible();
        self.refresh_view();
        self.refresh_section_if_visible();
        Task::none()
    }

    fn undo(&mut self) -> Task<Message> {
        let Some(doc) = self.doc.as_mut() else {
            return Task::none();
        };
        match doc.undo() {
            Ok(true) => {
                self.dirty = true;
                self.after_edit();
            }
            Ok(false) => {}
            Err(error) => tracing::warn!(%error, "undo failed"),
        }
        Task::none()
    }

    fn redo(&mut self) -> Task<Message> {
        let Some(doc) = self.doc.as_mut() else {
            return Task::none();
        };
        match doc.redo() {
            Ok(true) => {
                self.dirty = true;
                self.after_edit();
            }
            Ok(false) => {}
            Err(error) => tracing::warn!(%error, "redo failed"),
        }
        Task::none()
    }

    fn copy(&mut self) -> Task<Message> {
        let Some(doc) = self.doc.as_mut() else {
            return Task::none();
        };
        let clip = doc.copy_clip();
        match doc.copy() {
            Some(text) => {
                self.clip = clip;
                iced::clipboard::write::<Message>(text)
            }
            None => Task::none(),
        }
    }

    fn cut(&mut self) -> Task<Message> {
        let Some(doc) = self.doc.as_mut() else {
            return Task::none();
        };
        let clip = doc.copy_clip();
        match doc.cut() {
            Ok(Some(text)) => {
                self.clip = clip;
                self.dirty = true;
                self.after_edit();
                iced::clipboard::write::<Message>(text)
            }
            Ok(None) => Task::none(),
            Err(error) => {
                tracing::warn!(%error, "cut failed");
                Task::none()
            }
        }
    }

    /// Scrolls so the caret line is in view. Only the caret's own line is considered: a whole
    /// A4 page does not fit in the viewport at 100%, so fitting the page made every click and
    /// edit jump to the bottom of the page (and lose the reader's place).
    fn ensure_caret_visible(&mut self) {
        if self.viewport.is_none() {
            return;
        }
        let Some(caret) = self.doc.as_ref().and_then(DocView::caret_rect) else {
            return;
        };
        let m = self.metrics();
        let vp = self.viewport_physical();
        let page_top = m.page_top(caret.page);
        let top = page_top + caret.y * m.scale;
        let bottom = top + (caret.height.max(1.0)) * m.scale;
        self.reveal_vertical(top, bottom);
        // Booklet view puts a page left or right of the viewport centre.
        let left = m.page_left(caret.page, vp.width) + caret.x * m.scale;
        let right = left + (caret.width.max(0.75)) * m.scale;
        let visible_left = self.scroll.0 + m.pad;
        let visible_right = self.scroll.0 + vp.width - m.pad;
        if left < visible_left {
            self.scroll.0 = left - m.pad;
        } else if right > visible_right {
            self.scroll.0 = right - vp.width + m.pad;
        }
        self.clamp_scroll();
    }

    /// Physical pixels at the top and bottom of the canvas that floating chrome covers: the
    /// Find bar under the toolbar and the page and word count pill. Text scrolled into view
    /// must clear them. They are ignored when the window is too short to honour them.
    fn canvas_insets(&self) -> (f32, f32) {
        let top = if self.state.find.open {
            FIND_BAR_COVER
        } else {
            0.0
        } + if self.compare_on() {
            FIND_BAR_COVER
        } else {
            0.0
        };
        let bottom = if self.state.show_word_count {
            WORD_COUNT_PILL_COVER
        } else {
            0.0
        };
        let (top, bottom) = (top * self.scale_factor, bottom * self.scale_factor);
        if self.viewport_physical().height < (top + bottom) * 2.0 {
            return (0.0, 0.0);
        }
        (top, bottom)
    }

    /// Scrolls vertically so the span `top..bottom` (physical canvas pixels) is in the part
    /// of the viewport that nothing floats over. A span taller than that part shows its top.
    fn reveal_vertical(&mut self, top: f32, bottom: f32) {
        // Showing the caret wins over a wheel glide still in progress.
        self.scroll_pending = (0.0, 0.0);
        self.trackpad_pending = (0.0, 0.0);
        self.fling = (0.0, 0.0);
        let m = self.metrics();
        let vp = self.viewport_physical();
        let (inset_top, inset_bottom) = self.canvas_insets();
        let lead = m.pad + inset_top;
        let trail = m.pad + inset_bottom;
        let visible_top = self.scroll.1 + lead;
        let visible_bottom = self.scroll.1 + vp.height - trail;
        if top < visible_top || bottom - top > vp.height - lead - trail {
            self.scroll.1 = top - lead;
        } else if bottom > visible_bottom {
            self.scroll.1 = bottom - vp.height + trail;
        }
    }

    /// The selection's rectangles when the selection is exactly the match Find found last
    /// (so the highlight goes away as soon as the caret moves or the text changes).
    fn find_match_rects(&self) -> Vec<libertum_layout::SelectionRect> {
        let (Some(doc), Some(found)) = (self.doc.as_ref(), self.state.find.last.as_ref()) else {
            return Vec::new();
        };
        if !self.state.find.open {
            return Vec::new();
        }
        let matches = doc
            .editor()
            .ordered_selection()
            .is_some_and(|(start, end)| {
                start.block == found.block
                    && end.block == found.block
                    && start.offset == found.range.start
                    && end.offset == found.range.end
            });
        if matches {
            doc.selection_rects()
        } else {
            Vec::new()
        }
    }

    fn preedit_overlay(&self) -> Option<canvas::PreeditOverlay> {
        let text = self.ime_preedit.as_ref().or(self.preedit_hook.as_ref())?;
        let caret = self.doc.as_ref()?.caret_rect()?;
        Some(canvas::PreeditOverlay {
            page: caret.page,
            x_pt: caret.x,
            y_pt: caret.y,
            // A caret in vertical text is a bar across the column: its length is the text's size.
            height_pt: caret.height.max(caret.width),
            text: text.clone(),
        })
    }

    fn with_reanchor(&mut self, change: impl FnOnce(&mut Self)) {
        let old = self.metrics();
        let old_vp = self.viewport_physical();
        change(self);
        self.reanchor(old, old_vp);
        self.refresh_view();
    }

    fn set_zoom(&mut self, zoom: Zoom) {
        self.with_reanchor(|this| this.state.zoom = zoom);
    }

    /// Sets an exact zoom percentage, clamped to the supported 1 to 800%.
    fn set_zoom_percent(&mut self, percent: f32) {
        let percent = percent.round().clamp(1.0, 800.0) as u16;
        self.set_zoom(Zoom::Percent(percent));
    }

    /// Sets the zoom while keeping the page point under `cursor` (physical pixels) fixed, so
    /// Ctrl/Cmd + wheel and trackpad pinch zoom towards the pointer.
    fn zoom_at(&mut self, zoom: Zoom, page: usize, x_pt: f32, y_pt: f32, cursor: iced::Point) {
        self.state.zoom = zoom;
        let vp = self.viewport_physical();
        let m = self.metrics();
        let origin_x = m.page_left(page, vp.width);
        let origin_y = m.page_top(page);
        self.scroll = (
            origin_x + x_pt * m.scale - cursor.x,
            origin_y + y_pt * m.scale - cursor.y,
        );
        self.clamp_scroll();
        self.refresh_view();
    }

    fn set_scale_factor(&mut self, sf: f32) {
        if !(sf.is_finite() && sf > 0.0) {
            self.skip_this_update = true;
            return;
        }
        self.scale_factor_known = true;
        if (sf - self.scale_factor).abs() < f32::EPSILON {
            self.skip_this_update = true;
            return;
        }
        // The viewport is stored in logical pixels, so only the physical size changes.
        self.with_reanchor(|this| this.scale_factor = sf);
        tracing::info!(scale_factor = sf, "window scale factor");
    }

    fn on_doc_event(&mut self, event: DocEvent) -> Task<Message> {
        match event {
            DocEvent::Pagination { pages, complete } => {
                if complete {
                    // `{pages}` header fields and the total page count are final now.
                    if let Some(doc) = self.doc.as_mut() {
                        doc.pagination_finished();
                    }
                    tracing::info!(pages, "pagination complete; scroll extent is now exact");
                }
                self.refresh_view();
                self.reveal_restored_caret(complete);
            }
            DocEvent::PageReady => {} // the canvas draws from the shared cache
        }
        Task::none()
    }

    /// Checks the paragraphs near the viewport (plus the caret's) on a worker, now, even if
    /// nothing changed (the language or the setting changed).
    fn schedule_spell_check(&mut self) -> Task<Message> {
        self.spell_signature = None;
        self.check_spelling_if_changed()
    }

    /// Spelling is checked from a timer that fires once activity goes quiet, not on every
    /// keystroke, scroll or layout
    /// pass: each tick looks at the paragraphs near the viewport and starts a check only if
    /// their text, the language or the ignore lists changed since the last one.
    fn check_spelling_if_changed(&mut self) -> Task<Message> {
        if !self.settings.spellcheck {
            self.spell_generation = self.spell_generation.wrapping_add(1);
            self.spell_signature = None;
            self.clear_spell_errors();
            return Task::none();
        }
        let Some(doc) = self.doc.as_ref() else {
            self.spell_generation = self.spell_generation.wrapping_add(1);
            self.spell_signature = None;
            self.clear_spell_errors();
            return Task::none();
        };
        // A document in Chinese, Japanese or Korean has no dictionary: nothing to underline.
        let languages = self.spell_languages();
        if languages.is_empty() {
            self.spell_generation = self.spell_generation.wrapping_add(1);
            self.spell_signature = None;
            self.clear_spell_errors();
            return Task::none();
        };
        let pages = self.pages_near_view();
        // Cheap change detection: without a document edit, a page-setup change or a new
        // viewport range, the paragraphs near the view and the result are the same. The
        // old signature cloned and hashed every visible paragraph on every tick.
        let signature = {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            doc.document().revision().hash(&mut hasher);
            doc.source.pages.generation().hash(&mut hasher);
            doc.source.pages.known_pages().hash(&mut hasher);
            pages.start.hash(&mut hasher);
            pages.end.hash(&mut hasher);
            // The caret's place, not just its paragraph: moving off a word releases it
            // for checking.
            doc.editor().caret().hash(&mut hasher);
            languages.hash(&mut hasher);
            self.spell_personal.len().hash(&mut hasher);
            doc.document().ignored_words().len().hash(&mut hasher);
            hasher.finish()
        };
        if self.spell_signature == Some(signature) {
            return Task::none();
        }
        let targets = doc.visible_paragraphs(pages.clone());
        if targets.is_empty() {
            self.spell_generation = self.spell_generation.wrapping_add(1);
            self.spell_signature = None;
            self.clear_spell_errors();
            return Task::none();
        }
        self.spell_signature = Some(signature);
        self.spell_generation = self.spell_generation.wrapping_add(1);
        let generation = self.spell_generation;
        tracing::debug!(
            generation,
            paragraphs = targets.len(),
            pages = ?pages,
            "spell check started"
        );
        let personal = self.spell_personal.clone();
        let ignored: HashSet<String> = doc.document().ignored_words().iter().cloned().collect();
        let para_cache = std::sync::Arc::clone(&self.spell_para_cache);
        let cache_key = {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            languages.hash(&mut hasher);
            let mut p: Vec<&str> = personal.iter().map(String::as_str).collect();
            p.sort_unstable();
            p.hash(&mut hasher);
            let mut ig: Vec<&str> = ignored.iter().map(String::as_str).collect();
            ig.sort_unstable();
            ig.hash(&mut hasher);
            hasher.finish()
        };
        // Its own short-lived thread, not the shared task pool: a long autosave or export on
        // the pool must not hold the underlines back.
        let (tx, rx) = iced::futures::channel::oneshot::channel();
        let spawned = std::thread::Builder::new()
            .name("libertum-spell-check".into())
            .spawn(move || {
                crate::power::lower_current_thread(crate::power::Level::Background);
                use std::hash::{Hash, Hasher};
                let hash_text = |text: &str| {
                    let mut h = std::collections::hash_map::DefaultHasher::new();
                    text.hash(&mut h);
                    h.finish()
                };
                let mut misses: Vec<(BlockId, String)> = Vec::new();
                let mut hits: Vec<(BlockId, u64, Vec<spell::Span>)> = Vec::new();
                let mut hashes: Vec<(BlockId, u64)> = Vec::with_capacity(targets.len());
                {
                    let mut cache = para_cache.lock().unwrap_or_else(|e| e.into_inner());
                    if cache.key != cache_key {
                        cache.key = cache_key;
                        cache.entries.clear();
                    }
                    for (block, text) in targets {
                        let th = hash_text(&text);
                        hashes.push((block, th));
                        if let Some((cached_hash, spans)) = cache.entries.get(&block)
                            && *cached_hash == th
                        {
                            hits.push((block, th, spans.clone()));
                        } else {
                            misses.push((block, text));
                        }
                    }
                }
                let result = if misses.is_empty() {
                    Ok(Vec::new())
                } else {
                    spell::check_paragraphs_any(&misses, &languages, &personal, &ignored)
                };
                let final_result = result.map(|miss_spans| {
                    let mut by_block: std::collections::HashMap<BlockId, Vec<spell::Span>> =
                        misses.iter().map(|(b, _)| (*b, Vec::new())).collect();
                    let mut combined: Vec<spell::Span> =
                        hits.into_iter().flat_map(|(_, _, s)| s).collect();
                    for span in miss_spans {
                        if let Some(entry) = by_block.get_mut(&span.block) {
                            entry.push(span.clone());
                        }
                        combined.push(span);
                    }
                    let mut cache = para_cache.lock().unwrap_or_else(|e| e.into_inner());
                    if cache.key == cache_key {
                        if cache.entries.len() > 2_000 {
                            cache.entries.clear();
                        }
                        for (block, th) in hashes {
                            if let Some(spans) = by_block.remove(&block) {
                                cache.entries.insert(block, (th, spans));
                            }
                        }
                    }
                    combined
                });
                let _ = tx.send(final_result);
            });
        if let Err(error) = spawned {
            tracing::warn!(%error, "could not start the spell check");
            self.spell_signature = None;
            return Task::none();
        }
        Task::perform(
            async move {
                rx.await
                    .unwrap_or_else(|_| Err("the spell check stopped".to_owned()))
            },
            move |result| Message::SpellChecked { generation, result },
        )
    }

    /// The caret's place, when it is a plain caret (no selection): the word touching it is
    /// the one being typed.
    fn typing_span(doc: &DocView) -> Option<(BlockId, usize)> {
        let editor = doc.editor();
        if editor.has_selection() {
            return None;
        }
        let caret = editor.caret();
        Some((caret.block, caret.offset))
    }

    /// Whether a misspelling is in, or ends at, the caret: the writer is still typing it.
    fn touches_caret(error: &spell::Span, typing: Option<(BlockId, usize)>) -> bool {
        typing.is_some_and(|(block, offset)| {
            error.block == block && error.start <= offset && offset <= error.end
        })
    }

    fn clear_spell_errors(&mut self) {
        if !self.spell_errors.is_empty() {
            self.spell_errors.clear();
            self.spell_errors_epoch = self.spell_errors_epoch.wrapping_add(1);
        }
    }

    /// The underline rectangles for the current misspellings.
    fn spell_rects(&self) -> std::sync::Arc<[libertum_layout::SelectionRect]> {
        self.word_rects(
            &self.spell_rect_cache,
            self.spell_errors_epoch,
            self.spell_errors.iter().map(|e| (e.block, e.start..e.end)),
        )
    }

    /// The rectangles to underline for words corrected while typing.
    fn correction_rects(&self) -> std::sync::Arc<[libertum_layout::SelectionRect]> {
        self.word_rects(
            &self.correction_rect_cache,
            self.corrections.epoch(),
            self.corrections.marked().map(|c| (c.block, c.range())),
        )
    }

    /// The rectangles of `words`, cached until the words (their `epoch`) or the page layout
    /// change. Recomputing every line rectangle on every draw cost about 30 ms a frame in the
    /// 5,000-page demo, where much of the lorem ipsum is misspelt.
    fn word_rects(
        &self,
        cache: &std::sync::Mutex<Option<WordRectCache>>,
        epoch: u64,
        words: impl Iterator<Item = (BlockId, std::ops::Range<usize>)>,
    ) -> std::sync::Arc<[libertum_layout::SelectionRect]> {
        let mut words = words.peekable();
        let Some(doc) = self.doc.as_ref().filter(|_| words.peek().is_some()) else {
            return std::sync::Arc::from([]);
        };
        let doc_id = doc.id();
        let generation = doc.source.pages.generation();
        let mut cache = cache.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(c) = cache.as_ref()
            && c.doc_id == doc_id
            && c.generation == generation
            && c.epoch == epoch
        {
            return std::sync::Arc::clone(&c.flat);
        }
        let mut prev_map: std::collections::HashMap<(BlockId, usize, usize), WordRectEntry> = cache
            .take()
            .filter(|c| c.doc_id == doc_id)
            .map(|c| {
                c.entries
                    .into_iter()
                    .map(|e| ((e.block, e.start, e.end), e))
                    .collect()
            })
            .unwrap_or_default();
        let mut entries = Vec::with_capacity(words.size_hint().0);
        let mut flat = Vec::new();
        for (block, range) in words {
            let key = (block, range.start, range.end);
            let reused = prev_map.remove(&key).filter(|e| {
                !e.page_hashes.is_empty()
                    && e.page_hashes
                        .iter()
                        .all(|&(p, h)| doc.source.pages.hash(p) == Some(h))
            });
            let (page_hashes, rects) = if let Some(hit) = reused {
                (hit.page_hashes, hit.rects)
            } else {
                let rects = doc.range_rects(block, range.start, range.end);
                let mut page_hashes: Vec<(usize, u64)> = Vec::new();
                for r in &rects {
                    if !page_hashes.iter().any(|&(p, _)| p == r.page)
                        && let Some(h) = doc.source.pages.hash(r.page)
                    {
                        page_hashes.push((r.page, h));
                    }
                }
                (page_hashes, rects)
            };
            flat.extend_from_slice(&rects);
            entries.push(WordRectEntry {
                block,
                start: range.start,
                end: range.end,
                page_hashes,
                rects,
            });
        }
        let flat: std::sync::Arc<[libertum_layout::SelectionRect]> = std::sync::Arc::from(flat);
        *cache = Some(WordRectCache {
            doc_id,
            generation,
            epoch,
            entries,
            flat: std::sync::Arc::clone(&flat),
        });
        flat
    }

    /// The misspelt word under a page point, with suggestions, for the context menu.
    fn spelling_at(
        &self,
        page: usize,
        x_pt: f32,
        y_pt: f32,
    ) -> Option<crate::toolbar::SpellingMenu> {
        let languages = self.spell_languages();
        if languages.is_empty() {
            return None;
        }
        let doc = self.doc.as_ref()?;
        let (block, offset) = doc.hit_test(page, x_pt, y_pt)?;
        let text = doc.document().paragraph(block)?.text().to_owned();
        let (start, end, word) = spell::word_at(&text, offset)?;
        let ignored: HashSet<String> = doc.document().ignored_words().iter().cloned().collect();
        let errors = spell::check_any(&text, &languages, &self.spell_personal, &ignored).ok()?;
        let (start, end, word) = errors
            .into_iter()
            .find(|(s, e, w)| *s == start && *e == end && w == &word)?;
        let span = spell::Span {
            block,
            start,
            end,
            word,
        };
        if self
            .spell_ignored_once
            .contains(&(block, span.start, span.end, span.word.clone()))
        {
            return None;
        }
        let suggestions = spell::suggestions_any(&span.word, &languages);
        Some(crate::toolbar::SpellingMenu { span, suggestions })
    }

    // ------------------------------------------------------------ autoscroll

    fn autoscroll_frame(&mut self, now: Instant) -> Task<Message> {
        let ready = self.viewport.is_some()
            && self.scale_factor_known
            && self
                .doc
                .as_ref()
                .is_some_and(|d| d.source.pages.is_complete());
        let max_y = self.metrics().max_scroll(self.viewport_physical()).1;
        let sf = self.scale_factor;
        let Some(auto) = self.autoscroll.as_mut() else {
            return Task::none();
        };
        let speed = auto.speed;
        let phase = std::mem::replace(&mut auto.phase, AutoPhase::Done);
        let mut exit = false;
        let next = match phase {
            AutoPhase::Waiting { ready_since } => match (ready, ready_since) {
                (false, _) => AutoPhase::Waiting { ready_since: None },
                (true, None) => AutoPhase::Waiting {
                    ready_since: Some(now),
                },
                (true, Some(t)) if now.duration_since(t) >= AUTOSCROLL_SETTLE => {
                    tracing::info!(speed, max_y, "autoscroll started");
                    self.scroll = (0.0, 0.0);
                    AutoPhase::Running { last: now }
                }
                (true, Some(t)) => AutoPhase::Waiting {
                    ready_since: Some(t),
                },
            },
            AutoPhase::Running { last } => {
                let dt = now.duration_since(last).as_secs_f32();
                self.scroll.1 += speed * sf * dt;
                if self.scroll.1 >= max_y {
                    self.scroll.1 = max_y;
                    let (cached, bytes) =
                        self.doc.as_ref().map_or((0, 0), |d| d.source.cache_stats());
                    let pinned = self.doc.as_ref().map_or(0, |d| d.source.pinned_strips());
                    tracing::info!(
                        cached_pages = cached,
                        cached_mb = bytes / (1024 * 1024),
                        pinned_strips = pinned,
                        "autoscroll finished"
                    );
                    exit = true;
                    AutoPhase::Done
                } else {
                    AutoPhase::Running { last: now }
                }
            }
            AutoPhase::Done => AutoPhase::Done,
        };
        if let Some(auto) = self.autoscroll.as_mut() {
            auto.phase = next;
        }
        self.refresh_view();
        if exit { iced::exit() } else { Task::none() }
    }

    // ------------------------------------------------------------ files

    /// Asks for a document and opens it, prompting first when the open document has unsaved
    /// changes.
    fn choose_open_file(&mut self) -> Task<Message> {
        let Some(path) = rfd::FileDialog::new()
            .add_filter(
                s::FILE_FILTER_SUPPORTED,
                &[
                    s::EXT_NATIVE,
                    s::EXT_ODT,
                    s::EXT_DOCX,
                    s::EXT_MARKDOWN,
                    s::EXT_RTF,
                    s::EXT_HTML,
                    "htm",
                    s::EXT_EPUB,
                    s::EXT_DOC,
                ],
            )
            .add_filter(s::FILE_FILTER_NATIVE, &[s::EXT_NATIVE])
            .add_filter(s::FILE_FILTER_ODT, &[s::EXT_ODT])
            .add_filter(s::FILE_FILTER_DOCX, &[s::EXT_DOCX])
            .add_filter(s::FILE_FILTER_MARKDOWN, &[s::EXT_MARKDOWN])
            .add_filter(s::FILE_FILTER_RTF, &[s::EXT_RTF])
            .add_filter(s::FILE_FILTER_HTML, &[s::EXT_HTML, "htm"])
            .add_filter(s::FILE_FILTER_EPUB, &[s::EXT_EPUB])
            .add_filter(s::FILE_FILTER_DOC, &[s::EXT_DOC])
            .set_title(s::FILE_OPEN_TITLE)
            .pick_file()
        else {
            return Task::none();
        };
        if self.doc.is_some() && self.dirty {
            self.modal = Some(Modal::Unsaved {
                pending: Pending::Open(path),
            });
            return Task::none();
        }
        self.open_path(path)
    }

    /// Asks for the library folder and remembers it. False when the dialog was cancelled.
    fn pick_library_folder(&mut self) -> bool {
        let Some(folder) = rfd::FileDialog::new()
            .set_title(s::LIBRARY_CHOOSE)
            .pick_folder()
        else {
            return false;
        };
        self.settings.library_folder = Some(folder);
        self.save_settings();
        true
    }

    /// Lists the library folder (three folders deep) in the Library window.
    fn show_library(&mut self) {
        let entries = self
            .settings
            .library_folder
            .as_deref()
            .map(|folder| libertum_library::scan_library(folder, 3))
            .unwrap_or_default();
        self.modal = Some(Modal::Library { entries });
    }

    fn show_history(&mut self, path: PathBuf, from_library: bool) {
        let versions = libertum_library::versions(&path);
        self.modal = Some(Modal::History {
            path,
            versions,
            from_library,
        });
    }

    fn library_failed(&mut self, error: &std::io::Error) -> Task<Message> {
        tracing::warn!(%error, "a library action failed");
        self.modal = Some(Modal::Error(format!(
            "{} {error}",
            s::LIBRARY_ACTION_FAILED
        )));
        Task::none()
    }

    /// Opens a history version as a new, unsaved document: it has no file of its own, so Save
    /// asks where to put it and the history copy is never written to.
    fn open_version_copy(&mut self, version: PathBuf) -> Task<Message> {
        let task = self.open_path(version.clone());
        if self.file.as_ref() == Some(&version) {
            self.settings
                .recent_files
                .retain(|recent| recent != &version);
            self.save_settings();
            self.file = None;
            self.disk_stamp = None;
        }
        task
    }

    /// Import Chapter needs an open, editable document.
    fn import_blocked(&mut self) -> bool {
        match &self.doc {
            None => true,
            Some(doc) if doc.read_only => {
                self.modal = Some(Modal::Error(s::IMPORT_READ_ONLY.to_owned()));
                true
            }
            Some(_) => false,
        }
    }

    /// Reads any format Libertum opens and inserts its text after the caret. The open
    /// document's file is not touched until the writer saves.
    fn import_chapter_file(&mut self, path: &std::path::Path) -> Task<Message> {
        match FileContext::open(path) {
            Ok((_, document, warnings)) => {
                for warning in &warnings {
                    tracing::info!(%warning, path = %path.display(), "import warning");
                }
                self.import_chapter(&document)
            }
            Err(error) => {
                self.modal = Some(Modal::Error(format!(
                    "{} {error}",
                    s::IMPORT_CHAPTER_FAILED
                )));
                Task::none()
            }
        }
    }

    /// Inserts `document`'s body after the caret's block as one undoable edit.
    fn import_chapter(&mut self, document: &Document) -> Task<Message> {
        let Some(doc) = self.doc.as_mut() else {
            return Task::none();
        };
        let result = doc.edit(|ed| ed.insert_document(document));
        let task = self.finish_edit(result);
        self.refresh_format();
        task
    }

    /// Reads `path` and replaces the open document with it. Parsing runs on the UI thread;
    /// an ODT or DOCX opens in well under a second (the budget is in PLAN §2) and the dialog
    /// is already modal.
    fn open_path(&mut self, path: PathBuf) -> Task<Message> {
        self.persist_view();
        let (context, document, warnings) = match FileContext::open(&path) {
            Ok(opened) => opened,
            Err(error) => {
                tracing::warn!(%error, path = %path.display(), "could not open the document");
                self.modal = Some(Modal::Error(format!("{} {error}", s::OPEN_FAILED)));
                return Task::none();
            }
        };
        for warning in &warnings {
            tracing::info!(%warning, path = %path.display(), "import warning");
        }
        let toc_notice = warnings
            .iter()
            .any(|warning| warning == libertum_formats_common::toc::TOC_REBUILT_WARNING);
        let view = context.view();
        // An EPUB or an AO3 download is imported: it opens as a new, unsaved document, so the
        // original file is never rewritten in Libertum's own HTML.
        let imported =
            matches!(Format::for_path(&path), Format::Epub | Format::Doc) || context.is_ao3();
        let mut document = document;
        self.apply_remembered_language(&mut document, &path, context.format());
        let (mut doc, events) = match context.format() {
            Format::Markdown => DocView::open_markdown(document),
            // RTF carries a page size but its flow is best read as one continuous column.
            Format::Rtf => DocView::open_pageless(document),
            // HTML has no pages: it reads as one long column, like the browser shows it.
            Format::Html | Format::Epub => DocView::open_pageless(document),
            // A native document remembers whether it was read pageless.
            Format::Native if view.as_ref().is_some_and(|view| view.pageless) => {
                DocView::open_pageless(document)
            }
            Format::Native | Format::Odt | Format::Docx | Format::Doc => DocView::open(document),
        };
        // A table of contents another program wrote comes in as a placeholder; fill it from
        // the headings now, without an undo step, so it is right before the first edit.
        let _ = doc.edit(|ed| ed.refresh_table_of_contents());
        // A native file remembers where the writer was; anything else starts at the top.
        let restored = Self::restore_caret(&mut doc, view.as_ref());
        if !restored {
            doc.move_caret(|ed| ed.move_doc_start(false));
        }
        self.state.fonts = installed_fonts(&doc);
        self.state.word_count = doc.word_count();
        self.state.page_count = doc.page_total();
        self.state.current_page = 1;
        self.reset_focus();
        self.doc = Some(doc);
        self.reveal_caret_pending = restored;
        self.remember_recent(&path);
        self.disk_stamp = libertum_library::DiskStamp::of(&path).ok().flatten();
        let checklist = context.checklist(&path);
        let characters = context.characters(&path);
        let audio = context.audio(&path);
        self.saved_view = self.opened_view(view.as_ref());
        self.file = Some(path);
        self.file_context = Some(context);
        self.set_checklist(checklist);
        self.set_characters(characters);
        self.set_audio(audio);
        self.dirty = false;
        self.autosave_pending = None;
        self.autosave_done = None;
        self.last_autosave_at = None;
        self.modal = toc_notice.then(|| Modal::Notice {
            title: s::TOC_NOTICE_TITLE.to_owned(),
            detail: s::TOC_NOTICE_DETAIL.to_owned(),
        });
        self.after_save = None;
        if imported {
            self.file = None;
            self.disk_stamp = None;
            self.file_context = None;
            self.saved_view = None;
            self.set_checklist(libertum_model::Checklist::default());
            self.set_characters(libertum_model::Characters::default());
            self.set_audio(libertum_model::Soundtrack::default());
            self.modal = Some(Modal::Notice {
                title: s::IMPORTED_TITLE.to_owned(),
                detail: s::IMPORTED_DETAIL.to_owned(),
            });
        }
        self.scroll = (0.0, 0.0);
        self.canvas_focused = true;
        self.ime_preedit = None;
        if let Some(view) = &view {
            self.state.zoom = Zoom::Percent(view.zoom_percent.clamp(1, 800));
        }
        // The file may be in the other English: build that dictionary off the UI thread.
        for language in self.spell_languages() {
            spell::warm(language);
        }
        self.refresh_document();
        self.refresh_view();
        self.refresh_format();
        Task::run(events, Message::Doc)
    }

    // ------------------------------------------------------------ scrolling and going home

    /// Glides the view towards where the mouse wheel asked it to go: each frame covers a
    /// fixed fraction of what is left per unit of time, so the motion starts at once, eases
    /// out, and ends exactly on the requested distance whatever the frame rate.
    fn coast(&mut self, now: Instant) {
        self.with_motion(|motion, max| {
            motion.step(now, max);
        });
    }

    /// Whether the page is still moving, or a trackpad gesture is in progress.
    fn trackpad_active(&self, now: Instant) -> bool {
        self.motion().trackpad_active(now)
    }

    /// The scroll position and everything that is still carrying it on.
    fn motion(&self) -> Motion {
        Motion {
            scroll: self.scroll,
            pending: self.scroll_pending,
            fling: self.fling,
            gliding: self.fling_gliding,
            trackpad_at: self.trackpad_at,
            queued: self.trackpad_pending,
            last_frame: self.last_frame,
        }
    }

    fn set_motion(&mut self, motion: Motion) {
        self.scroll = motion.scroll;
        self.scroll_pending = motion.pending;
        self.fling = motion.fling;
        self.fling_gliding = motion.gliding;
        self.trackpad_at = motion.trackpad_at;
        self.trackpad_pending = motion.queued;
        self.last_frame = motion.last_frame;
    }

    /// Runs `change` on the scroll motion, with the furthest the document scrolls.
    fn with_motion(&mut self, change: impl FnOnce(&mut Motion, (f32, f32))) {
        let max = self.metrics().max_scroll(self.viewport_physical());
        let mut motion = self.motion();
        change(&mut motion, max);
        self.set_motion(motion);
    }

    #[cfg(test)]
    fn track_fling(&mut self, now: Instant, moved: (f32, f32)) {
        self.with_motion(|motion, _| motion.track_fling(now, moved));
    }

    #[cfg(test)]
    fn fling_step(&mut self, now: Instant, dt: f32) {
        self.with_motion(|motion, max| motion.fling_step(now, dt, max));
    }

    /// Takes over what the canvas scrolled by itself since the last message, and gives the
    /// frames it drew to the frame-rate samplers.
    fn pull_scroll(&mut self) {
        if let Some((motion, frames)) = self.live_scroll.take() {
            self.set_motion(motion);
            for frame in frames {
                self.sample_quality(frame);
            }
        }
    }

    /// Cmd/Ctrl+W or three Escapes: back to the home screen, asking about unsaved changes.
    fn request_home(&mut self) -> Task<Message> {
        if self.doc.is_none() {
            return Task::none();
        }
        if self.dirty {
            self.modal = Some(Modal::Unsaved {
                pending: Pending::Home,
            });
            return Task::none();
        }
        self.go_home();
        Task::none()
    }

    /// Closes the document and shows the home screen with its templates and recent files.
    fn go_home(&mut self) {
        self.persist_view();
        self.reset_focus();
        self.saved_view = None;
        self.reveal_caret_pending = false;
        self.doc = None;
        self.file = None;
        self.file_context = None;
        self.set_checklist(libertum_model::Checklist::default());
        self.set_characters(libertum_model::Characters::default());
        self.set_audio(libertum_model::Soundtrack::default());
        self.dirty = false;
        self.autosave_pending = None;
        self.autosave_done = None;
        self.last_autosave_at = None;
        self.modal = None;
        self.after_save = None;
        self.context_menu = None;
        self.state.find = crate::state::FindState::default();
        self.bookmark_draft = None;
        self.scroll = (0.0, 0.0);
        self.scroll_pending = (0.0, 0.0);
        self.trackpad_pending = (0.0, 0.0);
        self.fling = (0.0, 0.0);
        self.canvas_focused = false;
        self.ime_preedit = None;
        self.escape_presses = (0, Instant::now());
        recovery::clear(&self.recovery_dir);
        self.refresh_view();
    }

    /// Joins the chosen documents into a new, unsaved document, with its table of contents
    /// rebuilt from all the headings.
    fn stitch_now(&mut self) -> Task<Message> {
        let sources = std::mem::take(&mut self.stitch_sources);
        if sources.is_empty() {
            self.modal = Some(Modal::Stitch);
            return Task::none();
        }
        self.persist_view();
        self.saved_view = None;
        self.reveal_caret_pending = false;
        let documents = sources.into_iter().map(|source| source.document).collect();
        let stitched = match crate::stitch::stitch(documents) {
            Ok(document) => document,
            Err(error) => {
                self.modal = Some(Modal::Error(error.to_string()));
                return Task::none();
            }
        };
        let (mut doc, events) = DocView::open(stitched);
        let _ = doc.edit(|ed| ed.refresh_table_of_contents());
        doc.move_caret(|ed| ed.move_doc_start(false));
        self.state.fonts = installed_fonts(&doc);
        self.state.word_count = doc.word_count();
        self.state.page_count = doc.page_total();
        self.state.current_page = 1;
        self.reset_focus();
        self.doc = Some(doc);
        self.file = None;
        self.file_context = None;
        self.set_checklist(libertum_model::Checklist::default());
        self.set_characters(libertum_model::Characters::default());
        self.set_audio(libertum_model::Soundtrack::default());
        self.dirty = true;
        self.modal = None;
        self.scroll = (0.0, 0.0);
        self.canvas_focused = true;
        self.refresh_document();
        self.refresh_view();
        self.refresh_format();
        Task::run(events, Message::Doc)
    }

    // ------------------------------------------------------------ autosave and recovery

    /// The autosave period, or `None` when no timer is needed: autosave is off, there is no
    /// document, or there are no unsaved changes left to snapshot (clean document, or the
    /// current revision has already been snapshotted or is being written).
    fn autosave_interval(&self) -> Option<u64> {
        let mut seconds = u64::from(self.settings.autosave_secs);
        if seconds == 0 {
            return None;
        }
        let needs_snapshot = self.dirty
            && self.doc.as_ref().is_some_and(|doc| {
                let rev = doc.document().revision();
                self.autosave_done != Some(rev) && self.autosave_pending != Some(rev)
            });
        if !needs_snapshot {
            return None;
        }
        if self.is_large_doc() && crate::power::on_battery() {
            seconds = seconds.max(LARGE_DOC_BATTERY_AUTOSAVE_MIN_SECS);
        }
        Some(seconds)
    }

    /// Offers the snapshot of a window that crashed (or was killed), if one survived.
    ///
    /// It is offered on the home screen and over a document just opened from Explorer
    /// (still unedited), but never in place of another prompt, such as an error opening that
    /// file: it is offered again once that prompt is closed. Snapshots of windows that are
    /// still running are never offered (see `recovery`).
    fn check_recovery(&mut self) {
        if self.modal.is_some() || (self.doc.is_some() && self.dirty) {
            return;
        }
        if let Some((document, meta)) = recovery::load(&self.recovery_dir) {
            self.pending_recovery = Some((document, meta));
            self.modal = Some(Modal::Recovery);
        }
    }

    /// Puts the recovered document back, still marked as unsaved, pointing at its old file.
    fn restore_recovery(&mut self) -> Task<Message> {
        let Some((document, meta)) = self.pending_recovery.take() else {
            return Task::none();
        };
        // The recovered text lives on in this window (and in its own snapshot from now on).
        recovery::remove(&self.recovery_dir, &meta);
        let (mut doc, events) = DocView::open(document);
        doc.move_caret(|ed| ed.move_doc_start(false));
        self.state.fonts = installed_fonts(&doc);
        self.state.word_count = doc.word_count();
        self.state.page_count = doc.page_total();
        self.state.current_page = 1;
        self.reset_focus();
        self.doc = Some(doc);
        self.file_context = meta
            .path
            .as_deref()
            .and_then(|path| FileContext::open(path).ok())
            .map(|(context, _, _)| context);
        // The snapshot holds the text only: the checklist comes back as it was last saved.
        let checklist = match (&self.file_context, &meta.path) {
            (Some(context), Some(path)) => context.checklist(path),
            _ => libertum_model::Checklist::default(),
        };
        let characters = match (&self.file_context, &meta.path) {
            (Some(context), Some(path)) => context.characters(path),
            _ => libertum_model::Characters::default(),
        };
        let audio = match (&self.file_context, &meta.path) {
            (Some(context), Some(path)) => context.audio(path),
            _ => libertum_model::Soundtrack::default(),
        };
        self.file = meta.path;
        self.saved_view = None;
        self.reveal_caret_pending = false;
        self.set_checklist(checklist);
        self.set_characters(characters);
        self.set_audio(audio);
        self.dirty = true;
        self.modal = None;
        self.after_save = None;
        self.scroll = (0.0, 0.0);
        self.canvas_focused = true;
        self.ime_preedit = None;
        self.refresh_document();
        self.refresh_view();
        self.refresh_format();
        Task::run(events, Message::Doc)
    }

    fn discard_recovery(&mut self) {
        if let Some((_, meta)) = self.pending_recovery.take() {
            recovery::remove(&self.recovery_dir, &meta);
        }
        self.modal = None;
    }

    // ------------------------------------------------------------ find and replace

    /// Cmd/Ctrl+F: opens the bar, seeded with a one-line selection the way Word does.
    /// Opens the Find bar with the keyboard in its query field, so the search can be typed
    /// straight away, and searches at once when a selection seeded the query.
    fn open_find(&mut self) -> Task<Message> {
        self.state.open_menu = None;
        self.state.find.open = true;
        self.state.find.notice = None;
        self.state.find.last = None;
        self.state.find.count = None;
        if let Some(doc) = self.doc.as_ref()
            && let Some(text) = doc.editor().copy()
            && !text.is_empty()
            && !text.contains('\n')
            && text.len() <= 120
        {
            self.state.find.query = text;
        }
        self.canvas_focused = false;
        let search = self.find_as_typed();
        Task::batch([search, iced::widget::operation::focus(FIND_FIELD_ID)])
    }

    fn close_find(&mut self) {
        self.state.find.open = false;
        self.state.find.last = None;
        self.state.find.count = None;
        self.state.find.notice = None;
        self.canvas_focused = self.doc.is_some();
    }

    fn find_options(&self) -> libertum_editor::SearchOptions {
        libertum_editor::SearchOptions {
            match_case: self.state.find.match_case,
            whole_word: self.state.find.whole_word,
        }
    }

    /// Finds the next (or previous) match and selects it, so the canvas shows it without a
    /// second highlight system.
    fn find_step(&mut self, forward: bool) -> Task<Message> {
        let Some(doc) = self.doc.as_ref() else {
            return Task::none();
        };
        // From the far edge of the current match onwards: "next" moves on, "previous" goes
        // back.
        let from = match doc.editor().ordered_selection() {
            Some((start, end)) => {
                if forward {
                    end
                } else {
                    start
                }
            }
            None => doc.editor().caret(),
        };
        self.find_from(from, forward)
    }

    /// Search as the query is typed (after a pause): from the start of the selection, so a match that still
    /// fits the longer query stays where it is instead of jumping to the next one.
    fn find_as_typed(&mut self) -> Task<Message> {
        self.state.find.last = None;
        self.state.find.count = None;
        self.state.find.notice = None;
        if self.state.find.query.is_empty() {
            return Task::none();
        }
        let Some(doc) = self.doc.as_ref() else {
            return Task::none();
        };
        let from = doc
            .editor()
            .ordered_selection()
            .map_or_else(|| doc.editor().caret(), |(start, _)| start);
        self.find_from(from, true)
    }

    /// Finds the first match from `from` in the given direction, selects it and scrolls the
    /// whole of it clear of the Find bar and the word-count pill.
    fn find_from(&mut self, from: libertum_editor::DocPosition, forward: bool) -> Task<Message> {
        let query = self.state.find.query.clone();
        let options = self.find_options();
        let Some(doc) = self.doc.as_mut() else {
            return Task::none();
        };
        match doc.editor().find(&query, options, from, forward) {
            Some(found) => {
                let start = libertum_editor::DocPosition {
                    block: found.block,
                    offset: found.range.start,
                };
                let end = libertum_editor::DocPosition {
                    block: found.block,
                    offset: found.range.end,
                };
                // How many there are and which one this is: "3 of 17".
                let (total, position) = doc.editor().match_position(&query, options, Some(&found));
                self.state.find.count = Some((position, total));
                self.state.find.last = Some(found);
                self.state.find.notice = None;
                doc.move_caret(|ed| ed.set_selection(start, end));
                self.ensure_caret_visible();
                // The caret is the match's end; bring its start into view as well.
                let rects = self
                    .doc
                    .as_ref()
                    .map(DocView::selection_rects)
                    .unwrap_or_default();
                if self.viewport.is_some() && !rects.is_empty() {
                    let m = self.metrics();
                    let top = rects
                        .iter()
                        .map(|r| m.page_top(r.page) + r.y * m.scale)
                        .fold(f32::MAX, f32::min);
                    let bottom = rects
                        .iter()
                        .map(|r| m.page_top(r.page) + (r.y + r.height) * m.scale)
                        .fold(f32::MIN, f32::max);
                    self.reveal_vertical(top, bottom);
                    self.clamp_scroll();
                }
                self.refresh_view();
            }
            None => {
                self.state.find.last = None;
                self.state.find.count = None;
                self.state.find.notice = Some(if query.is_empty() {
                    s::FIND_PLACEHOLDER.to_owned()
                } else {
                    s::FIND_NO_MATCHES.to_owned()
                });
            }
        }
        Task::none()
    }

    /// Replace acts on the match found last, then moves to the next one.
    fn replace_current(&mut self) -> Task<Message> {
        let Some(found) = self.state.find.last.clone() else {
            return self.find_step(true);
        };
        let replacement = self.state.find.replace.clone();
        let Some(doc) = self.doc.as_mut() else {
            return Task::none();
        };
        let result = doc.edit(|ed| ed.replace_match(&found, &replacement));
        let task = self.finish_edit(result);
        self.state.find.last = None;
        self.state.find.count = None;
        self.refresh_format();
        Task::batch([task, self.find_step(true)])
    }

    /// Replaces every match in the document in one undo step and says how many.
    fn replace_everything(&mut self) -> Task<Message> {
        let query = self.state.find.query.clone();
        let replacement = self.state.find.replace.clone();
        let options = self.find_options();
        let Some(doc) = self.doc.as_mut() else {
            return Task::none();
        };
        let mut replaced = 0usize;
        let result = doc.edit(|ed| {
            let (change, count) = ed.replace_all(&query, &replacement, options)?;
            replaced = count;
            Ok(change)
        });
        let task = self.finish_edit(result);
        self.state.find.last = None;
        self.state.find.count = None;
        self.state.find.notice = Some(if replaced == 0 {
            s::FIND_NO_MATCHES.to_owned()
        } else {
            s::find_replaced(replaced)
        });
        self.refresh_format();
        task
    }

    /// Writes a copy of the document in another format. The open file is never changed:
    /// Export is a copy, and the dialog names it separately from the document's own file.
    fn export_document(&mut self, format: ExportFormat) -> Task<Message> {
        let Some(doc) = self.doc.as_ref() else {
            return Task::none();
        };
        let stem = self
            .file
            .as_ref()
            .and_then(|path| path.file_stem())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| s::UNTITLED.to_owned());
        let suggested = format!("{stem}.{}", format.extension());
        let path = rfd::FileDialog::new()
            .add_filter(format.filter(), &[format.extension()])
            .set_title(s::EXPORT_SAVE_TITLE)
            .set_file_name(suggested)
            .save_file();
        let Some(path) = path.map(|path| ensure_export_extension(path, format)) else {
            return Task::none();
        };
        let document = doc.document().clone();
        let levels = self.settings.chapter_headings;
        Task::perform(
            async move { write_export(format, document, levels, stem, path) },
            Message::Exported,
        )
    }

    /// Saves to the current file, asking for one when there is none (or always, with
    /// `save_as`). The package is written on a background task.
    fn save_document(&mut self, save_as: bool) -> Task<Message> {
        if self.doc.is_none() {
            return Task::none();
        }
        // Ctrl/Cmd+S on an unchanged document would deep-clone it and rewrite the same
        // bytes for nothing. A pending close/open still runs.
        if !save_as && !self.dirty && self.file.is_some() && self.after_save.is_none() {
            return Task::none();
        }
        // Cross-references show their targets as they are now (PLAN §6.6: updated before
        // save).
        self.refresh_cross_refs();
        let current = self
            .file
            .as_deref()
            .map(Format::for_path)
            .or_else(|| self.file_context.as_ref().map(FileContext::format))
            .unwrap_or_else(|| Format::from_settings(&self.settings));
        let mut path = if save_as { None } else { self.file.clone() };
        if path.is_none() {
            // The name without its extension: the dialog adds the extension of the file type
            // chosen in its list, so picking another type really changes the format.
            let suggested = self
                .file
                .as_ref()
                .and_then(|path| path.file_stem())
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| s::UNTITLED.to_owned());
            let mut dialog = rfd::FileDialog::new();
            for (label, extension) in save_filters(current) {
                dialog = dialog.add_filter(label, &[extension]);
            }
            path = dialog
                .set_title(s::FILE_SAVE_TITLE)
                .set_file_name(suggested)
                .save_file();
        }
        let Some(path) = path.map(|path| ensure_extension(path, current)) else {
            // The dialog was cancelled: forget a pending close/open that waited for a save.
            self.after_save = None;
            return Task::none();
        };
        // Markdown cannot hold most formatting: say what would go before writing.
        if Format::for_path(&path) == Format::Markdown {
            let losses: Vec<String> = self
                .doc
                .as_ref()
                .map(|doc| libertum_markdown::loss_report(doc.document()))
                .unwrap_or_default()
                .iter()
                .map(ToString::to_string)
                .collect();
            if !losses.is_empty() {
                self.modal = Some(Modal::MarkdownLoss {
                    path,
                    losses,
                    title: s::MARKDOWN_LOSS_TITLE,
                });
                return Task::none();
            }
        }
        // HTML keeps the text and its formatting, not the page furniture: say what would go.
        if Format::for_path(&path) == Format::Html {
            let flavour = match &self.file_context {
                Some(FileContext::Html(html)) => html.flavour(),
                _ => HtmlFlavour::Full,
            };
            let losses: Vec<String> = self
                .doc
                .as_ref()
                .map(|doc| libertum_html::loss_report(doc.document(), flavour))
                .unwrap_or_default()
                .iter()
                .map(|loss| loss.kind.label().to_owned())
                .collect();
            if !losses.is_empty() {
                self.modal = Some(Modal::MarkdownLoss {
                    path,
                    losses,
                    title: s::HTML_LOSS_TITLE,
                });
                return Task::none();
            }
        }
        self.write_document(path)
    }

    /// Writes the document to `path`, unless the file on disk has changed since it was opened or
    /// last saved here (another device, a sync service): then the user chooses first.
    fn write_document(&mut self, path: PathBuf) -> Task<Message> {
        let changed = self.file.as_ref() == Some(&path)
            && self
                .disk_stamp
                .is_some_and(|stamp| stamp.is_stale(&path).unwrap_or(false));
        if changed {
            self.modal = Some(Modal::ChangedOnDisk { path });
            return Task::none();
        }
        self.write_document_forced(path)
    }

    /// The page each heading the table of contents lists is on, as the layout has it now.
    /// Headings past where pagination has reached have no number yet and are left out; the
    /// writer then saves those entries without one.
    fn toc_pages(&self) -> HashMap<libertum_model::BlockId, u32> {
        let Some(doc) = self.doc.as_ref() else {
            return HashMap::new();
        };
        doc.document()
            .paragraphs()
            .filter_map(|paragraph| paragraph.props.toc_target)
            .filter(|target| target.0 != 0)
            .filter_map(|target| Some((target, doc.page_number_of_block(target)?)))
            .collect()
    }

    /// Writes the document to `path` on a background task, in the format its extension names.
    fn write_document_forced(&mut self, path: PathBuf) -> Task<Message> {
        // An "updated date and time" field shows this save, and the save time itself is part
        // of what a native document keeps.
        let now = now_seconds();
        let mut date_fields_changed = false;
        if let Some(doc) = self.doc.as_mut() {
            let result = doc.edit(|ed| {
                ed.mark_saved_at(now);
                let set = ed.refresh_date_fields(now)?;
                date_fields_changed = !set.dirty.is_empty();
                Ok(set)
            });
            if let Err(error) = result {
                tracing::warn!(%error, "could not update the date and time fields");
            }
        }
        if date_fields_changed {
            self.dirty = true;
            self.after_edit();
        }
        let Some(doc) = self.doc.as_ref() else {
            return Task::none();
        };
        // Clone now: the write runs after this message, on a task.
        let document = doc.document().clone();
        let target = Format::for_path(&path);
        let mut writer = match &self.file_context {
            Some(context) if context.format() == target => context.clone(),
            _ => FileContext::new(target, Document::new()),
        };
        writer.set_document(document);
        writer.set_toc_pages(self.toc_pages());
        let checklist = self.checklist.list.clone();
        writer.set_checklist(checklist.clone());
        let characters = self.characters.list.clone();
        writer.set_characters(characters.clone());
        // A player that was deleted takes its audio out of the file with it.
        let mut audio = self.music.list.clone();
        if !audio.is_empty() {
            audio.retain_urls(&self.player_urls());
        }
        writer.set_audio(audio.clone());
        // A native save also records how the document was being read.
        writer.set_view(ViewState {
            pageless: self.state.pageless,
            zoom_percent: self.metrics().percent(),
            caret: self.current_caret(),
        });
        Task::perform(
            async move {
                let result = writer.save(&path);
                if result.is_ok() && target != Format::Native {
                    write_checklist_sidecar(&path, &checklist);
                    write_characters_sidecar(&path, &characters);
                    write_audio_sidecar(&path, &audio);
                }
                (path, result)
            },
            |(path, result)| Message::Saved { path, result },
        )
    }

    fn on_saved(&mut self, path: PathBuf, result: Result<(), String>) -> Task<Message> {
        match result {
            Ok(()) => {
                let format = Format::for_path(&path);
                let same_format = self
                    .file_context
                    .as_ref()
                    .is_some_and(|context| context.format() == format);
                if !same_format {
                    // A new document, or a Save As into the other format: from here on the
                    // document keeps a package of its own for future saves.
                    let document = self
                        .doc
                        .as_ref()
                        .map(|doc| doc.document().clone())
                        .unwrap_or_default();
                    self.file_context = Some(FileContext::new(format, document));
                }
                self.remember_recent(&path);
                self.remember_language_for_path(&path);
                self.disk_stamp = libertum_library::DiskStamp::of(&path).ok().flatten();
                // The view a native save recorded is the one being used now.
                self.saved_view = (format == Format::Native).then(|| self.current_view());
                self.file = Some(path);
                self.dirty = false;
                self.autosave_pending = None;
                self.autosave_done = None;
                self.last_autosave_at = None;
                self.modal = None;
                // The document is safe on disk, so the snapshot is no longer needed.
                recovery::clear(&self.recovery_dir);
                match self.after_save.take() {
                    Some(pending) => self.perform(pending),
                    None => Task::none(),
                }
            }
            Err(error) => {
                tracing::warn!(%error, "could not save the document");
                self.after_save = None;
                self.modal = Some(Modal::Error(format!("{} {error}", s::SAVE_FAILED)));
                Task::none()
            }
        }
    }

    fn on_close_request(&mut self) -> Task<Message> {
        if self.doc.is_some() && self.dirty {
            self.modal = Some(Modal::Unsaved {
                pending: Pending::Close,
            });
            return Task::none();
        }
        recovery::clear(&self.recovery_dir);
        self.exit_app()
    }

    /// The view the open document is being read in, as a native file records it. A fit-to-width
    /// or fit-to-page zoom follows the window, so it keeps the zoom the file already has instead
    /// of counting every window size as a change.
    fn current_view(&self) -> ViewState {
        let zoom_percent = match (self.state.zoom, &self.saved_view) {
            (Zoom::Percent(percent), _) => percent,
            (_, Some(saved)) => saved.zoom_percent,
            _ => self.metrics().percent(),
        };
        ViewState {
            pageless: self.state.pageless,
            zoom_percent,
            caret: self.current_caret(),
        }
    }

    /// The view a native file was opened with, as the baseline for noticing a change. A file with
    /// no caret recorded (or an unusable one) opens at the start, and that counts as where the
    /// file says it is, so opening and closing an old file does not rewrite it.
    fn opened_view(&self, view: Option<&ViewState>) -> Option<ViewState> {
        view.map(|view| ViewState {
            caret: self.current_caret(),
            ..view.clone()
        })
    }

    /// Where the caret is, as a native file records it.
    fn current_caret(&self) -> Option<Caret> {
        let caret = self.doc.as_ref()?.editor().caret();
        Some(Caret {
            block: caret.block.0,
            offset: caret.offset,
        })
    }

    /// Puts the caret where a native file says it was, if that place is still in the document.
    /// Returns whether it did.
    fn restore_caret(doc: &mut DocView, view: Option<&ViewState>) -> bool {
        let Some(caret) = view.and_then(|view| view.caret) else {
            return false;
        };
        let block = BlockId(caret.block);
        let valid = doc
            .document()
            .paragraph(block)
            .is_some_and(|paragraph| paragraph.text().is_char_boundary(caret.offset));
        if valid {
            doc.move_caret(|ed| {
                ed.set_caret(
                    libertum_editor::DocPosition {
                        block,
                        offset: caret.offset,
                    },
                    false,
                );
            });
        }
        valid
    }

    /// Scrolls to the caret restored on opening, once the layout has reached it: pagination runs
    /// in the background, so a caret far into a long document has no place on screen at first.
    /// `complete` means pagination is over, so a caret still without one never will have.
    fn reveal_restored_caret(&mut self, complete: bool) {
        if !self.reveal_caret_pending || self.viewport.is_none() {
            return;
        }
        let Some(caret) = self.doc.as_ref().and_then(DocView::caret_rect) else {
            if complete {
                self.reveal_caret_pending = false;
            }
            return;
        };
        self.reveal_caret_pending = false;
        // A caret restored from the last session sits about a third of the way down the window
        // rather than at its bottom edge, so there is text above to read back into.
        let m = self.metrics();
        let vp = self.viewport_physical();
        let top = m.page_top(caret.page) + caret.y * m.scale;
        self.scroll.1 = (top - vp.height * 0.33).max(0.0);
        self.clamp_scroll();
        self.ensure_caret_visible();
    }

    /// Called before the document goes away (closing, the home screen, opening or creating
    /// another). Switching to or from pageless, or zooming, is not an edit and never asks to
    /// save, so without this a `.lbtd` would only remember how it was read if something else had
    /// also been saved. When nothing else is unsaved, the file's view is rewritten from the file
    /// itself, so its content, version history and save time are untouched. It is skipped if the
    /// file changed on disk since it was opened, or if there are unsaved edits (a save writes
    /// the view too, and Don't Save means Don't Save).
    fn persist_view(&mut self) {
        if self.doc.is_none() || self.dirty {
            return;
        }
        let Some(path) = self.file.clone() else {
            return;
        };
        if Format::for_path(&path) != Format::Native {
            return;
        }
        let view = self.current_view();
        if self.saved_view.as_ref() == Some(&view) {
            return;
        }
        if self
            .disk_stamp
            .is_some_and(|stamp| stamp.is_stale(&path).unwrap_or(true))
        {
            return;
        }
        let result = Native::open(&path)
            .map_err(|error| error.to_string())
            .and_then(|mut native| {
                native.set_view(view.clone());
                libertum_library::save_atomic(&path, |temporary| {
                    native.save(temporary).map_err(|error| error.to_string())
                })
                .map_err(|error| match error {
                    libertum_library::SaveError::Write(message) => message,
                    libertum_library::SaveError::Permissions(error) => error.to_string(),
                    libertum_library::SaveError::Replace(error) => error.to_string(),
                })
            });
        match result {
            Ok(()) => {
                self.disk_stamp = libertum_library::DiskStamp::of(&path).ok().flatten();
                self.saved_view = Some(view);
            }
            Err(error) => {
                tracing::warn!(%error, path = %path.display(), "could not keep the document's view");
            }
        }
    }

    /// Quits, first starting the staged update (if any) so it takes over as Libertum goes.
    fn exit_app(&mut self) -> Task<Message> {
        // The sound stops and the device closes before the window does.
        self.music.player.shutdown();
        self.persist_view();
        if let Some(staged) = self.staged_update.take() {
            staged.apply();
        }
        iced::exit()
    }

    fn on_modal_choice(&mut self, choice: ModalChoice) -> Task<Message> {
        let task = self.on_modal_choice_inner(choice);
        // A prompt that was waiting behind this one (an MCP edit) can show now.
        Task::batch([task, self.process_mcp_approvals()])
    }

    fn on_modal_choice_inner(&mut self, choice: ModalChoice) -> Task<Message> {
        let Some(modal) = self.modal.take() else {
            return Task::none();
        };
        match (modal, choice) {
            // Escape or a click outside the prompt refuses just this edit.
            (Modal::McpApproval { .. }, _) => {
                if let Some(pending) = self.mcp_approvals.pop_front() {
                    pending.respond(Err(libertum_mcp::HostError::Denied));
                }
                Task::none()
            }
            (Modal::Unsaved { pending }, ModalChoice::Save) => {
                self.after_save = Some(pending);
                self.save_document(false)
            }
            (Modal::Unsaved { pending }, ModalChoice::Discard) => self.perform(pending),
            (Modal::Unsaved { .. }, ModalChoice::Cancel | ModalChoice::Restore) => Task::none(),
            (Modal::Error(_), _) => {
                // An error while adding files to a stitch (one file would not open) goes
                // back to the stitch list, which still holds the files that did open.
                if !self.stitch_sources.is_empty() {
                    self.modal = Some(Modal::Stitch);
                } else {
                    // A crash snapshot waiting behind the error is offered now.
                    self.check_recovery();
                }
                Task::none()
            }
            (Modal::Notice { .. }, _) => {
                // A crash snapshot waiting behind the notice is offered now.
                self.check_recovery();
                Task::none()
            }
            (Modal::Stitch, _) => Task::none(),
            (Modal::Library { .. } | Modal::History { .. }, _) => Task::none(),
            // The AO3 chapter window has its own Close button; it is not a choice.
            (Modal::Ao3Chapter { .. }, _) => Task::none(),
            (Modal::DateTime { .. }, _) => Task::none(),
            (
                Modal::ChecklistScope(_)
                | Modal::ChecklistEdit(_)
                | Modal::CharacterEdit(_)
                | Modal::MusicEdit(_)
                | Modal::QrEdit(_)
                | Modal::CharacterImport(_),
                _,
            ) => Task::none(),
            (Modal::LinkedMedia { .. }, _) => Task::none(),
            (Modal::Link { .. }, _) => Task::none(),
            // The update prompt has its own buttons; an Escape or backdrop click dismisses it.
            (Modal::UpdateAvailable { .. }, _) => Task::none(),
            (Modal::Recovery, ModalChoice::Restore) => self.restore_recovery(),
            (Modal::Recovery, _) => {
                self.discard_recovery();
                Task::none()
            }
            (Modal::ChangedOnDisk { path }, ModalChoice::Save) => self.write_document_forced(path),
            (Modal::ChangedOnDisk { .. }, ModalChoice::Discard) => self.save_document(true),
            (Modal::ChangedOnDisk { .. }, _) => {
                self.after_save = None;
                Task::none()
            }
            (Modal::MarkdownLoss { path, .. }, ModalChoice::Save) => self.write_document(path),
            (Modal::MarkdownLoss { .. }, _) => {
                // Not saved: a close or open that waited for this save is dropped too.
                self.after_save = None;
                Task::none()
            }
        }
    }

    fn perform(&mut self, pending: Pending) -> Task<Message> {
        match pending {
            Pending::Close => {
                recovery::clear(&self.recovery_dir);
                self.exit_app()
            }
            Pending::Home => {
                self.go_home();
                Task::none()
            }
            Pending::Open(path) => self.open_path(path),
        }
    }

    pub fn title(&self) -> String {
        if self.doc.is_none() {
            return s::APP_NAME.to_owned();
        }
        // An unsaved document is named after the Settings default format.
        let name = self
            .file
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned());
        match name {
            Some(name) => format!("{name} - {}", if self.dirty { s::EDITED } else { s::SAVED }),
            None => s::window_title(
                s::UNTITLED,
                Format::from_settings(&self.settings).extension(),
                self.dirty,
            ),
        }
    }

    fn scheme(&self) -> Scheme {
        let system_dark = match self.system_mode {
            theme::Mode::Dark => Some(true),
            theme::Mode::Light => Some(false),
            theme::Mode::None => self.fallback_dark,
        };
        Scheme::resolve(self.theme_preference, system_dark)
    }

    /// Shows the logo that goes with the theme: white on coral, or coral on black when dark.
    ///
    /// Works on Windows, X11 and macOS (the Dock). Wayland has no window icons in winit, so the
    /// installed icon, white on coral, stays.
    fn sync_icon(&mut self) -> Task<Message> {
        let scheme = self.scheme();
        if self.icon_scheme == scheme {
            return Task::none();
        }
        self.icon_scheme = scheme;
        #[cfg(all(target_os = "macos", not(test)))]
        crate::macos_icon::set_dock_icon(scheme);
        let Some(icon) = crate::app_icon(scheme) else {
            return Task::none();
        };
        window::oldest().and_then(move |id| window::set_icon(id, icon.clone()))
    }

    pub fn theme(&self) -> Theme {
        look::app_theme(self.scheme())
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let mut subs = vec![
            event::listen_with(key_event),
            iced::system::theme_changes().map(Message::SystemTheme),
            window::close_requests().map(|_| Message::CloseRequested),
        ];
        let autoscrolling = self.autoscroll.as_ref().is_some_and(AutoScroll::active);
        let needs_frames = autoscrolling || self.bench.is_some() || self.state.sidebar_animating();
        if needs_frames {
            subs.push(window::frames().map(Message::Frame));
        }
        if self.blinking(Instant::now()) {
            subs.push(Subscription::run(blink_ticks).map(Message::BlinkTick));
        }
        // The performance overlay measures real frames: pause it when unfocused so a hidden
        // window does not burn battery redrawing continuously.
        let shows_fps = self.settings.show_performance && self.doc.is_some() && self.window_focused;
        if shows_fps {
            subs.push(window::frames().map(Message::FpsFrame));
        }
        // Set here, where the frame subscriptions are chosen, so that the two always agree.
        iced_winit::pointer::set_broadcast_frames(needs_frames || shows_fps);
        if !self.type_hook.is_empty() {
            subs.push(Subscription::run(type_ticks).map(|_| Message::TypeHookTick));
        }
        if self.doc.is_some() && self.settings.spellcheck {
            subs.push(Subscription::run(spell_ticks).map(|_| Message::SpellTick));
        }
        if self.thumb_refresh_pending && !self.settings.spellcheck && self.state.thumbnails {
            subs.push(Subscription::run(thumb_ticks).map(|_| Message::ThumbTick));
        }
        let music_visible = self.window_focused && !(self.state.focus && self.beta.is_none());
        let watch_active = self
            .music
            .watch_until
            .is_some_and(|until| Instant::now() < until);
        let active_clip_visible = self.music.snap.playing
            && self.doc.as_ref().is_some_and(|doc| {
                let clip = self.music.snap.clip;
                doc.players_on(self.pages_near_view())
                    .iter()
                    .any(|spot| Some(clip_id(&spot.url)) == clip)
            });
        if music_visible && (watch_active || active_clip_visible) {
            subs.push(Subscription::run(music_ticks).map(|_| Message::MusicTick));
        }
        if self.checklist.waiting {
            subs.push(Subscription::run(checklist_ticks).map(|_| Message::ChecklistTick));
        }
        // Only while the edge is held does every pointer move need to reach the app.
        if self.state.sidebar_dragging {
            subs.push(event::listen_with(sidebar_drag_event));
        }
        if let Some(seconds) = self.autosave_interval() {
            subs.push(
                Subscription::run_with(seconds, autosave_ticks).map(|_| Message::AutosaveTick),
            );
        }
        if let Some(service) = &self.mcp {
            subs.push(
                Subscription::run_with(service.feed(), mcp::McpFeed::stream)
                    .map(Message::McpRequest),
            );
        }
        Subscription::batch(subs)
    }

    /// The blink timer runs while a document has keyboard focus and caret activity was
    /// recent; otherwise the caret is solid and nothing ticks.
    fn blinking(&self, now: Instant) -> bool {
        self.doc.is_some()
            && self.canvas_focused
            && self.window_focused
            && now.saturating_duration_since(self.caret_activity) < BLINK_TIMEOUT
    }

    fn on_blink_tick(&mut self, now: Instant) {
        let was = self.caret_on;
        if !self.blinking(now)
            || now.saturating_duration_since(self.caret_activity) < BLINK_INTERVAL
        {
            self.caret_on = true;
            if was {
                self.skip_this_update = true;
            }
            return;
        }
        self.caret_on = !self.caret_on;
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        let is_outer = self.update_depth == 0;
        self.update_depth += 1;
        // Strips the last frame already showed need no second frame.
        let already_drawn = matches!(message, Message::Doc(DocEvent::PageReady))
            && self
                .doc
                .as_ref()
                .is_some_and(|doc| doc.source.ready_strips_are_drawn());
        let revision = |app: &Self| app.doc.as_ref().map(|d| (d.id(), d.document().revision()));
        let before = revision(self);
        if is_outer {
            self.skip_this_update = false;
            self.pull_scroll();
            self.follow_power_source();
        }
        let task = self.update_outer(message);
        self.update_depth = self.update_depth.saturating_sub(1);
        if is_outer {
            self.live_scroll.publish(self.motion());
            iced_winit::pointer::set_broadcast_moves(self.state.sidebar_dragging);
            if already_drawn {
                self.skip_this_update = true;
            } else if !self.skip_this_update
                && before.is_some()
                && revision(self) != before
                && self.visible_strips_pending()
            {
                // An edit: the new text is a few milliseconds away on the render worker. Wait
                // for it instead of drawing the old text now and the whole window again then.
                iced_winit::frame_cap::hold_redraw();
            }
        }
        if is_outer && self.skip_this_update {
            iced_winit::frame_cap::skip_redraw();
        }
        task
    }

    /// Whether a page in view has strips the render worker has not finished.
    fn visible_strips_pending(&self) -> bool {
        let Some(doc) = self.doc.as_ref().filter(|_| self.viewport.is_some()) else {
            return false;
        };
        let m = self.metrics();
        m.visible_pages(self.scroll.1, self.viewport_physical().height)
            .any(|page| doc.source.is_pending(page, m.scale))
    }

    /// Works the frame cap out again when the machine is plugged in or unplugged, or the
    /// window reaches a display with another refresh rate. Auto keeps to its lowest step (60 fps
    /// or the next even share of the refresh rate) on battery only.
    fn follow_power_source(&mut self) {
        let on_battery = crate::power::on_battery();
        let display = iced_winit::frame_cap::display_fps();
        if on_battery != self.on_battery || display != self.display_fps {
            self.on_battery = on_battery;
            self.display_fps = display;
            self.apply_frame_cap();
            // The limit just changed: samples in progress mix two limits.
            self.quality.pause();
            self.cap_sampler.pause();
        }
    }

    fn update_outer(&mut self, message: Message) -> Task<Message> {
        if self.beta.is_some() {
            match &message {
                // Leaving the document (or the window) leaves the reader first, so nothing
                // is ever saved from it.
                Message::CloseRequested
                | Message::GoHome
                | Message::Shortcut(Shortcut::CloseDocument | Shortcut::NewDocument) => {
                    self.beta_close();
                }
                // The reader is read-only: keys do only what a reader needs.
                Message::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => {
                    if modifiers.command()
                        && let keyboard::Key::Character(c) = key.as_ref()
                    {
                        match c {
                            "c" => return self.update(Message::Copy),
                            "a" => return self.update(Message::SelectAll),
                            _ => {}
                        }
                    }
                    return match shortcuts::lookup(key, *modifiers) {
                        Some(shortcut) => self.update(Message::Shortcut(shortcut)),
                        None => Task::none(),
                    };
                }
                // Cmd/Ctrl+, is the reader's own settings here.
                Message::Shortcut(Shortcut::Settings) => {
                    if let Some(beta) = self.beta.as_mut() {
                        beta.settings_open = !beta.settings_open;
                    }
                    return Task::none();
                }
                Message::Shortcut(Shortcut::CloseMenu) => {
                    self.context_menu = None;
                    if let Some(beta) = self.beta.as_mut()
                        && beta.correcting.take().is_none()
                    {
                        beta.settings_open = false;
                    }
                    return Task::none();
                }
                other if !beta_allows(other) => return Task::none(),
                _ => {}
            }
        }
        let started = Instant::now();
        if matches!(
            message,
            Message::Keyboard(_)
                | Message::Ime(_)
                | Message::PasteText(_)
                | Message::PasteTextPlain(_)
                | Message::Shortcut(Shortcut::PageBreak)
                | Message::Insert(_)
                | Message::CreateDocument(_)
                | Message::Canvas(CanvasEvent::Pointer { .. } | CanvasEvent::PointerDrag { .. })
        ) {
            // Typing, clicking or editing shows the caret and restarts the blink window.
            self.caret_activity = started;
            self.caret_on = true;
            note_caret_activity(started);
        }
        // Messages that can move the selection or change the text it covers refresh the
        // inspector's character formatting afterwards.
        let selection_may_change = matches!(
            message,
            Message::Keyboard(_)
                | Message::Ime(_)
                | Message::PasteText(_)
                | Message::PasteTextPlain(_)
                | Message::Shortcut(_)
                | Message::Insert(_)
                | Message::CreateDocument(_)
                | Message::Canvas(CanvasEvent::Pointer { .. } | CanvasEvent::PointerDrag { .. })
        );
        let mut kind = String::new();
        if perf::enabled() {
            let text = format!("{message:?}");
            let end = text
                .find(|c: char| !c.is_alphanumeric() && c != '_')
                .unwrap_or(text.len());
            kind = text[..end].to_owned();
            perf::message(kind.clone());
        }
        let task = self.update_inner(message);
        if selection_may_change {
            self.refresh_format_if_visible();
        }
        let elapsed = started.elapsed();
        perf::update_done(elapsed);
        if perf::enabled() {
            perf::message_time(&kind, elapsed);
        }
        if elapsed >= Duration::from_micros(300) {
            perf::event("update", elapsed.as_secs_f64() * 1000.0, || kind);
        }
        task
    }

    fn update_inner(&mut self, message: Message) -> Task<Message> {
        // While a benchmark runs the window shows a generated document: nothing that could edit,
        // save or close it may get through. A close request ends the run first.
        if self.bench.is_some() {
            if matches!(message, Message::CloseRequested) {
                let _ = self.bench_cancel();
            } else if !bench_run::allows(&message) {
                return Task::none();
            }
        }
        // Anything other than typing ends a stepper edit (stand-in for losing focus), and any
        // click that is not about the menu closes it.
        if !matches!(
            message,
            Message::FieldText(..)
                // Only the canvas reports that do not mean the writer moved on. A click on the
                // page, a drag, a right click or a click on another part of the inspector
                // (`Blur`) ends the edit, and the typed value must be applied before that
                // click re-reads the inspector from the document.
                | Message::Canvas(
                    CanvasEvent::Wheel { .. }
                        | CanvasEvent::ScrollTo { .. }
                        | CanvasEvent::Scrolled
                        | CanvasEvent::Viewport(_)
                        | CanvasEvent::Zoom { .. }
                )
                | Message::Doc(_)
                | Message::Keyboard(_)
                | Message::Ime(_)
                | Message::PasteText(_)
                | Message::PasteTextPlain(_)
                | Message::Frame(_)
                | Message::BlinkTick(_)
                | Message::SpellTick
                | Message::ChecklistTick
                | Message::SpellChecked { .. }
                | Message::ScaleFactor(_)
                | Message::SystemTheme(_)
                | Message::FallbackTheme(_)
                | Message::WindowResized(_)
                | Message::WindowFocus(_)
        ) && let Some((field, _)) = self.state.editing.take()
        {
            self.apply_field(field);
        }
        // A context menu closes on the next user action (not on internal messages such as
        // the canvas reporting its size after a redraw, which would close it instantly).
        let closes_context_menu = matches!(
            message,
            Message::Keyboard(_)
                | Message::Ime(_)
                | Message::PasteText(_)
                | Message::PasteTextPlain(_)
                | Message::Insert(_)
                | Message::Table(_)
                | Message::TableStyle(_)
                | Message::ImageStep(..)
                | Message::ImageAlt(..)
                | Message::RubyEdit(_)
                | Message::ImageRemove(..)
                | Message::ChecklistRemove(_)
                | Message::ChecklistEditOpen(_)
                | Message::Cut
                | Message::Copy
                | Message::Paste
                | Message::PastePlain
                | Message::SelectAll
                | Message::Format(_)
                | Message::Document(_)
                | Message::OpenFind
                | Message::Shortcut(_)
                | Message::SpellReplace { .. }
                | Message::SpellIgnoreOnce(_)
                | Message::SpellIgnoreDocument(_)
                | Message::SpellAddWord(_)
                | Message::CorrectionUndo(_)
                | Message::SetCorrects(..)
                | Message::Canvas(
                    CanvasEvent::Pointer { .. }
                        | CanvasEvent::PointerDrag { .. }
                        | CanvasEvent::Wheel { .. }
                        | CanvasEvent::Zoom { .. }
                        | CanvasEvent::ScrollTo { .. }
                        | CanvasEvent::Blur
                )
        );
        if closes_context_menu {
            self.context_menu = None;
        }
        match message {
            Message::ToggleMenu(menu) => {
                if menu == Menu::Insert
                    && let Some(doc) = &self.doc
                {
                    self.state.in_table = doc.editor().in_table();
                }
                self.state.toggle_menu(menu);
            }
            // A click on the backdrop behind a menu (or its own close button) closes the
            // toolbar menu and the right-click menu alike.
            Message::CloseMenu => {
                self.state.open_menu = None;
                self.state.ao3_open = false;
                self.state.chapter_items_open = false;
                self.context_menu = None;
            }
            Message::View(action) => {
                self.state.open_menu = None;
                match action {
                    ViewAction::Inspector => self.toggle_sidebar(),
                    ViewAction::WordCount => {
                        self.state.show_word_count = !self.state.show_word_count;
                        self.settings.show_word_count = self.state.show_word_count;
                        self.save_settings();
                    }
                    ViewAction::Booklet => {
                        self.with_reanchor(|this| this.state.booklet = !this.state.booklet);
                    }
                    ViewAction::Focus => self.toggle_focus(),
                    // Focus mode owns the layout while it is on.
                    ViewAction::Pageless if self.state.focus => {}
                    ViewAction::Pageless => {
                        self.with_reanchor(|this| {
                            let next = !this.state.pageless;
                            if let Some(doc) = this.doc.as_mut() {
                                doc.set_pageless(next);
                            }
                            this.state.pageless = next;
                        });
                        self.refresh_document();
                        self.refresh_format();
                    }
                }
            }
            Message::ToggleInspector(kind) => {
                self.state.open_menu = None;
                self.state.toggle_inspector(kind);
                let stamp = self.pane_stamp();
                if self.state.inspector == Inspector::Headers && self.state.sidebar_visible {
                    self.headings = self.headings();
                    self.pane_stamps[0] = stamp;
                }
                if self.state.inspector == Inspector::Notes && self.state.sidebar_visible {
                    self.notes = self.notes();
                    self.pane_stamps[1] = stamp;
                    self.refresh_checklist(true);
                }
                if self.state.inspector == Inspector::Bookmarks && self.state.sidebar_visible {
                    self.bookmarks = self.bookmarks();
                    self.pane_stamps[2] = stamp;
                }
                if self.format_dirty {
                    self.refresh_format();
                }
                if self.document_dirty {
                    self.refresh_document();
                }
                self.bookmark_draft = None;
                self.persist_sidebar();
            }
            Message::OpenFind => return self.open_find(),
            Message::FindBarPressed => {
                // Back to the query field, and the document does not take the keyboard.
                self.canvas_focused = false;
                return iced::widget::operation::focus(FIND_FIELD_ID);
            }
            Message::FindTyped(generation) => {
                if generation == self.find_generation {
                    return self.find_as_typed();
                }
            }
            Message::CloseFind => self.close_find(),
            Message::FindQuery(query) => {
                self.state.find.query = query;
                self.state.find.last = None;
                self.state.find.count = None;
                self.state.find.notice = None;
                // Search once typing pauses, not on every key: each search reads the whole
                // document, and a short query (one letter, while deleting a word) matches
                // almost everything. An empty query searches nothing at all.
                self.find_generation = self.find_generation.wrapping_add(1);
                if self.state.find.query.is_empty() {
                    return Task::none();
                }
                return find_after_pause(self.find_generation);
            }
            Message::ReplaceQuery(replace) => self.state.find.replace = replace,
            Message::ToggleFindCase => {
                self.state.find.match_case = !self.state.find.match_case;
                return self.find_as_typed();
            }
            Message::ToggleFindWord => {
                self.state.find.whole_word = !self.state.find.whole_word;
                return self.find_as_typed();
            }
            Message::FindNext => return self.find_step(true),
            Message::FindPrevious => return self.find_step(false),
            Message::ReplaceOne => return self.replace_current(),
            Message::ReplaceAll => return self.replace_everything(),
            Message::Cut => return self.cut(),
            Message::Copy => return self.copy(),
            Message::Paste => return iced::clipboard::read().map(Message::PasteText),
            Message::PastePlain => return iced::clipboard::read().map(Message::PasteTextPlain),
            Message::SelectAll => {
                if let Some(doc) = self.doc.as_mut() {
                    doc.select_all();
                }
                return self.after_move();
            }
            Message::GoHome => return self.request_home(),
            Message::OpenStitch => {
                let picked = rfd::FileDialog::new()
                    .add_filter(
                        s::FILE_FILTER_SUPPORTED,
                        &[
                            s::EXT_NATIVE,
                            s::EXT_ODT,
                            s::EXT_DOCX,
                            s::EXT_MARKDOWN,
                            s::EXT_RTF,
                        ],
                    )
                    .set_title(s::STITCH_ADD)
                    .pick_files();
                if let Some(paths) = picked {
                    return self.update(Message::StitchAdd(paths));
                }
            }
            Message::StitchAdd(paths) => {
                let mut failed = Vec::new();
                for path in paths {
                    match FileContext::open(&path) {
                        Ok((_context, document, warnings)) => {
                            for warning in warnings {
                                tracing::info!(%warning, path = %path.display(), "stitch import warning");
                            }
                            self.stitch_sources
                                .push(crate::stitch::Source { path, document });
                        }
                        Err(error) => failed.push(format!("{}: {error}", path.display())),
                    }
                }
                if !failed.is_empty() {
                    self.modal = Some(Modal::Error(format!(
                        "{} {}",
                        s::OPEN_FAILED,
                        failed.join("; ")
                    )));
                    return Task::none();
                }
                self.modal = Some(Modal::Stitch);
            }
            Message::StitchMove(index, direction) => {
                let target = if direction < 0 {
                    index.checked_sub(1)
                } else {
                    Some(index + 1).filter(|target| *target < self.stitch_sources.len())
                };
                if let Some(target) = target {
                    self.stitch_sources.swap(index, target);
                }
            }
            Message::StitchRemove(index) => {
                if index < self.stitch_sources.len() {
                    self.stitch_sources.remove(index);
                }
            }
            Message::CloseStitch => {
                self.stitch_sources.clear();
                self.modal = None;
            }
            Message::StitchGo => return self.stitch_now(),
            Message::OpenLibrary => {
                self.state.open_menu = None;
                if self.settings.library_folder.is_none() && !self.pick_library_folder() {
                    return Task::none();
                }
                self.show_library();
            }
            Message::ChooseLibraryFolder => {
                if self.pick_library_folder() {
                    self.show_library();
                }
            }
            Message::CloseLibrary => self.modal = None,
            Message::Compare(msg) => return self.update_compare(msg),
            Message::Ao3Post(msg) => return self.update_ao3_post(msg),
            Message::OpenHistory(path) => {
                self.state.open_menu = None;
                let from_library = path.is_some();
                let Some(path) = path.or_else(|| self.file.clone()) else {
                    self.modal = Some(Modal::Error(s::HISTORY_NO_FILE.to_owned()));
                    return Task::none();
                };
                self.show_history(path, from_library);
            }
            Message::HistoryBack => self.show_library(),
            Message::HistoryOpenCopy(version) => {
                if self.doc.is_some() && self.dirty {
                    self.modal = Some(Modal::Error(s::HISTORY_SAVE_FIRST.to_owned()));
                    return Task::none();
                }
                return self.open_version_copy(version);
            }
            Message::HistoryRestore { original, version } => {
                if self.doc.is_some() && self.dirty && self.file.as_ref() == Some(&original) {
                    self.modal = Some(Modal::Error(s::HISTORY_SAVE_FIRST.to_owned()));
                    return Task::none();
                }
                let result =
                    libertum_library::restore(&original, &version, std::time::SystemTime::now());
                if let Err(error) = result {
                    return self.library_failed(&error);
                }
                if self.file.as_ref() == Some(&original) {
                    return self.open_path(original);
                }
                self.show_history(original, true);
            }
            Message::UseConflictCopy { original, copy } => {
                if self.doc.is_some() && self.dirty && self.file.as_ref() == Some(&original) {
                    self.modal = Some(Modal::Error(s::HISTORY_SAVE_FIRST.to_owned()));
                    return Task::none();
                }
                if let Err(error) =
                    libertum_library::use_copy(&original, &copy, std::time::SystemTime::now())
                {
                    return self.library_failed(&error);
                }
                self.show_library();
            }
            Message::KeepOriginal { original, copy } => {
                if let Err(error) = libertum_library::archive_copy(&original, &copy) {
                    return self.library_failed(&error);
                }
                self.show_library();
            }
            Message::Shortcut(Shortcut::CloseDocument | Shortcut::NewDocument) => {
                return self.request_home();
            }
            Message::OpenSettings => {
                self.state.open_menu = None;
                self.settings_open = true;
                self.bench_load_saved();
            }
            Message::CloseSettings => {
                self.settings_open = false;
                self.about_text = None;
            }
            Message::ShowAbout(which) => {
                self.about_text = if self.about_text == Some(which) {
                    None
                } else {
                    Some(which)
                };
            }
            Message::RunBenchmark => return self.bench_start(),
            Message::CancelBenchmark => return self.bench_cancel(),
            Message::CloseBenchmarkReport => {
                self.bench_report_open = false;
                self.bench_copied = false;
            }
            Message::ShowBenchmarkReport => {
                self.settings_open = false;
                self.bench_report_open = self.bench_report.is_some();
            }
            Message::CopyBenchmarkReport => {
                if let Some(report) = &self.bench_report {
                    self.bench_copied = true;
                    return iced::clipboard::write(report.to_text());
                }
            }
            Message::OpenLink => {
                self.state.open_menu = None;
                let Some(doc) = self.doc.as_ref() else {
                    return Task::none();
                };
                self.modal = Some(match doc.editor().link_target() {
                    Some((_, _, text, link)) => Modal::Link {
                        text,
                        has_text: true,
                        existing: link.is_some(),
                        url: link.as_ref().map(|l| l.url.clone()).unwrap_or_default(),
                        title: link.map(|l| l.title).unwrap_or_default(),
                        error: None,
                    },
                    None => Modal::Link {
                        text: String::new(),
                        has_text: false,
                        existing: false,
                        url: String::new(),
                        title: String::new(),
                        error: None,
                    },
                });
            }
            Message::CloseLink => {
                if matches!(self.modal, Some(Modal::Link { .. })) {
                    self.modal = None;
                }
            }
            Message::LinkText(value) => {
                if let Some(Modal::Link { text, error, .. }) = &mut self.modal {
                    *text = value;
                    *error = None;
                }
            }
            Message::LinkAddress(value) => {
                if let Some(Modal::Link { url, error, .. }) = &mut self.modal {
                    *url = value;
                    *error = None;
                }
            }
            Message::LinkTip(value) => {
                if let Some(Modal::Link { title, .. }) = &mut self.modal {
                    *title = value;
                }
            }
            Message::ApplyLink => {
                let Some(Modal::Link {
                    text,
                    has_text,
                    url,
                    title,
                    ..
                }) = self.modal.clone()
                else {
                    return Task::none();
                };
                let Some(address) = crate::weblink::normalise(&url) else {
                    if let Some(Modal::Link { error, .. }) = &mut self.modal {
                        *error = Some(s::LINK_BAD_ADDRESS.to_owned());
                    }
                    return Task::none();
                };
                if !has_text && text.trim().is_empty() {
                    if let Some(Modal::Link { error, .. }) = &mut self.modal {
                        *error = Some(s::LINK_NO_TEXT.to_owned());
                    }
                    return Task::none();
                }
                self.modal = None;
                let Some(doc) = self.doc.as_mut() else {
                    return Task::none();
                };
                self.canvas_focused = true;
                let result = if has_text {
                    doc.edit(|ed| ed.set_link(&address, &title))
                } else {
                    doc.edit(|ed| ed.insert_link(&text, &address, &title))
                };
                let task = self.finish_edit(result);
                self.refresh_format();
                return task;
            }
            Message::RemoveLink => {
                self.modal = None;
                let Some(doc) = self.doc.as_mut() else {
                    return Task::none();
                };
                self.canvas_focused = true;
                let result = doc.edit(|ed| ed.remove_link());
                let task = self.finish_edit(result);
                self.refresh_format();
                return task;
            }
            Message::OpenLinkAddress(url) => {
                if let Some(name) = url.strip_prefix('#') {
                    // A link to a bookmark in this document moves the caret there.
                    let target = self
                        .doc
                        .as_ref()
                        .and_then(|doc| doc.editor().bookmark_position(name));
                    if let (Some(position), Some(doc)) = (target, self.doc.as_mut()) {
                        let _ = doc.edit(|ed| {
                            ed.set_caret(position, false);
                            Ok(libertum_model::ChangeSet::default())
                        });
                        self.ensure_caret_visible();
                        self.refresh_view();
                    }
                } else if let Err(error) =
                    crate::weblink::open(&libertum_model::Link::new(0..1, url))
                {
                    self.modal = Some(Modal::Error(format!(
                        "The link could not be opened: {error}"
                    )));
                }
            }
            Message::OpenLinkedMedia => {
                self.state.open_menu = None;
                if self.doc.is_some() {
                    self.modal = Some(Modal::LinkedMedia {
                        url: String::new(),
                        alt: String::new(),
                        video: false,
                        preview: true,
                        kind_chosen: false,
                        busy: false,
                        error: None,
                    });
                }
            }
            Message::CloseLinkedMedia => {
                if matches!(self.modal, Some(Modal::LinkedMedia { busy: false, .. })) {
                    self.modal = None;
                }
            }
            Message::LinkedUrl(value) => {
                if let Some(Modal::LinkedMedia {
                    url,
                    video,
                    kind_chosen,
                    error,
                    ..
                }) = &mut self.modal
                {
                    if !*kind_chosen {
                        *video = crate::linked::looks_like_video(&value);
                    }
                    *url = value;
                    *error = None;
                }
            }
            Message::LinkedAlt(value) => {
                if let Some(Modal::LinkedMedia { alt, .. }) = &mut self.modal {
                    *alt = value;
                }
            }
            Message::LinkedVideo(is_video) => {
                if let Some(Modal::LinkedMedia {
                    video, kind_chosen, ..
                }) = &mut self.modal
                {
                    *video = is_video;
                    *kind_chosen = true;
                }
            }
            Message::LinkedPreview(on) => {
                if let Some(Modal::LinkedMedia { preview, .. }) = &mut self.modal {
                    *preview = on;
                }
            }
            Message::LinkedInsert => {
                let Some(Modal::LinkedMedia {
                    url,
                    alt,
                    video,
                    preview,
                    ..
                }) = self.modal.clone()
                else {
                    return Task::none();
                };
                let Some(address) = crate::linked::normalise(&url) else {
                    if let Some(Modal::LinkedMedia { error, .. }) = &mut self.modal {
                        *error = Some(s::LINKED_BAD_URL.to_owned());
                    }
                    return Task::none();
                };
                let kind = if video {
                    libertum_model::MediaKind::Video
                } else {
                    libertum_model::MediaKind::Image
                };
                let link = libertum_model::MediaLink { url: address, kind };
                let from = crate::linked::preview_address(&link).filter(|_| preview);
                let Some(from) = from else {
                    // No preview wanted, or none to be had: the placeholder stands in.
                    let media = Ok(crate::linked::placeholder(kind));
                    return self.update(Message::LinkedInserted {
                        link,
                        alt,
                        preview: media,
                    });
                };
                if let Some(Modal::LinkedMedia { busy, error, .. }) = &mut self.modal {
                    *busy = true;
                    *error = None;
                }
                return Task::perform(
                    async move { crate::linked::fetch_image(&from) },
                    move |preview| Message::LinkedInserted {
                        link: link.clone(),
                        alt: alt.clone(),
                        preview,
                    },
                );
            }
            Message::LinkedInserted { link, alt, preview } => {
                // A failed download still inserts the link, with its placeholder, and says why.
                let (media, failure) = match preview {
                    Ok(media) => (media, None),
                    Err(error) => (crate::linked::placeholder(link.kind), Some(error)),
                };
                let width = self.text_column_width().min(360.0);
                let Some(doc) = self.doc.as_mut() else {
                    self.modal = None;
                    return Task::none();
                };
                let result = doc.edit(|ed| ed.insert_linked_media(media, width, &link, &alt));
                self.modal = failure
                    .map(|error| Modal::Error(format!("{} {error}", s::LINKED_PREVIEW_FAILED)));
                self.canvas_focused = self.modal.is_none();
                let task = self.finish_edit(result);
                self.refresh_format();
                return task;
            }
            Message::FetchPreview(block, index) => {
                let Some(link) = self
                    .state
                    .images
                    .iter()
                    .find(|image| image.block == block && image.index == index)
                    .and_then(|image| image.link.clone())
                else {
                    return Task::none();
                };
                let Some(from) = crate::linked::preview_address(&link) else {
                    self.modal = Some(Modal::Notice {
                        title: s::LINKED_NO_PREVIEW.to_owned(),
                        detail: String::new(),
                    });
                    return Task::none();
                };
                return Task::perform(
                    async move { crate::linked::fetch_image(&from) },
                    move |result| Message::PreviewFetched(block, index, result),
                );
            }
            Message::PreviewFetched(block, index, result) => match result {
                Ok(media) => {
                    let Some(doc) = self.doc.as_mut() else {
                        return Task::none();
                    };
                    let result = doc.edit(|ed| ed.replace_image_media(block, index, media));
                    let task = self.finish_edit(result);
                    self.refresh_format();
                    return task;
                }
                Err(error) => {
                    self.modal = Some(Modal::Error(format!(
                        "{} {error}",
                        s::LINKED_PREVIEW_FAILED
                    )));
                }
            },
            Message::OpenDateTime => {
                self.state.open_menu = None;
                if self.doc.is_some() {
                    self.modal = Some(Modal::DateTime {
                        updated: false,
                        format: DateTimeFormat::DateTimeLong,
                    });
                }
            }
            Message::CloseDateTime => {
                if matches!(self.modal, Some(Modal::DateTime { .. })) {
                    self.modal = None;
                }
            }
            Message::DateTimeUpdated(updated) => {
                if let Some(Modal::DateTime { updated: at, .. }) = &mut self.modal {
                    *at = updated;
                }
            }
            Message::DateTimeFormat(format) => {
                if let Some(Modal::DateTime { format: at, .. }) = &mut self.modal {
                    *at = format;
                }
            }
            Message::DateTimeInsert => {
                let Some(Modal::DateTime { updated, format }) = self.modal.clone() else {
                    return Task::none();
                };
                let Some(doc) = self.doc.as_mut() else {
                    return Task::none();
                };
                let source = if updated {
                    DateTimeSource::Updated
                } else {
                    DateTimeSource::Inserted
                };
                let now = now_seconds();
                let result = doc.edit(|ed| ed.insert_date_time(now, source, format));
                self.modal = None;
                self.canvas_focused = true;
                return self.finish_edit(result);
            }
            Message::SetTheme(theme) => {
                self.settings.theme = theme;
                self.theme_preference = theme;
                self.save_settings();
                return self.sync_icon();
            }
            Message::SetDefaultFormat(format) => {
                self.settings.default_format = format;
                self.save_settings();
                self.refresh_format();
            }
            Message::SetAutosave(seconds) => {
                self.settings.autosave_secs = seconds;
                self.save_settings();
            }
            Message::SetScriptMemory(megabytes) => {
                self.settings.script_memory_mb = megabytes;
                self.save_settings();
            }
            Message::SetScriptTotalMemory(megabytes) => {
                self.settings.script_total_memory_mb = megabytes;
                self.save_settings();
            }
            Message::SetShowPerformance(on) => {
                self.settings.show_performance = on;
                // A fresh measurement starts each time it is switched on.
                self.fps = crate::fps::FrameCounter::default();
                self.save_settings();
            }
            Message::SetAntialiasing(on) => {
                self.settings.antialiasing = on;
                crate::docview::set_antialias(on);
                // Thumbnails are keyed by page content, not by how they were drawn.
                self.thumb_cache.clear();
                self.save_settings();
            }
            Message::SetPagePreviews(on) => {
                self.settings.page_previews = on;
                crate::docview::set_previews(on);
                self.save_settings();
            }
            Message::SetPageTheme(theme) => {
                self.settings.page_theme = theme;
                crate::docview::set_page_theme(theme);
                // Thumbnails are coloured by the theme but keyed by page content.
                self.thumb_cache.clear();
                self.save_settings();
            }
            Message::SetPageQuality(quality) => {
                self.settings.page_quality = quality;
                // Always sharp means no lowered tier; Auto starts its search again.
                self.quality.reset();
                crate::quality::set_tier(self.quality.tier());
                self.settings.render_tier = None;
                self.save_settings();
                self.refresh_view();
            }
            Message::SetFrameCap(cap) => {
                self.settings.frame_cap = cap;
                self.auto_cap.reset();
                self.settings.auto_fps = None;
                self.cap_sampler.pause();
                self.apply_frame_cap();
                // A new limit is a new target: look for the sharpest tier that holds it.
                self.quality.reset();
                crate::quality::set_tier(self.quality.tier());
                self.settings.render_tier = None;
                self.save_settings();
                self.refresh_view();
            }
            Message::SetSpellcheck(on) => {
                self.settings.spellcheck = on;
                self.save_settings();
                return self.schedule_spell_check();
            }
            Message::SetCorrects(kind, on) => {
                self.settings.set_corrects(kind, on);
                self.save_settings();
                if !on {
                    self.corrections.forget(kind);
                }
            }
            Message::SetDevMode(on) => {
                self.settings.set_dev_mode(on);
                self.save_settings();
                self.sync_mcp();
            }
            Message::SetMcpEnabled(on) => {
                if self.settings.set_mcp_enabled(on) {
                    self.save_settings();
                }
                self.sync_mcp();
            }
            Message::SetMcpAllowEdits(on) => {
                if self.settings.set_mcp_allow_edits(on) {
                    self.save_settings();
                }
                self.sync_mcp();
            }
            Message::ForgetMcpClients => {
                self.settings.forget_mcp_clients();
                self.mcp_session_trusted.clear();
                self.save_settings();
            }
            Message::McpDecision(decision) => return self.decide_mcp(decision),
            Message::Runner(message) => return self.update_runner(message),
            Message::McpRequest(request) => return self.answer_mcp(&request),
            Message::CopyMcpToken => {
                if let Some(service) = &self.mcp {
                    return iced::clipboard::write(service.token().to_owned());
                }
            }
            Message::CopyMcpClaudeCode => {
                if let Some(service) = &self.mcp {
                    return iced::clipboard::write(service.claude_code_command());
                }
            }
            Message::CopyMcpJson => {
                if let Some(service) = &self.mcp {
                    return iced::clipboard::write(service.json_config());
                }
            }
            Message::CopyMcpDesktop => {
                if let Some(service) = &self.mcp {
                    return iced::clipboard::write(service.desktop_config());
                }
            }
            Message::ResetMcpToken => {
                // A new token cuts off every tool that had the old one. Stopping the server
                // first frees its port for the new one.
                self.settings.mcp_token = None;
                self.mcp = None;
                self.mcp_session_trusted.clear();
                self.sync_mcp();
                self.save_settings();
            }
            Message::SetSpellLanguage(language) => {
                self.settings.spellcheck_language = language;
                spell::warm(language);
                self.save_settings();
                return self.schedule_spell_check();
            }
            Message::SetCheckForUpdates(on) => {
                self.settings.check_for_updates = on;
                if !on {
                    if matches!(self.modal, Some(Modal::UpdateAvailable { .. })) {
                        self.modal = None;
                    }
                    self.save_settings();
                    return Task::none();
                }
                self.save_settings();
                return self.update_check_task();
            }
            Message::CheckForUpdatesNow => {
                if self.update_check == UpdateCheck::Checking {
                    return Task::none();
                }
                self.update_check = UpdateCheck::Checking;
                return Task::perform(async { crate::update::check() }, |result| {
                    Message::UpdateChecked {
                        manual: true,
                        result: result.map_err(|error| error.to_string()),
                    }
                });
            }
            Message::UpdateChecked { manual, result } => {
                let now = now_seconds().max(0) as u64;
                self.settings.last_update_check = Some(now);
                self.save_settings();
                match result {
                    Ok(Some(release)) => {
                        self.update_check = UpdateCheck::Idle;
                        let show = manual
                            || (self.modal.is_none()
                                && self.settings.wants_update_prompt(&release.version, now));
                        if show {
                            self.modal = Some(Modal::UpdateAvailable {
                                release,
                                stage: UpdateStage::Ask,
                            });
                        }
                    }
                    Ok(None) => {
                        if manual {
                            self.update_check = UpdateCheck::UpToDate;
                        }
                    }
                    Err(error) => {
                        tracing::warn!(%error, "update check failed");
                        if manual {
                            self.update_check = UpdateCheck::Failed;
                        }
                    }
                }
            }
            Message::UpdateNow => {
                let Some(Modal::UpdateAvailable { release, stage }) = self.modal.as_mut() else {
                    return Task::none();
                };
                let plan = crate::install::plan(&crate::install::Host::detect(), release);
                if plan == crate::install::Plan::Page {
                    return self.update(Message::OpenUpdatePage);
                }
                *stage = UpdateStage::Working;
                let release = release.clone();
                return Task::perform(
                    async move { crate::install::prepare(&release, plan) },
                    Message::UpdatePrepared,
                );
            }
            Message::UpdatePrepared(result) => {
                let Some(Modal::UpdateAvailable { stage, .. }) = self.modal.as_mut() else {
                    return Task::none();
                };
                match result {
                    Ok(crate::install::Prepared::Restart(staged)) => {
                        // Applied as Libertum quits, after the unsaved-changes prompt.
                        self.staged_update = Some(staged);
                        self.modal = None;
                        return self.on_close_request();
                    }
                    Ok(crate::install::Prepared::Command { command, file }) => {
                        *stage = UpdateStage::Command { command, file };
                    }
                    Err(error) => {
                        tracing::warn!(%error, "the update could not be prepared");
                        *stage = UpdateStage::Failed(error);
                    }
                }
            }
            Message::CopyUpdateCommand => {
                if let Some(Modal::UpdateAvailable {
                    stage: UpdateStage::Command { command, .. },
                    ..
                }) = &self.modal
                {
                    return iced::clipboard::write(command.clone());
                }
            }
            Message::OpenUpdatePage => {
                if let Some(Modal::UpdateAvailable { release, .. }) = self.modal.take()
                    && let Err(error) = crate::update::open_release_page(&release.url)
                {
                    tracing::warn!(%error, "could not open the release page");
                    self.modal = Some(Modal::Error(format!("{} {error}", s::UPDATES_OPEN_FAILED)));
                }
            }
            Message::DismissUpdate => {
                if matches!(self.modal, Some(Modal::UpdateAvailable { .. })) {
                    self.modal = None;
                }
            }
            Message::MuteUpdate(seconds) => {
                if let Some(Modal::UpdateAvailable { release, .. }) = self.modal.take() {
                    let until = now_seconds().max(0) as u64 + seconds;
                    self.settings.update_mute = Some(UpdateMute {
                        version: release.version,
                        until: Some(until),
                    });
                    self.save_settings();
                }
            }
            Message::MuteUpdateVersion => {
                if let Some(Modal::UpdateAvailable { release, .. }) = self.modal.take() {
                    self.settings.update_mute = Some(UpdateMute {
                        version: release.version,
                        until: None,
                    });
                    self.save_settings();
                }
            }
            Message::DisableUpdates => {
                self.settings.check_for_updates = false;
                self.modal = None;
                self.save_settings();
            }
            Message::SetUnits(preference) => {
                self.settings.units = preference;
                self.state.units = preference.to_units();
                self.save_settings();
            }
            Message::OpenBeta => return self.beta_open(),
            Message::BetaClose => self.beta_close(),
            Message::BetaSettingsToggle => {
                if let Some(beta) = self.beta.as_mut() {
                    beta.settings_open = !beta.settings_open;
                }
            }
            Message::SelectQrService(choice) => {
                if choice != self.settings.qr_service {
                    // Another service (or none): the current one stops being used at once,
                    // and a new one waits for its acknowledgement.
                    self.settings.qr_service = None;
                    self.qr_pending = choice;
                    self.save_settings();
                    if self.beta.is_some() {
                        return self.beta_rebuild();
                    }
                }
            }
            Message::AcknowledgeQrService => {
                if let Some(service) = self.qr_pending.take() {
                    self.settings.qr_service = Some(service);
                    self.save_settings();
                    if self.beta.is_some() {
                        return self.beta_rebuild();
                    }
                }
            }
            Message::SetBetaBrowser(browser) => {
                self.settings.beta_browser = browser;
                self.save_settings();
                return self.beta_rebuild();
            }
            Message::SetBetaWidth(width) => {
                self.settings.beta_width = width;
                self.save_settings();
                return self.beta_rebuild();
            }
            Message::BetaHighlight(colour) => {
                self.context_menu = None;
                return self.beta_highlight(colour);
            }
            Message::BetaCorrectOpen => {
                self.context_menu = None;
                if let Some(beta) = self.beta.as_mut() {
                    beta.correcting = Some(String::new());
                }
            }
            Message::BetaCorrectText(text) => {
                if let Some(beta) = self.beta.as_mut() {
                    beta.correcting = Some(text);
                }
            }
            Message::BetaCorrectApply => {
                let replacement = self.beta.as_mut().and_then(|b| b.correcting.take());
                if let Some(replacement) = replacement {
                    return self.beta_correct(replacement);
                }
            }
            Message::BetaCorrectCancel => {
                if let Some(beta) = self.beta.as_mut() {
                    beta.correcting = None;
                }
            }
            Message::SetNewPaper(paper) => {
                self.settings.new_document.paper = paper;
                self.save_settings();
            }
            Message::SetNewOrientation(orientation) => {
                self.settings.new_document.orientation = orientation;
                self.save_settings();
            }
            Message::SetNewMargins(margins) => {
                self.settings.new_document.margins = margins;
                self.save_settings();
            }
            Message::FileDropped(path) => {
                if !is_document_path(&path) {
                    tracing::info!(path = %path.display(), "ignored a dropped file");
                    return Task::none();
                }
                if self.doc.is_some() && self.dirty {
                    self.modal = Some(Modal::Unsaved {
                        pending: Pending::Open(path),
                    });
                    return Task::none();
                }
                return self.open_path(path);
            }
            Message::OpenRecent(path) => {
                if self.doc.is_some() && self.dirty {
                    self.modal = Some(Modal::Unsaved {
                        pending: Pending::Open(path),
                    });
                    return Task::none();
                }
                return self.open_path(path);
            }
            Message::FpsFrame(now) => {
                self.fps.tick(now);
            }
            Message::AutosaveTick => {
                // A snapshot copies and serialises the whole document, which is the wrong
                // moment mid-sentence (and a disk write the writer did not need yet). Put it
                // off one tick when they have just typed or clicked; the next tick saves.
                // Leaving the window calls this too, after the focus flag drops, and must not wait.
                let quiet = if self.is_large_doc() {
                    AUTOSAVE_QUIET_LARGE
                } else {
                    AUTOSAVE_QUIET
                };
                if self.dirty
                    && !self.autosave_deferred
                    && self.window_focused
                    && Instant::now().saturating_duration_since(self.caret_activity) < quiet
                {
                    self.autosave_deferred = true;
                    self.skip_this_update = true;
                    return Task::none();
                }
                self.autosave_deferred = false;
                if self.dirty
                    && let Some(doc) = self.doc.as_ref()
                {
                    let doc_id = doc.id();
                    let revision = doc.document().revision();
                    // The snapshot is a deep clone plus serialisation. A document that has
                    // not changed since the last one would produce identical bytes, so skip
                    // it entirely (this used to repeat every minute while left dirty).
                    if self.autosave_pending != Some(revision)
                        && self.autosave_done != Some(revision)
                    {
                        let document = doc.document().clone();
                        let path = self.file.clone();
                        let dir = self.recovery_dir.clone();
                        self.autosave_pending = Some(revision);
                        let (tx, rx) = iced::futures::channel::oneshot::channel();
                        let spawned = std::thread::Builder::new()
                            .name("libertum-autosave-write".into())
                            .spawn(move || {
                                crate::power::lower_current_thread(crate::power::Level::Background);
                                let _ = tx.send(
                                    recovery::write(&dir, document, path.as_deref())
                                        .map_err(|error| error.to_string()),
                                );
                            });
                        if let Err(error) = spawned {
                            self.autosave_pending = None;
                            tracing::warn!(%error, "could not start the autosave worker");
                            self.skip_this_update = true;
                            return Task::none();
                        }
                        self.skip_this_update = true;
                        return Task::perform(
                            async move {
                                rx.await
                                    .unwrap_or_else(|_| Err("the autosave stopped".to_owned()))
                            },
                            move |result| Message::Autosaved {
                                doc_id,
                                revision,
                                result,
                            },
                        );
                    }
                }
                self.skip_this_update = true;
            }
            Message::ThumbTick => {
                let before = self.thumb_cache.len();
                self.thumb_refresh_pending = false;
                self.refresh_thumbnails();
                if self.thumb_cache.len() == before && !self.thumb_refresh_pending {
                    // Refresh only changed existing entries if we actually ran; conservatively
                    // allow a redraw when thumbnails are visible and spellcheck is off.
                }
            }
            Message::Autosaved {
                doc_id,
                revision,
                result,
            } => {
                // A snapshot from the previous document must not mark this one as saved.
                if self.doc.as_ref().is_some_and(|doc| doc.id() == doc_id) {
                    self.autosave_pending = None;
                    match result {
                        Ok(()) => {
                            self.autosave_done = Some(revision);
                            self.last_autosave_at = Some(Instant::now());
                        }
                        Err(error) => {
                            tracing::warn!(%error, "could not write the recovery snapshot")
                        }
                    }
                }
                self.skip_this_update = true;
            }
            Message::Shortcut(Shortcut::Settings) => {
                self.state.open_menu = None;
                self.settings_open = true;
            }
            Message::Shortcut(Shortcut::Find) => return self.open_find(),
            Message::Shortcut(Shortcut::FindNext) => return self.find_step(true),
            Message::Shortcut(Shortcut::FindPrevious) => return self.find_step(false),
            Message::Shortcut(Shortcut::Save) => return self.save_document(false),
            Message::Shortcut(Shortcut::SaveAs) => return self.save_document(true),
            Message::Shortcut(Shortcut::Open) => return self.choose_open_file(),
            Message::Shortcut(Shortcut::ToggleSidebar) => self.toggle_sidebar(),
            Message::Shortcut(Shortcut::Focus) => self.toggle_focus(),
            Message::Shortcut(
                shortcut @ (Shortcut::Bold | Shortcut::Italic | Shortcut::Underline),
            ) => {
                if self.canvas_focused && self.state.editing.is_none() {
                    self.toggle_char(shortcut);
                }
            }
            Message::Shortcut(Shortcut::Heading(level)) => {
                if self.canvas_focused && self.state.editing.is_none() {
                    let style = match level {
                        1 => ParagraphStyle::Heading1,
                        2 => ParagraphStyle::Heading2,
                        3 => ParagraphStyle::Heading3,
                        4 => ParagraphStyle::Heading4,
                        _ => ParagraphStyle::Body,
                    };
                    return self.update(Message::Format(FormatMsg::Style(style)));
                }
            }
            Message::Shortcut(Shortcut::PageBreak) => {
                if self.canvas_focused && self.state.editing.is_none() {
                    return self.insert_page_break();
                }
            }
            Message::Shortcut(shortcut @ (Shortcut::Superscript | Shortcut::Subscript)) => {
                if self.canvas_focused && self.state.editing.is_none() {
                    let v = if shortcut == Shortcut::Superscript {
                        libertum_model::VerticalAlign::Superscript
                    } else {
                        libertum_model::VerticalAlign::Subscript
                    };
                    if let Some(doc) = self.doc.as_mut() {
                        let result = doc.edit(|ed| ed.toggle_vertical(v));
                        let _ = self.finish_edit(result);
                    }
                }
            }
            Message::Shortcut(
                shortcut @ (Shortcut::AlignLeft
                | Shortcut::AlignCentre
                | Shortcut::AlignRight
                | Shortcut::AlignJustify),
            ) => {
                if self.canvas_focused && self.state.editing.is_none() {
                    let align = match shortcut {
                        Shortcut::AlignCentre => Alignment::Centre,
                        Shortcut::AlignRight => Alignment::Right,
                        Shortcut::AlignJustify => Alignment::Justify,
                        _ => Alignment::Left,
                    };
                    self.apply_para(&ParaFormat {
                        align: Some(model_align(align)),
                        ..ParaFormat::default()
                    });
                }
            }
            Message::Shortcut(Shortcut::CloseMenu) => {
                self.context_menu = None;
                // Escape backs out of whatever is in front: the tool runner, a prompt (Cancel,
                // or Discard for the recovery offer), then the Settings window, then the Find bar.
                if self.runner.is_some() {
                    self.close_runner();
                    return Task::none();
                }
                if self.vocabulary_open {
                    self.vocabulary_open = false;
                    self.rerank_suggestions();
                    return Task::none();
                }
                if let Some(modal) = self.modal.clone() {
                    let choice = match modal {
                        Modal::Recovery => ModalChoice::Discard,
                        _ => ModalChoice::Cancel,
                    };
                    return self.update(Message::ModalChoice(choice));
                }
                if self.settings_open {
                    self.settings_open = false;
                    self.about_text = None;
                    return Task::none();
                }
                let something_open = self.settings_open
                    || self.state.find.open
                    || self.state.open_menu.is_some()
                    || self.state.open_swatch.is_some();
                if self.state.find.open {
                    self.close_find();
                }
                // With nothing else in front, Escape leaves compare mode.
                if !something_open && self.compare_on() {
                    self.exit_compare();
                    return Task::none();
                }
                self.state.open_menu = None;
                self.state.open_swatch = None;
                // With nothing else in front, Escape leaves focus mode, then full screen.
                if self.state.focus && !something_open {
                    self.escape_presses = (0, Instant::now());
                    self.toggle_focus();
                    return Task::none();
                }
                if self.state.fullscreen && !something_open {
                    self.escape_presses = (0, Instant::now());
                    return self.toggle_full_screen();
                }
                // Three Escapes in a row go back to the home screen, for anyone who does not
                // know Ctrl/Cmd+W.
                let now = Instant::now();
                let (count, last) = self.escape_presses;
                self.escape_presses = if now.duration_since(last).as_millis() <= 900 {
                    (count.saturating_add(1), now)
                } else {
                    (1, now)
                };
                if self.escape_presses.0 >= 3 {
                    self.escape_presses = (0, now);
                    return self.request_home();
                }
            }
            Message::ZoomSelected(zoom) => {
                self.state.open_menu = None;
                self.state.zoom_edit = None;
                self.set_zoom(zoom);
            }
            Message::ZoomStep(delta) => {
                self.state.open_menu = None;
                let current = f32::from(self.metrics().percent());
                self.set_zoom_percent(current + f32::from(delta));
            }
            Message::ZoomSet(percent) => {
                self.state.open_menu = None;
                self.set_zoom_percent(f32::from(percent));
            }
            Message::ZoomText(text) => {
                // Apply parseable values live; the committed value is clamped to 1..=800.
                if let Some(value) = crate::widgets::stepper::parse(&text) {
                    self.set_zoom_percent(value);
                }
                self.state.zoom_edit = Some(text);
            }
            Message::ZoomCommit => {
                if let Some(text) = self.state.zoom_edit.take()
                    && let Some(value) = crate::widgets::stepper::parse(&text)
                {
                    self.set_zoom_percent(value);
                }
            }
            Message::Canvas(event) => return self.on_canvas_event(event),
            Message::SelectTemplate(id) => {
                self.home_selection = id;
                self.home_user = None;
            }
            Message::SelectUserTemplate(index) => {
                if index < self.user_templates.len() {
                    self.home_user = Some(index);
                }
            }
            Message::CreateUserTemplate(index) => return self.create_user_template(index),
            Message::AddTemplate => {
                let Some(path) = rfd::FileDialog::new()
                    .set_title(s::TEMPLATE_ADD_TITLE)
                    .add_filter(s::TEMPLATE_FILTER, &["odt", "lbtd", "docx"])
                    .pick_file()
                else {
                    return Task::none();
                };
                match self.import_template(&path) {
                    Ok(index) => self.home_user = Some(index),
                    Err(error) => {
                        tracing::warn!(%error, path = %path.display(), "could not add the template");
                        self.modal =
                            Some(Modal::Error(format!("{} {error}", s::TEMPLATE_ADD_FAILED)));
                    }
                }
            }
            Message::RemoveSelectedTemplate => {
                if let Some(index) = self.home_user.take()
                    && let Some(template) = self.user_templates.get(index).cloned()
                {
                    if let Err(error) = templates::remove(&template) {
                        self.home_user = Some(index);
                        tracing::warn!(%error, path = %template.path.display(), "could not remove the template");
                        self.modal = Some(Modal::Error(format!(
                            "{} {error}",
                            s::TEMPLATE_REMOVE_FAILED
                        )));
                    } else {
                        self.reload_templates();
                    }
                }
            }
            Message::OpenFile => return self.choose_open_file(),
            Message::Export(format) => return self.export_document(format),
            Message::Exported(result) => {
                if let Err(error) = result {
                    self.modal = Some(Modal::Error(error));
                }
            }
            Message::OpenAo3Chapters => {
                if let Some(doc) = self.doc.as_ref() {
                    self.state.ao3_chapters =
                        libertum_export::chapters(doc.document(), self.settings.chapter_headings);
                    self.state.ao3_open = true;
                    self.state.open_menu = Some(Menu::Export);
                }
            }
            Message::CloseAo3List => self.state.ao3_open = false,
            Message::OpenChapterItems => {
                self.state.chapter_items_open = true;
                self.state.open_menu = Some(Menu::Insert);
            }
            Message::CloseChapterItems => self.state.chapter_items_open = false,
            Message::InsertBox(kind) => {
                self.state.open_menu = None;
                self.state.chapter_items_open = false;
                self.canvas_focused = true;
                return self.insert_box(kind);
            }
            Message::CopyAo3Item(kind) => {
                if let Some(Modal::Ao3Chapter {
                    items, item_copied, ..
                }) = &mut self.modal
                    && let Some(item) = items.iter().find(|item| item.kind == kind)
                {
                    *item_copied = Some(kind);
                    return iced::clipboard::write(item.html.clone());
                }
            }
            Message::Ao3Chapter(index) => {
                let Some(doc) = self.doc.as_ref() else {
                    return Task::none();
                };
                let Some(chapter) = self.state.ao3_chapters.get(index).cloned() else {
                    return Task::none();
                };
                let html = libertum_export::ao3_fragment_with(
                    doc.document(),
                    &chapter,
                    self.settings.qr_service,
                );
                let words = libertum_export::ao3_word_count(doc.document(), &chapter);
                let items = libertum_export::ao3_chapter_items(
                    doc.document(),
                    &chapter,
                    self.settings
                        .qr_service
                        .map_or(libertum_export::QrOutput::default(), |service| {
                            libertum_export::QrOutput::Picture(service)
                        }),
                );
                self.sync_work_tags();
                let Some(doc) = self.doc.as_ref() else {
                    return Task::none();
                };
                let suggestions = self.chapter_suggestions(doc.document(), &chapter);
                let selected = vec![false; suggestions.len()];
                self.ao3_post_notice = None;
                self.modal = Some(Modal::Ao3Chapter {
                    chapter: index,
                    title: chapter.title,
                    html,
                    copied: false,
                    suggestions,
                    selected,
                    tags_copied: false,
                    has_title: chapter.level.is_some(),
                    title_copied: false,
                    words,
                    items,
                    item_copied: None,
                });
                self.state.open_menu = None;
                self.state.ao3_open = false;
            }
            Message::CopyAo3 => {
                if let Some(Modal::Ao3Chapter { html, copied, .. }) = &mut self.modal {
                    *copied = true;
                    return iced::clipboard::write(html.clone());
                }
            }
            Message::CopyAo3Title => {
                if let Some(Modal::Ao3Chapter {
                    title,
                    has_title: true,
                    title_copied,
                    ..
                }) = &mut self.modal
                {
                    *title_copied = true;
                    return iced::clipboard::write(title.trim().to_owned());
                }
            }
            Message::CloseAo3 => self.modal = None,
            Message::ToggleSuggestedTag(index) => {
                if let Some(Modal::Ao3Chapter {
                    selected,
                    tags_copied,
                    ..
                }) = &mut self.modal
                    && let Some(on) = selected.get_mut(index)
                {
                    *on = !*on;
                    *tags_copied = false;
                }
            }
            Message::SetAo3First(on) => {
                self.settings.ao3_first = on;
                self.save_settings();
            }
            Message::SetAutoTags(on) => {
                self.settings.auto_suggest_tags = on;
                self.save_settings();
                self.rerank_suggestions();
            }
            Message::CopySuggestedTags => {
                if let Some(Modal::Ao3Chapter {
                    suggestions,
                    selected,
                    tags_copied,
                    ..
                }) = &mut self.modal
                {
                    let text = libertum_export::tags_to_text(suggestions, selected);
                    if !text.is_empty() {
                        *tags_copied = true;
                        // What the writer copies is what they use: remember it for later
                        // chapters and stories (characters give the name book full names).
                        let used: Vec<libertum_export::Tag> = suggestions
                            .iter()
                            .zip(selected.iter())
                            .filter(|(_, on)| **on)
                            .map(|(suggestion, _)| suggestion.tag.clone())
                            .collect();
                        self.tag_cache.learn(&used);
                        self.save_tag_cache();
                        // They are on the work now: later chapters do not offer them again.
                        self.work_tags.add(used);
                        self.save_work_tags();
                        return iced::clipboard::write(text);
                    }
                }
            }
            Message::SetStarterTags(on) => {
                self.settings.use_starter_tags = on;
                self.save_settings();
                self.rerank_suggestions();
            }
            Message::ImportTagFile => {
                let Some(path) = rfd::FileDialog::new()
                    .add_filter(s::TAG_IMPORT_FILTER, &["txt", "csv", "tsv", "list"])
                    .set_title(s::TAG_IMPORT_TITLE)
                    .pick_file()
                else {
                    return Task::none();
                };
                self.tag_cache_notice = Some(s::TAG_IMPORT_WORKING.to_owned());
                // A large file is read off the UI thread.
                return Task::perform(
                    async move {
                        std::fs::File::open(&path)
                            .map(|file| {
                                libertum_export::parse_tag_import(std::io::BufReader::new(file))
                            })
                            .map_err(|error| error.to_string())
                    },
                    Message::TagFileImported,
                );
            }
            Message::TagFileImported(result) => {
                self.tag_cache_notice = Some(match result {
                    Ok(tags) => {
                        let read = tags.len();
                        let added = self.tag_cache.import(tags);
                        self.save_tag_cache();
                        self.rerank_suggestions();
                        s::tag_import_done(read, added)
                    }
                    Err(error) => format!("{} {error}", s::TAG_IMPORT_FAILED),
                });
            }
            Message::DismissSuggestedTag(index) => {
                if let Some(Modal::Ao3Chapter {
                    suggestions,
                    selected,
                    tags_copied,
                    ..
                }) = &mut self.modal
                    && index < suggestions.len()
                {
                    let removed = suggestions.remove(index);
                    if index < selected.len() {
                        selected.remove(index);
                    }
                    *tags_copied = false;
                    self.work_tags.dismiss(removed.tag);
                    self.save_work_tags();
                }
            }
            Message::ShowHiddenTags => {
                self.work_tags = work_tags::WorkTags::default();
                self.save_work_tags();
                self.rerank_suggestions();
            }
            Message::ForgetLearnedTags => {
                self.tag_cache.forget_learned();
                self.save_tag_cache();
                self.tag_cache_notice = None;
                self.rerank_suggestions();
            }
            Message::OpenTagVocabulary => {
                self.tag_draft.clear();
                self.vocabulary_open = true;
            }
            Message::CloseTagVocabulary => {
                self.vocabulary_open = false;
                // The chapter window underneath may be showing a ranking from the old
                // vocabulary; re-rank it and keep the writer's ticks.
                self.rerank_suggestions();
            }
            Message::TagDraft(text) => self.tag_draft = text,
            Message::TagCategoryPicked(category) => {
                self.tag_category = category;
                // A name typed for one category is not a name AO3 has for a fixed one.
                if category.fixed_name(&self.tag_draft).is_none()
                    && category.fixed_names().is_some()
                {
                    self.tag_draft.clear();
                }
            }
            Message::FixedTagPicked(name) => self.tag_draft = name.to_owned(),
            Message::AddTag => {
                // The rating and the warnings are AO3's own names, in AO3's own spelling.
                let name = match self.tag_category.fixed_names() {
                    Some(_) => self
                        .tag_category
                        .fixed_name(&self.tag_draft)
                        .map(str::to_owned)
                        .unwrap_or_default(),
                    None => self.tag_draft.trim().to_owned(),
                };
                if !name.is_empty()
                    && !self
                        .settings
                        .tags
                        .iter()
                        .any(|tag| tag.name.eq_ignore_ascii_case(&name))
                {
                    self.settings.tags.push(Tag::new(name, self.tag_category));
                    self.save_settings();
                }
                self.tag_draft.clear();
            }
            Message::RemoveTag(index) => {
                if index < self.settings.tags.len() {
                    self.settings.tags.remove(index);
                    self.save_settings();
                }
            }
            Message::SetChapterHeading(level, on) => {
                let mut levels = self.settings.chapter_headings;
                match level {
                    1 => levels.h1 = on,
                    2 => levels.h2 = on,
                    3 => levels.h3 = on,
                    4 => levels.h4 = on,
                    _ => {}
                }
                self.settings.chapter_headings = levels;
                self.save_settings();
            }
            Message::Saved { path, result } => return self.on_saved(path, result),
            Message::CloseRequested => return self.on_close_request(),
            Message::ModalChoice(choice) => return self.on_modal_choice(choice),
            Message::CreateDocument(id) => {
                if self.doc.is_none() {
                    return self.create_document(id);
                }
            }
            Message::Doc(event) => return self.on_doc_event(event),
            Message::SpellTick => {
                // Still scrolling: the words in view are about to change. Look once it stops.
                if self.motion().moving(Instant::now())
                    || self.autoscroll.as_ref().is_some_and(AutoScroll::active)
                {
                    note_spell_edit_for(self.is_large_doc());
                    self.skip_this_update = true;
                    return Task::none();
                }
                // The view has been still for a moment: the time to look after the pinned pages
                // and any thumbnails deferred while typing.
                let epoch_before = self.spell_errors_epoch;
                self.update_pins();
                self.refresh_thumbnails();
                let task = self.check_spelling_if_changed();
                if self.spell_errors_epoch == epoch_before && !self.state.thumbnails {
                    self.skip_this_update = true;
                }
                return task;
            }
            Message::TypeHookTick => {
                if Instant::now() < self.type_hook_from {
                    return Task::none();
                }
                let Some(c) = self.type_hook.pop_front() else {
                    return Task::none();
                };
                self.canvas_focused = true;
                let text = c.to_string();
                let key = if c == '\n' {
                    keyboard::Key::Named(keyboard::key::Named::Enter)
                } else {
                    keyboard::Key::Character(text.as_str().into())
                };
                return self.update(Message::Keyboard(keyboard::Event::KeyPressed {
                    key: key.clone(),
                    modified_key: key,
                    physical_key: keyboard::key::Physical::Unidentified(
                        keyboard::key::NativeCode::Unidentified,
                    ),
                    location: keyboard::Location::Standard,
                    modifiers: keyboard::Modifiers::default(),
                    text: (c != '\n').then(|| text.as_str().into()),
                    repeat: false,
                }));
            }
            Message::SpellChecked { generation, result } => {
                tracing::debug!(
                    generation,
                    current = self.spell_generation,
                    errors = result.as_ref().map_or(0, Vec::len),
                    "spell check finished"
                );
                if generation == self.spell_generation {
                    match result {
                        Ok(errors) => {
                            // Typing may have gone on while the check ran: keep only the
                            // words still at their place (the next check covers the rest).
                            let document = self.doc.as_ref().map(DocView::document);
                            // The word the caret is in or against is still being typed:
                            // leave it unchecked until the caret moves off it.
                            let typing = self.doc.as_ref().and_then(Self::typing_span);
                            let still_there = |error: &spell::Span| {
                                document
                                    .and_then(|d| d.paragraph(error.block))
                                    .and_then(|p| p.text().get(error.start..error.end))
                                    .is_some_and(|word| word == error.word)
                            };
                            // Skipping the word being typed is not staleness, so it must not
                            // count as an out-of-date result (that would schedule a recheck
                            // every couple of seconds for as long as the caret sits on it).
                            // The caret moving off the word triggers its own check.
                            let wanted: Vec<spell::Span> = errors
                                .into_iter()
                                .filter(|error| {
                                    !Self::touches_caret(error, typing)
                                        && !self.spell_ignored_once.contains(&(
                                            error.block,
                                            error.start,
                                            error.end,
                                            error.word.clone(),
                                        ))
                                })
                                .collect();
                            let fresh = wanted.len();
                            let prev_errors = std::mem::take(&mut self.spell_errors);
                            self.spell_errors =
                                wanted.into_iter().filter(|e| still_there(e)).collect();
                            if self.spell_errors.len() < fresh {
                                // Some were out of date: look again once typing pauses.
                                self.spell_signature = None;
                                retry_spell_later();
                            }
                            if self.spell_errors == prev_errors {
                                self.skip_this_update = true;
                            } else {
                                self.spell_errors_epoch = self.spell_errors_epoch.wrapping_add(1);
                            }
                        }
                        Err(error) => {
                            tracing::warn!(%error, "spell check failed");
                            // Let the next tick try again; the signature said this text was
                            // already covered, but no result arrived.
                            self.spell_signature = None;
                            retry_spell_later();
                            self.skip_this_update = true;
                        }
                    }
                } else {
                    self.skip_this_update = true;
                }
            }
            Message::SpellReplace { span, replacement } => {
                if let Some(doc) = self.doc.as_mut() {
                    let result = doc.edit(|editor| {
                        editor.set_caret(
                            libertum_editor::DocPosition {
                                block: span.block,
                                offset: span.start,
                            },
                            false,
                        );
                        editor.set_caret(
                            libertum_editor::DocPosition {
                                block: span.block,
                                offset: span.end,
                            },
                            true,
                        );
                        editor.insert_text(&replacement)
                    });
                    self.spell_errors.retain(|error| error != &span);
                    self.spell_errors_epoch = self.spell_errors_epoch.wrapping_add(1);
                    return self.finish_edit(result);
                }
            }
            Message::CorrectionUndo(correction) => {
                // The word must still be where it was when the menu opened.
                let is_there =
                    self.corrections.at(correction.block, correction.start) == Some(&correction);
                if is_there && let Some(doc) = self.doc.as_mut() {
                    let result = doc.edit(|editor| {
                        editor.correct_word(
                            correction.block,
                            correction.range(),
                            &correction.original,
                        )
                    });
                    return self.finish_edit(result);
                }
            }
            Message::SpellIgnoreOnce(span) => {
                self.spell_ignored_once.insert((
                    span.block,
                    span.start,
                    span.end,
                    span.word.clone(),
                ));
                self.spell_errors.retain(|error| error != &span);
                self.spell_errors_epoch = self.spell_errors_epoch.wrapping_add(1);
            }
            Message::SpellIgnoreDocument(word) => {
                let lower = word.trim().to_lowercase();
                if let Some(doc) = self.doc.as_mut() {
                    let result = doc.edit(|editor| editor.ignore_word(&lower));
                    self.spell_errors
                        .retain(|error| error.word.to_lowercase() != lower);
                    self.spell_errors_epoch = self.spell_errors_epoch.wrapping_add(1);
                    return self.finish_edit(result);
                }
            }
            Message::SpellAddWord(word) => {
                let lower = word.to_lowercase();
                self.spell_personal.insert(lower.clone());
                if let Some(path) = &self.spell_path
                    && let Err(error) = spell::add_personal(path, &lower)
                {
                    tracing::warn!(%error, "could not add the word to the personal dictionary");
                }
                self.spell_errors
                    .retain(|error| error.word.to_lowercase() != lower);
                self.spell_errors_epoch = self.spell_errors_epoch.wrapping_add(1);
            }
            Message::Keyboard(event) => return self.on_keyboard(event),
            Message::Ime(event) => return self.on_ime(event),
            Message::ImportChapterFile => {
                self.state.open_menu = None;
                if self.import_blocked() {
                    return Task::none();
                }
                let Some(path) = rfd::FileDialog::new()
                    .add_filter(
                        s::IMPORT_CHAPTER_FILTER,
                        &[
                            s::EXT_HTML,
                            "htm",
                            s::EXT_EPUB,
                            s::EXT_NATIVE,
                            s::EXT_ODT,
                            s::EXT_DOCX,
                            s::EXT_MARKDOWN,
                            s::EXT_RTF,
                        ],
                    )
                    .set_title(s::IMPORT_CHAPTER_TITLE)
                    .pick_file()
                else {
                    return Task::none();
                };
                return self.import_chapter_file(&path);
            }
            Message::ImportChapterClipboard => {
                self.state.open_menu = None;
                if self.import_blocked() {
                    return Task::none();
                }
                return iced::clipboard::read().map(Message::ImportChapterPasted);
            }
            Message::ImportChapterPasted(text) => {
                let text = text.unwrap_or_default();
                if text.trim().is_empty() {
                    self.modal = Some(Modal::Error(s::IMPORT_CLIPBOARD_EMPTY.to_owned()));
                    return Task::none();
                }
                let document = libertum_html::parse_fragment(&text);
                return self.import_chapter(&document);
            }
            Message::PasteText(text) => {
                if let Some(text) = text
                    && self.canvas_focused
                    && let Some(doc) = self.doc.as_mut()
                {
                    let clip = self.clip.clone().filter(|clip| clip.matches(&text));
                    let result = match clip {
                        Some(clip) => doc.edit(|ed| ed.paste_clip(&clip)),
                        None => doc.edit(|ed| ed.paste(&text)),
                    };
                    return self.finish_edit(result);
                }
            }
            Message::PasteTextPlain(text) => {
                if let Some(text) = text
                    && self.canvas_focused
                    && let Some(doc) = self.doc.as_mut()
                {
                    let result = doc.edit(|ed| ed.paste(&text));
                    return self.finish_edit(result);
                }
            }
            Message::ScaleFactor(sf) => self.set_scale_factor(sf),
            Message::WindowResized(size) => {
                self.window_width = size.width;
                self.window_height = size.height;
            }
            Message::BlinkTick(now) => self.on_blink_tick(now),
            Message::WindowFocus(focused) => {
                let changed = self.window_focused != focused;
                self.window_focused = focused;
                // Out of focus the window idles at one frame a second.
                // (Not in the scripted autoscroll and benchmark runs, which are measured unattended.)
                iced_winit::frame_cap::set_background(
                    !focused && self.bench.is_none() && self.autoscroll.is_none(),
                );
                if focused && self.system_mode == theme::Mode::None {
                    // No live signal from the system: look again, as the user may have switched
                    // the desktop's theme while Libertum was behind other windows.
                    let detect = Self::detect_fallback_theme();
                    self.caret_on = true;
                    let now = Instant::now();
                    self.caret_activity = now;
                    note_caret_activity(now);
                    return detect;
                }
                if focused {
                    // Back in front: a solid caret that blinks for the usual few seconds.
                    self.caret_on = true;
                    let now = Instant::now();
                    self.caret_activity = now;
                    note_caret_activity(now);
                } else if self.dirty {
                    // Leaving the window is when work is most at risk: snapshot it now
                    // (rate-limited on large docs to prevent rapid Alt-Tab thrashing).
                    let cooldown = self.is_large_doc()
                        && self
                            .last_autosave_at
                            .is_some_and(|at| at.elapsed() < AUTOSAVE_DEFOCUS_COOLDOWN_LARGE);
                    if !cooldown {
                        return self.update(Message::AutosaveTick);
                    }
                    if !changed {
                        self.skip_this_update = true;
                    }
                } else if !changed {
                    self.skip_this_update = true;
                }
            }
            Message::Frame(now) => {
                if self.bench.is_some() {
                    return self.bench_frame(now);
                }
                self.sample_quality(now);
                perf::timed("frame.tick_sidebar", || self.state.tick_sidebar(now));
                perf::timed("frame.coast", || self.coast(now));
                return perf::timed("frame.autoscroll", || self.autoscroll_frame(now));
            }
            Message::Insert(action) => {
                self.state.open_menu = None;
                self.state.chapter_items_open = false;
                match action {
                    InsertAction::PageBreak => {
                        self.canvas_focused = true;
                        return self.insert_page_break();
                    }
                    InsertAction::PageNumber => {
                        self.canvas_focused = true;
                        self.toggle_page_numbers();
                    }
                    InsertAction::Table => {
                        self.canvas_focused = true;
                        return self.insert_table();
                    }
                    InsertAction::TableOfContents => {
                        self.canvas_focused = true;
                        let Some(doc) = self.doc.as_mut() else {
                            return Task::none();
                        };
                        let result = doc.edit(|ed| ed.insert_table_of_contents());
                        return self.finish_edit(result);
                    }
                    InsertAction::Footnote => {
                        self.canvas_focused = true;
                        let Some(doc) = self.doc.as_mut() else {
                            return Task::none();
                        };
                        let result = doc.edit(|ed| ed.insert_footnote());
                        return self.finish_edit(result);
                    }
                    InsertAction::Endnote => {
                        self.canvas_focused = true;
                        let Some(doc) = self.doc.as_mut() else {
                            return Task::none();
                        };
                        let result = doc.edit(|ed| ed.insert_endnote());
                        return self.finish_edit(result);
                    }
                    InsertAction::Image => {
                        self.canvas_focused = true;
                        return self.pick_image();
                    }
                    InsertAction::SectionBreak => {
                        self.canvas_focused = true;
                        return self.insert_section_break();
                    }
                }
            }
            Message::Table(action) => {
                self.state.open_menu = None;
                return self.table_action(action);
            }
            Message::ToggleFullScreen | Message::Shortcut(Shortcut::FullScreen) => {
                return self.toggle_full_screen();
            }
            Message::ToggleThumbnails => {
                self.state.open_menu = None;
                self.state.thumbnails = !self.state.thumbnails;
                if !self.state.thumbnails {
                    self.thumb_cache.clear();
                    return Task::none();
                }
                // Open on the page in view.
                let current = self.state.current_page.saturating_sub(1);
                let offset = (current as f32 * THUMB_ROW_H - THUMB_ROW_H).max(0.0);
                self.thumb_scroll.0 = offset;
                self.refresh_thumbnails();
                return iced::widget::operation::scroll_to(
                    THUMB_LIST_ID,
                    iced::widget::scrollable::AbsoluteOffset {
                        x: None,
                        y: Some(offset),
                    },
                );
            }
            Message::ThumbScrolled(offset, height) => {
                self.thumb_scroll = (offset, height);
                self.refresh_thumbnails();
            }
            Message::GoToPage(page) => {
                let m = self.metrics();
                self.scroll_pending = (0.0, 0.0);
                self.trackpad_pending = (0.0, 0.0);
                self.fling = (0.0, 0.0);
                self.scroll.1 = m.page_top(page) - m.pad;
                self.clamp_scroll();
                self.refresh_view();
            }
            Message::TableStyle(index) => {
                self.state.open_menu = None;
                return self.set_table_style(index);
            }
            Message::ImageStep(block, index, direction) => {
                let Some(doc) = self.doc.as_mut() else {
                    return Task::none();
                };
                // A quarter of a centimetre (or a tenth of an inch) per step.
                let step = match self.state.units {
                    Units::Inches => 7.2,
                    Units::Centimetres => 72.0 / 2.54 * 0.25,
                };
                let result = doc.edit(|ed| {
                    let width = ed
                        .document()
                        .paragraph(block)
                        .and_then(|p| p.images().get(index))
                        .map_or(0.0, |image| image.width_pt);
                    ed.resize_image(block, index, width + f32::from(direction.signum()) * step)
                });
                let task = self.finish_edit(result);
                self.refresh_format();
                return task;
            }
            Message::ImageAlt(block, index, alt) => {
                let Some(doc) = self.doc.as_mut() else {
                    return Task::none();
                };
                let result = doc.edit(|ed| ed.set_image_alt(block, index, &alt));
                let task = self.finish_edit(result);
                self.refresh_format();
                return task;
            }
            Message::RubyEdit(reading) => {
                let Some(doc) = self.doc.as_mut() else {
                    return Task::none();
                };
                let result = doc.edit(|ed| ed.set_ruby(&reading));
                let task = self.finish_edit(result);
                self.refresh_format();
                return task;
            }
            Message::OpenQr => {
                if self.doc.is_some() {
                    self.modal = Some(Modal::QrEdit(qr_popup::QrDraft::new("", None)));
                }
            }
            Message::OpenQrEdit(block, index) => {
                let current = self
                    .doc
                    .as_ref()
                    .and_then(|doc| doc.document().paragraph(block))
                    .and_then(|p| p.images().get(index))
                    .and_then(|image| image.qr_text().map(str::to_owned));
                if let Some(text) = current {
                    self.modal = Some(Modal::QrEdit(qr_popup::QrDraft::new(
                        &text,
                        Some((block, index)),
                    )));
                }
            }
            Message::QrText(text) => {
                if let Some(Modal::QrEdit(draft)) = &mut self.modal {
                    draft.set_text(text);
                }
            }
            Message::QrCancel => {
                if matches!(self.modal, Some(Modal::QrEdit(_))) {
                    self.modal = None;
                }
            }
            Message::QrSave => return self.save_qr(),
            Message::ImageRemove(block, index) => {
                let Some(doc) = self.doc.as_mut() else {
                    return Task::none();
                };
                let result = doc.edit(|ed| ed.remove_image(block, index));
                let task = self.finish_edit(result);
                self.refresh_format();
                return task;
            }
            Message::InsertCrossRef(name, kind) => {
                let pages = self.bookmark_pages();
                let Some(doc) = self.doc.as_mut() else {
                    return Task::none();
                };
                self.canvas_focused = true;
                let result = doc.edit(|ed| {
                    ed.insert_cross_ref(&name, kind, &|block| pages.get(&block).copied())
                });
                return self.finish_edit(result);
            }
            Message::RefreshCrossRefs => {
                self.refresh_cross_refs();
            }
            Message::GoToHeading(block) => {
                if let Some(doc) = self.doc.as_mut() {
                    let _ = doc.edit(|ed| {
                        ed.set_caret(libertum_editor::DocPosition { block, offset: 0 }, false);
                        Ok(libertum_model::ChangeSet::default())
                    });
                    self.ensure_caret_visible();
                    self.refresh_view();
                }
            }
            Message::ToggleHeading(block) => {
                if !self.collapsed_headings.remove(&block) {
                    self.collapsed_headings.insert(block);
                }
            }
            Message::NoteText(block, index, text) => {
                let Some(doc) = self.doc.as_mut() else {
                    return Task::none();
                };
                let result = doc.edit(|ed| ed.set_note_at(block, index, text));
                return self.finish_edit(result);
            }
            Message::NotesTab(tab) => {
                self.checklist.tab = tab;
                if tab == NotesTab::Checklist {
                    self.refresh_checklist(true);
                    return self.scroll_timeline_later();
                }
            }
            Message::ChecklistDraft(text) => self.checklist.draft = text,
            Message::ChecklistAdd => {
                let text = self.checklist.draft.trim().to_owned();
                if !text.is_empty()
                    && let Some((chapters, current)) = self.checklist_chapters()
                {
                    let on_timeline =
                        self.checklist.order == libertum_model::ChecklistOrder::Timeline;
                    self.modal = Some(Modal::ChecklistScope(checklist_popups::ScopeDraft::new(
                        text,
                        chapters,
                        current,
                        on_timeline,
                    )));
                }
            }
            Message::ChecklistScopeKind(kind) => {
                if let Some(Modal::ChecklistScope(draft)) = &mut self.modal {
                    draft.kind = kind;
                }
            }
            Message::ChecklistScopeToggle(index) => {
                if let Some(Modal::ChecklistScope(draft)) = &mut self.modal
                    && let Some(flag) = draft.ticked.get_mut(index)
                {
                    *flag = !*flag;
                }
            }
            Message::ChecklistScopeOnward(onward) => {
                if let Some(Modal::ChecklistScope(draft)) = &mut self.modal {
                    draft.onward = onward;
                }
            }
            Message::ChecklistScopeCancel => {
                // The typed text stays in the box.
                if matches!(self.modal, Some(Modal::ChecklistScope(_))) {
                    self.modal = None;
                }
            }
            Message::ChecklistScopeConfirm => {
                if let Some(Modal::ChecklistScope(draft)) = &self.modal
                    && let Some(scope) = draft.scope()
                {
                    let text = draft.text.clone();
                    let placement = draft.placement.clone();
                    self.modal = None;
                    if let Some(id) = self.checklist.list.add_scoped(&text, scope) {
                        self.apply_placement(id, &placement);
                        self.checklist.draft.clear();
                        self.checklist_changed();
                        if placement.on {
                            return self.scroll_timeline_later();
                        }
                    }
                }
            }
            Message::ChecklistEditOpen(id) => self.open_checklist_edit(id, false),
            Message::ChecklistPlaceOpen(id) => self.open_checklist_edit(id, true),
            Message::ChecklistPlaceOn(on) => {
                if let Some(draft) = self.placement_draft_mut() {
                    draft.on = on;
                }
            }
            Message::ChecklistPlaceTime(time) => {
                if let Some(draft) = self.placement_draft_mut() {
                    draft.time = time;
                }
            }
            Message::ChecklistPlaceChapter(chapter) => {
                if let Some(draft) = self.placement_draft_mut() {
                    draft.chapter = chapter;
                }
            }
            Message::ChecklistPlaceSpot(spot) => {
                if let Some(draft) = self.placement_draft_mut() {
                    draft.spot = spot;
                }
            }
            Message::ChecklistHappened(id, happened) => {
                if let Some((chapters, _)) = self.checklist_chapters() {
                    self.checklist.chapters = chapters;
                }
                let chapters = &self.checklist.chapters;
                self.checklist.list.set_happened(id, chapters, happened);
                self.checklist_changed();
                return self.scroll_timeline();
            }
            Message::TimelineScroll => return self.scroll_timeline(),
            Message::SidebarDragStart => {
                self.state.open_menu = None;
                self.state.sidebar_dragging = true;
            }
            Message::SidebarDrag(x) => {
                if self.state.sidebar_dragging {
                    self.state.sidebar_width =
                        crate::settings::clamp_sidebar(self.window_width - x, self.window_width);
                }
            }
            Message::SidebarDragEnd => {
                if std::mem::take(&mut self.state.sidebar_dragging) {
                    self.persist_sidebar();
                    // The rows are narrower or wider now, so where the next point is has moved.
                    return self.scroll_timeline();
                }
            }
            Message::ChecklistEditText(text) => {
                if let Some(Modal::ChecklistEdit(draft)) = &mut self.modal {
                    draft.text = text;
                }
            }
            Message::ChecklistEditAliases(aliases) => {
                if let Some(Modal::ChecklistEdit(draft)) = &mut self.modal {
                    draft.aliases = aliases;
                }
            }
            Message::ChecklistEditCancel => {
                if matches!(self.modal, Some(Modal::ChecklistEdit(_))) {
                    self.modal = None;
                }
            }
            Message::ChecklistEditSave => {
                if let Some(Modal::ChecklistEdit(draft)) = &self.modal
                    && draft.valid()
                {
                    let (id, text, aliases, placement) = (
                        draft.id,
                        draft.text.trim().to_owned(),
                        draft.aliases.clone(),
                        draft.placement.clone(),
                    );
                    self.modal = None;
                    self.checklist.list.set_text(id, text);
                    self.checklist.list.set_aliases(id, aliases);
                    self.apply_placement(id, &placement);
                    self.checklist_changed();
                    return self.scroll_timeline_later();
                }
            }
            Message::ChecklistRemove(id) => {
                self.checklist.list.remove(id);
                let points = &self.checklist.list;
                self.characters
                    .list
                    .forget_points_except(|point| points.get(point).is_some());
                self.characters_changed();
            }
            Message::ChecklistDone(id, done) => {
                if let Some(chapter) = self.checklist.chapter.clone() {
                    self.checklist.list.set_done(id, &chapter, done);
                    self.checklist_changed();
                }
            }
            Message::ChecklistOrder(order) => {
                self.checklist.order = order;
                self.rank_checklist();
                return self.scroll_timeline_later();
            }
            Message::ChecklistContext(id) => {
                let (x, y) = cursor_position();
                // Keep the menu on screen: the Notes pane is on the right edge.
                let x = x.min(self.window_width - toolbar::CONTEXT_COMPACT_WIDTH - 8.0);
                let y = y.min(self.window_height - 48.0);
                self.state.open_menu = None;
                self.context_menu = Some(ContextMenuState {
                    x,
                    y,
                    target: toolbar::ContextMenuTarget::ChecklistPoint { id },
                    correction: None,
                });
            }
            Message::Import(message) => return self.on_import(message),
            Message::CharactersSearch(text) => self.characters.search = text,
            Message::CharacterToggle(id) => {
                if !self.characters.expanded.remove(&id) {
                    self.characters.expanded.insert(id);
                }
            }
            Message::CharacterAdd => {
                self.modal = Some(Modal::CharacterEdit(character_popups::CharacterDraft::new(
                    self.plot_point_choices(),
                )));
            }
            Message::CharacterEditOpen(id) => {
                if let Some(character) = self.characters.list.get(id) {
                    let mut draft =
                        character_popups::CharacterDraft::new(self.plot_point_choices());
                    draft.id = Some(id);
                    draft.name = character.name.clone();
                    draft.age = character.age.clone();
                    draft.details = character.details.clone();
                    draft.linked = character.plot_points.clone();
                    self.modal = Some(Modal::CharacterEdit(draft));
                }
            }
            Message::CharacterName(text) => {
                if let Some(Modal::CharacterEdit(draft)) = &mut self.modal {
                    draft.name = text;
                }
            }
            Message::CharacterAge(text) => {
                if let Some(Modal::CharacterEdit(draft)) = &mut self.modal {
                    draft.age = text;
                }
            }
            Message::CharacterDetails(text) => {
                if let Some(Modal::CharacterEdit(draft)) = &mut self.modal {
                    draft.details = text;
                }
            }
            Message::CharacterPoint(point) => {
                if let Some(Modal::CharacterEdit(draft)) = &mut self.modal {
                    draft.toggle(point);
                }
            }
            Message::CharacterCancel => {
                if matches!(self.modal, Some(Modal::CharacterEdit(_))) {
                    self.modal = None;
                }
            }
            Message::CharacterSave => {
                if let Some(Modal::CharacterEdit(draft)) = &self.modal {
                    let saved = match draft.id {
                        Some(id) => self.characters.list.update(
                            id,
                            &draft.name,
                            &draft.age,
                            &draft.details,
                            draft.linked.clone(),
                        ),
                        None => self
                            .characters
                            .list
                            .add(
                                &draft.name,
                                &draft.age,
                                &draft.details,
                                draft.linked.clone(),
                            )
                            .map(|_| ()),
                    };
                    // A refusal leaves the pop-up open (it already explains a repeated name).
                    if saved.is_ok() {
                        self.modal = None;
                        self.characters_changed();
                    }
                }
            }
            Message::CharacterRemove(id) => {
                self.characters.list.remove(id);
                self.characters.expanded.remove(&id);
                self.characters_changed();
            }
            Message::MusicAdd => {
                if self.doc.is_some() {
                    self.modal = Some(Modal::MusicEdit(music_popups::MusicDraft::new()));
                }
            }
            Message::MusicTitle(text) => {
                if let Some(Modal::MusicEdit(draft)) = &mut self.modal {
                    draft.title = text;
                }
            }
            Message::MusicUrl(text) => {
                if let Some(Modal::MusicEdit(draft)) = &mut self.modal {
                    draft.url = text;
                    if matches!(draft.state, music_popups::CopyState::Failed(_)) {
                        draft.state = music_popups::CopyState::Idle;
                    }
                }
            }
            Message::MusicCredit(text) => {
                if let Some(Modal::MusicEdit(draft)) = &mut self.modal {
                    draft.credit = text;
                }
            }
            Message::MusicPermission => {
                if let Some(Modal::MusicEdit(draft)) = &mut self.modal {
                    draft.permission = !draft.permission;
                }
            }
            Message::MusicKeep => {
                if let Some(Modal::MusicEdit(draft)) = &mut self.modal
                    && draft.can_fetch()
                {
                    draft.state = music_popups::CopyState::Fetching;
                    draft.cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                    let cancel = draft.cancel.clone();
                    let url = draft.url.trim().to_owned();
                    let asked = url.clone();
                    return Task::perform(
                        async move { crate::wiki_fetch::fetch_audio(&url, cancel) },
                        move |result| Message::MusicFetched(asked.clone(), result),
                    );
                }
            }
            Message::MusicFetched(url, result) => {
                if let Some(Modal::MusicEdit(draft)) = &mut self.modal
                    && draft.state == music_popups::CopyState::Fetching
                    && draft.url.trim() == url
                {
                    match result {
                        Ok(copy) => {
                            draft.copy = Some(copy);
                            draft.copy_url = url;
                            draft.state = music_popups::CopyState::Idle;
                        }
                        Err(error) => {
                            draft.state = music_popups::CopyState::Failed(
                                music_popups::fetch_failure(&error),
                            );
                        }
                    }
                }
            }
            Message::MusicStop => {
                if let Some(Modal::MusicEdit(draft)) = &self.modal {
                    draft
                        .cancel
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                }
            }
            Message::MusicDropCopy => {
                if let Some(Modal::MusicEdit(draft)) = &mut self.modal {
                    draft.copy = None;
                    draft.copy_url.clear();
                }
            }
            Message::MusicCancel => {
                if let Some(Modal::MusicEdit(draft)) = &self.modal {
                    draft
                        .cancel
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                    self.modal = None;
                }
            }
            Message::MusicSave => return self.insert_player(),
            Message::PlayerClick {
                url,
                title,
                x,
                y,
                width,
                height,
            } => return self.on_player_click(url, title, x, y, width, height),
            Message::MusicLoaded(url, result) => return self.on_music_loaded(url, result),
            Message::MusicTick => {
                let fresh = self.music.player.snapshot();
                let same_sec = fresh.position.as_secs() == self.music.snap.position.as_secs()
                    && fresh.duration.map(|d| d.as_secs())
                        == self.music.snap.duration.map(|d| d.as_secs());
                if same_sec
                    && fresh.playing == self.music.snap.playing
                    && fresh.clip == self.music.snap.clip
                    && fresh.error == self.music.snap.error
                {
                    self.skip_this_update = true;
                }
                self.music.snap = fresh;
            }
            Message::ChecklistTick => {
                // The quiet period is over: score now, past the shortcuts that wait for it.
                let before = self.checklist.rows.clone();
                self.refresh_checklist(true);
                if self.checklist.rows == before {
                    self.skip_this_update = true;
                }
            }
            Message::GoToNote(block, index) => {
                if let Some(doc) = self.doc.as_mut() {
                    let offset = doc
                        .editor()
                        .document()
                        .paragraph(block)
                        .and_then(|p| p.notes().get(index))
                        .map_or(0, |note| note.offset);
                    let _ = doc.edit(|ed| {
                        ed.set_caret(libertum_editor::DocPosition { block, offset }, false);
                        Ok(libertum_model::ChangeSet::default())
                    });
                    self.ensure_caret_visible();
                    self.refresh_view();
                }
            }
            Message::AddBookmark => {
                let Some(doc) = self.doc.as_mut() else {
                    return Task::none();
                };
                let result = doc.edit(|ed| {
                    let name = ed.next_bookmark_name();
                    ed.insert_bookmark(&name).map(|(change, _)| change)
                });
                self.bookmark_draft = None;
                return self.finish_edit(result);
            }
            Message::BookmarkName(block, index, name) => {
                self.bookmark_draft = Some((block, index, name));
            }
            Message::BookmarkNameCommit(block, index) => {
                let name = match self.bookmark_draft.take() {
                    Some((draft_block, draft_index, name))
                        if draft_block == block && draft_index == index =>
                    {
                        name
                    }
                    other => {
                        self.bookmark_draft = other;
                        return Task::none();
                    }
                };
                let Some(doc) = self.doc.as_mut() else {
                    return Task::none();
                };
                let result = doc.edit(|ed| ed.rename_bookmark(block, index, &name));
                return self.finish_edit(result);
            }
            Message::GoToBookmark(block, index) => {
                let offset = self.doc.as_ref().map_or(0, |doc| {
                    doc.editor()
                        .bookmarks()
                        .into_iter()
                        .find(|(bookmark_block, bookmark_index, _)| {
                            *bookmark_block == block && *bookmark_index == index
                        })
                        .map_or(0, |(_, _, bookmark)| bookmark.offset)
                });
                if let Some(doc) = self.doc.as_mut() {
                    let _ = doc.edit(|ed| {
                        ed.set_caret(libertum_editor::DocPosition { block, offset }, false);
                        Ok(libertum_model::ChangeSet::default())
                    });
                    self.ensure_caret_visible();
                    self.refresh_view();
                }
            }
            Message::RemoveBookmark(block, index) => {
                self.bookmark_draft = None;
                let Some(doc) = self.doc.as_mut() else {
                    return Task::none();
                };
                let result = doc.edit(|ed| ed.remove_bookmark(block, index));
                return self.finish_edit(result);
            }
            Message::FormatPane(pane) => {
                self.canvas_focused = false;
                self.state.format_pane = pane;
            }
            Message::DocumentPane(pane) => {
                self.canvas_focused = false;
                self.state.document_pane = pane;
            }
            Message::ToggleSwatch(target) => {
                self.canvas_focused = false;
                self.state.toggle_swatch(target);
            }
            Message::Format(msg) => {
                self.canvas_focused = false;
                self.apply_format(msg);
            }
            Message::Document(msg) => {
                self.canvas_focused = false;
                self.apply_document(msg);
            }
            Message::Step(field, direction) => {
                self.canvas_focused = false;
                field.nudge(&mut self.state, direction);
                self.apply_field(field);
            }
            Message::FieldText(field, text) => {
                self.canvas_focused = false;
                self.state.edit_field(field, text);
            }
            Message::FieldCommit => {
                if let Some((field, _)) = self.state.editing.take() {
                    self.apply_field(field);
                }
            }
            Message::SystemTheme(mode) => {
                tracing::info!(?mode, "system theme reported");
                self.system_mode = mode;
                return self.sync_icon();
            }
            Message::FallbackTheme(dark) => {
                tracing::info!(?dark, "desktop theme read");
                self.fallback_dark = dark;
                return self.sync_icon();
            }
            Message::ScreenshotDue => {
                return window::oldest()
                    .and_then(window::screenshot)
                    .map(Message::Screenshot);
            }
            Message::Screenshot(shot) => {
                if let Some(path) = crate::shot::target() {
                    match crate::shot::save(&shot, &path) {
                        Ok(()) => tracing::info!(path = %path.display(), "screenshot saved"),
                        Err(error) => tracing::error!(%error, "could not save the screenshot"),
                    }
                }
                return iced::exit();
            }
            Message::DragWindow => return window::oldest().and_then(window::drag),
            Message::ToggleMaximise => return window::oldest().and_then(window::toggle_maximize),
        }
        Task::none()
    }

    /// Focus mode on or off. On: the view goes pageless (the writer's own choice is kept and
    /// comes back on leaving), the sidebar, thumbnails and full toolbar are hidden, and pages are
    /// drawn the lightweight way. The document itself is untouched.
    fn toggle_focus(&mut self) {
        self.state.open_menu = None;
        self.state.open_swatch = None;
        if self.doc.is_none() || self.beta.is_some() {
            return;
        }
        let old = self.metrics();
        let old_vp = self.viewport_physical();
        let on = !self.state.focus;
        if let Some(doc) = self.doc.as_mut() {
            if on {
                self.state.focus_restore_pageless = doc.pageless;
                doc.set_pageless(true);
            } else {
                doc.set_pageless(self.state.focus_restore_pageless);
            }
        }
        self.state.focus = on;
        crate::docview::set_lite(on);
        if let Some(doc) = &self.doc {
            doc.source.set_lite_budget(on);
            if on {
                // The chapter pages are kept ready for the sidebar, which focus mode hides.
                doc.source.set_chapter_pins(Vec::new());
            }
        }
        self.reanchor(old, old_vp);
        self.refresh_document_if_visible();
        self.refresh_view();
        self.refresh_format_if_visible();
        if !on {
            // The sidebar lists did not follow the document while it was hidden.
            self.refresh_checklist(true);
        }
    }

    /// A different document is taking over (or none): focus mode belongs to the one it was
    /// turned on for, so it ends here without touching the new document's view.
    fn reset_focus(&mut self) {
        self.state.focus = false;
        self.state.focus_restore_pageless = false;
        crate::docview::set_lite(false);
        if let Some(doc) = &self.doc {
            doc.source.set_lite_budget(false);
        }
    }

    fn toggle_sidebar(&mut self) {
        self.state.open_menu = None;
        self.state.toggle_sidebar();
        // A sidebar that was hidden did not follow the document: catch up on showing it.
        self.refresh_checklist(true);
        if self.format_dirty {
            self.refresh_format();
        }
        if self.document_dirty {
            self.refresh_document();
        }
        self.persist_sidebar();
    }

    /// Insert or Save in the QR pop-up: the code is drawn as a PNG and put in the document with
    /// its text, on its own centred line at the caret or in place of the code being edited.
    fn save_qr(&mut self) -> Task<Message> {
        let Some(Modal::QrEdit(draft)) = &self.modal else {
            return Task::none();
        };
        let (text, target) = (draft.text.clone(), draft.target);
        let Some(png) = draft.picture() else {
            return Task::none();
        };
        let Ok(media) = libertum_model::Media::new(png) else {
            return Task::none();
        };
        let media = std::sync::Arc::new(media);
        let width = qr_popup::DEFAULT_WIDTH_PT.min(self.text_column_width());
        self.modal = None;
        let Some(doc) = self.doc.as_mut() else {
            return Task::none();
        };
        let result = doc.edit(|ed| match target {
            Some((block, index)) => ed.set_qr(block, index, media, &text),
            None => ed.insert_qr(media, width, &text),
        });
        self.canvas_focused = true;
        let task = self.finish_edit(result);
        self.refresh_format();
        task
    }

    /// Copy the sidebar state into the settings and write them.
    fn persist_sidebar(&mut self) {
        self.settings.sidebar_collapsed = !self.state.sidebar_visible;
        self.settings.sidebar_width = self.state.sidebar_width;
        self.settings.inspector = self.state.inspector;
        self.save_settings();
    }

    /// Puts `path` at the front of the recent list (deduplicated, capped) and persists it.
    fn remember_recent(&mut self, path: &std::path::Path) {
        const MAX_RECENT: usize = 8;
        self.settings.recent_files.retain(|recent| recent != path);
        self.settings.recent_files.insert(0, path.to_path_buf());
        self.settings.recent_files.truncate(MAX_RECENT);
        self.save_settings();
    }

    fn save_settings(&self) {
        let Some(path) = &self.settings_path else {
            return;
        };
        if let Err(error) = self.settings.save_to(path) {
            tracing::warn!(%error, path = %path.display(), "could not save settings");
        }
    }

    /// Format inspector controls. Character and paragraph formatting act on the document's
    /// selection; without a document (the home screen, some tests) only the inspector state
    /// changes. Ligatures are bound here per selection; the document-wide switches live in
    /// [`apply_document`].
    fn apply_format(&mut self, msg: FormatMsg) {
        if matches!(msg, FormatMsg::ToggleFontAdvanced) {
            self.state.font_advanced = !self.state.font_advanced;
            return;
        }
        if self.doc.is_some() {
            let para: Option<ParaFormat> = match &msg {
                FormatMsg::Align(a) => Some(ParaFormat {
                    align: Some(model_align(*a)),
                    ..ParaFormat::default()
                }),
                FormatMsg::SpacingMode(mode) => Some(ParaFormat {
                    line_spacing: Some(self.line_spacing_in(*mode)),
                    ..ParaFormat::default()
                }),
                FormatMsg::KeepLines(v) => Some(ParaFormat {
                    keep_together: Some(*v),
                    ..ParaFormat::default()
                }),
                FormatMsg::KeepWithNext(v) => Some(ParaFormat {
                    keep_with_next: Some(*v),
                    ..ParaFormat::default()
                }),
                FormatMsg::WidowOrphan(v) => Some(ParaFormat {
                    widow_control: Some(*v),
                    ..ParaFormat::default()
                }),
                FormatMsg::RemoveHyphenation(v) => Some(ParaFormat {
                    hyphenate: Some(!*v),
                    ..ParaFormat::default()
                }),
                FormatMsg::BorderStyle(v) => Some(ParaFormat {
                    borders: Some(v.borders()),
                    ..ParaFormat::default()
                }),
                FormatMsg::BorderSides(sides) => {
                    self.state.format.border_sides = *sides;
                    let width = self
                        .state
                        .format
                        .border_style
                        .value()
                        .map_or(0.5, BorderStyle::width)
                        .max(0.5);
                    Some(ParaFormat {
                        borders: Some(libertum_model::Borders {
                            sides: *sides,
                            width_pt: width,
                            colour: self.state.format.border_colour,
                            ..libertum_model::Borders::default()
                        }),
                        ..ParaFormat::default()
                    })
                }
                FormatMsg::BorderColour(colour) => {
                    self.state.format.border_colour = *colour;
                    let width = self
                        .state
                        .format
                        .border_style
                        .value()
                        .map_or(0.5, BorderStyle::width)
                        .max(0.5);
                    Some(ParaFormat {
                        borders: Some(libertum_model::Borders {
                            sides: self.state.format.border_sides,
                            width_pt: width,
                            colour: *colour,
                            ..libertum_model::Borders::default()
                        }),
                        ..ParaFormat::default()
                    })
                }
                _ => None,
            };
            if let Some(para) = para {
                self.apply_para(&para);
                return;
            }
            let paragraph_command = matches!(
                msg,
                FormatMsg::Style(_)
                    | FormatMsg::UpdateStyle
                    | FormatMsg::Indent(_)
                    | FormatMsg::PageBreakBefore(_)
                    | FormatMsg::ListKind(_)
            );
            if paragraph_command {
                if let Some(doc) = self.doc.as_mut() {
                    let m = msg.clone();
                    let result = doc.edit(move |ed| match m {
                        FormatMsg::Style(v) => ed.set_paragraph_style(v.id()),
                        FormatMsg::UpdateStyle => ed.update_style_from_selection(),
                        FormatMsg::Indent(d) => ed.indent(d),
                        FormatMsg::PageBreakBefore(on) => ed.set_page_break_before(on),
                        FormatMsg::ListKind(kind) => ed.set_list(kind.model()),
                        _ => Ok(libertum_model::ChangeSet::default()),
                    });
                    let _ = self.finish_edit(result);
                }
                self.canvas_focused = true;
                self.refresh_format();
                return;
            }
            let patch = match &msg {
                FormatMsg::Family(v) => Some(CharFormat {
                    family: Some(v.0.clone()),
                    ..CharFormat::default()
                }),
                FormatMsg::Baseline(v) => Some(CharFormat {
                    vertical: Some(v.vertical()),
                    ..CharFormat::default()
                }),
                FormatMsg::Ligatures(v) => Some(CharFormat {
                    ligatures: Some(v.model()),
                    ..CharFormat::default()
                }),
                FormatMsg::Weight(v) => Some(CharFormat {
                    weight: Some(v.value()),
                    ..CharFormat::default()
                }),
                FormatMsg::Colour(v) => Some(CharFormat {
                    colour: Some(v.text_rgba()),
                    ..CharFormat::default()
                }),
                FormatMsg::Highlight(v) => Some(CharFormat {
                    highlight: Some(v.map(Swatch::highlight_rgba)),
                    ..CharFormat::default()
                }),
                _ => None,
            };
            let toggle = match msg {
                FormatMsg::ToggleBold => Some(Shortcut::Bold),
                FormatMsg::ToggleItalic => Some(Shortcut::Italic),
                FormatMsg::ToggleUnderline => Some(Shortcut::Underline),
                _ => None,
            };
            if let Some(patch) = patch {
                self.apply_char(&patch);
            }
            if let Some(t) = toggle {
                self.toggle_char(t);
            }
            if matches!(msg, FormatMsg::ToggleStrike)
                && let Some(doc) = self.doc.as_mut()
            {
                let result = doc.edit(|ed| ed.toggle_strikethrough());
                let _ = self.finish_edit(result);
            }
            let character = matches!(
                msg,
                FormatMsg::Family(_)
                    | FormatMsg::Baseline(_)
                    | FormatMsg::Ligatures(_)
                    | FormatMsg::Weight(_)
                    | FormatMsg::ToggleBold
                    | FormatMsg::ToggleItalic
                    | FormatMsg::ToggleUnderline
                    | FormatMsg::ToggleStrike
                    | FormatMsg::Colour(_)
                    | FormatMsg::Highlight(_)
            );
            if character {
                self.state.open_swatch = None;
                // Clicking a formatting button leaves the keyboard with the document (Pages).
                self.canvas_focused = true;
                self.refresh_format();
                return;
            }
        }
        let f = &mut self.state.format;
        match msg {
            FormatMsg::Style(v) => f.paragraph_style = Mixed::Value(v),
            FormatMsg::UpdateStyle | FormatMsg::ToggleFontAdvanced => {}
            FormatMsg::Baseline(v) => f.baseline = Mixed::Value(v),
            FormatMsg::Family(v) => f.font_family = Mixed::Value(v),
            FormatMsg::Weight(v) => f.font_weight = Mixed::Value(v),
            FormatMsg::ToggleBold => f.bold = f.bold.toggled(),
            FormatMsg::ToggleItalic => f.italic = f.italic.toggled(),
            FormatMsg::ToggleUnderline => f.underline = f.underline.toggled(),
            FormatMsg::ToggleStrike => f.strikethrough = f.strikethrough.toggled(),
            FormatMsg::Colour(v) => {
                f.colour = Mixed::Value(v);
                self.state.open_swatch = None;
            }
            FormatMsg::Highlight(v) => {
                f.highlight = Mixed::Value(v);
                self.state.open_swatch = None;
            }
            FormatMsg::Align(v) => f.alignment = Mixed::Value(v),
            FormatMsg::Indent(direction) => {
                Field::IndentLeft.nudge_by(&mut self.state, direction, 1.27)
            }
            FormatMsg::SpacingMode(v) => f.line_spacing_mode = Mixed::Value(v),
            FormatMsg::ListKind(v) => f.list_kind = Mixed::Value(v),
            FormatMsg::KeepLines(v) => f.keep_lines_together = Mixed::Value(v),
            FormatMsg::KeepWithNext(v) => f.keep_with_next = Mixed::Value(v),
            FormatMsg::PageBreakBefore(v) => f.page_break_before = Mixed::Value(v),
            FormatMsg::WidowOrphan(v) => f.widow_orphan = Mixed::Value(v),
            FormatMsg::RemoveHyphenation(v) => f.remove_hyphenation = Mixed::Value(v),
            FormatMsg::BorderStyle(v) => f.border_style = Mixed::Value(v),
            FormatMsg::BorderSides(v) => f.border_sides = v,
            FormatMsg::BorderColour(v) => f.border_colour = v,
            FormatMsg::Ligatures(v) => f.ligatures = Mixed::Value(v),
        }
    }

    /// Lays `patch` over the selection (or keeps it for the caret's next typing).
    fn apply_char(&mut self, patch: &CharFormat) {
        let Some(doc) = self.doc.as_mut() else {
            return;
        };
        let result = doc.edit(|ed| ed.format_selection(patch));
        let _ = self.finish_edit(result);
    }

    fn toggle_char(&mut self, which: Shortcut) {
        let Some(doc) = self.doc.as_mut() else {
            return;
        };
        let result = doc.edit(|ed| match which {
            Shortcut::Bold => ed.toggle_bold(),
            Shortcut::Italic => ed.toggle_italic(),
            _ => ed.toggle_underline(),
        });
        let _ = self.finish_edit(result);
        self.refresh_format();
    }

    /// The font-size field's value, applied to the selection.
    fn apply_font_size(&mut self) {
        if let Some(size) = self.state.format.font_size.value() {
            self.apply_char(&CharFormat::sized(f32::from(size.0)));
        }
    }

    /// Lays `patch` over the selected paragraphs as one undo step, leaving the keyboard with
    /// the document.
    fn apply_para(&mut self, patch: &ParaFormat) {
        let Some(doc) = self.doc.as_mut() else {
            return;
        };
        let result = doc.edit(|ed| ed.format_paragraphs(patch));
        let _ = self.finish_edit(result);
        self.canvas_focused = true;
        self.refresh_format();
    }

    /// Applies an inspector field's value to the document once it is stepped or typed in
    /// (on Enter or when another control is used, not on every digit).
    fn apply_field(&mut self, field: Field) {
        if let Field::Margin(side) = field {
            self.apply_margin(side);
            return;
        }
        if field == Field::NumberingStart {
            if let Some(start) = self.state.document.numbering_start {
                self.apply_numbering(|numbering| numbering.start_at = u32::from(start));
            }
            return;
        }
        if field == Field::NumberingStartPage {
            if let Some(page) = self.state.document.numbering_start_page {
                self.apply_numbering(|numbering| {
                    numbering.start_page = u32::from(page).max(1);
                });
            }
            return;
        }
        if matches!(field, Field::HeaderDistance | Field::FooterDistance) {
            let kind = if field == Field::HeaderDistance {
                HfKind::Header
            } else {
                HfKind::Footer
            };
            let value = match field {
                Field::HeaderDistance => self.state.document.header_distance.value(),
                _ => self.state.document.footer_distance.value(),
            };
            let Some(margin) = value else { return };
            let points = margin.to_points();
            if let Some(doc) = self.doc.as_mut() {
                let result = doc.edit(|ed| ed.set_header_footer_distance(kind, points));
                let _ = self.finish_edit(result);
            }
            self.refresh_document();
            return;
        }
        if matches!(field, Field::Columns | Field::Gutter) {
            let Some(doc) = self.doc.as_mut() else {
                return;
            };
            let index = doc.editor().caret_section();
            let result = match field {
                Field::Columns => self
                    .state
                    .format
                    .columns
                    .value()
                    .map(|n| doc.edit(|ed| ed.set_columns(index, n.clamp(1, 12) as u8))),
                _ => self
                    .state
                    .format
                    .gutter_cm
                    .value()
                    .map(|cm| doc.edit(|ed| ed.set_column_gutter(index, cm * 72.0 / 2.54))),
            };
            if let Some(result) = result {
                let _ = self.finish_edit(result);
            }
            self.refresh_section();
            return;
        }
        if self.doc.is_none() {
            return;
        }
        let f = &self.state.format;
        let cm_to_pt = |cm: f32| cm * 72.0 / 2.54;
        let para = match field {
            Field::FontSize => {
                self.apply_font_size();
                self.refresh_format();
                return;
            }
            Field::CharSpacing => {
                if let Some(tenths) = f.char_spacing.value() {
                    self.apply_char(&CharFormat {
                        letter_spacing_pt: Some(f32::from(tenths) / 10.0),
                        ..CharFormat::default()
                    });
                    self.refresh_format();
                }
                return;
            }
            Field::LineSpacing => f.line_spacing.value().map(|l| ParaFormat {
                line_spacing: Some(LineSpacing::Multiple(f32::from(l.0) / 100.0)),
                ..ParaFormat::default()
            }),
            Field::LineSpacingPoints => {
                let mode = f
                    .line_spacing_mode
                    .value()
                    .unwrap_or(LineSpacingMode::Exactly);
                f.line_spacing_pt.value().map(|_| ParaFormat {
                    line_spacing: Some(self.line_spacing_in(mode)),
                    ..ParaFormat::default()
                })
            }
            Field::SpaceBefore => f.space_before.value().map(|p| ParaFormat {
                space_before_pt: Some(f32::from(p.0)),
                ..ParaFormat::default()
            }),
            Field::SpaceAfter => f.space_after.value().map(|p| ParaFormat {
                space_after_pt: Some(f32::from(p.0)),
                ..ParaFormat::default()
            }),
            Field::IndentFirst => f.indent_first_cm.value().map(|cm| ParaFormat {
                indent_first_pt: Some(cm_to_pt(cm)),
                ..ParaFormat::default()
            }),
            Field::IndentLeft => f.indent_left_cm.value().map(|cm| ParaFormat {
                indent_left_pt: Some(cm_to_pt(cm)),
                ..ParaFormat::default()
            }),
            Field::IndentRight => f.indent_right_cm.value().map(|cm| ParaFormat {
                indent_right_pt: Some(cm_to_pt(cm)),
                ..ParaFormat::default()
            }),
            // Section settings (columns, gutter, header and footer distances) are handled
            // before this match; nothing here applies to them.
            _ => None,
        };
        if let Some(para) = para {
            let Some(doc) = self.doc.as_mut() else {
                return;
            };
            let result = doc.edit(|ed| ed.format_paragraphs(&para));
            let _ = self.finish_edit(result);
            self.refresh_format();
        }
    }

    /// The line spacing rule `mode` with the inspector's current value for it (single
    /// spacing, or 14 pt, when the selection is mixed).
    fn line_spacing_in(&self, mode: LineSpacingMode) -> LineSpacing {
        let f = &self.state.format;
        let pt = f.line_spacing_pt.value().map_or(14.0, |p| f32::from(p.0));
        match mode {
            LineSpacingMode::Lines => LineSpacing::Multiple(
                f.line_spacing
                    .value()
                    .map_or(1.0, |l| f32::from(l.0) / 100.0),
            ),
            LineSpacingMode::AtLeast => LineSpacing::AtLeast(pt),
            LineSpacingMode::Exactly => LineSpacing::Exactly(pt),
            LineSpacingMode::Between => LineSpacing::Leading(pt),
        }
    }

    /// Shows the selection's character formatting in the inspector (uniform values, or the
    /// mixed state). O(1) for a caret; O(selected runs) for a selection.
    /// The format a save would use: the file's, else the Settings default (an imported EPUB
    /// is never written back, so it is saved like a new document).
    fn save_format(&self) -> Format {
        self.file
            .as_deref()
            .map(Format::for_path)
            .or_else(|| self.file_context.as_ref().map(FileContext::format))
            .filter(|format| !matches!(format, Format::Epub | Format::Doc))
            .unwrap_or_else(|| Format::from_settings(&self.settings))
    }

    /// The language of the open document: the one its tag names, else the Settings default (a
    /// new file, one that does not say, or one in a language this list does not have).
    fn doc_language(&self) -> DocLanguage {
        self.doc
            .as_ref()
            .and_then(|doc| doc.editor().language())
            .and_then(DocLanguage::from_tag)
            .unwrap_or_else(|| DocLanguage::from(self.settings.spellcheck_language))
    }

    /// The second language of the open document, if it has one this list knows.
    fn doc_language2(&self) -> Option<DocLanguage> {
        self.doc
            .as_ref()
            .and_then(|doc| doc.editor().language2())
            .and_then(DocLanguage::from_tag)
    }

    /// The dictionaries to check the open document with: its language's and its second
    /// language's, those that have one (a document in Chinese, Japanese or Korean only has
    /// none, so nothing is underlined in it).
    fn spell_languages(&self) -> Vec<spell::Language> {
        let mut out: Vec<spell::Language> = Vec::new();
        for language in [Some(self.doc_language()), self.doc_language2()]
            .into_iter()
            .flatten()
            .filter_map(DocLanguage::dictionary)
        {
            if !out.contains(&language) {
                out.push(language);
            }
        }
        out
    }

    /// The dictionary to check the open document with, or `None` when its language has none
    /// (Chinese, Japanese and Korean documents are not spell-checked).
    #[cfg(test)]
    fn spell_language(&self) -> Option<spell::Language> {
        self.doc_language().dictionary()
    }

    /// Gives a document that has no language the Settings default, so it is written into the
    /// file and the choice stays with the document when the default changes later.
    fn stamp_default_language(&self, document: &mut libertum_model::Document) {
        if document
            .sections
            .iter()
            .all(|section| section.language.is_none())
        {
            let tag = self.settings.spellcheck_language.tag().to_owned();
            for section in &mut document.sections {
                section.language = Some(tag.clone());
            }
        }
    }

    /// RTF and Markdown cannot hold a language, so a file of those formats gets the one the
    /// app remembered for its path.
    fn apply_remembered_language(
        &self,
        document: &mut libertum_model::Document,
        path: &std::path::Path,
        format: Format,
    ) {
        if format.keeps_language() {
            return;
        }
        if let Some(language) = self.settings.language_for(path) {
            let second = self.settings.second_language_for(path);
            for section in &mut document.sections {
                section.language = Some(language.tag().to_owned());
                section.language2 = second.map(|s| s.tag().to_owned());
            }
        }
    }

    /// Remembers the open document's language for `path` when its format cannot hold one.
    fn remember_language_for_path(&mut self, path: &std::path::Path) {
        if Format::for_path(path).keeps_language() {
            return;
        }
        let language = self.doc_language();
        let second = self.doc_language2();
        if self.settings.remember_languages(path, language, second) {
            self.save_settings();
        }
    }

    fn format_pane_visible(&self) -> bool {
        self.state.sidebar_visible
            && self.state.inspector == Inspector::Format
            && !self.state.focus
            && self.beta.is_none()
    }

    fn document_pane_visible(&self) -> bool {
        self.state.sidebar_visible
            && self.state.inspector == Inspector::Document
            && !self.state.focus
            && self.beta.is_none()
    }

    fn refresh_format_if_visible(&mut self) {
        if !self.format_pane_visible() {
            self.format_dirty = true;
            return;
        }
        self.refresh_format_now();
    }

    fn refresh_format(&mut self) {
        self.refresh_format_now();
    }

    fn refresh_format_now(&mut self) {
        self.format_dirty = false;
        let Some(doc) = &self.doc else {
            return;
        };
        let editor = doc.editor();
        self.state.in_table = editor.in_table();
        self.state.can_merge_right = editor.can_merge_cell_right();
        self.state.can_merge_below = editor.can_merge_cell_below();
        self.state.can_split_cell = editor.can_split_cell();
        self.state.table_style = editor.table_style_name();
        self.state.column_width_pt = editor.caret_column_width();
        let (image_block, images) = editor.caret_images();
        self.state.images = images
            .iter()
            .enumerate()
            .map(|(index, image)| crate::state::ImageEntry {
                block: image_block,
                index,
                width_pt: image.width_pt,
                alt: image.alt.clone(),
                qr: image.qr_text().is_some(),
                link: image.link(),
                previewable: image
                    .link()
                    .is_some_and(|link| crate::linked::preview_address(&link).is_some()),
            })
            .collect();
        self.state.ruby = editor.ruby_target().map(|(_, _, text)| text);
        self.state.markdown = self
            .file
            .as_deref()
            .map(Format::for_path)
            .or_else(|| self.file_context.as_ref().map(FileContext::format))
            == Some(Format::Markdown);
        let saves_as = self.save_format();
        self.state.keeps_page_colour = saves_as.keeps_page_colour();
        self.state.keeps_watermark = saves_as.keeps_watermark();
        self.state.keeps_vertical = saves_as.keeps_vertical();
        self.state.keeps_ruby = saves_as.keeps_ruby();
        let sum = doc.editor().char_summary();
        fn mixed<T>(v: Option<T>) -> Mixed<T> {
            v.map_or(Mixed::Mixed, Mixed::Value)
        }
        let ps = doc.editor().para_summary();
        let f = &mut self.state.format;
        f.font_family = mixed(sum.family.clone().map(FontName));
        f.baseline = mixed(sum.vertical.map(Baseline::from_vertical));
        f.ligatures = mixed(sum.ligatures.map(Ligature::from_model));
        f.char_spacing = mixed(
            sum.letter_spacing_pt
                .map(|p| (p * 10.0).round().clamp(-100.0, 500.0) as i16),
        );
        f.paragraph_style = mixed(ps.style.and_then(ParagraphStyle::from_id));
        f.style_differs = ps.differs_from_style;
        f.alignment = mixed(ps.align.map(|a| match a {
            Align::Start => Alignment::Left,
            Align::Centre => Alignment::Centre,
            Align::End => Alignment::Right,
            Align::Justify => Alignment::Justify,
        }));
        let points = |v: f32| Points(v.round().clamp(0.0, 1000.0) as u16);
        match ps.line_spacing {
            Some(LineSpacing::Multiple(m)) => {
                f.line_spacing_mode = Mixed::Value(LineSpacingMode::Lines);
                f.line_spacing = Mixed::Value(crate::state::LineSpacing(
                    (m * 100.0).round().clamp(0.0, 1000.0) as u16,
                ));
            }
            Some(LineSpacing::AtLeast(pt)) => {
                f.line_spacing_mode = Mixed::Value(LineSpacingMode::AtLeast);
                f.line_spacing_pt = Mixed::Value(points(pt));
            }
            Some(LineSpacing::Exactly(pt)) => {
                f.line_spacing_mode = Mixed::Value(LineSpacingMode::Exactly);
                f.line_spacing_pt = Mixed::Value(points(pt));
            }
            Some(LineSpacing::Leading(pt)) => {
                f.line_spacing_mode = Mixed::Value(LineSpacingMode::Between);
                f.line_spacing_pt = Mixed::Value(points(pt));
            }
            None => {
                f.line_spacing_mode = Mixed::Mixed;
                f.line_spacing = Mixed::Mixed;
                f.line_spacing_pt = Mixed::Mixed;
            }
        }
        f.space_before = mixed(ps.space_before_pt.map(points));
        f.space_after = mixed(ps.space_after_pt.map(points));
        let cm = |pt: f32| (pt * 2.54 / 72.0 * 100.0).round() / 100.0;
        f.indent_first_cm = mixed(ps.indent_first_pt.map(cm));
        f.indent_left_cm = mixed(ps.indent_left_pt.map(cm));
        f.indent_right_cm = mixed(ps.indent_right_pt.map(cm));
        f.keep_lines_together = mixed(ps.keep_together);
        f.keep_with_next = mixed(ps.keep_with_next);
        f.widow_orphan = mixed(ps.widow_control);
        f.page_break_before = mixed(ps.page_break_before);
        f.list_kind = mixed(ps.list.map(ListKind::from_model));
        f.remove_hyphenation = mixed(ps.hyphenate.map(|h| !h));
        f.border_style = mixed(ps.borders.map(BorderStyle::from_borders));
        if let Some(Some(borders)) = ps.borders {
            f.border_sides = borders.sides;
            f.border_colour = borders.colour;
        }
        let defaults = &doc.editor().document().styles.para_defaults;
        self.state.document.hyphenation = Mixed::Value(defaults.hyphenate);
        f.font_weight = mixed(sum.weight.map(FontWeight::nearest));
        f.font_size = mixed(
            sum.size_pt
                .map(|s| Points(s.round().clamp(1.0, 400.0) as u16)),
        );
        f.bold = mixed(sum.is_bold());
        f.italic = mixed(sum.italic);
        f.underline = mixed(sum.underline);
        f.strikethrough = mixed(sum.strikethrough);
        f.colour = mixed(sum.colour.and_then(Swatch::from_text_rgba));
        f.highlight = match sum.highlight {
            Some(None) => Mixed::Value(None),
            Some(Some(rgba)) => mixed(Swatch::from_highlight_rgba(rgba).map(Some)),
            None => Mixed::Mixed,
        };
    }

    // The Document pane's page setup is document-wide; the Section pane edits the caret's
    // section. Headers, footers and section columns remain unbound until those units.
    fn apply_document(&mut self, msg: DocumentMsg) {
        match msg {
            DocumentMsg::WatermarkText(text) => {
                self.state.document.watermark_text = text;
            }
            DocumentMsg::WatermarkApply => {
                let d = &self.state.document;
                let watermark =
                    libertum_model::Watermark::new(&d.watermark_text, d.watermark_diagonal);
                if watermark.is_none() {
                    return;
                }
                if let Some(doc) = self.doc.as_mut() {
                    let result = doc.edit(|ed| ed.set_watermark(watermark));
                    let _ = self.finish_edit(result);
                }
                self.refresh_document();
            }
            DocumentMsg::WatermarkDiagonal(on) => {
                self.state.document.watermark_diagonal = on;
                // A watermark already on the pages turns at once.
                let current = self
                    .doc
                    .as_ref()
                    .and_then(|doc| doc.editor().watermark().cloned());
                if let (Some(current), Some(doc)) = (current, self.doc.as_mut()) {
                    let watermark = libertum_model::Watermark {
                        diagonal: on,
                        ..current
                    };
                    let result = doc.edit(|ed| ed.set_watermark(Some(watermark)));
                    let _ = self.finish_edit(result);
                    self.refresh_document();
                }
            }
            DocumentMsg::WatermarkRemove => {
                if let Some(doc) = self.doc.as_mut() {
                    let result = doc.edit(|ed| ed.set_watermark(None));
                    let _ = self.finish_edit(result);
                }
                self.refresh_document();
            }
            DocumentMsg::PageColour(colour) => {
                if let Some(doc) = self.doc.as_mut() {
                    let result = doc.edit(|ed| ed.set_page_colour(colour));
                    let _ = self.finish_edit(result);
                }
                self.refresh_document();
            }
            DocumentMsg::Language(_) | DocumentMsg::Language2(_) => {
                let was_dirty = self.dirty;
                if let Some(doc) = self.doc.as_mut() {
                    let result = doc.edit(|ed| match &msg {
                        DocumentMsg::Language(language) => ed.set_language(Some(language.tag())),
                        DocumentMsg::Language2(second) => {
                            let first = ed.language().map(str::to_owned);
                            ed.set_languages(first.as_deref(), second.map(DocLanguage::tag))
                        }
                        _ => unreachable!("matched above"),
                    });
                    let _ = self.finish_edit(result);
                }
                // An RTF or Markdown file cannot hold the choice, so it is not an unsaved
                // change to the file: the app remembers it by path at once instead.
                if !self.save_format().keeps_language() {
                    self.dirty = was_dirty;
                    if let Some(path) = self.file.clone() {
                        self.remember_language_for_path(&path);
                    }
                }
                self.refresh_document();
                for language in self.spell_languages() {
                    spell::warm(language);
                }
                self.spell_ignored_once.clear();
                // The next quiet tick re-checks the page in the new language.
                self.spell_signature = None;
                note_spell_edit();
            }
            DocumentMsg::Vertical(on) => {
                if let Some(doc) = self.doc.as_mut() {
                    let result = doc.edit(|ed| ed.set_vertical_text(on));
                    let _ = self.finish_edit(result);
                }
                self.refresh_document();
            }
            DocumentMsg::PageColourHex(text) => {
                self.state.document.page_colour_hex = text;
            }
            DocumentMsg::PageColourHexApply => {
                let Some(colour) =
                    crate::state::parse_page_colour_hex(&self.state.document.page_colour_hex)
                else {
                    return;
                };
                if let Some(doc) = self.doc.as_mut() {
                    let result = doc.edit(|ed| ed.set_page_colour(Some(colour)));
                    let _ = self.finish_edit(result);
                }
                self.refresh_document();
            }
            DocumentMsg::Hyphenation(on) => {
                if let Some(doc) = self.doc.as_mut() {
                    let result = doc.edit(|ed| ed.set_document_hyphenation(on));
                    let _ = self.finish_edit(result);
                }
                self.refresh_format();
                self.refresh_document();
            }
            DocumentMsg::Ligatures(on) => {
                let ligatures = if on {
                    Ligatures::Standard
                } else {
                    Ligatures::None
                };
                if let Some(doc) = self.doc.as_mut() {
                    let result = doc.edit(|ed| ed.set_document_ligatures(ligatures));
                    let _ = self.finish_edit(result);
                }
                self.refresh_document();
            }
            DocumentMsg::PageSize(size) => {
                self.apply_page_setup(|page| page.paper = size.model());
            }
            DocumentMsg::Orientation(orientation) => {
                self.apply_page_setup(|page| page.orientation = orientation.model());
            }
            DocumentMsg::NumberingOn(on) => {
                self.apply_numbering(|numbering| numbering.show = on);
            }
            DocumentMsg::NumberingUseCurrentPage => {
                // The page the caret is on, not merely the middle of the viewport.
                let page = self
                    .doc
                    .as_ref()
                    .and_then(DocView::caret_page_index)
                    .map_or(self.state.current_page, |index| index + 1)
                    .max(1)
                    .min(u16::MAX as usize) as u16;
                self.state.document.numbering_start_page = Some(page);
                self.apply_numbering(|numbering| numbering.start_page = u32::from(page));
            }
            DocumentMsg::NumberingUpdate => {
                let page = self.state.document.numbering_start_page.unwrap_or(1).max(1);
                let at = self.state.document.numbering_start.unwrap_or(1);
                self.apply_numbering(|numbering| {
                    numbering.start_page = u32::from(page);
                    numbering.start_at = u32::from(at);
                });
            }
            DocumentMsg::NumberingVertical(vertical) => {
                self.apply_numbering(|numbering| numbering.position.vertical = vertical.model());
            }
            DocumentMsg::NumberingHorizontal(horizontal) => {
                self.apply_numbering(|numbering| {
                    numbering.position.horizontal = horizontal.model();
                });
            }
            DocumentMsg::NumberingMirror(mirror) => {
                self.apply_numbering(|numbering| numbering.position.mirror = mirror);
            }
            DocumentMsg::HideOnFirstPage(hidden) => {
                self.apply_numbering(|numbering| numbering.hide_first_page = hidden);
            }
            DocumentMsg::Header(on) => {
                self.edit_header_footer(|ed, index| {
                    ed.set_header_footer_enabled(index, HfKind::Header, on)
                });
            }
            DocumentMsg::Footer(on) => {
                self.edit_header_footer(|ed, index| {
                    ed.set_header_footer_enabled(index, HfKind::Footer, on)
                });
            }
            DocumentMsg::HeaderText(variant, text) => {
                self.edit_header_footer(|ed, index| {
                    ed.set_header_footer_text(index, HfKind::Header, variant, text)
                });
            }
            DocumentMsg::FooterText(variant, text) => {
                self.edit_header_footer(|ed, index| {
                    ed.set_header_footer_text(index, HfKind::Footer, variant, text)
                });
            }
            DocumentMsg::DifferentFirstPage(on) => {
                self.edit_header_footer(|ed, index| ed.set_different_first_page(index, on));
            }
            DocumentMsg::DifferentEvenOdd(on) => {
                self.edit_header_footer(|ed, index| ed.set_different_even_odd(index, on));
            }
            DocumentMsg::LinkHeaders(link) => {
                self.edit_section(|section| section.link_headers_to_previous = link);
            }
            DocumentMsg::LinkFooters(link) => {
                self.edit_section(|section| section.link_footers_to_previous = link);
            }
            DocumentMsg::FootnoteText(text) => {
                let Some(doc) = self.doc.as_mut() else {
                    return;
                };
                let result = doc.edit(|ed| ed.set_footnote_text(text));
                let _ = self.finish_edit(result);
            }
        }
    }

    /// Runs a header or footer edit on the caret's section and refreshes the inspector. The
    /// edit's own typing coalesces in the history, so a typed header is one undo step.
    fn edit_header_footer(
        &mut self,
        edit: impl FnOnce(
            &mut libertum_editor::Editor,
            usize,
        ) -> Result<libertum_model::ChangeSet, libertum_editor::EditorError>,
    ) {
        let Some(doc) = self.doc.as_mut() else {
            return;
        };
        let result = doc.edit(|ed| {
            let index = ed.caret_section();
            edit(ed, index)
        });
        let _ = self.finish_edit(result);
        self.refresh_document();
    }

    /// Applies `change` to the caret's section as one undo step.
    fn edit_section(&mut self, change: impl FnOnce(&mut Section)) {
        let Some(doc) = self.doc.as_mut() else {
            return;
        };
        let result = doc.edit(|ed| {
            let index = ed.caret_section();
            let mut section = ed
                .document()
                .sections
                .get(index)
                .cloned()
                .unwrap_or_default();
            change(&mut section);
            ed.set_section(index, section)
        });
        let _ = self.finish_edit(result);
        self.refresh_document();
    }

    /// Applies a page-setup change to the whole document as one undo step, then re-paginates
    /// through [`DocView::sync`] (the model owns the page setup now).
    fn apply_page_setup(&mut self, change: impl FnOnce(&mut PageSetup)) {
        let Some(doc) = self.doc.as_mut() else {
            return;
        };
        let mut setup = doc.editor().page_setup_at_caret();
        change(&mut setup);
        let result = doc.edit(|ed| ed.set_page_setup_at_caret(setup));
        let _ = self.finish_edit(result);
        self.refresh_document();
    }

    /// Applies one margin stepper (`Field::Margin`) to the document.
    fn apply_margin(&mut self, side: MarginSide) {
        let Some(value) = self.state.document.margin(side).value() else {
            return;
        };
        let points = value.to_points();
        self.apply_page_setup(|page| match side {
            MarginSide::Top => page.margins.top = points,
            MarginSide::Bottom => page.margins.bottom = points,
            MarginSide::Left => page.margins.left = points,
            MarginSide::Right => page.margins.right = points,
        });
    }

    /// Reads the document's page setup and document-wide switches back into the inspector, so
    /// the controls show the document rather than a copy of their last click.
    fn refresh_document_if_visible(&mut self) {
        if let Some(doc) = &self.doc {
            // Keep the toolbar's pageless checkmark current even when the inspector is hidden.
            self.state.pageless = if self.state.focus {
                self.state.focus_restore_pageless
            } else {
                doc.pageless
            };
        }
        if !self.document_pane_visible() && !self.format_pane_visible() {
            self.document_dirty = true;
            return;
        }
        self.refresh_document_now();
    }

    fn refresh_document(&mut self) {
        self.refresh_document_now();
    }

    fn refresh_document_now(&mut self) {
        self.document_dirty = false;
        let Some(doc) = &self.doc else {
            return;
        };
        // Focus mode makes the view pageless without it being the writer's choice: the choice
        // is what the file remembers and what leaving focus goes back to.
        self.state.pageless = if self.state.focus {
            self.state.focus_restore_pageless
        } else {
            doc.pageless
        };
        let setup = doc.editor().page_setup_at_caret();
        let language = self.doc_language();
        let language2 = self.doc_language2();
        let vertical = doc.is_vertical();
        let document = doc.editor().document();
        let d = &mut self.state.document;
        d.page_size = Mixed::Value(PageSize::from_model(setup.paper));
        d.orientation = Mixed::Value(Orientation::from_model(setup.orientation));
        d.margin_top = Mixed::Value(Margin::from_points(setup.margins.top));
        d.margin_bottom = Mixed::Value(Margin::from_points(setup.margins.bottom));
        d.margin_left = Mixed::Value(Margin::from_points(setup.margins.left));
        d.margin_right = Mixed::Value(Margin::from_points(setup.margins.right));
        d.hyphenation = Mixed::Value(document.styles.para_defaults.hyphenate);
        d.ligatures = Mixed::Value(document.styles.defaults.ligatures != Ligatures::None);
        let watermark = document.sections.first().and_then(|s| s.watermark.as_ref());
        d.watermark_on = watermark.is_some();
        d.watermark_diagonal = watermark.is_none_or(|w| w.diagonal);
        let want_watermark = watermark.map_or("", |w| w.text.as_str());
        if d.watermark_text != want_watermark {
            d.watermark_text.clear();
            d.watermark_text.push_str(want_watermark);
        }
        d.page_colour = doc.editor().page_colour();
        d.language = language;
        d.language2 = language2;
        d.vertical = vertical;
        if let Some([r, g, b, _]) = d.page_colour {
            use std::fmt::Write;
            d.page_colour_hex.clear();
            let _ = write!(&mut d.page_colour_hex, "#{r:02X}{g:02X}{b:02X}");
        } else {
            d.page_colour_hex.clear();
        }
        self.refresh_section();
    }

    fn refresh_section_if_visible(&mut self) {
        if !self.document_pane_visible() && !self.format_pane_visible() {
            self.document_dirty = true;
            return;
        }
        self.refresh_section();
    }

    /// Reads the caret section's page-number settings back into the Section pane.
    fn refresh_section(&mut self) {
        let Some(doc) = &self.doc else {
            return;
        };
        let sync_str = |dst: &mut String, src: &str| {
            if dst != src {
                dst.clear();
                dst.push_str(src);
            }
        };
        let index = doc.editor().caret_section();
        let document = doc.editor().document();
        let default_section;
        let section = match document.sections.get(index) {
            Some(s) => s,
            None => {
                default_section = libertum_model::Section::default();
                &default_section
            }
        };
        // Page numbering belongs to the document, not the caret's section.
        let numbering = document.page_numbering();
        let d = &mut self.state.document;
        d.numbering_start = Some(numbering.start_at.min(u32::from(u16::MAX)) as u16);
        d.numbering_start_page = Some(numbering.start_page.min(u32::from(u16::MAX)) as u16);
        d.numbering_on = Mixed::Value(numbering.show);
        d.numbering_vertical =
            Mixed::Value(NumberingVertical::from_model(numbering.position.vertical));
        d.numbering_horizontal = Mixed::Value(NumberingHorizontal::from_model(
            numbering.position.horizontal,
        ));
        d.numbering_mirror = Mixed::Value(numbering.position.mirror);
        d.hide_on_first_page = Mixed::Value(numbering.hide_first_page);
        // Headers and footers: the Document pane edits the caret's section, like the
        // page-number options above.
        d.header = Mixed::Value(section.headers.enabled());
        d.footer = Mixed::Value(section.footers.enabled());
        sync_str(
            &mut d.header_text,
            section.headers.default.as_ref().map_or("", |h| &h.text),
        );
        sync_str(
            &mut d.first_header_text,
            section.headers.first.as_ref().map_or("", |h| &h.text),
        );
        sync_str(
            &mut d.even_header_text,
            section.headers.even.as_ref().map_or("", |h| &h.text),
        );
        sync_str(
            &mut d.footer_text,
            section.footers.default.as_ref().map_or("", |h| &h.text),
        );
        sync_str(
            &mut d.first_footer_text,
            section.footers.first.as_ref().map_or("", |h| &h.text),
        );
        sync_str(
            &mut d.even_footer_text,
            section.footers.even.as_ref().map_or("", |h| &h.text),
        );
        d.different_first_page =
            Mixed::Value(section.headers.different_first || section.footers.different_first);
        d.different_even_odd =
            Mixed::Value(section.headers.different_even_odd || section.footers.different_even_odd);
        d.link_headers = Mixed::Value(section.link_headers_to_previous);
        d.link_footers = Mixed::Value(section.link_footers_to_previous);
        let block = doc.editor().caret().block;
        d.footnote_number = doc.footnote_number(block);
        sync_str(
            &mut d.footnote_text,
            document
                .paragraph(block)
                .and_then(|paragraph| paragraph.note())
                .unwrap_or(""),
        );
        d.header_distance = Mixed::Value(Margin::from_points(section.header_distance_pt));
        d.footer_distance = Mixed::Value(Margin::from_points(section.footer_distance_pt));
        // The Layout pane's Columns and Gutter are section settings; show the caret's.
        let cm = section.column_gutter_pt * 2.54 / 72.0;
        let f = &mut self.state.format;
        f.columns = Mixed::Value(u16::from(section.columns.max(1)));
        f.gutter_cm = Mixed::Value((cm * 100.0).round() / 100.0);
    }

    pub fn view(&self) -> Element<'_, Message> {
        let started = Instant::now();
        let element = self.view_inner();
        let elapsed = started.elapsed();
        if elapsed >= Duration::from_micros(300) {
            perf::event("view", elapsed.as_secs_f64() * 1000.0, String::new);
        }
        element
    }

    fn view_inner(&self) -> Element<'_, Message> {
        let t = Tokens::of(self.scheme());
        let Some(doc) = &self.doc else {
            // Prompts (the stitch dialog, an open error, crash recovery) belong on the home
            // screen too: without this layer they were set but never drawn.
            let home = home::view(
                self.home_selection,
                self.home_user,
                &self.user_templates,
                &self.settings.recent_files,
                t,
            );
            let home: Element<'_, Message> = if self.settings_open {
                stack![home, self.settings_layer(t)].into()
            } else {
                home
            };
            return match &self.modal {
                None => home,
                Some(_) => stack![home, self.modal_layer(t)].into(),
            };
        };
        // Focus mode: the document alone on its own paper colour, drawn the lightweight way.
        let focus = self.state.focus && self.beta.is_none();
        let (compare_added, compare_removed) = self.compare_rects();
        // The canvas uses the geometry the document is laid out with, so a page-setup change
        // resizes the pages as soon as `DocView` has re-paginated.
        let caret_rect = doc.caret_rect();
        let (geometries, used_heights) = doc.page_views();
        let canvas = canvas::view(
            CanvasProps {
                zoom: self.state.zoom,
                geometry: doc.geometry,
                page_count: doc.page_total(),
                scale_factor: self.scale_factor,
                scroll: self.scroll,
                live: self.live_scroll.clone(),
                source: doc.source.clone(),
                paper: crate::pagetheme::paper(
                    if self.beta.is_some() {
                        crate::settings::PageTheme::Document
                    } else {
                        self.settings.page_theme
                    },
                    doc.editor().page_colour(),
                ),
                caret: caret_rect.filter(|_| self.caret_on),
                ime_enabled: self.canvas_focused && self.state.editing.is_none(),
                caret_style: doc.caret_style(),
                ime_caret: caret_rect,
                vertical_text: doc.is_vertical(),
                composition_vertical: doc.is_vertical() && !doc.caret_in_upright_cell(),
                selection: doc.selection_rects_on(self.pages_near_view()),
                find: self.find_match_rects(),
                spell: self.spell_rects(),
                corrections: self.correction_rects(),
                // Players are placeholders in focus mode: nothing to click or play.
                players: if focus {
                    Vec::new()
                } else {
                    self.player_overlays()
                },
                compare_added,
                compare_removed,
                preedit: self.preedit_overlay(),
                animate: self.autoscroll.as_ref().is_some_and(AutoScroll::active),
                booklet: self.state.booklet,
                continuous: doc.pageless,
                geometries,
                used_heights,
                metrics_cache: self.canvas_metrics_cache.clone(),
            },
            Message::Canvas,
        );
        // In focus mode the window behind the text is the paper itself, so the words sit on one
        // surface instead of on a page over a separate background.
        let canvas_colour = if focus {
            crate::pagetheme::paper(self.settings.page_theme, doc.editor().page_colour())
                .map_or(iced::Color::WHITE, |[r, g, b, _]| {
                    iced::Color::from_rgb8(r, g, b)
                })
        } else {
            t.canvas
        };
        let mut canvas_stack = stack![
            container(canvas)
                .width(Length::Fill)
                .height(Length::Fill)
                .style(move |_| container::background(canvas_colour))
        ]
        .width(Length::Fill)
        .height(Length::Fill);
        if self.state.show_word_count && self.beta.is_none() && !focus {
            canvas_stack = canvas_stack.push(self.word_count_pill(t));
        }
        if self.settings.show_performance {
            canvas_stack = canvas_stack.push(self.fps_pill());
        }
        if self.bench.is_some() {
            canvas_stack = canvas_stack.push(self.bench_progress_layer(t));
        }

        let mut main = row![].height(Length::Fill);
        if self.state.thumbnails && !doc.pageless && !focus {
            main = main.push(self.thumbnails_panel(doc.page_total(), t));
        }
        main = main.push(canvas_stack);
        let headings: &[HeadingEntry] = if self.state.inspector == Inspector::Headers {
            &self.headings
        } else {
            &[]
        };
        let notes: &[NoteEntry] = if self.state.inspector == Inspector::Notes {
            &self.notes
        } else {
            &[]
        };
        let bookmarks: &[BookmarkEntry] = if self.state.inspector == Inspector::Bookmarks {
            &self.bookmarks
        } else {
            &[]
        };
        let draft = self
            .bookmark_draft
            .as_ref()
            .map(|(block, index, name)| (*block, *index, name.as_str()));
        let checklist = ChecklistView {
            checklist: &self.checklist.list,
            rows: &self.checklist.rows,
            chapter: self
                .checklist
                .chapter
                .as_ref()
                .map(|chapter| chapter.title.as_str()),
            order: self.checklist.order,
            draft: &self.checklist.draft,
            chapters: &self.checklist.chapters,
        };
        let characters = CharactersView {
            cast: &self.characters.list,
            points: &self.checklist.list,
            search: &self.characters.search,
            expanded: &self.characters.expanded,
        };
        if self.beta.is_none()
            && !focus
            && let Some(sidebar) = inspector::view(
                &self.state,
                headings,
                &self.collapsed_headings,
                NotesPane {
                    tab: self.checklist.tab,
                    entries: notes,
                    checklist,
                    characters,
                },
                bookmarks,
                draft,
                t,
            )
        {
            main = main.push(sidebar);
        }

        let page = if self.beta.is_some() {
            column![self.beta_bar(t), main]
        } else if focus {
            column![crate::focus::bar(&self.state, t), main]
        } else {
            column![
                toolbar::view(&self.state, self.metrics().percent(), t),
                main,
            ]
        };
        let base: Element<'_, Message> = container(page)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| container::background(t.chrome))
            .into();

        let base: Element<'_, Message> = match self.state.open_menu {
            None => base,
            Some(menu) => {
                let dismiss = mouse_area(space().width(Length::Fill).height(Length::Fill))
                    .on_press(Message::CloseMenu);
                stack![
                    base,
                    dismiss,
                    toolbar::menu_layer(menu, &self.state, self.window_width, t)
                ]
                .into()
            }
        };
        let base: Element<'_, Message> =
            if self.state.open_menu == Some(Menu::Export) && self.state.ao3_open {
                stack![base, toolbar::ao3_layer(&self.state, self.window_width, t)].into()
            } else {
                base
            };
        let base: Element<'_, Message> =
            if self.state.open_menu == Some(Menu::Insert) && self.state.chapter_items_open {
                stack![
                    base,
                    toolbar::chapter_items_layer(&self.state, self.window_width, t)
                ]
                .into()
            } else {
                base
            };
        let base: Element<'_, Message> = if self.state.find.open {
            stack![base, self.find_layer(t)].into()
        } else {
            base
        };
        let base: Element<'_, Message> = if self.compare_on() {
            stack![base, self.compare_layer(t)].into()
        } else {
            base
        };
        let base: Element<'_, Message> = if self.settings_open {
            stack![base, self.settings_layer(t)].into()
        } else {
            base
        };
        let base: Element<'_, Message> = match &self.beta {
            Some(beta) if beta.settings_open => stack![base, self.beta_settings_layer(t)].into(),
            _ => base,
        };
        let base: Element<'_, Message> =
            match self.beta.as_ref().and_then(|b| b.correcting.as_deref()) {
                Some(draft) => stack![base, self.beta_correct_layer(draft, t)].into(),
                None => base,
            };
        let base: Element<'_, Message> = if self.bench_report_open && self.bench.is_none() {
            stack![base, self.bench_report_layer(t)].into()
        } else {
            base
        };
        let base: Element<'_, Message> = match &self.context_menu {
            None => base,
            Some(menu) => stack![
                base,
                mouse_area(space().width(Length::Fill).height(Length::Fill))
                    .on_press(Message::CloseMenu),
                toolbar::context_layer(&menu.target, menu.correction.as_ref(), menu.x, menu.y, t)
            ]
            .into(),
        };
        let base: Element<'_, Message> = match &self.modal {
            None => base,
            Some(_) => stack![base, self.modal_layer(t)].into(),
        };
        // The vocabulary window sits over the chapter window it re-ranks (and over Settings,
        // which links to it), so it is pushed last.
        let base: Element<'_, Message> = if self.vocabulary_open {
            stack![base, self.tag_vocabulary_layer(t)].into()
        } else {
            base
        };
        // The tool runner is a developer window; it goes over everything else.
        match &self.runner {
            Some(runner) => stack![base, self.runner_layer(runner, t)].into(),
            None => base,
        }
    }

    /// The Date & Time chooser: fixed or updated-on-save, and the written form to use. Every
    /// format row shows what it would insert now, so date-only and time-only forms are as
    /// easy to pick as a full date and time.
    fn date_time_layer(
        &self,
        updated: bool,
        format: DateTimeFormat,
        t: Tokens,
    ) -> Element<'_, Message> {
        use crate::widgets::controls;
        let now = now_seconds();
        let source = segmented::select(
            t,
            Look::Raised,
            &[
                (false, Content::Label(s::DATE_TIME_INSERTED)),
                (true, Content::Label(s::DATE_TIME_UPDATED)),
            ],
            Some(updated),
            Message::DateTimeUpdated,
        );
        let option = |option: DateTimeFormat, selected: bool| -> Element<'_, Message> {
            button(text(libertum_editor::format_date_time(now, option)).size(12))
                .padding([5, 10])
                .width(Length::Fill)
                .style(move |_, _| button::Style {
                    background: Some(if selected { t.accent } else { t.control }.into()),
                    text_color: if selected { t.on_accent } else { t.text },
                    border: border::rounded(5),
                    ..button::Style::default()
                })
                .on_press(Message::DateTimeFormat(option))
                .into()
        };
        let mut list = column![].spacing(3);
        for (content, heading) in [
            (DateTimeContent::DateAndTime, s::DATE_TIME_GROUP_DATE_TIME),
            (DateTimeContent::Date, s::DATE_TIME_GROUP_DATE),
            (DateTimeContent::Time, s::DATE_TIME_GROUP_TIME),
        ] {
            list = list.push(controls::caption(t, heading));
            for pick in DateTimeFormat::ALL
                .iter()
                .filter(|f| f.content() == content)
            {
                list = list.push(option(*pick, *pick == format));
            }
        }
        let cancel = button(text(s::CANCEL).size(13))
            .padding([6, 16])
            .style(move |_, status| flat(t, status))
            .on_press(Message::CloseDateTime);
        let insert = button(text(s::DATE_TIME_INSERT).size(13))
            .padding([6, 18])
            .style(move |_, _| button::Style {
                background: Some(t.accent.into()),
                text_color: t.on_accent,
                border: border::rounded(6),
                ..button::Style::default()
            })
            .on_press(Message::DateTimeInsert);
        let card = container(
            column![
                text(s::DATE_TIME_TITLE)
                    .size(15)
                    .font(controls::bold())
                    .color(t.text),
                column![
                    controls::caption(t, s::DATE_TIME_SOURCE),
                    source,
                    controls::caption(t, s::DATE_TIME_UPDATED_HINT),
                ]
                .spacing(4),
                list,
                row![space::horizontal(), cancel, insert].spacing(8),
            ]
            .spacing(12),
        )
        .padding(18)
        .width(Length::Fixed(420.0))
        .style(move |_| container::Style {
            background: Some(t.inspector.into()),
            border: border::rounded(12),
            shadow: iced::Shadow {
                color: t.shadow,
                offset: iced::Vector::new(0.0, 8.0),
                blur_radius: 24.0,
            },
            ..container::Style::default()
        });
        stack![
            mouse_area(space().width(Length::Fill).height(Length::Fill))
                .on_press(Message::CloseDateTime),
            container(iced::widget::opaque(card))
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .center_y(Length::Fill),
        ]
        .into()
    }

    /// Insert > Linked Image or Video: the address, a description and whether to download a
    /// preview.
    fn linked_media_layer<'a>(&'a self, modal: &'a Modal, t: Tokens) -> Element<'a, Message> {
        use crate::widgets::controls;
        let Modal::LinkedMedia {
            url,
            alt,
            video,
            preview,
            busy,
            error,
            ..
        } = modal
        else {
            return space().into();
        };
        let kind = segmented::select(
            t,
            Look::Raised,
            &[
                (false, Content::Label(s::LINKED_KIND_IMAGE)),
                (true, Content::Label(s::LINKED_KIND_VIDEO)),
            ],
            Some(*video),
            Message::LinkedVideo,
        );
        let mut address = iced::widget::text_input(s::LINKED_URL_PLACEHOLDER, url)
            .size(13)
            .padding(7);
        let mut description = iced::widget::text_input(s::LINKED_ALT_PLACEHOLDER, alt)
            .size(13)
            .padding(7);
        let mut check = iced::widget::checkbox(*preview)
            .label(s::LINKED_PREVIEW)
            .size(15);
        if !*busy {
            address = address
                .on_input(Message::LinkedUrl)
                .on_submit(Message::LinkedInsert);
            description = description
                .on_input(Message::LinkedAlt)
                .on_submit(Message::LinkedInsert);
            check = check.on_toggle(Message::LinkedPreview);
        }
        let cancel = button(text(s::CANCEL).size(13))
            .padding([6, 16])
            .style(move |_, status| flat(t, status))
            .on_press_maybe((!*busy).then_some(Message::CloseLinkedMedia));
        let insert = button(text(s::LINKED_INSERT).size(13))
            .padding([6, 18])
            .style(move |_, _| button::Style {
                background: Some(t.accent.into()),
                text_color: t.on_accent,
                border: border::rounded(6),
                ..button::Style::default()
            })
            .on_press_maybe((!*busy).then_some(Message::LinkedInsert));
        let mut card = column![
            text(s::LINKED_TITLE)
                .size(15)
                .font(controls::bold())
                .color(t.text),
            kind,
            address,
            description,
            check,
            controls::caption(t, s::LINKED_HINT),
        ]
        .spacing(10);
        if *busy {
            card = card.push(text(s::LINKED_DOWNLOADING).size(12).color(t.text_secondary));
        }
        if let Some(error) = error {
            card = card.push(text(error.as_str()).size(12).color(t.accent));
        }
        card = card.push(row![space::horizontal(), cancel, insert].spacing(8));
        let card = container(card)
            .padding(18)
            .width(Length::Fixed(440.0))
            .style(move |_| container::Style {
                background: Some(t.inspector.into()),
                border: border::rounded(12),
                shadow: iced::Shadow {
                    color: t.shadow,
                    offset: iced::Vector::new(0.0, 8.0),
                    blur_radius: 24.0,
                },
                ..container::Style::default()
            });
        stack![
            mouse_area(space().width(Length::Fill).height(Length::Fill))
                .on_press(Message::CloseLinkedMedia),
            container(iced::widget::opaque(card))
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .center_y(Length::Fill),
        ]
        .into()
    }

    /// Insert > Link: the text (when nothing was selected), the address and an optional
    /// tooltip, with Apply, Remove and Open.
    fn link_layer<'a>(&'a self, modal: &'a Modal, t: Tokens) -> Element<'a, Message> {
        use crate::widgets::controls;
        let Modal::Link {
            text: shown,
            has_text,
            url,
            title,
            existing,
            error,
        } = modal
        else {
            return space().into();
        };
        let address = iced::widget::text_input(s::LINK_URL_PLACEHOLDER, url)
            .size(13)
            .padding(7)
            .on_input(Message::LinkAddress)
            .on_submit(Message::ApplyLink);
        let tooltip = iced::widget::text_input(s::LINK_TIP_PLACEHOLDER, title)
            .size(13)
            .padding(7)
            .on_input(Message::LinkTip)
            .on_submit(Message::ApplyLink);
        let cancel = button(text(s::CANCEL).size(13))
            .padding([6, 16])
            .style(move |_, status| flat(t, status))
            .on_press(Message::CloseLink);
        let apply = button(text(s::LINK_APPLY).size(13))
            .padding([6, 18])
            .style(move |_, _| button::Style {
                background: Some(t.accent.into()),
                text_color: t.on_accent,
                border: border::rounded(6),
                ..button::Style::default()
            })
            .on_press(Message::ApplyLink);
        let mut card = column![
            text(s::LINK_TITLE)
                .size(15)
                .font(controls::bold())
                .color(t.text)
        ]
        .spacing(10);
        if *has_text {
            // The selected text is what becomes the link: shown, not edited.
            let preview: String = shown.chars().take(80).collect();
            card = card.push(
                text(format!("{} {preview}", s::LINK_SELECTED))
                    .size(12)
                    .color(t.text_secondary),
            );
        } else {
            card = card.push(
                iced::widget::text_input(s::LINK_TEXT_PLACEHOLDER, shown)
                    .size(13)
                    .padding(7)
                    .on_input(Message::LinkText)
                    .on_submit(Message::ApplyLink),
            );
        }
        card = card
            .push(address)
            .push(tooltip)
            .push(controls::caption(t, s::LINK_HINT));
        if let Some(error) = error {
            card = card.push(text(error.as_str()).size(12).color(t.accent));
        }
        let mut buttons = row![].spacing(8);
        if *existing {
            buttons = buttons.push(
                button(text(s::LINK_REMOVE).size(13))
                    .padding([6, 16])
                    .style(move |_, status| flat(t, status))
                    .on_press(Message::RemoveLink),
            );
            if crate::weblink::normalise(url).is_some() {
                buttons = buttons.push(
                    button(text(s::LINK_OPEN).size(13))
                        .padding([6, 16])
                        .style(move |_, status| flat(t, status))
                        .on_press(Message::OpenLinkAddress(
                            crate::weblink::normalise(url).unwrap_or_default(),
                        )),
                );
            }
        }
        buttons = buttons.push(space::horizontal()).push(cancel).push(apply);
        card = card.push(buttons);
        let card = container(card)
            .padding(18)
            .width(Length::Fixed(440.0))
            .style(move |_| container::Style {
                background: Some(t.inspector.into()),
                border: border::rounded(12),
                shadow: iced::Shadow {
                    color: t.shadow,
                    offset: iced::Vector::new(0.0, 8.0),
                    blur_radius: 24.0,
                },
                ..container::Style::default()
            });
        stack![
            mouse_area(space().width(Length::Fill).height(Length::Fill))
                .on_press(Message::CloseLink),
            container(iced::widget::opaque(card))
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .center_y(Length::Fill),
        ]
        .into()
    }

    /// The stitch dialog: the chosen documents in order, with add, move, remove and Stitch.
    fn stitch_layer(&self, t: Tokens) -> Element<'_, Message> {
        use crate::widgets::controls::{bold, caption};
        let plain = |label: &'static str, message: Message| -> Element<'_, Message> {
            crate::widgets::controls::plain_button(t, label, [3, 8], message)
        };
        let list = self.stitch_sources.iter().enumerate().fold(
            column![].spacing(3),
            |list, (index, source)| {
                let name = source
                    .path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| source.path.display().to_string());
                list.push(
                    row![
                        text(format!("{}. {name}", index + 1))
                            .size(12)
                            .color(t.text)
                            .width(Length::Fill),
                        plain("↑", Message::StitchMove(index, -1)),
                        plain("↓", Message::StitchMove(index, 1)),
                        plain("✕", Message::StitchRemove(index)),
                    ]
                    .spacing(4)
                    .align_y(Center),
                )
            },
        );
        let body: Element<'_, Message> = if self.stitch_sources.is_empty() {
            caption(t, s::STITCH_EMPTY)
        } else {
            list.into()
        };
        let footer = row![
            space::horizontal(),
            plain(s::STITCH_ADD, Message::OpenStitch),
            plain(s::CANCEL, Message::CloseStitch),
            button(text(s::STITCH_GO).size(12))
                .padding([4, 14])
                .style(move |_, _| button::Style {
                    background: Some(t.accent.into()),
                    text_color: t.on_accent,
                    border: border::rounded(6),
                    ..button::Style::default()
                })
                .on_press(Message::StitchGo),
        ]
        .spacing(8)
        .align_y(Center);
        let card = container(
            column![
                text(s::STITCH_TITLE).size(16).font(bold()).color(t.text),
                caption(t, s::STITCH_HINT),
                body,
                footer,
            ]
            .spacing(12),
        )
        .padding(18)
        .width(Length::Fixed(520.0))
        .style(move |_| container::Style {
            background: Some(t.chrome.into()),
            border: border::rounded(10),
            ..container::Style::default()
        });
        stack![
            mouse_area(space().width(Length::Fill).height(Length::Fill))
                .on_press(Message::CloseStitch),
            container(iced::widget::opaque(card))
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .center_y(Length::Fill),
        ]
        .into()
    }

    /// One window card with a dimmed backdrop that closes it.
    fn window_card<'a>(
        &self,
        t: Tokens,
        width: f32,
        content: Element<'a, Message>,
        close: Message,
    ) -> Element<'a, Message> {
        let card = container(content)
            .padding(18)
            .width(Length::Fixed(width))
            .style(move |_| container::Style {
                background: Some(t.chrome.into()),
                border: border::rounded(10),
                ..container::Style::default()
            });
        stack![
            mouse_area(space().width(Length::Fill).height(Length::Fill)).on_press(close),
            container(iced::widget::opaque(card))
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .center_y(Length::Fill),
        ]
        .into()
    }

    /// The Library window: the documents under the library folder, newest first, each with
    /// its history, and sync conflict copies with the choice of which side to keep.
    fn library_layer<'a>(
        &'a self,
        entries: &'a [libertum_library::LibraryEntry],
        t: Tokens,
    ) -> Element<'a, Message> {
        use crate::widgets::controls::{bold, caption};
        let plain = |label: &'static str, message: Message| -> Element<'a, Message> {
            crate::widgets::controls::plain_button(t, label, [3, 8], message)
        };
        let root = self.settings.library_folder.as_deref();
        let when = |secs: u64| {
            libertum_editor::format_date_time(
                i64::try_from(secs).unwrap_or(0),
                DateTimeFormat::DateTimeMedium,
            )
        };
        let mut list = column![].spacing(6);
        for entry in entries {
            let name = entry
                .path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| entry.path.display().to_string());
            let folder = entry
                .path
                .parent()
                .and_then(|parent| root.and_then(|root| parent.strip_prefix(root).ok()))
                .map(|relative| relative.display().to_string())
                .filter(|relative| !relative.is_empty());
            let mut details = when(entry.modified);
            if let Some(folder) = folder {
                details = format!("{folder}  \u{b7}  {details}");
            }
            let mut buttons = row![].spacing(2).align_y(Center);
            let original = entry.conflict_of.as_ref().map(|original| {
                entry
                    .path
                    .parent()
                    .unwrap_or_else(|| std::path::Path::new("."))
                    .join(original)
            });
            if entry.versions > 0 {
                buttons = buttons.push(plain(
                    s::LIBRARY_HISTORY,
                    Message::OpenHistory(Some(entry.path.clone())),
                ));
            }
            buttons = buttons.push(plain(
                s::LIBRARY_OPEN,
                Message::OpenRecent(entry.path.clone()),
            ));
            let mut item = column![
                row![
                    column![
                        text(name).size(13).color(t.text),
                        text(details).size(11).color(t.text_secondary),
                    ]
                    .spacing(1)
                    .width(Length::Fill),
                    buttons,
                ]
                .align_y(Center),
            ]
            .spacing(3);
            if let (Some(of), Some(original)) = (&entry.conflict_of, original) {
                item = item.push(
                    text(format!("{} {of}", s::LIBRARY_CONFLICT_OF))
                        .size(11)
                        .color(t.accent),
                );
                item = item.push(
                    row![
                        plain(
                            s::LIBRARY_USE_COPY,
                            Message::UseConflictCopy {
                                original: original.clone(),
                                copy: entry.path.clone(),
                            },
                        ),
                        plain(
                            s::LIBRARY_KEEP_ORIGINAL,
                            Message::KeepOriginal {
                                original,
                                copy: entry.path.clone(),
                            },
                        ),
                    ]
                    .spacing(4),
                );
            }
            list = list.push(container(item).padding([6, 8]).width(Length::Fill).style(
                move |_| container::Style {
                    background: Some(t.control.into()),
                    border: border::rounded(6),
                    ..container::Style::default()
                },
            ));
        }
        let body: Element<'a, Message> = if root.is_none() {
            caption(t, s::LIBRARY_NO_FOLDER)
        } else if entries.is_empty() {
            caption(t, s::LIBRARY_EMPTY)
        } else {
            iced::widget::scrollable(list)
                .height(Length::Fixed(320.0))
                .into()
        };
        // A long path keeps its tail, which is the part that tells folders apart.
        let location = root
            .map(|root| {
                const KEEP: usize = 64;
                let full = root.display().to_string();
                let count = full.chars().count();
                if count > KEEP {
                    let tail: String = full.chars().skip(count - KEEP).collect();
                    format!("\u{2026}{tail}")
                } else {
                    full
                }
            })
            .unwrap_or_default();
        let footer = row![
            plain(
                if root.is_some() {
                    s::LIBRARY_CHANGE
                } else {
                    s::LIBRARY_CHOOSE
                },
                Message::ChooseLibraryFolder,
            ),
            space::horizontal(),
            plain(s::LIBRARY_CLOSE, Message::CloseLibrary),
        ]
        .align_y(Center);
        let mut content = column![
            text(s::LIBRARY_TITLE).size(16).font(bold()).color(t.text),
            caption(t, s::LIBRARY_HINT),
        ]
        .spacing(10);
        if !location.is_empty() {
            content = content.push(text(location).size(11).color(t.text_secondary));
        }
        if entries.iter().any(|entry| entry.conflict_of.is_some()) {
            content = content.push(caption(t, s::LIBRARY_CONFLICT_HINT));
        }
        let content = content.push(body).push(footer);
        self.window_card(t, 560.0, content.into(), Message::CloseLibrary)
    }

    /// The version history window for one document.
    fn history_layer<'a>(
        &'a self,
        path: &'a std::path::Path,
        versions: &'a [libertum_library::Version],
        from_library: bool,
        t: Tokens,
    ) -> Element<'a, Message> {
        use crate::widgets::controls::{bold, caption};
        let plain = |label: &'static str, message: Message| -> Element<'a, Message> {
            crate::widgets::controls::plain_button(t, label, [3, 8], message)
        };
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut list = column![].spacing(6);
        for version in versions {
            let when = libertum_editor::format_date_time(
                i64::try_from(version.taken).unwrap_or(0),
                DateTimeFormat::DateTimeMedium,
            );
            let kib = version.size.div_ceil(1024);
            list = list.push(
                container(
                    row![
                        column![
                            text(when).size(13).color(t.text),
                            text(format!("{kib} KB")).size(11).color(t.text_secondary),
                        ]
                        .spacing(1)
                        .width(Length::Fill),
                        plain(
                            s::HISTORY_OPEN_COPY,
                            Message::HistoryOpenCopy(version.path.clone()),
                        ),
                        plain(
                            s::HISTORY_RESTORE,
                            Message::HistoryRestore {
                                original: path.to_path_buf(),
                                version: version.path.clone(),
                            },
                        ),
                    ]
                    .spacing(4)
                    .align_y(Center),
                )
                .padding([6, 8])
                .width(Length::Fill)
                .style(move |_| container::Style {
                    background: Some(t.control.into()),
                    border: border::rounded(6),
                    ..container::Style::default()
                }),
            );
        }
        let body: Element<'a, Message> = if versions.is_empty() {
            caption(t, s::HISTORY_EMPTY)
        } else {
            iced::widget::scrollable(list)
                .height(Length::Fixed(320.0))
                .into()
        };
        let mut footer = row![].align_y(Center);
        if from_library {
            footer = footer.push(plain(s::HISTORY_BACK, Message::HistoryBack));
        }
        footer = footer
            .push(space::horizontal())
            .push(plain(s::LIBRARY_CLOSE, Message::CloseLibrary));
        let content = column![
            text(s::HISTORY_TITLE).size(16).font(bold()).color(t.text),
            text(name).size(12).color(t.text_secondary),
            caption(t, s::HISTORY_HINT),
            body,
            footer,
        ]
        .spacing(10);
        self.window_card(t, 520.0, content.into(), Message::CloseLibrary)
    }

    /// The Settings window: a card over the canvas. Every change applies at once and is
    /// written to the settings file.
    /// Settings > QR codes in AO3 chapters: pick a web service, read what it means, agree.
    /// Nothing is used until the agreement button is pressed.
    fn qr_service_section(&self, t: Tokens) -> Element<'_, Message> {
        use crate::widgets::controls;
        use libertum_qr::Service;
        let mut options: Vec<(Option<Service>, Content)> =
            vec![(None, Content::Label(s::QR_SERVICE_OFF))];
        options.extend(
            Service::ALL
                .iter()
                .map(|service| (Some(*service), Content::Label(service.label()))),
        );
        let shown = self.qr_pending.or(self.settings.qr_service);
        let mut body = column![
            segmented::select(
                t,
                Look::Raised,
                &options,
                Some(shown),
                Message::SelectQrService
            ),
            controls::caption(t, s::QR_SERVICE_HINT),
        ]
        .spacing(10);
        if let Some(service) = self.qr_pending {
            let mut notice = column![
                text(format!(
                    "{} {} ({})",
                    s::QR_SERVICE_NOTICE_TITLE,
                    service.label(),
                    service.host()
                ))
                .size(13)
                .color(t.text)
            ]
            .spacing(6);
            for line in s::QR_SERVICE_NOTICE {
                notice = notice.push(controls::caption(t, line));
            }
            let agree = button(
                text(format!("{} {}", s::QR_SERVICE_AGREE, service.label()))
                    .size(13)
                    .wrapping(Wrapping::None),
            )
            .padding([6, 18])
            .style(move |_, _| button::Style {
                background: Some(t.accent.into()),
                text_color: t.on_accent,
                border: border::rounded(6),
                ..button::Style::default()
            })
            .on_press(Message::AcknowledgeQrService);
            body = body.push(notice).push(agree);
        } else if let Some(service) = self.settings.qr_service {
            body = body.push(controls::caption(
                t,
                format!("{} {}.", s::QR_SERVICE_ACTIVE, service.host()),
            ));
        }
        body.into()
    }

    fn settings_layer(&self, t: Tokens) -> Element<'_, Message> {
        use crate::widgets::controls;
        /// A caption above its control.
        fn labelled<'a>(
            t: Tokens,
            label: &'static str,
            control: Element<'a, Message>,
        ) -> Element<'a, Message> {
            column![text(label).size(12).color(t.text_secondary), control]
                .spacing(5)
                .into()
        }
        fn choice<'a, T: Copy + PartialEq + 'a>(
            t: Tokens,
            items: &[(T, &'static str)],
            selected: T,
            on_select: impl Fn(T) -> Message + 'a,
        ) -> Element<'a, Message> {
            let options: Vec<(T, Content)> = items
                .iter()
                .map(|&(v, label)| (v, Content::Label(label)))
                .collect();
            segmented::select(t, Look::Raised, &options, Some(selected), on_select)
        }
        let theme = choice(
            t,
            &[
                (ThemePreference::System, s::THEME_SYSTEM),
                (ThemePreference::Light, s::THEME_LIGHT),
                (ThemePreference::Dark, s::THEME_DARK),
            ],
            self.settings.theme,
            Message::SetTheme,
        );
        // Under "Auto", say what was found, so a desktop Libertum cannot read is not a mystery.
        let theme: Element<'_, Message> = if self.settings.theme == ThemePreference::System {
            let found = match (self.system_mode, self.fallback_dark) {
                (theme::Mode::Dark, _) | (theme::Mode::None, Some(true)) => s::THEME_AUTO_DARK,
                (theme::Mode::Light, _) | (theme::Mode::None, Some(false)) => s::THEME_AUTO_LIGHT,
                (theme::Mode::None, None) => s::THEME_AUTO_UNKNOWN,
            };
            column![theme, text(found).size(12).color(t.text_secondary)]
                .spacing(5)
                .into()
        } else {
            theme
        };
        let format = choice(
            t,
            &[
                (DefaultFormat::Odt, s::FORMAT_ODT),
                (DefaultFormat::Docx, s::FORMAT_DOCX),
                (DefaultFormat::Rtf, s::FORMAT_RTF),
                (DefaultFormat::Markdown, s::FORMAT_MARKDOWN),
                (DefaultFormat::Native, s::FORMAT_NATIVE),
            ],
            self.settings.default_format,
            Message::SetDefaultFormat,
        );
        let autosave = choice(
            t,
            &[
                (0u32, s::AUTOSAVE_OFF),
                (30, s::AUTOSAVE_30),
                (60, s::AUTOSAVE_60),
                (300, s::AUTOSAVE_300),
            ],
            self.settings.autosave_secs,
            Message::SetAutosave,
        );
        let units = choice(
            t,
            &[
                (UnitsPreference::Auto, s::UNITS_AUTO),
                (UnitsPreference::Centimetres, s::UNITS_CENTIMETRES),
                (UnitsPreference::Inches, s::UNITS_INCHES),
            ],
            self.settings.units,
            Message::SetUnits,
        );
        let qr_service = self.qr_service_section(t);
        let new_document = {
            use crate::settings::{NewMargins, NewOrientation, NewPaper};
            let defaults = self.settings.new_document;
            column![
                labelled(
                    t,
                    s::SETTINGS_NEW_PAPER,
                    choice(
                        t,
                        &[
                            (NewPaper::Auto, s::NEW_PAPER_AUTO),
                            (NewPaper::A4, s::NEW_PAPER_A4),
                            (NewPaper::Letter, s::NEW_PAPER_LETTER),
                            (NewPaper::A5, s::NEW_PAPER_A5),
                            (NewPaper::Legal, s::NEW_PAPER_LEGAL),
                        ],
                        defaults.paper,
                        Message::SetNewPaper,
                    )
                ),
                labelled(
                    t,
                    s::SETTINGS_NEW_ORIENTATION,
                    choice(
                        t,
                        &[
                            (NewOrientation::Portrait, s::NEW_PORTRAIT),
                            (NewOrientation::Landscape, s::NEW_LANDSCAPE),
                        ],
                        defaults.orientation,
                        Message::SetNewOrientation,
                    )
                ),
                labelled(
                    t,
                    s::SETTINGS_NEW_MARGINS,
                    choice(
                        t,
                        &[
                            (NewMargins::Narrow, s::NEW_MARGINS_NARROW),
                            (NewMargins::Normal, s::NEW_MARGINS_NORMAL),
                            (NewMargins::Wide, s::NEW_MARGINS_WIDE),
                        ],
                        defaults.margins,
                        Message::SetNewMargins,
                    )
                ),
                controls::caption(t, s::SETTINGS_NEW_DOCUMENTS_HINT),
            ]
            .spacing(10)
        };
        let frame_cap = column![
            choice(
                t,
                &[
                    (FrameCap::Auto, s::FRAME_CAP_AUTO),
                    (FrameCap::Fps30, s::FRAME_CAP_30),
                    (FrameCap::Fps60, s::FRAME_CAP_60),
                    (FrameCap::Fps90, s::FRAME_CAP_90),
                    (FrameCap::Fps120, s::FRAME_CAP_120),
                    (FrameCap::Fps144, s::FRAME_CAP_144),
                ],
                self.settings.frame_cap,
                Message::SetFrameCap,
            ),
            controls::caption(t, s::SETTINGS_FRAME_CAP_HINT),
        ]
        .spacing(6);
        let page_quality = column![
            choice(
                t,
                &[
                    (PageQuality::Auto, s::PAGE_QUALITY_AUTO),
                    (PageQuality::Sharp, s::PAGE_QUALITY_SHARP),
                ],
                self.settings.page_quality,
                Message::SetPageQuality,
            ),
            controls::caption(t, s::SETTINGS_PAGE_QUALITY_HINT),
        ]
        .spacing(6);
        let page_theme = column![
            choice(
                t,
                &[
                    (PageTheme::Document, s::PAGE_THEME_DOCUMENT),
                    (PageTheme::Sepia, s::PAGE_THEME_SEPIA),
                    (PageTheme::Dark, s::PAGE_THEME_DARK),
                ],
                self.settings.page_theme,
                Message::SetPageTheme,
            ),
            controls::caption(t, s::SETTINGS_PAGE_THEME_HINT),
        ]
        .spacing(6);
        let spelling_language = choice(
            t,
            &[
                (spell::Language::British, spell::Language::British.label()),
                (spell::Language::American, spell::Language::American.label()),
            ],
            self.settings.spellcheck_language,
            Message::SetSpellLanguage,
        );
        let update_status: Element<'_, Message> = match self.update_check {
            UpdateCheck::Idle => space().into(),
            UpdateCheck::Checking => text(s::UPDATES_CHECKING)
                .size(12)
                .color(t.text_secondary)
                .into(),
            UpdateCheck::UpToDate => text(s::UPDATES_UP_TO_DATE)
                .size(12)
                .color(t.text_secondary)
                .into(),
            UpdateCheck::Failed => text(s::UPDATES_FAILED)
                .size(12)
                .color(t.text_secondary)
                .into(),
        };
        let close = button(text(s::SETTINGS_CLOSE).size(13).wrapping(Wrapping::None))
            .padding([6, 18])
            .style(move |_, _| button::Style {
                background: Some(t.accent.into()),
                text_color: t.on_accent,
                border: border::rounded(6),
                ..button::Style::default()
            })
            .on_press(Message::CloseSettings);
        let sections = column![
            labelled(t, s::SETTINGS_THEME, theme),
            labelled(t, s::SETTINGS_FORMAT, format),
            labelled(t, s::SETTINGS_AUTOSAVE, autosave),
            labelled(t, s::SETTINGS_UNITS, units),
            labelled(t, s::SETTINGS_NEW_DOCUMENTS, new_document.into()),
            labelled(t, s::SETTINGS_QR_SERVICE, qr_service),
            labelled(t, s::SETTINGS_PAGE_THEME, page_theme.into()),
            labelled(t, s::SETTINGS_FRAME_CAP, frame_cap.into()),
            labelled(t, s::SETTINGS_PAGE_QUALITY, page_quality.into()),
            labelled(
                t,
                s::SETTINGS_CHAPTERS,
                column![
                    row([
                        (
                            1u8,
                            s::SETTINGS_CHAPTER_H1,
                            self.settings.chapter_headings.h1
                        ),
                        (2, s::SETTINGS_CHAPTER_H2, self.settings.chapter_headings.h2),
                        (3, s::SETTINGS_CHAPTER_H3, self.settings.chapter_headings.h3),
                        (4, s::SETTINGS_CHAPTER_H4, self.settings.chapter_headings.h4),
                    ]
                    .into_iter()
                    .map(|(level, label, on)| {
                        controls::checkbox_row(t, label, on, false, move |v| {
                            Message::SetChapterHeading(level, v)
                        })
                    }))
                    .spacing(10),
                    controls::caption(t, s::SETTINGS_CHAPTERS_HINT),
                ]
                .spacing(4)
                .into(),
            ),
            if self.import_choice_visible() {
                labelled(t, s::SETTINGS_IMPORT, self.import_choice(t))
            } else {
                space().height(Length::Fixed(0.0)).into()
            },
            labelled(
                t,
                s::SETTINGS_TAGS,
                column![
                    button(text(s::AO3_TAGS_EDIT).size(13).wrapping(Wrapping::None))
                        .padding([6, 14])
                        .style(move |_, status| controls::flat(t, status))
                        .on_press(Message::OpenTagVocabulary),
                    controls::caption(t, s::SETTINGS_TAGS_HINT),
                ]
                .spacing(6)
                .into(),
            ),
            column![
                controls::checkbox_row(
                    t,
                    s::SETTINGS_ANTIALIASING,
                    self.settings.antialiasing,
                    false,
                    Message::SetAntialiasing,
                ),
                controls::caption(t, s::SETTINGS_ANTIALIASING_HINT),
            ]
            .spacing(4),
            column![
                controls::checkbox_row(
                    t,
                    s::SETTINGS_PAGE_PREVIEWS,
                    self.settings.page_previews,
                    false,
                    Message::SetPagePreviews,
                ),
                controls::caption(t, s::SETTINGS_PAGE_PREVIEWS_HINT),
            ]
            .spacing(4),
            column![
                controls::checkbox_row(
                    t,
                    s::SETTINGS_PERFORMANCE,
                    self.settings.show_performance,
                    false,
                    Message::SetShowPerformance,
                ),
                controls::caption(t, s::SETTINGS_PERFORMANCE_HINT),
            ]
            .spacing(4),
            labelled(t, s::SETTINGS_BENCHMARK, {
                let mut benchmark = row![
                    button(
                        text(s::SETTINGS_BENCHMARK_RUN)
                            .size(13)
                            .wrapping(Wrapping::None)
                    )
                    .padding([6, 14])
                    .style(move |_, status| controls::flat(t, status))
                    .on_press(Message::RunBenchmark),
                ]
                .spacing(10)
                .align_y(Center);
                if self.bench_report.is_some() {
                    benchmark = benchmark.push(
                        button(
                            text(s::SETTINGS_BENCHMARK_LAST)
                                .size(13)
                                .wrapping(Wrapping::None),
                        )
                        .padding([6, 14])
                        .style(move |_, status| controls::flat(t, status))
                        .on_press(Message::ShowBenchmarkReport),
                    );
                }
                column![benchmark, controls::caption(t, s::SETTINGS_BENCHMARK_HINT)]
                    .spacing(6)
                    .into()
            }),
            labelled(
                t,
                s::SETTINGS_SPELLING,
                column![
                    controls::checkbox_row(
                        t,
                        s::SETTINGS_SPELLCHECK,
                        self.settings.spellcheck,
                        false,
                        Message::SetSpellcheck,
                    ),
                    labelled(t, s::SETTINGS_SPELL_LANGUAGE, spelling_language),
                    controls::caption(t, s::SETTINGS_SPELL_HINT),
                ]
                .spacing(6)
                .into(),
            ),
            labelled(
                t,
                s::SETTINGS_CORRECTIONS,
                column![
                    controls::checkbox_row(
                        t,
                        s::SETTINGS_CAPITALS,
                        self.settings.auto_capitals,
                        false,
                        |on| Message::SetCorrects(corrections::Kind::Capital, on),
                    ),
                    controls::caption(t, s::SETTINGS_CORRECTIONS_HINT),
                ]
                .spacing(6)
                .into(),
            ),
            column![
                row![
                    controls::checkbox_row(
                        t,
                        s::SETTINGS_UPDATES,
                        self.settings.check_for_updates,
                        false,
                        Message::SetCheckForUpdates,
                    ),
                    // The version this build was made from, in the same grey as the hints.
                    text(format!(
                        "{} {}",
                        s::SETTINGS_INSTALLED,
                        crate::update::current_version()
                    ))
                    .size(12)
                    .color(t.text_secondary),
                ]
                .spacing(10)
                .align_y(Center),
                controls::caption(t, s::SETTINGS_UPDATES_HINT),
                row![
                    button(
                        text(s::SETTINGS_CHECK_NOW)
                            .size(13)
                            .wrapping(Wrapping::None)
                    )
                    .padding([6, 14])
                    .style(move |_, status| controls::flat(t, status))
                    .on_press(Message::CheckForUpdatesNow),
                    update_status,
                ]
                .spacing(10)
                .align_y(Center),
            ]
            .spacing(4),
            labelled(t, s::SETTINGS_DEVELOPER, {
                let mut developer = column![
                    controls::checkbox_row(
                        t,
                        s::SETTINGS_DEV_MODE,
                        self.settings.dev_mode,
                        false,
                        Message::SetDevMode,
                    ),
                    controls::caption(t, s::SETTINGS_DEV_MODE_HINT),
                ]
                .spacing(6);
                // The MCP switch only exists while developer mode is on.
                if self.settings.dev_mode {
                    developer = developer
                        .push(controls::checkbox_row(
                            t,
                            s::SETTINGS_MCP,
                            self.settings.mcp_enabled,
                            false,
                            Message::SetMcpEnabled,
                        ))
                        .push(controls::caption(t, s::SETTINGS_MCP_HINT));
                    // Editing is a second, separate switch, and exists only while MCP is on.
                    if self.settings.mcp_enabled {
                        developer = developer
                            .push(controls::checkbox_row(
                                t,
                                s::SETTINGS_MCP_ALLOW_EDITS,
                                self.settings.mcp_allow_edits,
                                false,
                                Message::SetMcpAllowEdits,
                            ))
                            .push(controls::caption(t, s::SETTINGS_MCP_ALLOW_EDITS_HINT));
                        if !self.settings.mcp_trusted_clients.is_empty()
                            || !self.mcp_session_trusted.is_empty()
                        {
                            developer = developer.push(
                                button(
                                    text(s::SETTINGS_MCP_FORGET)
                                        .size(13)
                                        .wrapping(Wrapping::None),
                                )
                                .padding([6, 14])
                                .style(move |_, status| controls::flat(t, status))
                                .on_press(Message::ForgetMcpClients),
                            );
                        }
                    }
                    if let Some(service) = &self.mcp {
                        let copy = |label: &'static str, message: Message| {
                            button(text(label).size(13).wrapping(Wrapping::None))
                                .padding([6, 14])
                                .style(move |_, status| controls::flat(t, status))
                                .on_press(message)
                        };
                        developer = developer
                            .push(controls::caption(
                                t,
                                format!("{} {}", s::SETTINGS_MCP_ADDRESS, service.url()),
                            ))
                            .push(controls::caption(t, s::SETTINGS_MCP_CONNECT_HINT))
                            .push(
                                row![
                                    copy(
                                        s::SETTINGS_MCP_COPY_CLAUDE_CODE,
                                        Message::CopyMcpClaudeCode
                                    ),
                                    copy(s::SETTINGS_MCP_COPY_DESKTOP, Message::CopyMcpDesktop),
                                ]
                                .spacing(8),
                            )
                            .push(
                                row![
                                    copy(s::SETTINGS_MCP_COPY_JSON, Message::CopyMcpJson),
                                    copy(s::SETTINGS_MCP_COPY_TOKEN, Message::CopyMcpToken),
                                    copy(s::SETTINGS_MCP_RESET_TOKEN, Message::ResetMcpToken),
                                ]
                                .spacing(8),
                            );
                    }
                    developer = developer
                        .push(controls::caption(t, s::SETTINGS_SCRIPT_MEMORY))
                        .push(segmented::select(
                            t,
                            Look::Raised,
                            &[
                                (128u32, Content::Label(s::SCRIPT_MEMORY_128)),
                                (256, Content::Label(s::SCRIPT_MEMORY_256)),
                                (512, Content::Label(s::SCRIPT_MEMORY_512)),
                                (1024, Content::Label(s::SCRIPT_MEMORY_1024)),
                                (2048, Content::Label(s::SCRIPT_MEMORY_2048)),
                            ],
                            Some(self.settings.script_memory_mb),
                            Message::SetScriptMemory,
                        ))
                        .push(controls::caption(t, s::SETTINGS_SCRIPT_MEMORY_HINT))
                        .push(controls::caption(t, s::SETTINGS_SCRIPT_TOTAL_MEMORY))
                        .push(segmented::select(
                            t,
                            Look::Raised,
                            &[
                                (512u32, Content::Label(s::SCRIPT_MEMORY_512)),
                                (1024, Content::Label(s::SCRIPT_MEMORY_1024)),
                                (2048, Content::Label(s::SCRIPT_MEMORY_2048)),
                                (4096, Content::Label(s::SCRIPT_MEMORY_4096)),
                            ],
                            Some(self.settings.script_total_memory_mb),
                            Message::SetScriptTotalMemory,
                        ))
                        .push(controls::caption(t, s::SETTINGS_SCRIPT_TOTAL_MEMORY_HINT));
                    developer = developer.push(
                        button(
                            text(s::SETTINGS_MCP_TOOLS)
                                .size(13)
                                .wrapping(Wrapping::None),
                        )
                        .padding([6, 14])
                        .style(move |_, status| controls::flat(t, status))
                        .on_press(Message::Runner(RunnerMsg::Open)),
                    );
                    if let Some(error) = &self.mcp_error {
                        developer = developer.push(controls::caption(
                            t,
                            format!("{} {error}", s::SETTINGS_MCP_FAILED),
                        ));
                    }
                }
                developer.into()
            }),
            labelled(t, s::SETTINGS_ABOUT, self.about_block(t)),
        ]
        .spacing(16)
        .width(Length::Fixed(460.0));
        let body_height = (self.window_height - 160.0).max(240.0);
        let body = iced::widget::scrollable(sections)
            .height(Length::Fixed(body_height))
            .width(Length::Fill);
        let card = container(
            column![
                text(s::SETTINGS_TITLE)
                    .size(16)
                    .font(controls::bold())
                    .color(t.text),
                body,
                row![space::horizontal(), close],
            ]
            .spacing(16),
        )
        .padding(20)
        .width(Length::Fixed(520.0))
        .style(move |_| container::Style {
            background: Some(t.chrome.into()),
            border: border::rounded(10),
            ..container::Style::default()
        });
        stack![
            mouse_area(space().width(Length::Fill).height(Length::Fill))
                .on_press(Message::CloseSettings),
            container(iced::widget::opaque(card))
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .center_y(Length::Fill),
        ]
        .into()
    }

    /// Settings > About: the name, version and licence, and buttons that read the notices.
    fn about_block(&self, t: Tokens) -> Element<'_, Message> {
        use crate::about::{self, AboutText};
        use crate::widgets::controls;
        let button_for = |which: AboutText| {
            let open = self.about_text == Some(which);
            button(text(which.label()).size(13).wrapping(Wrapping::None))
                .padding([6, 14])
                .style(move |_, status| {
                    if open {
                        button::Style {
                            background: Some(t.accent.into()),
                            text_color: t.on_accent,
                            border: border::rounded(6),
                            ..button::Style::default()
                        }
                    } else {
                        controls::flat(t, status)
                    }
                })
                .on_press(Message::ShowAbout(which))
        };
        let mut about = column![
            row![
                text("Libertum")
                    .size(15)
                    .font(controls::bold())
                    .color(t.text),
                text(format!(
                    "{} {}",
                    s::ABOUT_VERSION,
                    crate::update::current_version()
                ))
                .size(12)
                .color(t.text_secondary),
            ]
            .spacing(10)
            .align_y(Center),
            controls::caption(t, s::ABOUT_DESCRIPTION),
            controls::caption(t, format!("{} {}", s::ABOUT_PLATFORM, about::platform())),
            controls::caption(t, s::ABOUT_LICENCE),
            controls::caption(t, format!("{} {}", s::ABOUT_WEBSITE, about::WEBSITE)),
            controls::caption(t, s::ABOUT_LICENCES_HINT),
            row(AboutText::ALL[..3]
                .iter()
                .map(|which| button_for(*which).into()))
            .spacing(8),
            row(AboutText::ALL[3..]
                .iter()
                .map(|which| button_for(*which).into()))
            .spacing(8),
        ]
        .spacing(6);
        if let Some(which) = self.about_text {
            about = about.push(
                container(
                    iced::widget::scrollable(
                        container(text(which.text()).size(11).color(t.text_secondary)).padding(10),
                    )
                    .width(Length::Fill)
                    .height(Length::Fixed(260.0)),
                )
                .style(move |_| container::Style {
                    background: Some(t.control.into()),
                    border: iced::Border {
                        color: t.control_border,
                        width: 1.0,
                        radius: 6.0.into(),
                    },
                    ..container::Style::default()
                }),
            );
        }
        about.into()
    }

    /// The full names the story itself uses, from the whole document's text. Cached for the
    /// open document at its current revision; a document that is not the open one (or a
    /// revision not seen before) is scanned afresh, so the answer is always what a fresh scan
    /// gives.
    fn story_names(&self, document: &Document) -> libertum_export::NameBook {
        let scan =
            || libertum_export::NameBook::from_text(&libertum_export::document_text(document));
        let Some(open) = self
            .doc
            .as_ref()
            .filter(|open| std::ptr::eq(open.document(), document))
        else {
            return scan();
        };
        let key = (open.id(), document.revision());
        let mut cache = self
            .name_book_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some((id, revision, book)) = cache.as_ref()
            && (*id, *revision) == key
        {
            return book.clone();
        }
        let book = scan();
        *cache = Some((key.0, key.1, book.clone()));
        book
    }

    /// The tags suggested for one chapter, in this order: the writer's vocabulary ranked
    /// against it; then (when the setting is on) pairings remembered from earlier use, and the
    /// characters, pairings and phrases found in its own text, with names resolved to the full
    /// names the whole document (or the library) uses; then library and starter-list tags whose
    /// words the chapter keeps using. A tag is never offered twice.
    fn chapter_suggestions(
        &self,
        document: &Document,
        chapter: &libertum_export::Chapter,
    ) -> Vec<TagSuggestion> {
        use libertum_export::{TagCategory, TagMatch};
        let text = libertum_export::chapter_text(document, chapter);
        let mut out = libertum_export::suggest_tags(&text, &self.settings.tags, SUGGESTION_LIMIT);
        if self.settings.auto_suggest_tags {
            let mut book = self.story_names(document);
            book.remember(self.tag_cache.names(TagCategory::Character));
            // The writer's own cast: a lone "Mara" in the story resolves to the saved "Mara Voss".
            book.remember(
                self.characters
                    .list
                    .items()
                    .iter()
                    .map(libertum_model::Character::short_name),
            );
            let auto = libertum_export::auto_suggestions_with(&text, &book);
            // A pairing used before, written the writer's way, when both people are here.
            let present: Vec<&str> = auto
                .iter()
                .filter(|s| s.tag.category == TagCategory::Character)
                .map(|s| s.tag.name.as_str())
                .collect();
            let remembered: Vec<TagSuggestion> = self
                .tag_cache
                .names(TagCategory::Relationship)
                .filter_map(|pairing| {
                    let people: Vec<&str> = pairing
                        .split(['/', '&'])
                        .map(str::trim)
                        .filter(|p| !p.is_empty())
                        .collect();
                    (people.len() >= 2 && people.iter().all(|p| present.contains(p))).then(|| {
                        TagSuggestion {
                            tag: libertum_export::Tag::new(pairing, TagCategory::Relationship),
                            score: 0.0,
                            matched: vec![TagMatch {
                                term: s::TAG_USED_BEFORE.to_owned(),
                                count: 1,
                            }],
                        }
                    })
                })
                .collect();
            // The auto pairing of the same two people gives way to the remembered one.
            let same_people = |a: &str, b: &str| {
                let key = |x: &str| {
                    let mut people: Vec<String> = x
                        .split(['/', '&'])
                        .map(|p| p.trim().to_lowercase())
                        .collect();
                    people.sort();
                    people
                };
                key(a) == key(b)
            };
            let auto: Vec<TagSuggestion> = auto
                .into_iter()
                .filter(|s| {
                    s.tag.category != TagCategory::Relationship
                        || !remembered
                            .iter()
                            .any(|r| same_people(&r.tag.name, &s.tag.name))
                })
                .collect();
            out = libertum_export::merge_suggestions(out, remembered);
            out = libertum_export::merge_suggestions(out, auto);
        }
        // Library tags need two uses of their words; starter tags three, from at least two
        // different words (they are generic).
        let library = libertum_export::suggest_tags_with(
            &text,
            &self.tag_cache.rankable(),
            SUGGESTION_LIMIT,
            2,
            1,
        );
        out = libertum_export::merge_suggestions(out, library);
        if self.settings.use_starter_tags {
            let starter = libertum_export::suggest_tags_with(
                &text,
                &libertum_export::starter_tags(),
                SUGGESTION_LIMIT / 2,
                3,
                2,
            );
            out = libertum_export::merge_suggestions(out, starter);
        }
        // The writer's saved cast and fandoms come first, named the way AO3 wants them, and
        // stand in for the same people worked out from the text.
        let cast = &self.characters.list;
        let mut front = libertum_export::saved_fandom_suggestions(cast);
        front.extend(libertum_export::saved_suggestions(&text, cast));
        // What AO3's recent works in this fandom carry (read by Import), exactly as AO3 writes it.
        front.extend(libertum_export::fandom_tag_suggestions(&text, cast));
        if !front.is_empty() {
            out.retain(|suggestion| match suggestion.tag.category {
                TagCategory::Character => {
                    !libertum_export::is_saved_character(&suggestion.tag.name, cast)
                }
                TagCategory::Fandom => !cast
                    .fandoms()
                    .iter()
                    .any(|fandom| fandom.eq_ignore_ascii_case(&suggestion.tag.name)),
                _ => true,
            });
            out = libertum_export::merge_suggestions(front, out);
        }
        // Tags already on the work, or removed as unrelated, are not offered again.
        self.work_tags.filter(out)
    }

    /// Writes the tag library (when it has a file).
    fn save_tag_cache(&self) {
        let Some(path) = &self.tag_cache_path else {
            return;
        };
        let write = || -> std::io::Result<()> {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let bytes = serde_json::to_vec(&self.tag_cache).map_err(std::io::Error::other)?;
            libertum_library::save_atomic(path, |temporary| std::fs::write(temporary, &bytes))
                .map_err(|error| match error {
                    libertum_library::SaveError::Write(error)
                    | libertum_library::SaveError::Permissions(error)
                    | libertum_library::SaveError::Replace(error) => error,
                })
        };
        if let Err(error) = write() {
            tracing::warn!(%error, "could not keep the tag library");
        }
    }

    /// Whether Settings shows the character-lookup choice: only once the writer has agreed to
    /// online lookups, so nothing about it appears before then.
    fn import_choice_visible(&self) -> bool {
        self.settings.wiki_consent == Some(true)
    }

    /// The control that chooses AO3 first or wikis only (shown only when
    /// [`Self::import_choice_visible`]).
    fn import_choice<'a>(&self, t: Tokens) -> Element<'a, Message> {
        let choice = segmented::select(
            t,
            Look::Raised,
            &[
                (true, Content::Label(s::SETTINGS_IMPORT_AO3)),
                (false, Content::Label(s::SETTINGS_IMPORT_WIKIS)),
            ],
            Some(self.settings.ao3_first),
            Message::SetAo3First,
        );
        column![
            choice,
            crate::widgets::controls::caption(t, s::SETTINGS_IMPORT_HINT)
        ]
        .spacing(6)
        .into()
    }

    /// Re-ranks an open AO3 chapter after the vocabulary changed, keeping the writer's
    /// ticks on tags that are still suggested.
    fn rerank_suggestions(&mut self) {
        let index = match &self.modal {
            Some(Modal::Ao3Chapter { chapter, .. }) => *chapter,
            _ => return,
        };
        let Some(doc) = self.doc.as_ref() else {
            return;
        };
        let Some(chapter) = self.state.ao3_chapters.get(index).cloned() else {
            return;
        };
        let fresh = self.chapter_suggestions(doc.document(), &chapter);
        if let Some(Modal::Ao3Chapter {
            suggestions,
            selected,
            tags_copied,
            ..
        }) = &mut self.modal
        {
            let ticked: Vec<String> = suggestions
                .iter()
                .zip(selected.iter())
                .filter(|(_, on)| **on)
                .map(|(suggestion, _)| suggestion.tag.name.clone())
                .collect();
            *selected = fresh
                .iter()
                .map(|suggestion| ticked.contains(&suggestion.tag.name))
                .collect();
            *suggestions = fresh;
            *tags_copied = false;
        }
    }

    /// One AO3 chapter's HTML and the tags its vocabulary suggests. This is a copy surface,
    /// not an editor: AO3's HTML editor and its tag fields are where the text goes.
    #[allow(clippy::too_many_arguments)]
    fn ao3_chapter_layer<'a>(
        &'a self,
        title: &'a str,
        words: usize,
        html: &'a str,
        copied: bool,
        suggestions: &'a [TagSuggestion],
        selected: &'a [bool],
        tags_copied: bool,
        (has_title, title_copied): (bool, bool),
        (items, item_copied): (
            &'a [libertum_export::ChapterItem],
            Option<libertum_model::BoxKind>,
        ),
        t: Tokens,
    ) -> Element<'a, Message> {
        use crate::widgets::controls;
        // The chapter's summary and notes, each with a Copy button of its own, apart from the
        // chapter text above.
        let item_rows: Element<'_, Message> = if items.is_empty() {
            space::vertical().height(Length::Shrink).into()
        } else {
            let mut rows: Vec<Element<'_, Message>> = vec![
                text(s::AO3_ITEMS)
                    .size(13)
                    .font(controls::bold())
                    .color(t.text)
                    .into(),
                controls::caption(t, s::AO3_ITEMS_HINT),
            ];
            for item in items {
                let kind = item.kind;
                let label = match kind {
                    libertum_model::BoxKind::ChapterSummary => s::INSERT_CHAPTER_SUMMARY,
                    libertum_model::BoxKind::ChapterNotes => s::INSERT_CHAPTER_NOTES,
                    _ => s::INSERT_CHAPTER_END_NOTES,
                };
                let copied = item_copied == Some(kind);
                rows.push(
                    row![
                        text(label).size(13).color(t.text),
                        text(s::chapter_words(item.words))
                            .size(12)
                            .color(t.text_secondary),
                        space::horizontal(),
                        button(
                            text(if copied {
                                s::AO3_ITEM_COPIED
                            } else {
                                s::AO3_ITEM_COPY
                            })
                            .size(12)
                            .color(t.accent),
                        )
                        .padding([3, 10])
                        .style(move |_, status| controls::flat(t, status))
                        .on_press(Message::CopyAo3Item(kind)),
                    ]
                    .spacing(10)
                    .align_y(Center)
                    .into(),
                );
            }
            column(rows).spacing(6).into()
        };
        let body = iced::widget::scrollable(
            container(
                text(html.to_owned())
                    .size(12)
                    .font(iced::Font::MONOSPACE)
                    .color(t.text),
            )
            .padding(8),
        )
        .height(Length::Fixed(130.0));

        // Suggested tags, grouped by the category AO3 files them under. Empty categories are
        // left out so the list stays about this chapter.
        let mut groups: Vec<Element<'_, Message>> = Vec::new();
        for category in TagCategory::ALL {
            let mut rows: Vec<Element<'_, Message>> = Vec::new();
            for (index, suggestion) in suggestions.iter().enumerate() {
                if suggestion.tag.category != category {
                    continue;
                }
                let why = suggestion
                    .matched
                    .iter()
                    .map(|hit| format!("{} \u{d7}{}", hit.term, hit.count))
                    .collect::<Vec<_>>()
                    .join(", ");
                // The – button: not about this work, so hide it for the whole work.
                let dismiss = iced::widget::tooltip(
                    button(text("\u{2212}").size(13).color(t.text_secondary))
                        .padding([0, 7])
                        .style(move |_, status| controls::flat(t, status))
                        .on_press(Message::DismissSuggestedTag(index)),
                    container(text(s::TAG_DISMISS_TIP).size(12))
                        .padding(4)
                        .style(move |_| container::Style {
                            background: Some(t.chrome.into()),
                            border: border::rounded(4),
                            ..container::Style::default()
                        }),
                    iced::widget::tooltip::Position::Left,
                );
                rows.push(
                    row![
                        controls::checkbox_row(
                            t,
                            suggestion.tag.name.as_str(),
                            selected.get(index).copied().unwrap_or(false),
                            false,
                            move |_| Message::ToggleSuggestedTag(index),
                        ),
                        space::horizontal(),
                        text(why).size(11).color(t.text_secondary),
                        dismiss,
                    ]
                    .spacing(8)
                    .align_y(Center)
                    .into(),
                );
            }
            if rows.is_empty() {
                continue;
            }
            // The rating and the warnings are choices on AO3's form, so there is nothing to
            // paste: say where to choose them. The other tags are ticked here and copied
            // together with Copy tags.
            let header_note: Element<'_, Message> = if category.fixed_names().is_some() {
                text(s::AO3_TAGS_CHOOSE_ON_AO3)
                    .size(11)
                    .color(t.text_disabled)
                    .into()
            } else {
                space::horizontal().width(Length::Shrink).into()
            };
            groups.push(
                column![
                    row![
                        text(category_label(category))
                            .size(11)
                            .color(t.text_secondary),
                        space::horizontal(),
                        header_note,
                    ]
                    .align_y(Center),
                    column(rows).spacing(3),
                ]
                .spacing(3)
                .into(),
            );
        }
        let tag_area: Element<'_, Message> = if groups.is_empty() {
            controls::caption(t, s::AO3_TAGS_EMPTY)
        } else {
            // Room on the right for the scroll bar, so it never covers the evidence column.
            iced::widget::scrollable(container(column(groups).spacing(8)).padding(Padding {
                right: 16.0,
                ..Padding::ZERO
            }))
            .height(Length::Fixed(170.0))
            .into()
        };

        let flat = |label: &'static str, message: Message| {
            button(text(label).size(13))
                .padding([6, 12])
                .style(move |_, status| flat(t, status))
                .on_press(message)
        };
        let edit = flat(s::AO3_TAGS_EDIT, Message::OpenTagVocabulary);
        let copy_tags = flat(
            if tags_copied {
                s::AO3_TAGS_COPIED
            } else {
                s::AO3_TAGS_COPY
            },
            Message::CopySuggestedTags,
        );
        let close = flat(s::AO3_CLOSE, Message::CloseAo3);
        // AO3's chapter title is a plain-text field. The whole-document chapter has no real
        // title to give it, so it gets no button.
        let title_button: Element<'_, Message> = if has_title {
            button(
                text(if title_copied {
                    s::AO3_TITLE_COPIED
                } else {
                    s::AO3_TITLE_COPY
                })
                .size(12)
                .color(t.accent),
            )
            .padding([3, 10])
            .style(move |_, status| controls::flat(t, status))
            .on_press(Message::CopyAo3Title)
            .into()
        } else {
            space::horizontal().width(Length::Shrink).into()
        };
        let copy = button(text(if copied { s::AO3_COPIED } else { s::AO3_COPY }).size(13))
            .padding([6, 16])
            .style(move |_, _| button::Style {
                background: Some(t.accent.into()),
                text_color: t.on_accent,
                border: border::rounded(6),
                ..button::Style::default()
            })
            .on_press(Message::CopyAo3);
        let card = container(
            column![
                row![
                    text(title.to_owned())
                        .size(16)
                        .font(controls::bold())
                        .color(t.text),
                    space::horizontal(),
                    title_button,
                ]
                .align_y(Center),
                controls::caption(t, format!("{} · {}", s::chapter_words(words), s::AO3_HINT)),
                body,
                item_rows,
                controls::divider(t),
                text(s::AO3_TAGS)
                    .size(13)
                    .font(controls::bold())
                    .color(t.text),
                controls::caption(t, s::AO3_TAGS_HINT),
                controls::checkbox_row(
                    t,
                    s::AO3_TAGS_AUTO,
                    self.settings.auto_suggest_tags,
                    false,
                    Message::SetAutoTags,
                ),
                tag_area,
                self.hidden_tags_line(t),
                if self.settings.auto_suggest_tags {
                    controls::caption(t, s::AO3_TAGS_AUTO_HINT)
                } else {
                    space::vertical().height(Length::Shrink).into()
                },
                row![edit, space::horizontal(), close, copy_tags, copy]
                    .spacing(8)
                    .align_y(Center),
                controls::divider(t),
                self.ao3_post_section(t),
            ]
            .spacing(10),
        )
        .padding(18)
        .width(Length::Fixed(760.0))
        .style(move |_| container::Style {
            background: Some(t.chrome.into()),
            border: border::rounded(10),
            ..container::Style::default()
        });
        stack![
            mouse_area(space().width(Length::Fill).height(Length::Fill))
                .on_press(Message::CloseAo3),
            container(iced::widget::opaque(card))
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .center_y(Length::Fill),
        ]
        .into()
    }

    /// "3 tags hidden for this work" and Show Again, when any are hidden.
    fn hidden_tags_line(&self, t: Tokens) -> Element<'_, Message> {
        let hidden = self.work_tags.hidden();
        if hidden == 0 {
            return space::vertical().height(Length::Shrink).into();
        }
        row![
            text(s::tags_hidden_for_work(hidden))
                .size(12)
                .color(t.text_secondary),
            space::horizontal(),
            button(text(s::TAG_SHOW_AGAIN).size(12))
                .padding([3, 10])
                .style(move |_, status| flat(t, status))
                .on_press(Message::ShowHiddenTags),
        ]
        .align_y(Center)
        .into()
    }

    /// Mark as Posted, for Compare with Posted, and what it last did.
    fn ao3_post_section(&self, t: Tokens) -> Element<'_, Message> {
        use crate::widgets::controls;
        let mark = button(text(s::AO3_POST_MARK).size(12))
            .padding([5, 10])
            .style(move |_, status| flat(t, status))
            .on_press(Message::Ao3Post(Ao3PostMsg::MarkPosted));
        let mut body = column![
            row![
                controls::caption(t, s::AO3_POST_HINT),
                space::horizontal(),
                mark
            ]
            .spacing(8)
            .align_y(Center),
        ]
        .spacing(6);
        if let Some(notice) = &self.ao3_post_notice {
            body = body.push(text(notice.clone()).size(12).color(t.accent));
        }
        body.into()
    }

    /// The tag library in the vocabulary window: what it holds, the starter list switch,
    /// Import and Forget.
    fn tag_library_section(&self, t: Tokens) -> Element<'_, Message> {
        use crate::widgets::controls;
        let (learned, imported) = self.tag_cache.counts();
        let flat_button = |label: &'static str, message: Message| {
            button(text(label).size(12))
                .padding([5, 10])
                .style(move |_, status| flat(t, status))
                .on_press(message)
        };
        let mut body = column![
            text(s::TAG_LIBRARY_TITLE)
                .size(13)
                .font(controls::bold())
                .color(t.text),
            controls::caption(t, s::TAG_LIBRARY_HINT),
            controls::checkbox_row(
                t,
                s::TAG_STARTER_LIST,
                self.settings.use_starter_tags,
                false,
                Message::SetStarterTags,
            ),
            row![
                text(s::tag_library_counts(learned, imported))
                    .size(12)
                    .color(t.text_secondary),
                space::horizontal(),
                flat_button(s::TAG_IMPORT, Message::ImportTagFile),
                flat_button(s::TAG_FORGET_LEARNED, Message::ForgetLearnedTags),
            ]
            .spacing(6)
            .align_y(Center),
        ]
        .spacing(6);
        if let Some(notice) = &self.tag_cache_notice {
            body = body.push(text(notice.clone()).size(12).color(t.accent));
        }
        body.into()
    }

    /// The local AO3 tag vocabulary: what chapter suggestions are ranked against. Stored in
    /// settings, edited here, and never sent anywhere.
    fn tag_vocabulary_layer(&self, t: Tokens) -> Element<'_, Message> {
        use crate::state::TagCategoryChoice;
        use crate::widgets::controls;
        // The rating and the warnings are choices on AO3, so they are chosen here too, from
        // its list; every other category is free text.
        let field: Element<'_, Message> = match self.tag_category.fixed_names() {
            Some(names) => controls::popup(
                t,
                names,
                self.tag_category.fixed_name(&self.tag_draft),
                s::TAG_NAME_CHOOSE,
                Message::FixedTagPicked,
            )
            .into(),
            None => iced::widget::text_input(s::TAG_NAME_PLACEHOLDER, &self.tag_draft)
                .on_input(Message::TagDraft)
                .on_submit(Message::AddTag)
                .size(13)
                .padding(6)
                .width(Length::Fill)
                .style(move |_, _| iced::widget::text_input::Style {
                    background: t.control.into(),
                    border: iced::Border {
                        color: t.control_border,
                        width: 1.0,
                        radius: 5.0.into(),
                    },
                    icon: t.text_secondary,
                    placeholder: t.text_secondary,
                    value: t.text,
                    selection: t.accent,
                })
                .into(),
        };
        let category = controls::popup(
            t,
            TagCategoryChoice::ALL,
            Some(TagCategoryChoice(self.tag_category)),
            s::TAG_CATEGORY_FREEFORM,
            |choice: TagCategoryChoice| Message::TagCategoryPicked(choice.0),
        )
        .width(Length::Fixed(150.0));
        let add = button(text(s::TAG_ADD).size(13))
            .padding([6, 14])
            .style(move |_, _| button::Style {
                background: Some(t.accent.into()),
                text_color: t.on_accent,
                border: border::rounded(6),
                ..button::Style::default()
            })
            .on_press(Message::AddTag);

        let mut groups: Vec<Element<'_, Message>> = Vec::new();
        for category in TagCategory::ALL {
            let mut rows: Vec<Element<'_, Message>> = Vec::new();
            for (index, tag) in self.settings.tags.iter().enumerate() {
                if tag.category != category {
                    continue;
                }
                let remove = button(text(s::TAG_REMOVE).size(11))
                    .padding([3, 8])
                    .style(move |_, status| flat(t, status))
                    .on_press(Message::RemoveTag(index));
                rows.push(
                    row![
                        text(tag.name.clone()).size(13).color(t.text),
                        space::horizontal(),
                        remove,
                    ]
                    .spacing(8)
                    .align_y(Center)
                    .into(),
                );
            }
            if rows.is_empty() {
                continue;
            }
            groups.push(
                column![
                    text(category_label(category))
                        .size(11)
                        .color(t.text_secondary),
                    column(rows).spacing(2),
                ]
                .spacing(2)
                .into(),
            );
        }
        let list: Element<'_, Message> = if groups.is_empty() {
            controls::caption(t, s::TAG_EMPTY)
        } else {
            iced::widget::scrollable(column(groups).spacing(8))
                .height(Length::Fixed(240.0))
                .into()
        };
        let done = button(text(s::TAG_DONE).size(13))
            .padding([6, 18])
            .style(move |_, _| button::Style {
                background: Some(t.accent.into()),
                text_color: t.on_accent,
                border: border::rounded(6),
                ..button::Style::default()
            })
            .on_press(Message::CloseTagVocabulary);
        let card = container(
            column![
                text(s::TAG_VOCAB_TITLE)
                    .size(16)
                    .font(controls::bold())
                    .color(t.text),
                controls::caption(t, s::TAG_VOCAB_HINT),
                row![field, category, add].spacing(8).align_y(Center),
                list,
                controls::divider(t),
                self.tag_library_section(t),
                row![space::horizontal(), done],
            ]
            .spacing(12),
        )
        .padding(18)
        .width(Length::Fixed(500.0))
        .style(move |_| container::Style {
            background: Some(t.chrome.into()),
            border: border::rounded(10),
            ..container::Style::default()
        });
        stack![
            mouse_area(space().width(Length::Fill).height(Length::Fill))
                .on_press(Message::CloseTagVocabulary),
            container(iced::widget::opaque(card))
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .center_y(Length::Fill),
        ]
        .into()
    }

    /// The Find & Replace bar: a strip over the top of the canvas.
    fn find_layer(&self, t: Tokens) -> Element<'_, Message> {
        let f = &self.state.find;
        let field = |placeholder: &'static str,
                     value: &str,
                     message: fn(String) -> Message,
                     submit: Option<Message>| {
            let mut input: iced::widget::TextInput<'_, Message> =
                iced::widget::text_input(placeholder, value)
                    .on_input(message)
                    .size(12)
                    .padding(6)
                    .width(Length::Fixed(150.0));
            if let Some(submit) = submit {
                // The query field: Enter finds the next match, and Find opens focused on it.
                input = input.on_submit(submit).id(FIND_FIELD_ID);
            }
            let element: Element<'_, Message> = input.into();
            element
        };
        let toggle = |label: &'static str, on: bool, message: Message| -> Element<'_, Message> {
            let shown = if on {
                format!("{label} ✓")
            } else {
                label.to_owned()
            };
            button(text(shown).size(12))
                .padding([4, 8])
                .style(move |_, status| flat(t, status))
                .on_press(message)
                .into()
        };
        let plain = |label: &'static str, message: Message| -> Element<'_, Message> {
            crate::widgets::controls::plain_button(t, label, [4, 8], message)
        };
        let mut bar = row![
            field(
                s::FIND_PLACEHOLDER,
                &f.query,
                Message::FindQuery,
                Some(Message::FindNext)
            ),
            toggle(s::FIND_CASE, f.match_case, Message::ToggleFindCase),
            toggle(s::FIND_WHOLE_WORD, f.whole_word, Message::ToggleFindWord),
            plain(s::FIND_PREVIOUS, Message::FindPrevious),
            plain(s::FIND_NEXT, Message::FindNext),
            field(
                s::REPLACE_PLACEHOLDER,
                &f.replace,
                Message::ReplaceQuery,
                None
            ),
            plain(s::FIND_REPLACE_ONE, Message::ReplaceOne),
            plain(s::FIND_REPLACE_ALL, Message::ReplaceAll),
            plain("✕", Message::CloseFind),
        ]
        .spacing(4)
        .align_y(Center);
        if let Some(notice) = &f.notice {
            bar = bar.push(text(notice.clone()).size(12).color(t.text_secondary));
        } else if let Some((position, total)) = f.count {
            bar = bar.push(
                text(s::find_count(position, total))
                    .size(12)
                    .color(t.text_secondary),
            );
        }
        // A click anywhere on the bar belongs to the bar: between its controls it would
        // otherwise fall through to the page below, give the document the keyboard, and the
        // next keystrokes would replace the selected match.
        let bar = mouse_area(
            container(bar)
                .padding([6, 8])
                .style(move |_| container::Style {
                    background: Some(t.chrome.into()),
                    border: border::rounded(8),
                    ..container::Style::default()
                }),
        )
        .on_press(Message::FindBarPressed)
        .on_right_press(Message::FindBarPressed);
        container(bar)
            .padding(Padding {
                // Just under the toolbar, so neither the toolbar nor its buttons are covered.
                top: crate::toolbar::HEIGHT + 10.0,
                ..Padding::ZERO
            })
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Center)
            .align_top(Length::Fill)
            .into()
    }

    /// The compare bar: where the current change is, what was posted, and the actions.
    fn compare_layer(&self, t: Tokens) -> Element<'_, Message> {
        let Some(mode) = self.compare.as_ref() else {
            return space().into();
        };
        let has_changes = !mode.visible().is_empty();
        let has_current = mode.has_current();
        let action = |label: &'static str, message: Option<compare::CompareMsg>| {
            button(text(label).size(12))
                .padding([4, 8])
                .style(move |_, status| flat(t, status))
                .on_press_maybe(message.map(Message::Compare))
        };
        let bar = row![
            action(
                s::COMPARE_PREVIOUS,
                has_changes.then_some(compare::CompareMsg::Previous)
            ),
            action(
                s::COMPARE_NEXT,
                has_changes.then_some(compare::CompareMsg::Next)
            ),
            action(
                s::COMPARE_KEEP,
                has_current.then_some(compare::CompareMsg::Keep)
            ),
            action(
                s::COMPARE_REVERT,
                has_current.then_some(compare::CompareMsg::Revert)
            ),
            action(s::COMPARE_MARK, Some(compare::CompareMsg::MarkPosted)),
            action(s::COMPARE_DONE, Some(compare::CompareMsg::Exit)),
            text(mode.summary())
                .size(12)
                .color(t.text_secondary)
                .width(Length::Shrink),
        ]
        .spacing(4)
        .align_y(Center);
        let bar = mouse_area(
            container(bar)
                .padding([6, 8])
                .max_width(900)
                .style(move |_| container::Style {
                    background: Some(t.chrome.into()),
                    border: border::rounded(8),
                    ..container::Style::default()
                }),
        )
        .on_press(Message::FindBarPressed)
        .on_right_press(Message::FindBarPressed);
        let below_find = if self.state.find.open {
            FIND_BAR_COVER
        } else {
            0.0
        };
        container(bar)
            .padding(Padding {
                top: crate::toolbar::HEIGHT + 10.0 + below_find,
                ..Padding::ZERO
            })
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Center)
            .align_top(Length::Fill)
            .into()
    }

    /// The unsaved-changes or error prompt, with a dimmed backdrop.
    fn modal_layer(&self, t: Tokens) -> Element<'_, Message> {
        let Some(modal) = &self.modal else {
            return space().into();
        };
        if matches!(modal, Modal::Stitch) {
            return self.stitch_layer(t);
        }
        if let Modal::Library { entries } = modal {
            return self.library_layer(entries, t);
        }
        if let Modal::History {
            path,
            versions,
            from_library,
        } = modal
        {
            return self.history_layer(path, versions, *from_library, t);
        }
        if let Modal::Ao3Chapter {
            title,
            html,
            copied,
            suggestions,
            selected,
            tags_copied,
            has_title,
            title_copied,
            words,
            items,
            item_copied,
            ..
        } = modal
        {
            return self.ao3_chapter_layer(
                title,
                *words,
                html,
                *copied,
                suggestions,
                selected,
                *tags_copied,
                (*has_title, *title_copied),
                (items, *item_copied),
                t,
            );
        }
        if let Modal::DateTime { updated, format } = modal {
            return self.date_time_layer(*updated, *format, t);
        }
        if let Modal::ChecklistScope(draft) = modal {
            return self.checklist_scope_layer(draft, t);
        }
        if let Modal::ChecklistEdit(draft) = modal {
            return self.checklist_edit_layer(draft, t);
        }
        if let Modal::CharacterEdit(draft) = modal {
            return self.character_edit_layer(draft, t);
        }
        if let Modal::MusicEdit(draft) = modal {
            return self.music_edit_layer(draft, t);
        }
        if let Modal::QrEdit(draft) = modal {
            return self.qr_layer(draft, t);
        }
        if let Modal::CharacterImport(state) = modal {
            return self.character_import_layer(state, t);
        }
        if let Modal::LinkedMedia { .. } = modal {
            return self.linked_media_layer(modal, t);
        }
        if let Modal::Link { .. } = modal {
            return self.link_layer(modal, t);
        }
        if let Modal::UpdateAvailable { release, stage } = modal {
            return self.update_layer(release, stage, t);
        }
        let (title, detail): (String, String) = match modal {
            Modal::McpApproval {
                client,
                action,
                detail,
            } => {
                let mut lines = vec![action.clone()];
                if !detail.is_empty() {
                    lines.push(detail.clone());
                }
                lines.push(String::new());
                lines.push(s::MCP_APPROVAL_DETAIL.to_owned());
                (
                    format!("{client} {}", s::MCP_APPROVAL_TITLE),
                    lines.join("\n"),
                )
            }
            Modal::Unsaved { .. } => (s::UNSAVED_TITLE.to_owned(), s::UNSAVED_DETAIL.to_owned()),
            Modal::Error(message) => (message.clone(), String::new()),
            Modal::Notice { title, detail } => (title.clone(), detail.clone()),
            Modal::Stitch => (s::STITCH_TITLE.to_owned(), String::new()),
            Modal::Library { .. } | Modal::History { .. } => (String::new(), String::new()),
            Modal::DateTime { .. } => (s::DATE_TIME_TITLE.to_owned(), String::new()),
            Modal::ChecklistScope(_)
            | Modal::ChecklistEdit(_)
            | Modal::CharacterEdit(_)
            | Modal::MusicEdit(_)
            | Modal::QrEdit(_)
            | Modal::CharacterImport(_) => (String::new(), String::new()),
            Modal::LinkedMedia { .. } => (String::new(), String::new()),
            Modal::Link { .. } => (String::new(), String::new()),
            Modal::Ao3Chapter { .. } => (String::new(), String::new()),
            Modal::UpdateAvailable { .. } => (String::new(), String::new()),
            Modal::Recovery => {
                let detail = match self
                    .pending_recovery
                    .as_ref()
                    .and_then(|(_, meta)| meta.path.as_ref())
                {
                    Some(path) => format!(
                        "{}
{}",
                        s::RECOVERY_DETAIL,
                        path.display()
                    ),
                    None => s::RECOVERY_DETAIL.to_owned(),
                };
                (s::RECOVERY_TITLE.to_owned(), detail)
            }
            Modal::ChangedOnDisk { .. } => (
                s::CHANGED_ON_DISK_TITLE.to_owned(),
                s::CHANGED_ON_DISK_DETAIL.to_owned(),
            ),
            Modal::MarkdownLoss { losses, title, .. } => {
                // The first few kinds; a long list would not fit the prompt.
                const SHOWN: usize = 8;
                let mut detail = losses
                    .iter()
                    .take(SHOWN)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("\n");
                if losses.len() > SHOWN {
                    detail.push('\n');
                    detail.push_str(s::MARKDOWN_LOSS_MORE);
                }
                ((*title).to_owned(), detail)
            }
        };
        let buttons: Vec<Element<'_, Message>> = match modal {
            Modal::McpApproval { .. } => vec![
                self.action_button(
                    s::MCP_ALLOW_SESSION,
                    true,
                    Message::McpDecision(McpDecision::AllowSession),
                ),
                self.action_button(
                    s::MCP_ALLOW_ALWAYS,
                    false,
                    Message::McpDecision(McpDecision::AllowAlways),
                ),
                self.action_button(s::MCP_DENY, false, Message::McpDecision(McpDecision::Deny)),
            ],
            Modal::Unsaved { .. } => vec![
                self.modal_button(s::SAVE, true, ModalChoice::Save),
                self.modal_button(s::DONT_SAVE, false, ModalChoice::Discard),
                self.modal_button(s::CANCEL, false, ModalChoice::Cancel),
            ],
            Modal::Error(_) | Modal::Notice { .. } => {
                vec![self.modal_button(s::OK, true, ModalChoice::Cancel)]
            }
            Modal::ChangedOnDisk { .. } => vec![
                self.modal_button(s::OVERWRITE, false, ModalChoice::Save),
                self.modal_button(s::SAVE_A_COPY, true, ModalChoice::Discard),
                self.modal_button(s::CANCEL, false, ModalChoice::Cancel),
            ],
            Modal::MarkdownLoss { .. } => vec![
                self.modal_button(s::SAVE_ANYWAY, true, ModalChoice::Save),
                self.modal_button(s::CANCEL, false, ModalChoice::Cancel),
            ],
            Modal::Stitch
            | Modal::Library { .. }
            | Modal::History { .. }
            | Modal::DateTime { .. }
            | Modal::ChecklistScope(_)
            | Modal::ChecklistEdit(_)
            | Modal::CharacterEdit(_)
            | Modal::MusicEdit(_)
            | Modal::QrEdit(_)
            | Modal::CharacterImport(_)
            | Modal::LinkedMedia { .. }
            | Modal::Link { .. }
            | Modal::Ao3Chapter { .. }
            | Modal::UpdateAvailable { .. } => Vec::new(),
            Modal::Recovery => vec![
                self.modal_button(s::RECOVERY_RESTORE, true, ModalChoice::Restore),
                self.modal_button(s::RECOVERY_DISCARD, false, ModalChoice::Discard),
            ],
        };
        let mut card = column![text(title).size(15).color(t.text)].spacing(8);
        if !detail.is_empty() {
            card = card.push(text(detail).size(13).color(t.text_secondary));
        }
        card = card.push(row(buttons).spacing(8).padding(Padding {
            top: 8.0,
            ..Padding::ZERO
        }));
        crate::widgets::controls::modal_card(
            t,
            440.0,
            24.0,
            true,
            card.into(),
            Message::ModalChoice(ModalChoice::Cancel),
        )
    }

    fn modal_button(
        &self,
        label: &'static str,
        primary: bool,
        choice: ModalChoice,
    ) -> Element<'_, Message> {
        self.action_button(label, primary, Message::ModalChoice(choice))
    }

    /// A prompt button with an arbitrary message (the update prompt has more choices than
    /// [`ModalChoice`]).
    fn action_button(
        &self,
        label: &'static str,
        primary: bool,
        message: Message,
    ) -> Element<'_, Message> {
        let t = Tokens::of(self.scheme());
        button(text(label).size(13).wrapping(Wrapping::None))
            .padding(Padding::from([6.0, 16.0]))
            .on_press(message)
            .style(move |_, status| {
                let background = if primary {
                    match status {
                        button::Status::Hovered => t.accent.scale_alpha(0.9),
                        button::Status::Pressed => t.accent.scale_alpha(0.8),
                        _ => t.accent,
                    }
                } else {
                    match status {
                        button::Status::Hovered => t.control_hover,
                        button::Status::Pressed => t.segment_track,
                        _ => t.control,
                    }
                };
                button::Style {
                    background: Some(background.into()),
                    text_color: if primary { t.on_accent } else { t.text },
                    border: iced::Border {
                        color: t.control_border,
                        width: 1.0,
                        radius: 6.0.into(),
                    },
                    ..button::Style::default()
                }
            })
            .into()
    }

    /// The prompt for a newer release: update, remind later, mute it, or turn checks off.
    fn update_layer(
        &self,
        release: &crate::update::Release,
        stage: &UpdateStage,
        t: Tokens,
    ) -> Element<'_, Message> {
        let version = &release.version;
        let content: Element<'_, Message> = match stage {
            UpdateStage::Ask => {
                let hint = if crate::install::plan(&crate::install::Host::detect(), release)
                    == crate::install::Plan::Page
                {
                    s::UPDATES_HINT_PAGE
                } else {
                    s::UPDATES_HINT
                };
                // The version it can update to, on a line of its own where it is seen at once.
                let versions = format!(
                    "{} {version} ({} {})",
                    s::UPDATES_LATEST,
                    s::UPDATES_INSTALLED,
                    crate::update::current_version(),
                );
                let detail = hint.to_owned();
                let primary = row![
                    self.action_button(s::UPDATES_UPDATE, true, Message::UpdateNow),
                    self.action_button(s::UPDATES_LATER, false, Message::DismissUpdate),
                ]
                .spacing(8);
                let quiet = row![
                    self.action_button(
                        s::UPDATES_MUTE_WEEK,
                        false,
                        Message::MuteUpdate(7 * 86_400)
                    ),
                    self.action_button(
                        s::UPDATES_MUTE_MONTH,
                        false,
                        Message::MuteUpdate(30 * 86_400)
                    ),
                    self.action_button(s::UPDATES_MUTE_VERSION, false, Message::MuteUpdateVersion),
                    self.action_button(s::UPDATES_DISABLE, false, Message::DisableUpdates),
                ]
                .spacing(6);
                column![
                    text(s::UPDATES_TITLE).size(15).color(t.text),
                    text(versions)
                        .size(14)
                        .font(crate::widgets::controls::bold())
                        .color(t.text),
                    text(detail).size(13).color(t.text_secondary),
                    primary,
                    quiet,
                ]
                .spacing(10)
                .into()
            }
            UpdateStage::Working => column![
                text(s::UPDATES_WORKING_TITLE).size(15).color(t.text),
                text(s::UPDATES_WORKING_DETAIL)
                    .size(13)
                    .color(t.text_secondary),
            ]
            .spacing(10)
            .into(),
            UpdateStage::Failed(why) => column![
                text(s::UPDATES_FAILED_TITLE).size(15).color(t.text),
                text(why.clone()).size(13).color(t.text_secondary),
                row![
                    self.action_button(s::UPDATES_OPEN_PAGE, true, Message::OpenUpdatePage),
                    self.action_button(s::UPDATES_CLOSE, false, Message::DismissUpdate),
                ]
                .spacing(8),
            ]
            .spacing(10)
            .into(),
            UpdateStage::Command { command, file } => column![
                text(s::UPDATES_COMMAND_TITLE).size(15).color(t.text),
                text(s::UPDATES_COMMAND_DETAIL)
                    .size(13)
                    .color(t.text_secondary),
                text(format!("{} {}", s::UPDATES_SAVED_TO, file.display()))
                    .size(13)
                    .color(t.text_secondary),
                text(command.clone())
                    .size(13)
                    .font(iced::Font::MONOSPACE)
                    .color(t.text),
                row![
                    self.action_button(s::UPDATES_COPY_COMMAND, true, Message::CopyUpdateCommand),
                    self.action_button(s::UPDATES_CLOSE, false, Message::DismissUpdate),
                ]
                .spacing(8),
            ]
            .spacing(10)
            .into(),
        };
        crate::widgets::controls::modal_card(t, 640.0, 24.0, true, content, Message::DismissUpdate)
    }

    /// The floating "Page 1 of 506 · 288,323 words" pill at the bottom centre of the canvas.
    /// The frame-rate and frame-time pill in the top-right corner of the canvas (Settings >
    /// Show performance). It only appears while the setting is on.
    fn fps_pill(&self) -> Element<'_, Message> {
        let mut label = self
            .fps
            .label()
            .unwrap_or_else(|| s::PERFORMANCE_MEASURING.to_owned());
        // The colour says how sharp the pages around the view are rastered; the figure repeats
        // it for anyone who cannot tell the colours apart.
        let tier = if self.settings.page_quality == PageQuality::Sharp {
            crate::quality::Tier::Full
        } else {
            self.quality.tier()
        };
        label.push_str(&format!(" · ring {}%", tier.percent()));
        let (fill, ink) = tier_pill_colours(tier);
        container(
            container(text(label).size(11).color(ink))
                .padding([3, 9])
                .style(move |_| container::Style {
                    background: Some(fill.into()),
                    border: border::rounded(999),
                    ..container::Style::default()
                }),
        )
        .padding(Padding {
            top: 8.0,
            right: 12.0,
            ..Padding::ZERO
        })
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(iced::alignment::Horizontal::Right)
        .align_top(Length::Fill)
        .into()
    }

    fn word_count_pill(&self, t: Tokens) -> Element<'_, Message> {
        let label = s::word_count_pill(
            self.state.current_page,
            self.state.page_count,
            self.state.word_count,
            self.state.selection_words,
        );
        container(
            container(text(label).size(12).color(t.pill_text))
                .padding([5, 14])
                .style(move |_| container::Style {
                    background: Some(t.pill.into()),
                    border: border::rounded(999),
                    ..container::Style::default()
                }),
        )
        .padding(Padding {
            bottom: 14.0,
            ..Padding::ZERO
        })
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Center)
        .align_bottom(Length::Fill)
        .into()
    }
}

/// The performance pill's fill and text for a page-sharpness tier: green at full resolution,
/// then yellow, orange and red as it drops.
fn tier_pill_colours(tier: crate::quality::Tier) -> (iced::Color, iced::Color) {
    use crate::quality::Tier;
    use iced::Color;
    let dark = Color::from_rgb8(0x1C, 0x1C, 0x1E);
    match tier {
        Tier::Full => (Color::from_rgb8(0x34, 0xC7, 0x59), dark),
        Tier::TwoThirds => (Color::from_rgb8(0xFF, 0xCC, 0x00), dark),
        Tier::Half => (Color::from_rgb8(0xFF, 0x95, 0x00), dark),
        Tier::Third => (Color::from_rgb8(0xFF, 0x3B, 0x30), Color::WHITE),
    }
}

/// Appends the fallback format's extension when the user typed one the app does not write;
/// an existing `.docx`, `.odt`, `.md` or `.rtf` is kept.
/// Whether a path has one of the extensions the app opens (used for drag and drop, where
/// the user may drop anything).
fn is_document_path(path: &std::path::Path) -> bool {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    matches!(
        extension.as_deref(),
        Some(s::EXT_ODT)
            | Some(s::EXT_DOCX)
            | Some(s::EXT_MARKDOWN)
            | Some(s::EXT_RTF)
            | Some(s::EXT_NATIVE)
    )
}

/// The Save dialog's file types, one per format the app writes: `current` first (the
/// dialog preselects the first), then the native format and the others.
fn save_filters(current: Format) -> Vec<(&'static str, &'static str)> {
    let all = [
        (Format::Native, s::FILE_FILTER_NATIVE),
        (Format::Odt, s::FILE_FILTER_ODT),
        (Format::Docx, s::FILE_FILTER_DOCX),
        (Format::Rtf, s::FILE_FILTER_RTF),
        (Format::Markdown, s::FILE_FILTER_MARKDOWN),
        (Format::Html, s::FILE_FILTER_HTML),
    ];
    let mut out: Vec<(&'static str, &'static str)> = all
        .iter()
        .filter(|(format, _)| *format == current)
        .map(|(format, label)| (*label, format.extension()))
        .collect();
    out.extend(
        all.iter()
            .filter(|(format, _)| *format != current)
            .map(|(format, label)| (*label, format.extension())),
    );
    out
}

/// Page thumbnails: image width, the box a page is fitted into (an A4 page's proportions),
/// one row's height with its number, the column's width, and how many rendered thumbnails
/// are kept (about 70 KB each at 100% display scale).
const THUMB_W: f32 = 112.0;
const THUMB_BOX_H: f32 = 160.0;
const THUMB_ROW_H: f32 = 196.0;
const THUMB_PANEL_W: f32 = 150.0;
const THUMB_CACHE_PAGES: usize = 200;
/// Widget id of the thumbnails column's scroll area.
const THUMB_LIST_ID: &str = "libertum-thumbnails";

/// What the timeline's auto-scroll assumes of the sidebar's layout, in logical pixels: the
/// height above the first point, a line of text, the label above a point, the space after
/// one, and how much of the previous point to leave showing above the next.
const TIMELINE_TOP: f32 = 135.0;
const TIMELINE_LINE: f32 = 16.5;
const TIMELINE_META: f32 = 15.0;
const TIMELINE_GAP: f32 = 14.0;
const TIMELINE_PEEK: f32 = 44.0;

/// Pages whose thumbnail rows are in the visible part of a column scrolled to `offset`
/// with `height` visible, one row either side: `first..last`.
fn thumb_range(offset: f32, height: f32, total: usize) -> (usize, usize) {
    let first = ((offset / THUMB_ROW_H).floor().max(0.0) as usize).saturating_sub(1);
    let rows = (height / THUMB_ROW_H).ceil().max(1.0) as usize + 2;
    let first = first.min(total);
    (first, (first + rows).min(total))
}

/// How long typing in the Find field must pause before the query is searched.
const FIND_TYPING_PAUSE: std::time::Duration = std::time::Duration::from_millis(220);

/// A task that reports `generation` back once the typing pause has passed. A plain thread
/// sleeps for it, so no async runtime is needed.
fn find_after_pause(generation: u64) -> Task<Message> {
    Task::perform(
        async move {
            let (tx, rx) = iced::futures::channel::oneshot::channel();
            let spawned = std::thread::Builder::new()
                .name("libertum-find-pause".into())
                .spawn(move || {
                    std::thread::sleep(FIND_TYPING_PAUSE);
                    let _ = tx.send(());
                });
            if spawned.is_ok() {
                let _ = rx.await;
            }
            generation
        },
        Message::FindTyped,
    )
}

/// Widget id of the Find bar's query field (focused when the bar opens).
const FIND_FIELD_ID: &str = "libertum-find-query";

/// Logical pixels below the toolbar that the Find bar covers (its 10 px gap, its height and
/// a little air).
const FIND_BAR_COVER: f32 = 64.0;
/// Logical pixels above the canvas's bottom edge that the page and word count pill covers
/// (its 14 px gap, its height and a little air).
const WORD_COUNT_PILL_COVER: f32 = 52.0;

fn ensure_extension(mut path: PathBuf, fallback: Format) -> PathBuf {
    let known = path.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case(s::EXT_DOCX)
            || extension.eq_ignore_ascii_case(s::EXT_ODT)
            || extension.eq_ignore_ascii_case(s::EXT_MARKDOWN)
            || extension.eq_ignore_ascii_case(s::EXT_RTF)
            || extension.eq_ignore_ascii_case(s::EXT_NATIVE)
            || extension.eq_ignore_ascii_case(s::EXT_HTML)
            || extension.eq_ignore_ascii_case("htm")
    });
    if !known {
        path.set_extension(fallback.extension());
    }
    path
}

/// Adds the export format's extension when the dialog user left one off.
fn ensure_export_extension(mut path: PathBuf, format: ExportFormat) -> PathBuf {
    let extension = format.extension();
    let known = path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case(format.extension()));
    if !known {
        path.set_extension(extension);
    }
    path
}

/// The heading AO3 files a tag under, in `strings.rs`.
fn category_label(category: TagCategory) -> &'static str {
    match category {
        TagCategory::Rating => s::TAG_CATEGORY_RATING,
        TagCategory::Warning => s::TAG_CATEGORY_WARNING,
        TagCategory::Fandom => s::TAG_CATEGORY_FANDOM,
        TagCategory::Relationship => s::TAG_CATEGORY_RELATIONSHIP,
        TagCategory::Character => s::TAG_CATEGORY_CHARACTER,
        TagCategory::Freeform => s::TAG_CATEGORY_FREEFORM,
    }
}

/// Writes one export on the task thread. Every branch either produces the file or returns a
/// message the error prompt can show.
fn write_export(
    format: ExportFormat,
    document: Document,
    levels: libertum_export::ChapterLevels,
    title: String,
    path: PathBuf,
) -> Result<PathBuf, String> {
    let failed = |error: String| format!("{} {error}", s::EXPORT_FAILED);
    match format {
        ExportFormat::Rtf => {
            Rtf::new(document)
                .save(&path)
                .map_err(|error| failed(error.to_string()))?;
        }
        ExportFormat::Markdown => {
            let warnings = Markdown::new(document)
                .save_with_report(&path)
                .map_err(|error| failed(error.to_string()))?;
            for warning in warnings {
                tracing::warn!(%warning, path = %path.display(), "Markdown export warning");
            }
        }
        ExportFormat::PlainHtml => {
            let mut html = Html::new(document);
            html.set_flavour(HtmlFlavour::Plain);
            html.save(&path)
                .map_err(|error| failed(error.to_string()))?;
        }
        ExportFormat::Text => {
            std::fs::write(&path, libertum_export::document_text(&document))
                .map_err(|error| failed(error.to_string()))?;
        }
        ExportFormat::Epub => {
            let bytes = libertum_export::build_epub(&document, levels, &title, "en-GB")
                .map_err(|error| failed(error.to_string()))?;
            std::fs::write(&path, bytes).map_err(|error| failed(error.to_string()))?;
        }
        ExportFormat::Pdf | ExportFormat::PdfArchive => {
            let bytes = libertum_render::pdf::export(&document, format.archival(), &title)
                .map_err(|error| failed(error.to_string()))?;
            std::fs::write(&path, bytes).map_err(|error| failed(error.to_string()))?;
        }
    }
    Ok(path)
}

/// Where the pointer last was, in window logical pixels. The event loop keeps it without sending
/// a message (a message would redraw the window). It is read when a widget that is not told where
/// it was clicked, such as the checklist's rows, needs to open a menu there.
fn cursor_position() -> (f32, f32) {
    iced_winit::pointer::position()
}

/// The pointer while the sidebar's edge is held: where it is, and when it is let go.
fn sidebar_drag_event(
    event: Event,
    _status: event::Status,
    _window: window::Id,
) -> Option<Message> {
    match event {
        Event::Mouse(iced::mouse::Event::CursorMoved { position }) => {
            Some(Message::SidebarDrag(position.x))
        }
        Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)) => {
            Some(Message::SidebarDragEnd)
        }
        _ => None,
    }
}

fn key_event(event: Event, status: event::Status, _window: window::Id) -> Option<Message> {
    match event {
        Event::Keyboard(key) => {
            crate::palm::note_key(&key);
            // `on_keyboard` and `shortcuts::from_event` only act on `KeyPressed`; forwarding
            // `KeyReleased` or `ModifiersChanged` would only wake `update`, run `refresh_format`
            // and trigger a redundant UI + GPU redraw for every keystroke.
            if !matches!(key, keyboard::Event::KeyPressed { .. }) {
                return None;
            }
            let shortcut = shortcuts::from_event(&key);
            // A text field (the Find bar, an inspector field) used this key: typing, Enter,
            // Backspace, the arrows, or Ctrl/Cmd+A, C, X and V. It is not for the document,
            // or a paste into the Find field would also replace the selected match. Escape
            // still closes the bar.
            if status == event::Status::Captured {
                return shortcut
                    .filter(|shortcut| *shortcut == Shortcut::CloseMenu)
                    .map(Message::Shortcut);
            }
            Some(shortcut.map_or(Message::Keyboard(key.clone()), Message::Shortcut))
        }
        Event::InputMethod(event) => Some(Message::Ime(event)),
        Event::Window(window::Event::Rescaled(sf)) => Some(Message::ScaleFactor(sf)),
        Event::Window(window::Event::Resized(size)) => Some(Message::WindowResized(size)),
        Event::Window(window::Event::Focused) => Some(Message::WindowFocus(true)),
        Event::Window(window::Event::Unfocused) => Some(Message::WindowFocus(false)),
        Event::Window(window::Event::Opened { size, .. }) => Some(Message::WindowResized(size)),
        Event::Window(window::Event::FileDropped(path)) => Some(Message::FileDropped(path)),
        _ => None,
    }
}

/// Test hook: `LIBERTUM_THEME=light|dark` overrides the theme setting (used for screenshots).
/// `LIBERTUM_DEMO=1` (or an autoscroll run) opens the generated 500-page demo document
/// instead of the home screen.
fn demo_requested() -> bool {
    let on = |var: &str| std::env::var(var).is_ok_and(|v| v != "0" && !v.is_empty());
    on("LIBERTUM_DEMO") || on("LIBERTUM_AUTOSCROLL")
}

/// Test hook: `LIBERTUM_THUMBNAILS=1` opens with the page thumbnails column shown.
fn thumbnails_hook() -> bool {
    std::env::var("LIBERTUM_THUMBNAILS").is_ok_and(|v| v != "0" && !v.is_empty())
}

/// Test hook: `LIBERTUM_BOOKLET=1` opens in the booklet (spread) view for screenshots.
fn booklet_hook() -> bool {
    std::env::var("LIBERTUM_BOOKLET").is_ok_and(|v| v != "0" && !v.is_empty())
}

fn theme_override() -> Option<ThemePreference> {
    match std::env::var("LIBERTUM_THEME").ok().as_deref() {
        Some("light") => Some(ThemePreference::Light),
        Some("dark") => Some(ThemePreference::Dark),
        Some("system") => Some(ThemePreference::System),
        _ => None,
    }
}

/// Test hook: `LIBERTUM_INSPECTOR=timeline` opens the Notes pane on the Story tab's Timeline view.
fn timeline_hook() -> bool {
    std::env::var("LIBERTUM_INSPECTOR").is_ok_and(|value| value == "timeline")
}

/// Test hook: `LIBERTUM_INSPECTOR=format-style|format-layout|format-more|document|section|headers|notes|bookmarks`
/// opens the sidebar on that pane without clicking.
fn apply_inspector_hook(state: &mut AppState) {
    let Ok(value) = std::env::var("LIBERTUM_INSPECTOR") else {
        return;
    };
    match value.as_str() {
        "format-style" => {
            (state.inspector, state.format_pane) = (Inspector::Format, FormatPane::Style)
        }
        "format-layout" => {
            (state.inspector, state.format_pane) = (Inspector::Format, FormatPane::Layout)
        }
        "format-more" => {
            (state.inspector, state.format_pane) = (Inspector::Format, FormatPane::More)
        }
        "document" => {
            (state.inspector, state.document_pane) = (Inspector::Document, DocumentPane::Document)
        }
        "headers" => {
            state.inspector = Inspector::Headers;
        }
        // The Notes pane on the Story tab's Timeline view (see `timeline_hook`).
        "notes" | "timeline" => {
            state.inspector = Inspector::Notes;
        }
        "bookmarks" => {
            state.inspector = Inspector::Bookmarks;
        }
        "section" => {
            (state.inspector, state.document_pane) = (Inspector::Document, DocumentPane::Section)
        }
        _ => return,
    }
    state.sidebar_visible = true;
}

/// Test hook: `LIBERTUM_MENU=view|zoom|insert|export` opens that toolbar menu at start-up.
fn menu_hook() -> Option<Menu> {
    match std::env::var("LIBERTUM_MENU").ok().as_deref() {
        Some("view") => Some(Menu::View),
        Some("zoom") => Some(Menu::Zoom),
        Some("insert") => Some(Menu::Insert),
        Some("export") => Some(Menu::Export),
        _ => None,
    }
}

/// The inspector's alignment as the model's.
fn model_align(a: Alignment) -> Align {
    match a {
        Alignment::Left => Align::Start,
        Alignment::Centre => Align::Centre,
        Alignment::Right => Align::End,
        Alignment::Justify => Align::Justify,
    }
}

/// The font popup's list: the families installed on this machine, or the built-in short
/// list if none were found.
/// The highlight colours the beta reader offers, for its right-click menu.
pub fn beta_highlights() -> [(&'static str, [u8; 4]); 4] {
    beta_view::HIGHLIGHTS
}

/// What still works while the AO3 beta reader is open: reading, selecting, copying, finding,
/// and the reader's own commands. Everything else would act on the reader's copy of the text.
fn beta_allows(message: &Message) -> bool {
    matches!(
        message,
        Message::OpenBeta
            | Message::BetaClose
            | Message::BetaSettingsToggle
            | Message::SetBetaBrowser(_)
            | Message::SetBetaWidth(_)
            | Message::SelectQrService(_)
            | Message::AcknowledgeQrService
            | Message::BetaHighlight(_)
            | Message::BetaCorrectOpen
            | Message::BetaCorrectText(_)
            | Message::BetaCorrectApply
            | Message::BetaCorrectCancel
            | Message::Canvas(_)
            | Message::Doc(_)
            | Message::Frame(_)
            | Message::BlinkTick(_)
            | Message::WindowResized(_)
            | Message::WindowFocus(_)
            | Message::ScaleFactor(_)
            | Message::SystemTheme(_)
            | Message::FallbackTheme(_)
            | Message::Copy
            | Message::SelectAll
            | Message::CloseMenu
            | Message::OpenFind
            | Message::ToggleFullScreen
            | Message::Autosaved { .. }
            | Message::ScreenshotDue
            | Message::Screenshot(_)
            | Message::Shortcut(
                Shortcut::Find | Shortcut::FindNext | Shortcut::FindPrevious | Shortcut::FullScreen
            )
    )
}

fn installed_fonts(doc: &DocView) -> Vec<FontName> {
    let names = doc.font_families();
    if names.is_empty() {
        AppState::default().fonts
    } else {
        names.into_iter().map(FontName).collect()
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod date_time_tests;
