//! Tests for the app's update loop, moved out of `app.rs` unchanged.

use super::*;
use crate::motion::{FLING_MIN_SPEED, SCROLL_GLIDE_RATE};
use iced::keyboard;
use std::path::Path;

/// Test settings: centimetres, so paper, margins and stepper grids do not depend on the
/// machine's locale (a US-locale CI runner would otherwise build Letter documents and
/// nudge margins in inches).
/// A process id that is not running: a window that crashed.
const CRASHED_WINDOW: u32 = u32::MAX - 6;

/// What the Find field does after a typing pause: the scheduled search runs.
fn find_typed(app: &mut App, query: &str) {
    let _ = app.update(Message::FindQuery(query.into()));
    let generation = app.find_generation;
    let _ = app.update(Message::FindTyped(generation));
}

fn test_settings() -> Settings {
    Settings {
        units: UnitsPreference::Centimetres,
        ..Settings::default()
    }
}

pub(crate) fn app() -> App {
    App::new(test_settings(), None)
}

/// An app on the home screen (no document open).
pub(crate) fn home() -> App {
    App::with_doc(test_settings(), None, None)
}

impl App {
    pub(crate) fn doc(&self) -> &DocView {
        self.doc.as_ref().expect("a document is open")
    }
    pub(crate) fn doc_mut(&mut self) -> &mut DocView {
        self.doc.as_mut().expect("a document is open")
    }
}

fn named(key: keyboard::key::Named) -> Message {
    key_press(
        keyboard::Key::Named(key),
        None,
        keyboard::Modifiers::default(),
    )
}

fn paragraph_texts(app: &App) -> Vec<String> {
    app.doc()
        .editor()
        .document()
        .body()
        .iter()
        .filter_map(|b| b.as_paragraph())
        .map(|p| p.text().to_owned())
        .collect()
}

#[test]
fn home_screen_shows_without_a_document() {
    let mut app = home();
    assert!(app.doc.is_none());
    assert_eq!(app.title(), s::APP_NAME);
    // Editing input does nothing on the home screen.
    let _ = app.update(key_press(
        keyboard::Key::Character("a".into()),
        Some("a"),
        keyboard::Modifiers::default(),
    ));
    let _ = app.update(Message::PasteText(Some("text".into())));
    assert!(app.doc.is_none());
    let _ = app.view();
}

#[test]
fn arrows_select_and_enter_creates_the_manuscript_template() {
    let mut app = home();
    let _ = app.update(named(keyboard::key::Named::ArrowRight));
    assert_eq!(app.home_selection, TemplateId::Manuscript);
    let _ = app.update(named(keyboard::key::Named::Enter));
    assert_eq!(
        paragraph_texts(&app),
        vec![
            s::MANUSCRIPT_TITLE,
            s::MANUSCRIPT_BYLINE,
            "",
            s::MANUSCRIPT_CHAPTER,
            ""
        ]
    );
    assert!(app.title().contains(s::UNTITLED));
    let _ = app.view();
}

fn book_app() -> App {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Book));
    app
}

fn props_of(app: &App, text: &str) -> libertum_model::ParaProps {
    app.doc()
        .editor()
        .document()
        .body()
        .iter()
        .filter_map(|b| b.as_paragraph())
        .find(|p| p.text() == text && p.props.toc_target.is_none())
        .map(|p| p.props)
        .expect("paragraph")
}

#[test]
fn book_opens_as_three_pages_with_the_caret_in_chapter_one() {
    let app = book_app();
    assert_eq!(app.doc().page_total(), 3);
    let caret = app.doc().editor().caret();
    let doc = app.doc().editor().document();
    assert_eq!(doc.index_of(caret.block), Some(doc.len() - 1));
}

#[test]
fn command_enter_inserts_a_page_break() {
    let mut app = book_app();
    let _ = app.update(key_press(
        keyboard::Key::Character("A".into()),
        Some("Aa"),
        keyboard::Modifiers::default(),
    ));
    let pages = app.doc().page_total();
    let _ = app.update(Message::Shortcut(Shortcut::PageBreak));
    assert_eq!(app.doc().page_total(), pages + 1);
    assert!(props_of(&app, "").page_break_before);
    // The toolbar button does the same.
    let _ = app.update(Message::Insert(InsertAction::PageBreak));
    assert_eq!(app.doc().page_total(), pages + 2);
    // Undo takes both back.
    let undo = key_press(
        keyboard::Key::Character("z".into()),
        None,
        if cfg!(target_os = "macos") {
            keyboard::Modifiers::LOGO
        } else {
            keyboard::Modifiers::CTRL
        },
    );
    let _ = app.update(undo.clone());
    let _ = app.update(undo);
    assert_eq!(app.doc().page_total(), pages);
}

#[test]
fn the_insert_menu_starts_a_section_and_undo_takes_it_back() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    let _ = app.update(Message::PasteText(Some("Hello world".into())));
    let undo_before = app.doc().editor().history().undo_len();
    let _ = app.update(Message::Insert(InsertAction::SectionBreak));
    assert_eq!(app.doc().document().sections.len(), 2);
    assert_eq!(
        app.doc()
            .document()
            .paragraphs()
            .filter(|p| p.props.section_start)
            .count(),
        1
    );
    assert_eq!(app.doc().editor().history().undo_len(), undo_before + 1);
    let _ = app.doc_mut().undo();
    assert_eq!(app.doc().document().sections.len(), 1);
    assert_eq!(
        app.doc()
            .document()
            .paragraphs()
            .filter(|p| p.props.section_start)
            .count(),
        0
    );
}

#[test]
fn page_break_shortcut_is_ignored_on_the_home_screen_and_in_fields() {
    let mut app = home();
    let _ = app.update(Message::Shortcut(Shortcut::PageBreak));
    assert!(app.doc.is_none());
    let mut app = book_app();
    let pages = app.doc().page_total();
    app.canvas_focused = false;
    let _ = app.update(Message::Shortcut(Shortcut::PageBreak));
    assert_eq!(app.doc().page_total(), pages);
}

#[test]
fn insert_page_number_toggles_the_caret_section() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    assert_eq!(app.doc().editor().document().sections[0].page_numbers, None);
    let _ = app.update(Message::Insert(InsertAction::PageNumber));
    assert_eq!(
        app.doc().editor().document().sections[0].page_numbers,
        Some(libertum_model::PageNumberPos::BOTTOM_CENTRE)
    );
    let _ = app.update(Message::Insert(InsertAction::PageNumber));
    assert_eq!(app.doc().editor().document().sections[0].page_numbers, None);
}

#[test]
fn typing_a_new_chapter_heading_title_updates_the_toc() {
    let mut app = book_app();
    // Put the caret at the end of the "Chapter One" heading and extend it.
    let heading = app
        .doc()
        .editor()
        .document()
        .body()
        .iter()
        .filter_map(|b| b.as_paragraph())
        .find(|p| p.props.outline_level == Some(1))
        .map(|p| (p.id, p.len()))
        .expect("heading");
    app.doc_mut().move_caret(|ed| {
        ed.set_caret(
            libertum_editor::DocPosition {
                block: heading.0,
                offset: heading.1,
            },
            false,
        )
    });
    let _ = app.update(key_press(
        keyboard::Key::Character(":".into()),
        Some(": The Beginning"),
        keyboard::Modifiers::default(),
    ));
    let entry = app
        .doc()
        .editor()
        .document()
        .body()
        .iter()
        .filter_map(|b| b.as_paragraph())
        .find(|p| p.props.toc_target.is_some())
        .map(|p| p.text().to_owned());
    assert_eq!(entry.as_deref(), Some("Chapter One: The Beginning"));
}

#[test]
fn new_document_is_ready_to_type_into_its_body() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Book));
    let _ = app.update(key_press(
        keyboard::Key::Character("I".into()),
        Some("It was a dark night."),
        keyboard::Modifiers::default(),
    ));
    let texts = paragraph_texts(&app);
    assert_eq!(
        texts.last().map(String::as_str),
        Some("It was a dark night.")
    );
    assert_eq!(app.state.word_count, app.doc().word_count());
}

#[test]
fn an_added_template_creates_an_unsaved_document_and_can_be_removed() {
    let dir = std::env::temp_dir().join(format!("libertum-app-templates-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a temporary templates folder");
    let source =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/odt/rich.odt");

    let mut app = home();
    app.templates_dir = dir.clone();
    app.user_templates = Vec::new();

    let index = app.import_template(&source).expect("import the ODT");
    assert_eq!(app.user_templates.len(), 1);
    assert_eq!(app.user_templates[index].format, TemplateFormat::Odt);
    assert!(app.user_templates[index].path.starts_with(&dir));

    let _ = app.update(Message::CreateUserTemplate(index));
    assert!(app.doc.is_some());
    assert!(
        app.file.is_none(),
        "the template copy is not the new document's file"
    );
    assert!(
        paragraph_texts(&app)
            .iter()
            .any(|text| text.contains("Fixture Heading")),
        "the template's content becomes the new document's content"
    );

    app.home_user = Some(index);
    let _ = app.update(Message::RemoveSelectedTemplate);
    assert!(app.user_templates.is_empty());
    assert!(app.home_user.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn blank_template_uses_one_empty_paragraph() {
    let mut app = home();
    let _ = app.update(Message::SelectTemplate(TemplateId::Blank));
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    assert_eq!(paragraph_texts(&app), vec![String::new()]);
    // A second Create (a stale message) does not replace the open document.
    let _ = app.update(key_press(
        keyboard::Key::Character("x".into()),
        Some("x"),
        keyboard::Modifiers::default(),
    ));
    let _ = app.update(Message::CreateDocument(TemplateId::Book));
    assert_eq!(paragraph_texts(&app), vec!["x".to_owned()]);
}

fn key_press(key: keyboard::Key, text: Option<&str>, modifiers: keyboard::Modifiers) -> Message {
    Message::Keyboard(keyboard::Event::KeyPressed {
        key: key.clone(),
        modified_key: key,
        physical_key: keyboard::key::Physical::Unidentified(
            keyboard::key::NativeCode::Unidentified,
        ),
        location: keyboard::Location::Standard,
        modifiers,
        text: text.map(Into::into),
        repeat: false,
    })
}

fn first_text(app: &App) -> String {
    app.doc()
        .editor()
        .document()
        .paragraph_at(0)
        .expect("first paragraph")
        .text()
        .to_owned()
}

#[test]
fn keyboard_typing_inserts_into_the_document() {
    let mut app = app();
    app.doc_mut().move_caret(|ed| ed.move_doc_start(false));
    app.canvas_focused = true;
    let _ = app.update(key_press(
        keyboard::Key::Character("A".into()),
        Some("A"),
        keyboard::Modifiers::SHIFT,
    ));
    assert!(first_text(&app).starts_with('A'), "{}", first_text(&app));
    assert_eq!(app.state.word_count, app.doc().word_count());
}

#[test]
fn keyboard_is_ignored_until_the_canvas_is_clicked() {
    let mut app = app();
    let before = first_text(&app);
    let _ = app.update(key_press(
        keyboard::Key::Character("x".into()),
        Some("x"),
        keyboard::Modifiers::NONE,
    ));
    assert_eq!(first_text(&app), before);
}

#[test]
fn typing_restarts_the_caret_blink() {
    let mut app = app();
    app.canvas_focused = true;
    let before = app.caret_activity;
    let _ = app.update(key_press(
        keyboard::Key::Character("a".into()),
        Some("a"),
        keyboard::Modifiers::default(),
    ));
    assert!(app.blinking_since().is_some_and(|since| since > before));
}

#[test]
fn the_caret_is_solid_without_document_focus() {
    let mut app = app();
    app.canvas_focused = false;
    assert_eq!(app.blinking_since(), None);
}

#[test]
fn clicking_the_inspector_stops_document_typing_at_once() {
    let mut app = app();
    app.canvas_focused = true;
    let before = first_text(&app);
    // The first key after clicking a stepper must not reach the document, even before
    // the field has sent any text.
    let _ = app.update(Message::Canvas(CanvasEvent::Blur));
    let _ = app.update(key_press(
        keyboard::Key::Character("x".into()),
        Some("x"),
        keyboard::Modifiers::default(),
    ));
    assert_eq!(first_text(&app), before);
}

#[test]
fn keyboard_is_ignored_while_an_inspector_field_is_edited() {
    let mut app = app();
    app.canvas_focused = true;
    let before = first_text(&app);
    let _ = app.update(Message::FieldText(Field::FontSize, "1".into()));
    let _ = app.update(key_press(
        keyboard::Key::Character("x".into()),
        Some("x"),
        keyboard::Modifiers::NONE,
    ));
    assert_eq!(first_text(&app), before);
}

#[test]
fn enter_splits_and_backspace_joins() {
    let mut app = app();
    app.canvas_focused = true;
    app.doc_mut().move_caret(|ed| ed.move_doc_start(false));
    let before = app.doc().editor().document().len();
    let _ = app.update(key_press(
        keyboard::Key::Named(keyboard::key::Named::Enter),
        None,
        keyboard::Modifiers::NONE,
    ));
    assert_eq!(app.doc().editor().document().len(), before + 1);
    let _ = app.update(key_press(
        keyboard::Key::Named(keyboard::key::Named::Backspace),
        None,
        keyboard::Modifiers::NONE,
    ));
    assert_eq!(app.doc().editor().document().len(), before);
}

#[test]
fn ime_commit_inserts_text() {
    let mut app = app();
    app.canvas_focused = true;
    app.doc_mut().move_caret(|ed| ed.move_doc_start(false));
    let _ = app.update(Message::Ime(input_method::Event::Commit("漢".into())));
    assert!(first_text(&app).starts_with('漢'), "{}", first_text(&app));
}

#[test]
fn ime_preedit_is_stored_and_cleared_on_commit() {
    let mut app = app();
    app.canvas_focused = true;
    let _ = app.update(Message::Ime(input_method::Event::Preedit(
        "か".into(),
        None,
    )));
    assert_eq!(app.ime_preedit.as_deref(), Some("か"));
    assert!(app.preedit_overlay().is_some());
    let _ = app.update(Message::Ime(input_method::Event::Commit("か".into())));
    assert!(app.ime_preedit.is_none());
}

#[test]
fn ctrl_z_undoes_the_last_typing_step() {
    let mut app = app();
    app.canvas_focused = true;
    app.doc_mut().move_caret(|ed| ed.move_doc_start(false));
    let before = first_text(&app);
    let _ = app.update(key_press(
        keyboard::Key::Character("q".into()),
        Some("q"),
        keyboard::Modifiers::NONE,
    ));
    assert_ne!(first_text(&app), before);
    let command = if cfg!(target_os = "macos") {
        keyboard::Modifiers::LOGO
    } else {
        keyboard::Modifiers::CTRL
    };
    let _ = app.update(key_press(
        keyboard::Key::Character("z".into()),
        None,
        command,
    ));
    assert_eq!(first_text(&app), before);
}

#[test]
fn view_menu_and_shortcut_toggle_sidebar_and_settings() {
    let mut app = app();
    assert!(app.state.sidebar_visible);
    let _ = app.update(Message::View(ViewAction::Inspector));
    assert!(!app.state.sidebar_visible);
    assert!(app.settings.sidebar_collapsed);
    let _ = app.update(Message::Shortcut(Shortcut::ToggleSidebar));
    assert!(app.state.sidebar_visible);
    assert!(!app.settings.sidebar_collapsed);
    let _ = app.update(Message::View(ViewAction::Inspector));
    assert!(!app.state.sidebar_visible);
}

#[test]
fn inspector_buttons_toggle_and_switch() {
    let mut app = app();
    let _ = app.update(Message::ToggleInspector(Inspector::Format));
    assert!(!app.state.sidebar_visible);
    let _ = app.update(Message::ToggleInspector(Inspector::Document));
    assert!(app.state.sidebar_visible);
    assert_eq!(app.state.inspector, Inspector::Document);
    assert_eq!(app.settings.inspector, Inspector::Document);
    let _ = app.update(Message::ToggleInspector(Inspector::Format));
    assert_eq!(app.state.inspector, Inspector::Format);
    assert!(app.state.sidebar_visible);
}

#[test]
fn collapsed_setting_restores_hidden_sidebar() {
    let settings = Settings {
        sidebar_collapsed: true,
        inspector: Inspector::Document,
        ..Settings::default()
    };
    let app = App::new(settings, None);
    assert!(!app.state.sidebar_visible);
    assert_eq!(app.state.inspector, Inspector::Document);
    // Restored without animating.
    assert_eq!(app.state.sidebar_open, 0.0);
}

#[test]
fn toggle_persists_to_disk() {
    let dir = std::env::temp_dir().join(format!("libertum-app-test-{}", std::process::id()));
    let path = dir.join("settings.toml");
    let mut app = App::new(Settings::default(), Some(path.clone()));
    let _ = app.update(Message::ToggleInspector(Inspector::Document));
    let _ = app.update(Message::ToggleInspector(Inspector::Document));
    let saved = Settings::load_from(&path).expect("settings saved");
    assert!(saved.sidebar_collapsed);
    assert_eq!(saved.inspector, Inspector::Document);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn word_count_toggle_persists() {
    let mut app = app();
    assert!(app.state.show_word_count);
    let _ = app.update(Message::View(ViewAction::WordCount));
    assert!(!app.state.show_word_count);
    assert!(!app.settings.show_word_count);
}

#[test]
fn bold_toggle_resolves_mixed() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    let _ = app.update(key_press(
        keyboard::Key::Character("a".into()),
        Some("plain bold"),
        keyboard::Modifiers::default(),
    ));
    let block = app.doc().editor().caret().block;
    let at = |offset| libertum_editor::DocPosition { block, offset };
    // Bold "bold", then select "plain bold": the inspector shows mixed.
    app.doc_mut()
        .move_caret(|ed| ed.set_selection(at(6), at(10)));
    let _ = app.update(Message::Shortcut(Shortcut::Bold));
    app.doc_mut()
        .move_caret(|ed| ed.set_selection(at(0), at(10)));
    app.refresh_format();
    assert_eq!(app.state.format.bold, Mixed::Mixed);
    let _ = app.update(Message::Format(FormatMsg::ToggleBold));
    assert_eq!(app.state.format.bold, Mixed::Value(true));
    assert_eq!(app.state.format.font_weight, Mixed::Value(FontWeight::Bold));
    let runs = app
        .doc()
        .editor()
        .document()
        .paragraph(block)
        .unwrap()
        .runs()
        .to_vec();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].range, 0..10);
    // The formatting button left the keyboard with the document.
    assert!(app.canvas_focused);
}

#[test]
fn inspector_font_controls_apply_to_the_selection() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    let _ = app.update(key_press(
        keyboard::Key::Character("a".into()),
        Some("words"),
        keyboard::Modifiers::default(),
    ));
    let block = app.doc().editor().caret().block;
    let at = |offset| libertum_editor::DocPosition { block, offset };
    app.doc_mut()
        .move_caret(|ed| ed.set_selection(at(0), at(5)));
    let georgia = FontName(std::sync::Arc::from("Georgia"));
    let _ = app.update(Message::Format(FormatMsg::Family(georgia.clone())));
    let _ = app.update(Message::Format(FormatMsg::Colour(Swatch::Red)));
    let _ = app.update(Message::Format(FormatMsg::Highlight(Some(Swatch::Yellow))));
    let _ = app.update(Message::Step(Field::FontSize, 1));
    let f = &app.state.format;
    assert_eq!(f.font_family, Mixed::Value(georgia));
    assert_eq!(f.colour, Mixed::Value(Swatch::Red));
    assert_eq!(f.highlight, Mixed::Value(Some(Swatch::Yellow)));
    assert_eq!(
        f.font_size,
        Mixed::Value(Points(12)),
        "Blank's 11 pt plus one step"
    );
    // One undo per change: four undos restore the plain text.
    let undo = key_press(
        keyboard::Key::Character("z".into()),
        None,
        if cfg!(target_os = "macos") {
            keyboard::Modifiers::LOGO
        } else {
            keyboard::Modifiers::CTRL
        },
    );
    for _ in 0..4 {
        let _ = app.update(undo.clone());
    }
    let p = app.doc().editor().document().paragraph(block).unwrap();
    assert!(p.runs().is_empty(), "{:?}", p.runs());
}

#[test]
fn indent_buttons_step_the_left_indent() {
    let mut app = app();
    let _ = app.update(Message::Format(FormatMsg::Indent(1)));
    assert_eq!(app.state.format.indent_left_cm, Mixed::Value(1.27));
    let _ = app.update(Message::Format(FormatMsg::Indent(-1)));
    let _ = app.update(Message::Format(FormatMsg::Indent(-1)));
    assert_eq!(app.state.format.indent_left_cm, Mixed::Value(0.0));
}

/// A new Blank document with "One", "Two" and "Three" as paragraphs, all selected.
pub(crate) fn three_paragraph_doc() -> App {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    let _ = app.update(Message::PasteText(Some("One\nTwo\nThree".into())));
    app.doc_mut().move_caret(|ed| ed.select_all());
    app.refresh_format();
    app
}

fn resolved(app: &App, index: usize) -> libertum_model::ResolvedPara {
    let doc = app.doc().editor().document();
    let p = doc.paragraph_at(index).expect("paragraph");
    doc.styles.resolve_props(&p.props)
}

#[test]
fn paragraph_controls_apply_to_every_selected_paragraph() {
    let mut app = three_paragraph_doc();
    let _ = app.update(Message::Format(FormatMsg::Align(Alignment::Centre)));
    assert_eq!(app.state.format.alignment, Mixed::Value(Alignment::Centre));
    let _ = app.update(Message::Format(FormatMsg::KeepWithNext(true)));
    let _ = app.update(Message::Step(Field::SpaceAfter, 1));
    let _ = app.update(Message::Format(FormatMsg::SpacingMode(
        LineSpacingMode::Exactly,
    )));
    let _ = app.update(Message::Step(Field::IndentFirst, 1));
    for i in 0..3 {
        let r = resolved(&app, i);
        assert_eq!(r.align, Align::Centre);
        assert!(r.keep_with_next);
        assert_eq!(r.space_after_pt, 7.0, "Blank's 6 pt plus one step");
        assert_eq!(r.line_spacing, LineSpacing::Exactly(14.0));
        assert!(r.indent_first_pt > 0.0);
    }
    assert_eq!(
        app.state.format.line_spacing_mode,
        Mixed::Value(LineSpacingMode::Exactly)
    );
}

#[test]
fn list_popup_numbers_the_paragraphs_on_the_page() {
    let mut app = three_paragraph_doc();
    let _ = app.update(Message::Format(FormatMsg::ListKind(ListKind::Numbered)));
    assert_eq!(app.state.format.list_kind, Mixed::Value(ListKind::Numbered));
    assert_eq!(app.doc().markers_on(0), ["1.", "2.", "3."]);
    // Tab at the start of the second item nests it.
    let second = app
        .doc()
        .editor()
        .document()
        .paragraph_at(1)
        .expect("p1")
        .id;
    app.doc_mut().move_caret(|ed| {
        ed.set_caret(
            libertum_editor::DocPosition {
                block: second,
                offset: 0,
            },
            false,
        )
    });
    app.canvas_focused = true;
    let _ = app.update(key_press(
        keyboard::Key::Named(keyboard::key::Named::Tab),
        Some("	"),
        keyboard::Modifiers::default(),
    ));
    assert_eq!(app.doc().markers_on(0), ["1.", "a.", "2."]);
    let _ = app.update(Message::Format(FormatMsg::ListKind(ListKind::None)));
    assert_eq!(app.state.format.list_kind, Mixed::Value(ListKind::None));
    assert_eq!(app.doc().markers_on(0), ["1.", "2."]);
}

#[test]
fn tab_with_a_selection_indents_instead_of_replacing_it() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    app.canvas_focused = true;
    let _ = app.update(Message::PasteText(Some("one\ntwo".into())));
    app.doc_mut().move_caret(|ed| ed.select_all());
    let text_of = |app: &App, i: usize| {
        app.doc()
            .editor()
            .document()
            .paragraph_at(i)
            .expect("p")
            .text()
            .to_owned()
    };
    let indent_of = |app: &App, i: usize| {
        let doc = app.doc().editor().document();
        let p = doc.paragraph_at(i).expect("p");
        doc.styles.resolve_props(&p.props).indent_left_pt
    };
    let _ = app.update(named(keyboard::key::Named::Tab));
    assert_eq!(text_of(&app, 0), "one", "the text is kept");
    assert_eq!(text_of(&app, 1), "two");
    assert!(indent_of(&app, 0) > 0.0 && indent_of(&app, 1) > 0.0);
    let _ = app.update(key_press(
        keyboard::Key::Named(keyboard::key::Named::Tab),
        None,
        keyboard::Modifiers::SHIFT,
    ));
    assert_eq!(indent_of(&app, 0), 0.0);
    assert_eq!(indent_of(&app, 1), 0.0);
}

#[test]
fn tab_outside_a_list_inserts_a_tab_character() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    app.canvas_focused = true;
    let type_char = |c: &str| {
        key_press(
            keyboard::Key::Character(c.into()),
            Some(c),
            keyboard::Modifiers::default(),
        )
    };
    let _ = app.update(type_char("A"));
    let _ = app.update(named(keyboard::key::Named::Tab));
    let _ = app.update(type_char("B"));
    let text = app
        .doc()
        .editor()
        .document()
        .paragraph_at(0)
        .expect("paragraph")
        .text()
        .to_owned();
    assert_eq!(text, "A\tB");
    // The line still lays out (a page exists) and the tab is part of the model text.
    assert!(app.doc().page_total() >= 1);
}

#[test]
fn hyphenation_switches_reach_the_document() {
    let mut app = three_paragraph_doc();
    let _ = app.update(Message::Document(DocumentMsg::Hyphenation(true)));
    assert_eq!(app.state.document.hyphenation, Mixed::Value(true));
    assert!(resolved(&app, 0).hyphenate);
    let _ = app.update(Message::Format(FormatMsg::RemoveHyphenation(true)));
    assert_eq!(app.state.format.remove_hyphenation, Mixed::Value(true));
    assert!(
        !resolved(&app, 2).hyphenate,
        "the selected paragraphs opt out"
    );
    let _ = app.update(Message::Document(DocumentMsg::Hyphenation(false)));
    assert!(!app.doc().editor().document().styles.para_defaults.hyphenate);
}

#[test]
fn border_style_reaches_the_selected_paragraphs() {
    let mut app = three_paragraph_doc();
    let _ = app.update(Message::Format(FormatMsg::BorderStyle(BorderStyle::Thin)));
    assert_eq!(
        app.state.format.border_style,
        Mixed::Value(BorderStyle::Thin)
    );
    for index in 0..3 {
        let p = app
            .doc()
            .editor()
            .document()
            .paragraph_at(index)
            .expect("paragraph");
        assert_eq!(p.props.format.borders.map(|b| b.width_pt), Some(0.5));
    }
    let undo = key_press(
        keyboard::Key::Character("z".into()),
        None,
        if cfg!(target_os = "macos") {
            keyboard::Modifiers::LOGO
        } else {
            keyboard::Modifiers::CTRL
        },
    );
    let _ = app.update(undo);
    assert_eq!(
        app.state.format.border_style,
        Mixed::Value(BorderStyle::None),
        "undo clears the box again"
    );
    for index in 0..3 {
        let p = app
            .doc()
            .editor()
            .document()
            .paragraph_at(index)
            .expect("paragraph");
        assert_eq!(p.props.format.borders, None);
    }
}

#[test]
fn page_numbering_controls_apply_to_the_whole_document() {
    let mut app = three_paragraph_doc();
    assert_eq!(app.state.document.numbering_on, Mixed::Value(false));

    let _ = app.update(Message::Document(DocumentMsg::NumberingOn(true)));
    assert_eq!(
        app.doc().editor().document().sections[0].page_numbers,
        Some(libertum_model::PageNumberPos::BOTTOM_CENTRE)
    );
    assert_eq!(app.state.document.numbering_on, Mixed::Value(true));

    let _ = app.update(Message::Document(DocumentMsg::NumberingVertical(
        NumberingVertical::Top,
    )));
    let _ = app.update(Message::Document(DocumentMsg::NumberingHorizontal(
        NumberingHorizontal::Right,
    )));
    let _ = app.update(Message::Document(DocumentMsg::NumberingMirror(true)));
    let number = app.doc().editor().document().sections[0]
        .page_numbers
        .expect("numbers on");
    assert_eq!(number.vertical, libertum_model::PageNumberVertical::Top);
    assert_eq!(
        number.horizontal,
        libertum_model::PageNumberHorizontal::Right
    );
    assert!(number.mirror, "book mode mirrors alternate pages");
    assert_eq!(
        app.state.document.numbering_vertical,
        Mixed::Value(NumberingVertical::Top)
    );

    // Start on page 1 and step the first number down to 0.
    app.state.document.numbering_start_page = Some(1);
    app.state.document.numbering_start = Some(1);
    let _ = app.update(Message::Document(DocumentMsg::NumberingUpdate));
    let _ = app.update(Message::Step(Field::NumberingStart, -1));
    let numbering = app.doc().editor().document().page_numbering();
    assert_eq!(numbering.start_page, 1);
    assert_eq!(numbering.start_at, 0, "numbering can start at zero");
    assert_eq!(app.state.document.numbering_start, Some(0));
    assert_eq!(
        app.doc().editor().document().sections[0].first_page_number,
        Some(0),
        "the section mirrors the document setting for export"
    );

    // "Use Current Page" takes the page the caret is on (page 1 here).
    let _ = app.update(Message::Document(DocumentMsg::NumberingUseCurrentPage));
    assert_eq!(app.doc().editor().document().page_numbering().start_page, 1);
    assert_eq!(app.state.document.numbering_start_page, Some(1));

    let _ = app.update(Message::Document(DocumentMsg::HideOnFirstPage(true)));
    assert!(
        app.doc()
            .editor()
            .document()
            .page_numbering()
            .hide_first_page
    );
    assert!(
        app.doc().editor().document().sections[0].hide_first_page,
        "hide first page is mirrored on the section for export"
    );

    // Each control is one undo step: hide-first-page is undone on its own.
    let undo = key_press(
        keyboard::Key::Character("z".into()),
        None,
        if cfg!(target_os = "macos") {
            keyboard::Modifiers::LOGO
        } else {
            keyboard::Modifiers::CTRL
        },
    );
    let _ = app.update(undo);
    assert!(!app.doc().editor().document().sections[0].hide_first_page);
}

#[test]
fn layout_pane_columns_and_gutter_edit_the_caret_section() {
    let mut app = three_paragraph_doc();
    let section = |app: &App| app.doc().editor().document().sections[0].clone();
    assert_eq!(app.state.format.columns, Mixed::Value(1));
    assert_eq!(section(&app).columns, 1);

    let _ = app.update(Message::Step(Field::Columns, 1));
    assert_eq!(section(&app).columns, 2, "one more column on the section");
    assert_eq!(app.state.format.columns, Mixed::Value(2));

    let before = section(&app).column_gutter_pt;
    let _ = app.update(Message::Step(Field::Gutter, 1));
    let widened = section(&app).column_gutter_pt;
    assert!(widened > before, "the gutter stepper widens the gap");
    assert!(
        app.state.format.gutter_cm.value().is_some(),
        "the pane reads the section's gutter back"
    );

    // Each control is one undo step.
    let ctrl = if cfg!(target_os = "macos") {
        keyboard::Modifiers::LOGO
    } else {
        keyboard::Modifiers::CTRL
    };
    let undo = || key_press(keyboard::Key::Character("z".into()), None, ctrl);
    let _ = app.update(undo());
    assert!((section(&app).column_gutter_pt - before).abs() < 0.01);
    let _ = app.update(undo());
    assert_eq!(section(&app).columns, 1);
}

#[test]
fn header_and_footer_controls_edit_the_caret_section() {
    let mut app = three_paragraph_doc();
    assert_eq!(app.state.document.header, Mixed::Value(false));
    assert_eq!(app.state.document.footer, Mixed::Value(false));

    let _ = app.update(Message::Document(DocumentMsg::Header(true)));
    assert!(
        app.doc().editor().document().sections[0].headers.enabled(),
        "the header checkbox shows a header"
    );
    assert_eq!(app.state.document.header, Mixed::Value(true));

    let _ = app.update(Message::Document(DocumentMsg::HeaderText(
        HfVariant::Default,
        "Chapter {page}".into(),
    )));
    let section = &app.doc().editor().document().sections[0];
    assert_eq!(
        section.headers.default.as_ref().map(|h| h.text.as_str()),
        Some("Chapter {page}")
    );
    assert_eq!(app.state.document.header_text, "Chapter {page}");

    let _ = app.update(Message::Document(DocumentMsg::Footer(true)));
    let _ = app.update(Message::Document(DocumentMsg::FooterText(
        HfVariant::Default,
        "{page}".into(),
    )));
    let section = &app.doc().editor().document().sections[0];
    assert!(
        section.footers.enabled(),
        "the footer checkbox shows a footer"
    );
    assert_eq!(
        section.footers.default.as_ref().map(|h| h.text.as_str()),
        Some("{page}")
    );
    assert_eq!(app.state.document.footer_text, "{page}");

    // First-page and even-page variants.
    let _ = app.update(Message::Document(DocumentMsg::DifferentFirstPage(true)));
    assert_eq!(app.state.document.different_first_page, Mixed::Value(true));
    let section = &app.doc().editor().document().sections[0];
    assert!(section.headers.different_first && section.footers.different_first);
    assert!(
        section.headers.first.is_some(),
        "a first-page field to type in"
    );
    let _ = app.update(Message::Document(DocumentMsg::HeaderText(
        HfVariant::First,
        "First".into(),
    )));
    assert_eq!(app.state.document.first_header_text, "First");

    let _ = app.update(Message::Document(DocumentMsg::DifferentEvenOdd(true)));
    let _ = app.update(Message::Document(DocumentMsg::FooterText(
        HfVariant::Even,
        "Even {page}".into(),
    )));
    assert_eq!(app.state.document.different_even_odd, Mixed::Value(true));
    assert_eq!(app.state.document.even_footer_text, "Even {page}");

    // The distance stepper edits the section, and undo restores it.
    let before = app.doc().editor().document().sections[0].header_distance_pt;
    let _ = app.update(Message::Step(Field::HeaderDistance, 1));
    let after = app.doc().editor().document().sections[0].header_distance_pt;
    assert!(
        (after - before).abs() > 0.1,
        "the stepper moved the distance"
    );
    let undo = key_press(
        keyboard::Key::Character("z".into()),
        None,
        if cfg!(target_os = "macos") {
            keyboard::Modifiers::LOGO
        } else {
            keyboard::Modifiers::CTRL
        },
    );
    let _ = app.update(undo);
    assert!((app.doc().editor().document().sections[0].header_distance_pt - before).abs() < 0.01);

    // The page furniture reaches the laid-out page and the canvas still draws.
    let _ = app.view();
}

#[test]
fn turning_a_header_off_removes_it_and_back_on_starts_empty() {
    let mut app = three_paragraph_doc();
    let _ = app.update(Message::Document(DocumentMsg::Header(true)));
    let _ = app.update(Message::Document(DocumentMsg::HeaderText(
        HfVariant::Default,
        "Running head".into(),
    )));
    let _ = app.update(Message::Document(DocumentMsg::Header(false)));
    assert_eq!(app.state.document.header, Mixed::Value(false));
    assert!(
        !app.doc().editor().document().sections[0].headers.enabled(),
        "off means no header"
    );
    let _ = app.update(Message::Document(DocumentMsg::Header(true)));
    assert!(
        app.doc().editor().document().sections[0].headers.enabled(),
        "a new, empty header"
    );
    assert_eq!(app.state.document.header_text, "");
}

#[test]
fn page_setup_reaches_the_document_the_canvas_and_the_inspector() {
    let mut app = three_paragraph_doc();
    assert_eq!(app.doc().geometry, PageGeometry::a4());

    let _ = app.update(Message::Document(DocumentMsg::PageSize(PageSize::Letter)));
    assert_eq!(
        app.doc().editor().document().page_setup().paper,
        libertum_model::PaperSize::Letter
    );
    assert_eq!(app.doc().geometry, PageGeometry::letter());
    assert_eq!(app.state.document.page_size, Mixed::Value(PageSize::Letter));

    let _ = app.update(Message::Document(DocumentMsg::Orientation(
        Orientation::Landscape,
    )));
    assert!(
        app.doc().geometry.width_pt > app.doc().geometry.height_pt,
        "landscape swaps the page dimensions"
    );
    assert_eq!(
        app.doc().editor().document().page_setup().orientation,
        libertum_model::Orientation::Landscape
    );
    assert_eq!(
        app.state.document.orientation,
        Mixed::Value(Orientation::Landscape)
    );

    // Each control was one undo step: back to portrait, then back to A4.
    let undo = key_press(
        keyboard::Key::Character("z".into()),
        None,
        if cfg!(target_os = "macos") {
            keyboard::Modifiers::LOGO
        } else {
            keyboard::Modifiers::CTRL
        },
    );
    let _ = app.update(undo.clone());
    assert_eq!(app.doc().geometry, PageGeometry::letter());
    let _ = app.update(undo);
    assert_eq!(app.doc().geometry, PageGeometry::a4());
    assert_eq!(app.state.document.page_size, Mixed::Value(PageSize::A4));
}

#[test]
fn margin_stepper_moves_the_document_margin() {
    let mut app = three_paragraph_doc();
    let _ = app.update(Message::Step(Field::Margin(MarginSide::Top), 1));
    let top = app.doc().editor().document().page_setup().margins.top;
    // One inch is 2.54 cm; the stepper snaps to its 0.1 cm grid, so it lands on 2.60.
    assert!((top - 73.70).abs() < 0.02, "2.60 cm in points, got {top}");
    assert_eq!(app.state.document.margin_top, Mixed::Value(Margin(260)));
    assert!(
        (app.doc().geometry.margins.top - top).abs() < 0.001,
        "the canvas layout uses the same margin"
    );
}

#[test]
fn document_ligature_switch_reaches_the_defaults() {
    let mut app = three_paragraph_doc();
    assert_eq!(app.state.document.ligatures, Mixed::Value(true));
    let _ = app.update(Message::Document(DocumentMsg::Ligatures(false)));
    assert_eq!(
        app.doc().editor().document().styles.defaults.ligatures,
        libertum_model::Ligatures::None
    );
    assert_eq!(app.state.document.ligatures, Mixed::Value(false));
    let _ = app.update(Message::Document(DocumentMsg::Ligatures(true)));
    assert_eq!(
        app.doc().editor().document().styles.defaults.ligatures,
        libertum_model::Ligatures::Standard
    );
}

#[test]
fn creating_a_template_refreshes_the_document_pane_from_the_document() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Book));
    assert_eq!(app.state.document.page_size, Mixed::Value(PageSize::A4));
    assert_eq!(
        app.state.document.hyphenation,
        Mixed::Value(true),
        "the Book template hyphenates"
    );
    assert_eq!(
        app.doc().editor().document().page_setup(),
        libertum_model::PageSetup::a4()
    );
}

#[test]
fn style_picker_and_update_change_the_document() {
    let mut app = three_paragraph_doc();
    app.doc_mut().move_caret(|ed| ed.move_doc_start(false));
    app.refresh_format();
    assert!(!app.state.format.style_differs);
    let _ = app.update(Message::Format(FormatMsg::Style(ParagraphStyle::Heading1)));
    assert_eq!(
        app.state.format.paragraph_style,
        Mixed::Value(ParagraphStyle::Heading1)
    );
    let _ = app.update(Message::Format(FormatMsg::Align(Alignment::Right)));
    assert!(app.state.format.style_differs, "Update is enabled");
    let _ = app.update(Message::Format(FormatMsg::UpdateStyle));
    assert!(!app.state.format.style_differs);
    let doc = app.doc().editor().document();
    let h1 = doc
        .styles
        .get(libertum_model::StyleId::HEADING_1)
        .expect("h1");
    assert_eq!(h1.para.align, Some(Align::End));
}

#[test]
fn heading_4_is_a_style_option_and_reaches_the_document() {
    let mut app = three_paragraph_doc();
    app.doc_mut().move_caret(|ed| ed.move_doc_start(false));
    let _ = app.update(Message::Format(FormatMsg::Style(ParagraphStyle::Heading4)));
    assert_eq!(
        app.state.format.paragraph_style,
        Mixed::Value(ParagraphStyle::Heading4),
        "the Style picker reads Heading 4 back"
    );
    let doc = app.doc().editor().document();
    let caret = app.doc().editor().caret().block;
    let paragraph = doc.paragraph(caret).expect("the caret's paragraph");
    assert_eq!(paragraph.props.style, libertum_model::StyleId::HEADING_4);
    assert_eq!(
        doc.styles.outline_level(libertum_model::StyleId::HEADING_4),
        Some(4),
        "Heading 4 is a fourth-level heading (so the Headers pane lists it)"
    );
}

#[test]
fn superscript_shortcut_and_baseline_popup() {
    let mut app = three_paragraph_doc();
    app.canvas_focused = true;
    // The keyboard subscription maps Cmd/Ctrl+Shift+= to this (see shortcuts.rs tests).
    let _ = app.update(Message::Shortcut(Shortcut::Superscript));
    assert_eq!(
        app.state.format.baseline,
        Mixed::Value(Baseline::Superscript)
    );
    let _ = app.update(Message::Format(FormatMsg::Baseline(Baseline::Default)));
    assert_eq!(app.state.format.baseline, Mixed::Value(Baseline::Default));
}

#[test]
fn the_font_list_comes_from_the_machine() {
    let app = three_paragraph_doc();
    // Every machine that runs the tests has some fonts; the list is sorted.
    let names: Vec<String> = app.state.fonts.iter().map(|f| f.0.to_lowercase()).collect();
    assert!(!names.is_empty());
    assert!(names.windows(2).all(|w| w[0] <= w[1]));
}

#[test]
fn typing_ends_when_another_message_arrives() {
    let mut app = app();
    let _ = app.update(Message::FieldText(Field::FontSize, "20".into()));
    assert!(app.state.editing.is_some());
    let _ = app.update(Message::FormatPane(FormatPane::More));
    assert!(app.state.editing.is_none());
}

#[test]
fn menu_closes_when_an_item_is_chosen() {
    let mut app = app();
    let _ = app.update(Message::ToggleMenu(Menu::Zoom));
    assert_eq!(app.state.open_menu, Some(Menu::Zoom));
    let _ = app.update(Message::ZoomSelected(Zoom::Percent(150)));
    assert_eq!(app.state.open_menu, None);
    assert_eq!(app.state.zoom, Zoom::Percent(150));
}

#[test]
fn exact_zoom_accepts_any_percentage_down_to_one() {
    let mut app = app();
    let _ = app.update(Message::ZoomSet(37));
    assert_eq!(app.state.zoom, Zoom::Percent(37));
    assert_eq!(app.metrics().percent(), 37);

    // The toolbar field applies what is typed, clamped to 1..=800.
    let _ = app.update(Message::ZoomText("1".into()));
    assert_eq!(app.state.zoom, Zoom::Percent(1));
    assert_eq!(app.metrics().percent(), 1);
    let _ = app.update(Message::ZoomText("0".into()));
    assert_eq!(app.state.zoom, Zoom::Percent(1), "never below 1%");
    let _ = app.update(Message::ZoomText("900".into()));
    assert_eq!(app.state.zoom, Zoom::Percent(800), "never above 800%");
    assert_eq!(app.state.zoom_edit.as_deref(), Some("900"));

    // Committing clears the editing text; the value is already applied.
    let _ = app.update(Message::ZoomCommit);
    assert!(app.state.zoom_edit.is_none());
    assert_eq!(app.state.zoom, Zoom::Percent(800));

    // Stepping moves by 1%; menu commands by 10% through the same message.
    let _ = app.update(Message::ZoomSet(50));
    let _ = app.update(Message::ZoomStep(1));
    assert_eq!(app.state.zoom, Zoom::Percent(51));
    let _ = app.update(Message::ZoomStep(-10));
    assert_eq!(app.state.zoom, Zoom::Percent(41));
}

#[test]
fn linking_headers_and_footers_is_a_section_setting() {
    let mut app = app();
    let _ = app.update(Message::Document(DocumentMsg::LinkHeaders(true)));
    let _ = app.update(Message::Document(DocumentMsg::LinkFooters(true)));
    let doc = app.doc.as_ref().expect("doc");
    let section = &doc.editor().document().sections[0];
    assert!(section.link_headers_to_previous);
    assert!(section.link_footers_to_previous);
    assert_eq!(app.state.document.link_headers, Mixed::Value(true));
    assert_eq!(app.state.document.link_footers, Mixed::Value(true));
}

#[test]
fn headers_pane_lists_headings_and_jumps_to_one() {
    let mut app = app();
    let _ = app.update(Message::Format(FormatMsg::Style(ParagraphStyle::Heading1)));
    let headings = app.headings();
    assert!(!headings.is_empty(), "the first paragraph is a heading");
    assert_eq!(headings[0].level, 1);

    let _ = app.update(Message::ToggleInspector(Inspector::Headers));
    assert_eq!(app.state.inspector, Inspector::Headers);
    assert!(!app.headings.is_empty(), "the pane cache is filled");

    let target = headings[0].block;
    let _ = app.update(Message::GoToHeading(target));
    assert_eq!(app.doc().editor().caret().block, target);
}

#[test]
fn only_chapter_headings_and_contents_targets_are_pinned() {
    let mut app = app();
    assert!(
        app.chapter_page_indices().is_empty(),
        "no headings, no pins"
    );
    // Heading 3 is not a chapter level by default and no contents lists it.
    let _ = app.update(Message::Format(FormatMsg::Style(ParagraphStyle::Heading3)));
    assert!(
        app.chapter_page_indices().is_empty(),
        "a small heading is ignored"
    );
    let _ = app.update(Message::Format(FormatMsg::Style(ParagraphStyle::Heading1)));
    assert_eq!(
        app.chapter_page_indices(),
        vec![0],
        "a chapter heading is pinned"
    );
    // Once a contents lists it, it is a target whatever its level.
    let _ = app.update(Message::Format(FormatMsg::Style(ParagraphStyle::Heading3)));
    let _ = app.update(Message::Insert(InsertAction::TableOfContents));
    app.update_pins();
    assert!(app.chapter_pages.is_some(), "the pins were worked out");
}

#[test]
fn a_scroll_does_not_list_the_headings_again_but_an_edit_does() {
    let mut app = app();
    let _ = app.update(Message::Format(FormatMsg::Style(ParagraphStyle::Heading1)));
    let _ = app.update(Message::ToggleInspector(Inspector::Headers));
    app.refresh_view();
    assert!(!app.headings.is_empty(), "listed once the pane is open");
    // Emptied by hand, so a rebuild would show: scrolling and refreshing leaves it alone.
    app.headings.clear();
    app.scroll.1 += 200.0;
    app.refresh_view();
    app.refresh_view();
    assert!(
        app.headings.is_empty(),
        "a scroll does not walk the document again"
    );
    // An edit changes the text, so the list is owed again.
    let _ = app.update(Message::Format(FormatMsg::Style(ParagraphStyle::Body)));
    let _ = app.update(Message::Format(FormatMsg::Style(ParagraphStyle::Heading1)));
    app.refresh_view();
    assert!(!app.headings.is_empty(), "an edit lists the headings again");
}

#[test]
fn inserting_a_table_of_contents_lists_chapter_headings() {
    let mut app = app();
    let _ = app.update(Message::Format(FormatMsg::Style(ParagraphStyle::Heading1)));
    let _ = app.update(Message::Insert(InsertAction::TableOfContents));
    let texts = paragraph_texts(&app);
    assert!(texts.iter().any(|text| text == "Contents"));
    assert!(
        texts
            .iter()
            .any(|text| text.contains("Portion") || !text.is_empty())
    );
}

#[test]
fn notes_pane_edits_every_note() {
    let mut app = app();
    let _ = app.update(Message::Insert(InsertAction::Footnote));
    let _ = app.update(Message::Insert(InsertAction::Footnote));
    let _ = app.update(Message::ToggleInspector(Inspector::Notes));
    assert!(app.state.sidebar_visible);
    let _ = app.update(Message::NotesTab(NotesTab::Footnotes));
    assert_eq!(app.notes.len(), 2);
    let block = app.notes[1].block;
    let _ = app.update(Message::NoteText(block, 1, "Second note".into()));
    assert_eq!(
        app.doc()
            .editor()
            .document()
            .paragraph(block)
            .and_then(|p| p.notes().get(1))
            .map(|n| n.text.as_str()),
        Some("Second note")
    );
}

#[test]
fn inserting_a_footnote_shows_its_number_in_the_document_pane() {
    let mut app = app();
    let _ = app.update(Message::Insert(InsertAction::Footnote));
    assert_eq!(app.doc().editor().footnote(), Some(""));
    assert_eq!(app.state.document.footnote_number, Some(1));
    let _ = app.update(Message::Document(DocumentMsg::FootnoteText(
        "A note".into(),
    )));
    assert_eq!(app.doc().editor().footnote(), Some("A note"));
}

#[test]
fn title_shows_the_file_and_edit_state() {
    let mut app = app();
    assert_eq!(app.title(), "Untitled.odt - Saved");
    app.canvas_focused = true;
    app.doc
        .as_mut()
        .expect("doc")
        .move_caret(|ed| ed.move_doc_start(false));
    let _ = app.update(key_press(
        keyboard::Key::Character("x".into()),
        Some("x"),
        keyboard::Modifiers::NONE,
    ));
    assert_eq!(app.title(), "Untitled.odt - Edited");
    let _ = app.update(Message::Saved {
        path: PathBuf::from("Book.docx"),
        written: Box::new(app.written()),
        result: Ok(None),
    });
    assert_eq!(app.title(), "Book.docx - Saved");
}

#[test]
fn opening_a_docx_replaces_the_open_document() {
    let mut app = app();
    let path = std::env::temp_dir().join(format!("libertum-open-test-{}.docx", std::process::id()));
    let document = libertum_model::Document::from_paragraphs(vec![libertum_model::Paragraph::new(
        libertum_model::BlockId(1),
        "Opened from a file",
    )]);
    let bytes = Docx::new(document).to_bytes().expect("write");
    std::fs::write(&path, bytes).expect("write file");
    let _ = app.open_path(path.clone());
    assert_eq!(
        app.doc
            .as_ref()
            .expect("doc")
            .document()
            .paragraph_at(0)
            .expect("paragraph")
            .text(),
        "Opened from a file"
    );
    assert_eq!(app.file.as_deref(), Some(path.as_path()));
    assert!(!app.dirty);
    assert!(app.title().ends_with("- Saved"), "{}", app.title());
    assert!(app.file_context.is_some(), "the package is kept for saving");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn opening_an_odt_replaces_the_open_document() {
    let mut app = app();
    let path = std::env::temp_dir().join(format!("libertum-open-test-{}.odt", std::process::id()));
    let document = libertum_model::Document::from_paragraphs(vec![libertum_model::Paragraph::new(
        libertum_model::BlockId(1),
        "Opened from an ODT",
    )]);
    let bytes = Odt::new(document).to_bytes().expect("write");
    std::fs::write(&path, bytes).expect("write file");
    let _ = app.open_path(path.clone());
    assert_eq!(
        app.doc
            .as_ref()
            .expect("doc")
            .document()
            .paragraph_at(0)
            .expect("paragraph")
            .text(),
        "Opened from an ODT"
    );
    assert_eq!(app.file.as_deref(), Some(path.as_path()));
    assert!(!app.dirty);
    assert!(app.title().ends_with("- Saved"), "{}", app.title());
    assert!(
        matches!(app.file_context, Some(FileContext::Odt(_))),
        "the ODT package is kept for saving"
    );
    let _ = std::fs::remove_file(&path);
}

#[test]
fn markdown_opens_in_a_pageless_reading_layout() {
    let document = libertum_model::Document::from_paragraphs(vec![libertum_model::Paragraph::new(
        libertum_model::BlockId(1),
        "A Markdown paragraph.",
    )]);
    let (view, _events) = DocView::open_markdown(document);
    assert!(view.pageless);
    assert_eq!(view.geometry.width_pt, 612.0);
    assert_eq!(view.geometry.margins.left, 120.0);
    assert_eq!(view.geometry.margins.top, 0.0);
}

#[test]
fn opening_a_markdown_file_replaces_the_open_document() {
    let mut app = app();
    let path = std::env::temp_dir().join(format!("libertum-open-test-{}.md", std::process::id()));
    std::fs::write(&path, "# Opened heading\n\nBody from Markdown.\n").expect("write file");
    let _ = app.open_path(path.clone());
    let document = app.doc.as_ref().expect("doc").document();
    assert_eq!(
        document.paragraph_at(0).expect("heading").text(),
        "Opened heading"
    );
    assert_eq!(
        document.paragraph_at(0).expect("heading").props.style,
        libertum_model::StyleId::HEADING_1
    );
    assert_eq!(
        document.paragraph_at(1).expect("body").text(),
        "Body from Markdown."
    );
    assert!(matches!(app.file_context, Some(FileContext::Markdown(_))));
    assert!(!app.dirty);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_markdown_file_survives_open_then_save_without_edits() {
    let bytes = b"# Heading\n\nA paragraph with *emphasis*.\n";
    let markdown = Markdown::parse(bytes).expect("parse");
    let saved = markdown.to_bytes().expect("save");
    assert_eq!(saved, bytes);
}

#[test]
fn opening_an_rtf_replaces_the_open_document() {
    let mut app = app();
    let path = std::env::temp_dir().join(format!("libertum-open-test-{}.rtf", std::process::id()));
    let document = libertum_model::Document::from_paragraphs(vec![libertum_model::Paragraph::new(
        libertum_model::BlockId(1),
        "Opened from an RTF",
    )]);
    let bytes = Rtf::new(document).to_bytes().expect("write");
    std::fs::write(&path, bytes).expect("write file");
    let _ = app.open_path(path.clone());
    assert_eq!(
        app.doc
            .as_ref()
            .expect("doc")
            .document()
            .paragraph_at(0)
            .expect("paragraph")
            .text(),
        "Opened from an RTF"
    );
    assert!(matches!(app.file_context, Some(FileContext::Rtf(_))));
    assert!(!app.dirty);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn saving_an_rtf_round_trips_the_open_document() {
    let app = app();
    let doc = app.doc.as_ref().expect("doc").document().clone();
    let bytes = Rtf::new(doc.clone()).to_bytes().expect("write");
    let parsed = Rtf::parse(&bytes).expect("read");
    assert_eq!(
        parsed.document().paragraph_at(0).expect("paragraph").text(),
        doc.paragraph_at(0).expect("paragraph").text()
    );
}

#[test]
fn a_failed_open_shows_an_error_prompt() {
    let mut app = app();
    let path = std::env::temp_dir().join("libertum-not-a-docx.docx");
    std::fs::write(&path, b"not a zip package").expect("write");
    let _ = app.open_path(path.clone());
    assert!(matches!(app.modal, Some(Modal::Error(_))));
    let _ = std::fs::remove_file(&path);
}

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/"
    ))
    .join(name)
}

#[test]
fn opening_a_word_document_with_a_table_of_contents_shows_a_notice_and_rebuilds_it() {
    let mut app = app();
    let _ = app.open_path(fixture("docx/word-toc.docx"));
    assert!(
        matches!(app.modal, Some(Modal::Notice { .. })),
        "a Word table of contents is acknowledged with an OK button"
    );
    // The entries were rebuilt from the headings.
    let texts = paragraph_texts(&app);
    assert_eq!(
        texts.iter().filter(|text| *text == "Chapter One").count(),
        2,
        "the heading and its entry: {texts:?}"
    );
    // OK dismisses it.
    let _ = app.update(Message::ModalChoice(ModalChoice::Cancel));
    assert!(app.modal.is_none(), "modal stayed open: {:?}", app.modal);
}

#[test]
fn a_libreoffice_table_of_contents_gets_the_same_notice() {
    let mut app = app();
    let _ = app.open_path(fixture("odt/toc.odt"));
    assert!(matches!(app.modal, Some(Modal::Notice { .. })));
}

#[test]
fn a_table_of_contents_libertum_saved_reopens_without_a_notice() {
    let mut app = app();
    let _ = app.open_path(fixture("docx/word-toc.docx"));
    let document = app.doc().document().clone();
    let path = std::env::temp_dir().join(format!("libertum-toc-{}.docx", std::process::id()));
    libertum_docx::Docx::new(document)
        .save(&path)
        .expect("save");
    let _ = app.update(Message::ModalChoice(ModalChoice::Cancel));
    let _ = app.open_path(path.clone());
    assert!(app.modal.is_none(), "Libertum's own TOC needs no notice");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_plain_document_opens_without_a_notice() {
    let mut app = app();
    let _ = app.open_path(fixture("docx/rich.docx"));
    assert!(app.modal.is_none());
}

#[test]
fn closing_with_unsaved_changes_prompts_and_can_be_cancelled() {
    let mut app = app();
    app.canvas_focused = true;
    app.doc
        .as_mut()
        .expect("doc")
        .move_caret(|ed| ed.move_doc_start(false));
    let _ = app.update(key_press(
        keyboard::Key::Character("x".into()),
        Some("x"),
        keyboard::Modifiers::NONE,
    ));
    assert!(app.dirty);
    let _ = app.update(Message::CloseRequested);
    assert!(matches!(app.modal, Some(Modal::Unsaved { .. })));
    let _ = app.update(Message::ModalChoice(ModalChoice::Cancel));
    assert!(app.modal.is_none());
    let _ = app.update(Message::CloseRequested);
    let _ = app.update(Message::ModalChoice(ModalChoice::Discard));
    assert!(app.modal.is_none());
}

#[test]
fn the_unsaved_prompt_can_save_and_remembers_to_close() {
    let mut app = app();
    app.file = Some(std::env::temp_dir().join("libertum-prompt-save.docx"));
    app.dirty = true;
    let _ = app.update(Message::CloseRequested);
    let _ = app.update(Message::ModalChoice(ModalChoice::Save));
    assert!(matches!(app.after_save, Some(Pending::Close)));
    assert!(app.modal.is_none());
    // The write runs on a background task, which the test does not drive.
    app.after_save = None;
}

#[test]
fn a_successful_save_clears_the_edited_state() {
    let mut app = app();
    app.dirty = true;
    let path = PathBuf::from("Book.docx");
    let _ = app.update(Message::Saved {
        path: path.clone(),
        written: Box::new(app.written()),
        result: Ok(None),
    });
    assert!(!app.dirty);
    assert_eq!(app.file.as_deref(), Some(path.as_path()));
}

/// Two chapters: "One" talks about a ledger, "Two" about a dragon.
fn two_chapter_document() -> libertum_model::Document {
    use libertum_model::{BlockId, Document, ParaProps, Paragraph, StyleId};
    let heading = |id, text: &str| {
        Paragraph::new(BlockId(id), text).with_props(ParaProps {
            style: StyleId::HEADING_1,
            outline_level: Some(1),
            ..ParaProps::default()
        })
    };
    Document::from_paragraphs(vec![
        heading(1, "One"),
        Paragraph::new(BlockId(2), "Mara hid the ledger under the floorboards."),
        heading(3, "Two"),
        Paragraph::new(BlockId(4), "The dragon circled the harbour twice."),
    ])
}

fn checklist_app() -> App {
    let mut app = app();
    let (doc, _rx) = DocView::open(two_chapter_document());
    app.doc = Some(doc);
    app.state.inspector = Inspector::Notes;
    let _ = app.update(Message::NotesTab(NotesTab::Checklist));
    app
}

fn add_point(app: &mut App, text: &str) -> u64 {
    let _ = app.update(Message::ChecklistDraft(text.into()));
    let _ = app.update(Message::ChecklistAdd);
    assert!(
        matches!(app.modal, Some(Modal::ChecklistScope(_))),
        "Add asks which chapters first"
    );
    let _ = app.update(Message::ChecklistScopeConfirm);
    app.checklist.list.items().last().expect("an item").id
}

fn ranked_ids(app: &App) -> Vec<u64> {
    app.checklist.rows.iter().map(|row| row.id).collect()
}

#[test]
fn the_checklist_ranks_against_the_chapter_the_caret_is_in() {
    let mut app = checklist_app();
    app.dirty = false;
    let ledger = add_point(&mut app, "Mara hides the ledger");
    let dragon = add_point(&mut app, "A dragon attacks the harbour");
    assert!(app.dirty, "a checklist edit is a change to save");
    assert_eq!(app.checklist.draft, "", "the draft clears once added");

    // The caret starts in chapter One: the ledger is covered, the dragon is not.
    assert_eq!(
        app.checklist.chapter.as_ref().map(|c| c.title.as_str()),
        Some("One")
    );
    assert_eq!(ranked_ids(&app), [dragon, ledger], "least covered first");
    let _ = app.update(Message::ChecklistOrder(
        libertum_model::ChecklistOrder::MostRelevant,
    ));
    assert_eq!(ranked_ids(&app), [ledger, dragon]);
    let _ = app.update(Message::ChecklistOrder(
        libertum_model::ChecklistOrder::LeastCovered,
    ));

    // Moving into chapter Two flips it, at once.
    app.doc
        .as_mut()
        .expect("doc")
        .move_caret(|ed| ed.move_doc_end(false));
    app.refresh_view();
    assert_eq!(
        app.checklist.chapter.as_ref().map(|c| c.title.as_str()),
        Some("Two")
    );
    assert_eq!(ranked_ids(&app), [ledger, dragon]);
}

#[test]
fn points_are_placed_on_the_timeline_crossed_off_and_undone() {
    use libertum_model::{ChecklistOrder, TimelineSpot};
    let mut app = checklist_app();
    let first = add_point(&mut app, "Mara finds the ledger");
    let second = add_point(&mut app, "The harbour burns");
    let third = add_point(&mut app, "Mara leaves town");

    // Nothing is on the timeline until the writer says so.
    assert_eq!(app.checklist.list.timeline().count(), 0);
    let _ = app.update(Message::ChecklistOrder(ChecklistOrder::Timeline));

    // Adding from the Timeline view offers to put the point on it, with a time, a chapter and
    // a spot, and "after" an existing point.
    let _ = app.update(Message::ChecklistDraft("The storm".into()));
    let _ = app.update(Message::ChecklistAdd);
    let Some(Modal::ChecklistScope(draft)) = &app.modal else {
        panic!("a scope pop-up");
    };
    assert!(draft.placement.on, "on by default from the Timeline view");
    let _ = app.update(Message::ChecklistPlaceTime("Day 3, evening".into()));
    let _ = app.update(Message::ChecklistPlaceChapter(Some(1)));
    let _ = app.update(Message::ChecklistScopeConfirm);
    let storm = app.checklist.list.items().last().expect("item").id;
    let item = app.checklist.list.get(storm).expect("storm");
    assert_eq!(item.time, "Day 3, evening");
    assert_eq!(item.chapter.as_ref().map(|c| c.title.as_str()), Some("Two"));

    // Place the others: second after the storm, first before everything.
    for (id, spot) in [
        (second, TimelineSpot::After(storm)),
        (third, TimelineSpot::End),
        (first, TimelineSpot::Start),
    ] {
        app.checklist.list.place(id, spot);
    }
    let order = |app: &App| -> Vec<u64> { app.checklist.list.timeline().map(|i| i.id).collect() };
    assert_eq!(order(&app), [first, storm, second, third]);

    // Crossing off on the timeline is done in every chapter, and undoes with a click.
    app.dirty = false;
    let ticked_in =
        |app: &App, id: u64| -> usize { app.checklist.list.get(id).expect("item").done_in.len() };
    let _ = app.update(Message::ChecklistHappened(first, true));
    assert!(app.dirty, "it is saved with the document");
    assert_eq!(ticked_in(&app, first), 2, "ticked in both chapters");
    assert_eq!(
        app.checklist.list.next_on_timeline(&app.checklist.chapters),
        Some(storm)
    );
    let _ = app.update(Message::ChecklistHappened(first, false));
    assert_eq!(ticked_in(&app, first), 0);
    assert_eq!(
        app.checklist.list.next_on_timeline(&app.checklist.chapters),
        Some(first)
    );

    // Ticked in one chapter only: it stays on the timeline. Ticked in the other too: it is
    // crossed out by itself.
    let _ = app.update(Message::ChecklistDone(first, true));
    assert_eq!(ticked_in(&app, first), 1);
    assert_eq!(
        app.checklist.list.next_on_timeline(&app.checklist.chapters),
        Some(first)
    );
    app.doc
        .as_mut()
        .expect("doc")
        .move_caret(|ed| ed.move_doc_end(false));
    app.refresh_view();
    let _ = app.update(Message::ChecklistDone(first, true));
    assert_eq!(
        app.checklist.list.next_on_timeline(&app.checklist.chapters),
        Some(storm)
    );
    // Unticking it in a chapter opens it again.
    let _ = app.update(Message::ChecklistDone(first, false));
    assert_eq!(
        app.checklist.list.next_on_timeline(&app.checklist.chapters),
        Some(first)
    );

    // A point can be taken off the timeline again from its pop-up.
    let _ = app.update(Message::ChecklistEditOpen(third));
    let _ = app.update(Message::ChecklistPlaceOn(false));
    let _ = app.update(Message::ChecklistEditSave);
    assert_eq!(order(&app), [first, storm, second]);
    assert_eq!(
        app.checklist
            .list
            .unplaced()
            .map(|i| i.id)
            .collect::<Vec<_>>(),
        [third]
    );
}

#[test]
fn dragging_the_sidebar_edge_resizes_it_within_the_limits_and_saves_on_release() {
    let mut app = checklist_app();
    app.window_width = 1400.0;
    let before = app.state.sidebar_width;

    // A move with the edge not held changes nothing.
    let _ = app.update(Message::SidebarDrag(900.0));
    assert_eq!(app.state.sidebar_width, before);

    let _ = app.update(Message::SidebarDragStart);
    assert!(app.state.sidebar_dragging);
    let _ = app.update(Message::SidebarDrag(1000.0));
    assert_eq!(
        app.state.sidebar_width, 400.0,
        "window width less the pointer's x"
    );
    let _ = app.update(Message::SidebarDrag(1390.0));
    assert_eq!(
        app.state.sidebar_width,
        crate::settings::SIDEBAR_MIN_WIDTH,
        "never narrower"
    );
    let _ = app.update(Message::SidebarDrag(0.0));
    assert_eq!(
        app.state.sidebar_width,
        crate::settings::SIDEBAR_MAX_WIDTH,
        "never wider than the maximum"
    );
    let _ = app.update(Message::SidebarDrag(900.0));
    let _ = app.update(Message::SidebarDragEnd);
    assert!(!app.state.sidebar_dragging);
    assert_eq!(app.state.sidebar_width, 500.0);
    assert_eq!(app.settings.sidebar_width, 500.0, "kept for next time");
}

#[test]
fn a_qr_code_is_inserted_from_its_pop_up_centred_and_edited_again_from_the_inspector() {
    let mut app = checklist_app();
    app.dirty = false;

    // Nothing is offered until there is text, and too much text says so.
    let _ = app.update(Message::OpenQr);
    let Some(Modal::QrEdit(draft)) = &app.modal else {
        panic!("the QR pop-up opens");
    };
    assert!(!draft.can_save());
    // More than a code holds is cut at the limit, and the pop-up says so.
    let _ = app.update(Message::QrText(
        "\u{e9}".repeat(super::qr_popup::DOCUMENT_MAX_BYTES),
    ));
    let Some(Modal::QrEdit(draft)) = &app.modal else {
        panic!()
    };
    assert!(
        draft.text.len() <= super::qr_popup::DOCUMENT_MAX_BYTES,
        "{}",
        draft.text.len()
    );
    assert!(
        draft.text.len() >= super::qr_popup::DOCUMENT_MAX_BYTES - 1,
        "cut at a character"
    );
    assert!(draft.capped && draft.can_save());
    let _ = app.view();
    // Past what the AO3 services take, the pop-up warns but the code is still allowed.
    let _ = app.update(Message::QrText(
        "a".repeat(libertum_qr::SERVICE_MAX_BYTES + 1),
    ));
    let Some(Modal::QrEdit(draft)) = &app.modal else {
        panic!()
    };
    assert!(!draft.capped && draft.can_save());
    let _ = app.view();

    let _ = app.update(Message::QrText("https://github.com/wyn-cmd/".into()));
    let Some(Modal::QrEdit(draft)) = &app.modal else {
        panic!()
    };
    assert!(draft.can_save());
    let _ = app.update(Message::QrSave);
    assert!(app.modal.is_none(), "the pop-up closes");
    assert!(app.dirty, "the document changed");

    let doc = app.doc.as_ref().expect("doc").document();
    let (block, index, image) = doc
        .paragraphs()
        .find_map(|p| {
            p.images()
                .iter()
                .position(|i| i.qr_text().is_some())
                .map(|index| (p.id, index, p.images()[index].clone()))
        })
        .expect("a QR code is in the document");
    assert_eq!(image.qr_text(), Some("https://github.com/wyn-cmd/"));
    assert_eq!(image.media.format(), libertum_model::ImageFormat::Png);
    assert_eq!(image.width_pt, image.height_pt);
    assert!(image.width_pt <= 144.0 + 0.01);
    let p = doc.paragraph(block).expect("p");
    assert_eq!(
        doc.styles.resolve_props(&p.props).align,
        libertum_model::Align::Centre
    );

    // With the caret on its line the inspector lists it as a code, and Edit opens the pop-up on
    // its text.
    app.doc
        .as_mut()
        .expect("doc")
        .move_caret(|ed| ed.move_doc_start(false));
    app.refresh_format();
    assert!(app.state.images.iter().any(|entry| entry.qr));
    let _ = app.update(Message::OpenQrEdit(block, index));
    let Some(Modal::QrEdit(draft)) = &app.modal else {
        panic!("the pop-up opens on the code");
    };
    assert_eq!(draft.text, "https://github.com/wyn-cmd/");
    assert_eq!(draft.target, Some((block, index)));
    let _ = app.update(Message::QrText("Hello".into()));
    let _ = app.update(Message::QrSave);
    let doc = app.doc.as_ref().expect("doc").document();
    let paragraph = doc.paragraph(block).expect("p");
    assert_eq!(paragraph.images().len(), 1, "edited in place, not added");
    assert_eq!(paragraph.images()[0].qr_text(), Some("Hello"));
    assert_ne!(
        paragraph.images()[0].media.hash(),
        image.media.hash(),
        "a new picture"
    );
}

fn open_scope_popup(app: &mut App, text: &str) {
    let _ = app.update(Message::ChecklistDraft(text.into()));
    let _ = app.update(Message::ChecklistAdd);
    assert!(matches!(app.modal, Some(Modal::ChecklistScope(_))));
}

fn move_to_second_chapter(app: &mut App) {
    app.doc
        .as_mut()
        .expect("doc")
        .move_caret(|ed| ed.move_doc_end(false));
    app.refresh_view();
}

#[test]
fn add_opens_a_popup_and_cancelling_keeps_the_typed_point() {
    let mut app = checklist_app();
    open_scope_popup(&mut app, "A dragon attacks");
    assert!(
        app.checklist.list.is_empty(),
        "nothing is added until it is confirmed"
    );
    let _ = app.update(Message::ChecklistScopeCancel);
    assert!(app.modal.is_none());
    assert_eq!(app.checklist.draft, "A dragon attacks");
    assert!(app.checklist.list.is_empty());

    // A blank box opens nothing.
    let _ = app.update(Message::ChecklistDraft("   ".into()));
    let _ = app.update(Message::ChecklistAdd);
    assert!(app.modal.is_none());
}

#[test]
fn this_chapter_makes_a_point_that_appears_nowhere_else() {
    let mut app = checklist_app();
    open_scope_popup(&mut app, "Mara hides the ledger");
    let _ = app.update(Message::ChecklistScopeKind(
        checklist_popups::ScopeKind::ThisChapter,
    ));
    let _ = app.update(Message::ChecklistScopeConfirm);
    assert!(app.modal.is_none());
    assert_eq!(app.checklist.draft, "", "the box clears once added");
    assert_eq!(app.checklist.rows.len(), 1, "it shows in chapter One");

    move_to_second_chapter(&mut app);
    assert!(
        app.checklist.rows.is_empty(),
        "and is gone from chapter Two"
    );
}

#[test]
fn story_points_show_in_every_chapter() {
    let mut app = checklist_app();
    open_scope_popup(&mut app, "Mara hides the ledger");
    // Story is what the pop-up starts on.
    let _ = app.update(Message::ChecklistScopeConfirm);
    assert_eq!(app.checklist.rows.len(), 1);
    move_to_second_chapter(&mut app);
    assert_eq!(app.checklist.rows.len(), 1);
}

#[test]
fn chapters_lets_the_writer_pick_and_carry_a_point_onward() {
    let mut app = checklist_app();
    open_scope_popup(&mut app, "Mara hides the ledger");
    let _ = app.update(Message::ChecklistScopeKind(
        checklist_popups::ScopeKind::Chapters,
    ));
    // The chapter being written starts ticked; untick it and nothing can be added.
    let _ = app.update(Message::ChecklistScopeToggle(0));
    let _ = app.update(Message::ChecklistScopeConfirm);
    assert!(
        matches!(app.modal, Some(Modal::ChecklistScope(_))),
        "no chapter ticked, so the pop-up stays"
    );
    assert!(app.checklist.list.is_empty());

    // Chapter Two alone.
    let _ = app.update(Message::ChecklistScopeToggle(1));
    let _ = app.update(Message::ChecklistScopeConfirm);
    assert!(app.modal.is_none());
    assert!(app.checklist.rows.is_empty(), "not for chapter One");
    move_to_second_chapter(&mut app);
    assert_eq!(app.checklist.rows.len(), 1, "but for chapter Two");

    // Chapter One and everything after it.
    open_scope_popup(&mut app, "A dragon attacks");
    let _ = app.update(Message::ChecklistScopeKind(
        checklist_popups::ScopeKind::Chapters,
    ));
    let _ = app.update(Message::ChecklistScopeToggle(1));
    let _ = app.update(Message::ChecklistScopeToggle(0));
    let _ = app.update(Message::ChecklistScopeOnward(true));
    let _ = app.update(Message::ChecklistScopeConfirm);
    let onward = app.checklist.list.items().last().expect("item").clone();
    assert!(onward.applies_to(&libertum_model::ChapterRef::new(0, "One")));
    assert!(onward.applies_to(&libertum_model::ChapterRef::new(1, "Two")));
    assert!(onward.applies_to(&libertum_model::ChapterRef::new(7, "Eight")));
}

#[test]
fn a_ticked_point_moves_to_the_bottom_and_comes_back_when_unticked() {
    let mut app = checklist_app();
    let ledger = add_point(&mut app, "Mara hides the ledger");
    let dragon = add_point(&mut app, "A dragon attacks the harbour");
    let harbour = add_point(&mut app, "The harbour master hides something");
    assert_eq!(ranked_ids(&app)[0], dragon, "least covered leads");
    let order = ranked_ids(&app);

    // Ticking the first one sends it to the bottom; the others keep their order.
    let _ = app.update(Message::ChecklistDone(order[0], true));
    let mut expected = vec![order[1], order[2], order[0]];
    assert_eq!(ranked_ids(&app), expected);
    // Ticking the next goes below the open ones but above the one ticked earlier? No: ticked
    // points keep their ranking among themselves, below every open one.
    let _ = app.update(Message::ChecklistDone(order[1], true));
    expected = vec![order[2], order[0], order[1]];
    assert_eq!(ranked_ids(&app), expected);
    assert!(app.checklist.rows[..1].iter().all(|r| !r.done));
    assert!(app.checklist.rows[1..].iter().all(|r| r.done));

    // Unticking brings it back up.
    let _ = app.update(Message::ChecklistDone(order[0], false));
    assert!(!app.checklist.rows[0].done && !app.checklist.rows[1].done);
    assert!(app.checklist.rows[2].done);
    let _ = (ledger, harbour);
}

#[test]
fn scrolling_and_clicking_inside_the_chapter_cost_the_checklist_nothing() {
    let mut app = checklist_app();
    add_point(&mut app, "A dragon attacks the harbour");
    // A marker: a real rescore would stamp the time.
    app.checklist.last_profile = None;
    for _ in 0..3 {
        app.doc
            .as_mut()
            .expect("doc")
            .move_caret(|ed| ed.move_doc_start(false));
        app.refresh_view();
    }
    assert!(
        app.checklist.last_profile.is_none(),
        "nothing changed, so nothing was looked at"
    );
    // Another chapter is a real change.
    move_to_second_chapter(&mut app);
    assert!(app.checklist.last_profile.is_some());
}

#[test]
fn a_hidden_sidebar_does_no_checklist_work_and_catches_up_when_shown() {
    let mut app = checklist_app();
    let dragon = add_point(&mut app, "A dragon attacks the harbour");
    move_to_second_chapter(&mut app);
    app.state.sidebar_visible = false;
    app.checklist.last_profile = None;
    app.doc
        .as_mut()
        .expect("doc")
        .edit(|ed| ed.insert_text(" dragon dragon"))
        .expect("typed");
    app.refresh_view();
    assert!(app.checklist.last_profile.is_none(), "hidden: no scoring");
    assert!(!app.checklist.waiting, "and no timer");

    app.state.sidebar_visible = true;
    app.toggle_sidebar();
    app.toggle_sidebar();
    assert!(app.state.sidebar_visible);
    assert!(
        app.checklist
            .rows
            .iter()
            .find(|r| r.id == dragon)
            .expect("row")
            .score
            .mentions
            >= 2,
        "showing the sidebar again scores the chapter as it is now"
    );
}

#[test]
fn editing_a_point_happens_in_a_popup_and_only_saves_on_save() {
    let mut app = checklist_app();
    let id = add_point(&mut app, "Mara hides the ledger");
    // The right-click menu closes when Edit is chosen, and the pop-up opens on the point.
    iced_winit::pointer::set_position(900.0, 200.0);
    let _ = app.update(Message::ChecklistContext(id));
    assert!(app.context_menu.is_some());
    let _ = app.update(Message::ChecklistEditOpen(id));
    assert!(app.context_menu.is_none());
    let Some(Modal::ChecklistEdit(draft)) = &app.modal else {
        panic!("the edit pop-up opens");
    };
    assert_eq!(
        (draft.id, draft.text.as_str()),
        (id, "Mara hides the ledger")
    );

    // Typing changes the draft, not the point.
    let _ = app.update(Message::ChecklistEditText("A dragon attacks".into()));
    let _ = app.update(Message::ChecklistEditAliases("wyrm, flame".into()));
    assert_eq!(
        app.checklist.list.get(id).expect("item").text,
        "Mara hides the ledger"
    );
    let _ = app.update(Message::ChecklistEditCancel);
    assert!(app.modal.is_none());
    assert_eq!(
        app.checklist.list.get(id).expect("item").text,
        "Mara hides the ledger"
    );

    // Blank text cannot be saved.
    let _ = app.update(Message::ChecklistEditOpen(id));
    let _ = app.update(Message::ChecklistEditText("   ".into()));
    let _ = app.update(Message::ChecklistEditSave);
    assert!(
        matches!(app.modal, Some(Modal::ChecklistEdit(_))),
        "stays open"
    );
    assert_eq!(
        app.checklist.list.get(id).expect("item").text,
        "Mara hides the ledger"
    );

    // Save applies both fields, marks the document changed and re-ranks.
    app.dirty = false;
    let _ = app.update(Message::ChecklistEditText(
        "  A dragon attacks the harbour ".into(),
    ));
    let _ = app.update(Message::ChecklistEditAliases("wyrm, flame".into()));
    let _ = app.update(Message::ChecklistEditSave);
    assert!(app.modal.is_none());
    let item = app.checklist.list.get(id).expect("item");
    assert_eq!(item.text, "A dragon attacks the harbour");
    assert_eq!(item.aliases, "wyrm, flame");
    assert!(app.dirty);
    // Chapter One has no dragon, so the rewritten point is now uncovered.
    assert_eq!(
        app.checklist.rows[0].score.coverage.map(|c| c < 0.01),
        Some(true)
    );
}

#[test]
fn right_clicking_a_point_offers_delete_where_the_pointer_is() {
    let mut app = checklist_app();
    let keep = add_point(&mut app, "Mara hides the ledger");
    let drop = add_point(&mut app, "A dragon attacks the harbour");

    iced_winit::pointer::set_position(1100.0, 300.0);
    let _ = app.update(Message::ChecklistContext(drop));
    let menu = app.context_menu.as_ref().expect("a menu opens");
    assert_eq!(
        menu.target,
        toolbar::ContextMenuTarget::ChecklistPoint { id: drop }
    );
    assert_eq!(menu.y, 300.0);
    assert!(
        menu.x + toolbar::CONTEXT_COMPACT_WIDTH <= app.window_width,
        "a click at the right edge keeps the menu inside the window"
    );

    // Choosing Delete removes that point only, and the menu goes.
    let _ = app.update(Message::ChecklistRemove(drop));
    assert!(app.context_menu.is_none());
    assert!(app.checklist.list.get(drop).is_none());
    assert!(app.checklist.list.get(keep).is_some());
    assert_eq!(ranked_ids(&app), [keep]);
    assert!(app.dirty, "deleting is a change to save");
}

#[test]
fn a_tick_belongs_to_one_chapter() {
    let mut app = checklist_app();
    let _ledger = add_point(&mut app, "Mara hides the ledger");
    let dragon = add_point(&mut app, "A dragon attacks the harbour");

    let _ = app.update(Message::ChecklistDone(dragon, true));
    assert!(
        app.checklist
            .rows
            .iter()
            .find(|r| r.id == dragon)
            .expect("row")
            .done
    );
    app.doc
        .as_mut()
        .expect("doc")
        .move_caret(|ed| ed.move_doc_end(false));
    app.refresh_view();
    assert!(
        !app.checklist
            .rows
            .iter()
            .find(|r| r.id == dragon)
            .expect("row")
            .done,
        "ticked in One, still open in Two"
    );
}

#[test]
fn typing_rescores_the_chapter_once_it_goes_quiet() {
    let mut app = checklist_app();
    let dragon = add_point(&mut app, "A dragon attacks the harbour");
    let before = app.checklist.rows[0].score.mentions;
    assert_eq!(before, 0);
    // Type at the end of the text, not in a heading: renaming a chapter rescores at once.
    app.doc
        .as_mut()
        .expect("doc")
        .move_caret(|ed| ed.move_doc_end(false));
    app.refresh_view();
    let before = app.checklist.rows[0].score.mentions;
    // Another edit lands straight after a rescore: the last scores stay up and a rescore waits.
    app.doc
        .as_mut()
        .expect("doc")
        .edit(|ed| ed.insert_text(" A dragon!"))
        .expect("typed");
    app.refresh_view();
    assert!(
        app.checklist.waiting,
        "rescore waits for the typing to pause"
    );
    assert_eq!(app.checklist.rows[0].score.mentions, before);
    app.checklist.last_profile = Some(Instant::now() - CHECKLIST_QUIET * 2);
    let _ = app.update(Message::ChecklistTick);
    assert!(!app.checklist.waiting);
    assert!(
        app.checklist
            .rows
            .iter()
            .find(|r| r.id == dragon)
            .expect("row")
            .score
            .mentions
            > 0
    );
}

#[test]
fn the_checklist_is_kept_inside_a_native_file_and_beside_the_others() {
    let dir = synced_folder("checklist");
    let mut list = libertum_model::Checklist::default();
    list.add("Mara hides the ledger").expect("item");

    // Native: inside the file itself.
    let native = dir.join("story.lbtd");
    let mut context = FileContext::new(Format::Native, two_chapter_document());
    context.set_checklist(list.clone());
    context.save(&native).expect("save");
    let (reopened, _, _) = FileContext::open(&native).expect("open");
    assert_eq!(reopened.checklist(&native), list);
    assert!(
        libertum_library::load_sidecar(&native, CHECKLIST_SIDECAR).is_none(),
        "nothing beside a native file"
    );

    // Anything else: a sidecar in the history folder, removed again when the list empties.
    let docx = dir.join("story.docx");
    FileContext::new(Format::Docx, two_chapter_document())
        .save(&docx)
        .expect("save");
    assert!(read_checklist_sidecar(&docx).is_empty());
    write_checklist_sidecar(&docx, &list);
    let (reopened, _, _) = FileContext::open(&docx).expect("open");
    assert_eq!(reopened.checklist(&docx), list);
    write_checklist_sidecar(&docx, &libertum_model::Checklist::default());
    assert!(libertum_library::load_sidecar(&docx, CHECKLIST_SIDECAR).is_none());
    // A damaged sidecar costs the list, never the document.
    libertum_library::save_sidecar(&docx, CHECKLIST_SIDECAR, Some(b"{broken")).expect("write");
    assert!(read_checklist_sidecar(&docx).is_empty());
}

#[test]
fn opening_a_document_brings_its_checklist_and_closing_it_clears_it() {
    let dir = synced_folder("checklist-open");
    let path = dir.join("story.lbtd");
    let mut list = libertum_model::Checklist::default();
    list.add("Mara hides the ledger").expect("item");
    let mut context = FileContext::new(Format::Native, two_chapter_document());
    context.set_checklist(list.clone());
    context.save(&path).expect("save");

    let mut app = app();
    let _ = app.open_path(path);
    assert_eq!(app.checklist.list, list);
    assert_eq!(app.checklist.rows.len(), 1);
    app.go_home();
    assert!(app.checklist.list.is_empty());
}

fn add_character(app: &mut App, name: &str, linked: &[u64]) {
    let _ = app.update(Message::CharacterAdd);
    assert!(matches!(app.modal, Some(Modal::CharacterEdit(_))));
    let _ = app.update(Message::CharacterName(name.into()));
    let _ = app.update(Message::CharacterAge("29".into()));
    let _ = app.update(Message::CharacterDetails("A smuggler".into()));
    for point in linked {
        let _ = app.update(Message::CharacterPoint(*point));
    }
    let _ = app.update(Message::CharacterSave);
}

#[test]
fn a_character_is_added_edited_linked_and_removed_through_the_pop_up() {
    let mut app = checklist_app();
    let dragon = add_point(&mut app, "A dragon attacks the harbour");
    app.dirty = false;
    let mentions = |app: &App| {
        app.checklist
            .rows
            .iter()
            .find(|row| row.id == dragon)
            .expect("the point")
            .score
            .mentions
    };
    assert_eq!(mentions(&app), 0, "chapter One never mentions the dragon");

    add_character(&mut app, "Mara Voss (Tides)", &[dragon]);
    assert!(app.modal.is_none(), "a saved character closes the pop-up");
    assert!(app.dirty, "a character is a change to save");
    let mara = app.characters.list.items()[0].clone();
    assert_eq!(
        (mara.age.as_str(), mara.details.as_str()),
        ("29", "A smuggler")
    );
    assert_eq!(mara.plot_points, vec![dragon]);
    assert!(
        mentions(&app) > 0,
        "her name is now a keyword of the point, and chapter One names her"
    );
    assert_eq!(
        app.checklist.list.get(dragon).expect("point").aliases,
        "",
        "the writer's own point is not rewritten"
    );

    // The same name again is refused and the pop-up stays open with what was typed.
    add_character(&mut app, "mara  voss (tides)", &[]);
    assert!(matches!(app.modal, Some(Modal::CharacterEdit(_))));
    assert_eq!(app.characters.list.len(), 1);
    let _ = app.update(Message::CharacterCancel);
    assert!(app.modal.is_none());

    // Editing keeps the id and can unlink the point.
    let _ = app.update(Message::CharacterEditOpen(mara.id));
    let _ = app.update(Message::CharacterPoint(dragon));
    let _ = app.update(Message::CharacterAge("30".into()));
    let _ = app.update(Message::CharacterSave);
    let edited = app.characters.list.get(mara.id).expect("still there");
    assert_eq!(edited.age, "30");
    assert!(edited.plot_points.is_empty());
    assert_eq!(mentions(&app), 0, "unlinking takes the keyword away");

    // The plot points start closed and open on request.
    assert!(!app.characters.expanded.contains(&mara.id));
    let _ = app.update(Message::CharacterToggle(mara.id));
    assert!(app.characters.expanded.contains(&mara.id));
    let _ = app.update(Message::CharacterToggle(mara.id));
    assert!(!app.characters.expanded.contains(&mara.id));

    // Deleting a point forgets the links to it; deleting a character removes them.
    let _ = app.update(Message::CharacterEditOpen(mara.id));
    let _ = app.update(Message::CharacterPoint(dragon));
    let _ = app.update(Message::CharacterSave);
    let _ = app.update(Message::ChecklistRemove(dragon));
    assert!(app.characters.list.items()[0].plot_points.is_empty());
    let _ = app.update(Message::CharacterRemove(mara.id));
    assert!(app.characters.list.items().is_empty());
}

#[test]
fn the_characters_search_finds_a_name_and_the_tab_sits_between_story_and_footnotes() {
    let mut app = checklist_app();
    add_character(&mut app, "Mara Voss", &[]);
    add_character(&mut app, "Jo Ellery", &[]);
    let _ = app.update(Message::CharactersSearch("ELLERY".into()));
    let found = app.characters.list.search(&app.characters.search);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].name, "Jo Ellery");
    let _ = app.update(Message::NotesTab(NotesTab::Characters));
    assert_eq!(app.checklist.tab, NotesTab::Characters);
    // The order of the selector is the order of the tabs.
    let order = [
        NotesTab::Checklist,
        NotesTab::Characters,
        NotesTab::Footnotes,
    ];
    assert!(order.windows(2).all(|pair| pair[0] != pair[1]));
    assert_eq!(
        inspector::notes::TAB_ORDER,
        [
            NotesTab::Checklist,
            NotesTab::Characters,
            NotesTab::Footnotes,
            NotesTab::Endnotes
        ]
    );
}

#[test]
fn characters_are_kept_inside_a_native_file_and_beside_the_others() {
    let dir = synced_folder("characters");
    let mut cast = libertum_model::Characters::default();
    cast.set_fandoms(["Tides".to_owned()]);
    cast.add("Mara Voss (Tides)", "29", "Smuggler", vec![])
        .expect("character");

    let native = dir.join("story.lbtd");
    let mut context = FileContext::new(Format::Native, two_chapter_document());
    context.set_characters(cast.clone());
    context.save(&native).expect("save");
    let (reopened, _, _) = FileContext::open(&native).expect("open");
    assert_eq!(reopened.characters(&native), cast);
    assert!(libertum_library::load_sidecar(&native, CHARACTERS_SIDECAR).is_none());

    let docx = dir.join("story.docx");
    FileContext::new(Format::Docx, two_chapter_document())
        .save(&docx)
        .expect("save");
    assert!(read_characters_sidecar(&docx).is_empty());
    write_characters_sidecar(&docx, &cast);
    let (reopened, _, _) = FileContext::open(&docx).expect("open");
    assert_eq!(reopened.characters(&docx), cast);
    write_characters_sidecar(&docx, &libertum_model::Characters::default());
    assert!(libertum_library::load_sidecar(&docx, CHARACTERS_SIDECAR).is_none());
    libertum_library::save_sidecar(&docx, CHARACTERS_SIDECAR, Some(b"{broken")).expect("write");
    assert!(read_characters_sidecar(&docx).is_empty());
}

fn mp3_bytes() -> Vec<u8> {
    let mut bytes = b"ID3\x04\0\0\0\0\0\0".to_vec();
    bytes.extend_from_slice(&[9; 300]);
    bytes
}

/// A mono 16-bit WAV that really decodes, `seconds` long.
fn wav_bytes(seconds: u32) -> Vec<u8> {
    let (rate, frames) = (8000u32, 8000 * seconds);
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&(36 + frames * 2).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&[1, 0, 1, 0]);
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&[2, 0, 16, 0]);
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(frames * 2).to_le_bytes());
    out.extend(std::iter::repeat_n(0u8, (frames * 2) as usize));
    out
}

/// Opens Insert > Music and fills it in.
fn music_popup(app: &mut App, title: &str, url: &str) {
    let _ = app.update(Message::MusicAdd);
    let _ = app.update(Message::MusicTitle(title.into()));
    let _ = app.update(Message::MusicUrl(url.into()));
}

fn players_in(app: &App) -> Vec<libertum_model::InlineImage> {
    app.doc
        .as_ref()
        .expect("a document")
        .document()
        .paragraphs()
        .flat_map(|p| p.images().to_vec())
        .filter(|image| {
            image
                .link()
                .is_some_and(|link| link.kind == libertum_model::MediaKind::Audio)
        })
        .collect()
}

#[test]
fn insert_music_needs_a_title_and_an_https_link_and_puts_a_player_on_its_own_line() {
    let mut app = checklist_app();
    let _ = app.update(Message::MusicAdd);
    let _ = app.update(Message::MusicSave);
    assert!(
        matches!(app.modal, Some(Modal::MusicEdit(_))),
        "nothing typed yet"
    );
    let _ = app.update(Message::MusicTitle("Theme".into()));
    let _ = app.update(Message::MusicUrl("http://a.example/t.mp3".into()));
    let _ = app.update(Message::MusicSave);
    assert!(
        matches!(app.modal, Some(Modal::MusicEdit(_))),
        "http is refused"
    );
    assert!(players_in(&app).is_empty());

    let paragraphs_before = app.doc.as_ref().unwrap().document().paragraph_count();
    let _ = app.update(Message::MusicUrl("https://a.example/t.mp3".into()));
    let _ = app.update(Message::MusicSave);
    assert!(app.modal.is_none());
    assert!(app.dirty);
    let players = players_in(&app);
    assert_eq!(players.len(), 1);
    assert_eq!(players[0].alt, "Theme");
    assert!(
        (players[0].width_pt / players[0].height_pt - crate::docview::PLAYER_ASPECT).abs() < 0.01
    );
    assert!(players[0].width_pt > 100.0, "it spans the line");
    // Its own paragraph, with no text, and the track is remembered by its link.
    let doc = app.doc.as_ref().unwrap().document();
    assert!(doc.paragraph_count() > paragraphs_before);
    assert!(
        doc.paragraphs()
            .any(|p| p.text().is_empty() && p.images().len() == 1)
    );
    assert_eq!(
        app.music
            .list
            .by_url("https://a.example/t.mp3")
            .map(|t| t.title.as_str()),
        Some("Theme")
    );
    assert_eq!(app.player_urls().len(), 1);
}

#[test]
fn a_copy_needs_permission_and_a_link_and_is_stored_with_the_track() {
    let mut app = checklist_app();
    music_popup(&mut app, "Theme", "https://a.example/t.mp3");
    let can_fetch = |app: &App| match &app.modal {
        Some(Modal::MusicEdit(draft)) => draft.can_fetch(),
        _ => false,
    };
    assert!(!can_fetch(&app), "permission not ticked");
    let _ = app.update(Message::MusicPermission);
    assert!(can_fetch(&app));
    let _ = app.update(Message::MusicUrl("http://a.example/t.mp3".into()));
    assert!(!can_fetch(&app), "not https");
    let _ = app.update(Message::MusicUrl("https://a.example/t.mp3".into()));

    if let Some(Modal::MusicEdit(draft)) = &mut app.modal {
        draft.state = music_popups::CopyState::Fetching;
    }
    let copy = libertum_model::AudioCopy::new(mp3_bytes()).expect("audio");
    let _ = app.update(Message::MusicFetched(
        "https://a.example/t.mp3".into(),
        Ok(copy),
    ));
    let _ = app.update(Message::MusicSave);
    assert!(app.modal.is_none());
    let track = app
        .music
        .list
        .by_url("https://a.example/t.mp3")
        .expect("track");
    assert!(track.copy.is_some());
}

#[test]
fn a_copy_of_another_link_or_a_failed_fetch_keeps_nothing() {
    let mut app = checklist_app();
    music_popup(&mut app, "Theme", "https://a.example/t.mp3");
    if let Some(Modal::MusicEdit(draft)) = &mut app.modal {
        draft.state = music_popups::CopyState::Fetching;
    }
    let copy = libertum_model::AudioCopy::new(mp3_bytes()).expect("audio");
    let _ = app.update(Message::MusicFetched(
        "https://elsewhere.example/x.mp3".into(),
        Ok(copy),
    ));
    let Some(Modal::MusicEdit(draft)) = &app.modal else {
        panic!("pop-up closed")
    };
    assert!(draft.copy.is_none());

    let _ = app.update(Message::MusicFetched(
        "https://a.example/t.mp3".into(),
        Err(crate::wiki_fetch::AudioFetchError::NotAudio),
    ));
    let Some(Modal::MusicEdit(draft)) = &app.modal else {
        panic!("pop-up closed")
    };
    assert!(draft.copy.is_none());
    assert!(
        matches!(&draft.state, music_popups::CopyState::Failed(why) if why.contains("not an audio file"))
    );

    // Changing the link after a copy was made drops that copy.
    let copy = libertum_model::AudioCopy::new(mp3_bytes()).expect("audio");
    if let Some(Modal::MusicEdit(draft)) = &mut app.modal {
        draft.copy = Some(copy);
        draft.copy_url = "https://a.example/t.mp3".into();
    }
    let _ = app.update(Message::MusicUrl("https://a.example/other.mp3".into()));
    let Some(Modal::MusicEdit(draft)) = &app.modal else {
        panic!("pop-up closed")
    };
    assert!(draft.current_copy().is_none());
}

#[test]
fn music_is_kept_inside_a_native_file_with_its_copy_and_beside_the_others_as_links() {
    let dir = synced_folder("music");
    let mut audio = libertum_model::Soundtrack::default();
    let id = audio
        .upsert("Theme", "https://a.example/t.mp3", "Ana")
        .expect("track");
    audio.set_copy(
        id,
        Some(libertum_model::AudioCopy::new(mp3_bytes()).expect("audio")),
    );

    let native = dir.join("story.lbtd");
    let mut context = FileContext::new(Format::Native, two_chapter_document());
    context.set_audio(audio.clone());
    context.save(&native).expect("save");
    let (reopened, _, _) = FileContext::open(&native).expect("open");
    assert_eq!(reopened.audio(&native), audio);
    assert!(libertum_library::load_sidecar(&native, AUDIO_SIDECAR).is_none());

    // Beside another format only the link is kept, never the audio.
    let docx = dir.join("story.docx");
    FileContext::new(Format::Docx, two_chapter_document())
        .save(&docx)
        .expect("save");
    assert!(read_audio_sidecar(&docx).is_empty());
    write_audio_sidecar(&docx, &audio);
    let (reopened, _, _) = FileContext::open(&docx).expect("open");
    let links = reopened.audio(&docx);
    assert_eq!(links.items()[0].url, "https://a.example/t.mp3");
    assert!(links.items()[0].copy.is_none());
    write_audio_sidecar(&docx, &libertum_model::Soundtrack::default());
    assert!(libertum_library::load_sidecar(&docx, AUDIO_SIDECAR).is_none());
    libertum_library::save_sidecar(&docx, AUDIO_SIDECAR, Some(b"{broken")).expect("write");
    assert!(read_audio_sidecar(&docx).is_empty());
}

#[test]
fn a_track_whose_player_was_deleted_is_not_saved_with_its_audio() {
    let mut app = checklist_app();
    music_popup(&mut app, "Kept", "https://a.example/kept.mp3");
    let _ = app.update(Message::MusicSave);
    app.music
        .list
        .upsert("Gone", "https://a.example/gone.mp3", "")
        .unwrap();
    let mut saved = app.music.list.clone();
    saved.retain_urls(&app.player_urls());
    assert_eq!(saved.len(), 1);
    assert!(saved.by_url("https://a.example/kept.mp3").is_some());
}

/// A sound device that counts how many are open, and takes its time like a real one.
struct CountingSink(std::sync::Arc<std::sync::atomic::AtomicUsize>);

impl libertum_audio::Sink for CountingSink {
    fn write(&mut self, samples: &[f32]) -> Result<(), String> {
        std::thread::sleep(Duration::from_millis(
            (samples.len() as u64 / 8).clamp(1, 20),
        ));
        Ok(())
    }
    fn latency_frames(&mut self) -> u64 {
        0
    }
    fn flush(&mut self) {}
}

impl Drop for CountingSink {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

fn app_with_a_playing_clip() -> (App, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    let open = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = open.clone();
    let mut app = checklist_app();
    app.music.player = libertum_audio::Player::with_opener(std::sync::Arc::new(move |_, _| {
        seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(Box::new(CountingSink(seen.clone())))
    }));
    let id = app
        .music
        .list
        .upsert("Theme", "https://a.example/t.wav", "")
        .unwrap();
    app.music.list.set_copy(
        id,
        Some(libertum_model::AudioCopy::new(wav_bytes(30)).expect("audio")),
    );
    let _ = app.update(Message::PlayerClick {
        url: "https://a.example/t.wav".into(),
        title: "Theme".into(),
        x: 10.0,
        y: 20.0,
        width: 400.0,
        height: 40.0,
    });
    let start = Instant::now();
    while !app.music.player.snapshot().playing {
        assert!(start.elapsed() < Duration::from_secs(5), "it never started");
        std::thread::sleep(Duration::from_millis(5));
    }
    (app, open)
}

#[test]
fn the_button_plays_pauses_and_resumes_and_a_pause_lets_the_device_go() {
    let (mut app, open) = app_with_a_playing_clip();
    assert_eq!(open.load(std::sync::atomic::Ordering::SeqCst), 1);
    let click = |app: &mut App| {
        let _ = app.update(Message::PlayerClick {
            url: "https://a.example/t.wav".into(),
            title: "Theme".into(),
            x: 10.0,
            y: 20.0,
            width: 400.0,
            height: 40.0,
        });
    };
    click(&mut app);
    let start = Instant::now();
    while app.music.player.snapshot().playing {
        assert!(start.elapsed() < Duration::from_secs(5), "it never paused");
        std::thread::sleep(Duration::from_millis(5));
    }
    let start = Instant::now();
    while open.load(std::sync::atomic::Ordering::SeqCst) != 0 {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "the device stayed open"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    click(&mut app);
    let start = Instant::now();
    while !app.music.player.snapshot().playing {
        assert!(start.elapsed() < Duration::from_secs(5), "it never resumed");
        std::thread::sleep(Duration::from_millis(5));
    }
    app.music.player.shutdown();
    assert_eq!(open.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[test]
fn closing_or_replacing_the_document_stops_the_music_and_closes_the_device() {
    let (mut app, open) = app_with_a_playing_clip();
    assert_eq!(open.load(std::sync::atomic::Ordering::SeqCst), 1);
    app.set_audio(libertum_model::Soundtrack::default());
    assert_eq!(app.music.snap, libertum_audio::Snapshot::default());
    let start = Instant::now();
    while open.load(std::sync::atomic::Ordering::SeqCst) != 0
        || app.music.player.snapshot().clip.is_some()
    {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "the device stayed open or clip did not clear"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(app.music.player.snapshot().clip.is_none());
    assert!(app.music.list.is_empty());
}

#[test]
fn quitting_stops_the_music_before_the_window_goes() {
    let (mut app, open) = app_with_a_playing_clip();
    let _ = app.exit_app();
    assert_eq!(open.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[test]
fn a_click_on_the_bar_seeks_a_clip_that_is_playing() {
    let (mut app, _open) = app_with_a_playing_clip();
    let _ = app.update(Message::PlayerClick {
        url: "https://a.example/t.wav".into(),
        title: "Theme".into(),
        x: 52.0 + 167.0,
        y: 30.0,
        width: 400.0,
        height: 40.0,
    });
    let start = Instant::now();
    while app.music.player.snapshot().position < Duration::from_secs(10) {
        assert!(start.elapsed() < Duration::from_secs(5), "it never moved");
        std::thread::sleep(Duration::from_millis(5));
    }
    app.music.player.shutdown();
}

#[test]
fn opening_a_document_brings_its_characters_and_closing_it_clears_them() {
    let dir = synced_folder("characters-open");
    let path = dir.join("story.lbtd");
    let mut cast = libertum_model::Characters::default();
    cast.add("Mara Voss", "", "", vec![]).expect("character");
    let mut context = FileContext::new(Format::Native, two_chapter_document());
    context.set_characters(cast.clone());
    context.save(&path).expect("save");

    let mut app = app();
    let _ = app.open_path(path);
    assert_eq!(app.characters.list, cast);
    app.go_home();
    assert!(app.characters.list.is_empty());
}

fn import_stage(app: &App) -> character_import::Stage {
    match &app.modal {
        Some(Modal::CharacterImport(state)) => state.stage,
        other => panic!("the import pop-up is not open: {other:?}"),
    }
}

#[test]
fn import_asks_for_the_fandom_then_for_consent_and_fetches_nothing_without_it() {
    use character_import::Stage;
    let mut app = checklist_app();
    app.settings.wiki_consent = None;
    let _ = app.update(Message::Import(ImportMsg::Open));
    assert_eq!(import_stage(&app), Stage::Fandoms, "no fandom saved yet");
    let _ = app.update(Message::Import(ImportMsg::FandomInput(
        "Harry Potter".into(),
    )));
    let _ = app.update(Message::Import(ImportMsg::FandomsDone));
    assert_eq!(
        app.characters.list.fandoms(),
        ["Harry Potter"],
        "the fandom is kept with the story"
    );
    assert!(app.dirty);
    assert_eq!(import_stage(&app), Stage::Consent, "the first time, ask");

    // Fetch before agreeing goes back to the question and starts nothing.
    let _ = app.update(Message::Import(ImportMsg::Fetch));
    assert_eq!(import_stage(&app), Stage::Consent);

    // No thanks: remembered, and the typed route is offered.
    let _ = app.update(Message::Import(ImportMsg::Consent(false)));
    assert_eq!(app.settings.wiki_consent, Some(false));
    assert_eq!(import_stage(&app), Stage::Offline);
    let _ = app.update(Message::Import(ImportMsg::Fetch));
    assert_eq!(
        import_stage(&app),
        Stage::Consent,
        "a fetch after No thanks asks again instead of going out"
    );
    let _ = app.update(Message::Import(ImportMsg::Consent(false)));

    // Reopening does not ask again, and goes straight to typing.
    let _ = app.update(Message::Import(ImportMsg::Close));
    let _ = app.update(Message::Import(ImportMsg::Open));
    assert_eq!(import_stage(&app), Stage::Offline);

    // Typed names are picked from a list, and only the picked ones are saved.
    let _ = app.update(Message::Import(ImportMsg::Paste(
        "Hermione Granger; Ron Weasley; Draco Malfoy".into(),
    )));
    let _ = app.update(Message::Import(ImportMsg::UseNames));
    assert_eq!(import_stage(&app), Stage::Pick);
    let _ = app.update(Message::Import(ImportMsg::Pick(0)));
    let _ = app.update(Message::Import(ImportMsg::Pick(2)));
    let _ = app.update(Message::Import(ImportMsg::Add));
    assert!(app.modal.is_none());
    let names: Vec<&str> = app
        .characters
        .list
        .items()
        .iter()
        .map(|c| c.name.as_str())
        .collect();
    assert_eq!(names, ["Draco Malfoy", "Hermione Granger"]);
}

#[test]
fn agreeing_allows_a_fetch_to_start_and_stop_cancels_it_and_a_late_answer_is_ignored() {
    use character_import::Stage;
    let mut app = checklist_app();
    app.characters.list.set_fandoms(["Harry Potter".to_owned()]);
    let _ = app.update(Message::Import(ImportMsg::Open));
    assert_eq!(import_stage(&app), Stage::Consent);
    let _ = app.update(Message::Import(ImportMsg::Consent(true)));
    assert_eq!(app.settings.wiki_consent, Some(true));
    assert_eq!(import_stage(&app), Stage::Sources);

    let _ = app.update(Message::Import(ImportMsg::Fetch));
    assert_eq!(import_stage(&app), Stage::Fetching);
    let Some(Modal::CharacterImport(state)) = &app.modal else {
        panic!("open")
    };
    let cancel = state.cancel.clone();
    let _ = app.update(Message::Import(ImportMsg::Stop));
    assert!(
        cancel.load(std::sync::atomic::Ordering::Relaxed),
        "the lookup is told to stop"
    );
    assert_eq!(import_stage(&app), Stage::Sources);

    // An answer that arrives after Stop changes nothing.
    let late = crate::wiki_fetch::Found {
        candidates: vec![libertum_wiki::Candidate {
            name: "Late Larry".into(),
            fandom: "Harry Potter".into(),
            site: "Fandom".into(),
            title: "Late Larry".into(),
            uses: 0,
        }],
        profiles: Vec::new(),
        report: Vec::new(),
    };
    let _ = app.update(Message::Import(ImportMsg::Fetched(late)));
    assert_eq!(import_stage(&app), Stage::Sources);
}

#[test]
fn an_ao3_answer_sets_its_name_for_the_fandom_and_keeps_its_tags_for_the_suggestions() {
    use character_import::Stage;
    use libertum_wiki::{Candidate, Profile, Tagged};
    let mut app = checklist_app();
    app.characters.list.set_fandoms(["hades".to_owned()]);
    app.settings.wiki_consent = Some(true);
    let _ = app.update(Message::Import(ImportMsg::Open));
    let _ = app.update(Message::Import(ImportMsg::Fetch));
    assert_eq!(import_stage(&app), Stage::Fetching);
    let tagged = |name: &str, uses| Tagged {
        name: name.to_owned(),
        uses,
    };
    let answer = crate::wiki_fetch::Found {
        candidates: vec![Candidate {
            name: "Zagreus (Hades)".into(),
            fandom: "hades".into(),
            site: "AO3".into(),
            title: "Zagreus (Hades)".into(),
            uses: 40,
        }],
        profiles: vec![(
            "hades".into(),
            Profile {
                works: 50,
                fandom: "Hades (Video Game)".into(),
                characters: vec![tagged("Zagreus (Hades)", 40)],
                relationships: vec![tagged("Zagreus/Megaera", 30)],
                freeforms: vec![tagged("Fluff", 20)],
            },
        )],
        report: Vec::new(),
    };
    let _ = app.update(Message::Import(ImportMsg::Fetched(answer)));
    assert_eq!(import_stage(&app), Stage::Pick);
    let Some(Modal::CharacterImport(state)) = &app.modal else {
        panic!("open")
    };
    assert_eq!(
        state.fandoms,
        ["Hades (Video Game)"],
        "AO3's spelling replaces the typed one"
    );
    assert_eq!(
        state.visible(&app.characters.list).0.len(),
        1,
        "and its names are still shown"
    );
    let _ = app.update(Message::Import(ImportMsg::Pick(0)));
    let _ = app.update(Message::Import(ImportMsg::Add));
    let cast = &app.characters.list;
    assert_eq!(cast.fandoms(), ["Hades (Video Game)"]);
    assert_eq!(cast.items()[0].name, "Zagreus (Hades)");
    let tags: Vec<&str> = cast.fandom_tags().iter().map(|t| t.name.as_str()).collect();
    assert_eq!(
        tags,
        ["Zagreus/Megaera", "Fluff"],
        "kept even though only one character was picked"
    );
    assert!(app.dirty);
}

#[test]
fn the_character_lookup_choice_only_shows_after_the_writer_has_agreed() {
    let mut app = checklist_app();
    assert_eq!(app.settings.wiki_consent, None);
    assert!(!app.import_choice_visible(), "not asked yet");
    app.settings.wiki_consent = Some(false);
    assert!(!app.import_choice_visible(), "said no thanks");
    let _ = app.update(Message::Import(ImportMsg::Open));
    let _ = app.update(Message::Import(ImportMsg::Close));
    app.characters.list.set_fandoms(["Hades".to_owned()]);
    let _ = app.update(Message::Import(ImportMsg::Open));
    let _ = app.update(Message::Import(ImportMsg::Consent(true)));
    assert!(app.import_choice_visible(), "agreed through Import");

    assert!(app.settings.ao3_first, "AO3 first by default");
    assert_eq!(app.wiki_sites_on()[0].name, "AO3");
    let _ = app.update(Message::SetAo3First(false));
    assert!(app.wiki_sites_on().iter().all(|site| site.name != "AO3"));
    // The Import list's AO3 box is the same choice.
    let _ = app.update(Message::Import(ImportMsg::SiteToggle("ao3".into())));
    assert!(app.settings.ao3_first);
}

#[test]
fn sites_can_be_added_switched_off_and_removed_and_fandom_stays_first() {
    let mut app = checklist_app();
    app.characters.list.set_fandoms(["Harry Potter".to_owned()]);
    app.settings.wiki_consent = Some(true);
    let _ = app.update(Message::Import(ImportMsg::Open));
    assert_eq!(app.wiki_sites()[0].name, "AO3", "the preferred source");
    assert_eq!(app.wiki_sites()[1].name, "Fandom");

    let _ = app.update(Message::Import(ImportMsg::SiteInput(
        "http://wiki.example.org".into(),
    )));
    let _ = app.update(Message::Import(ImportMsg::SiteAdd));
    assert!(app.settings.wiki_sites.is_empty(), "only https addresses");
    let _ = app.update(Message::Import(ImportMsg::SiteInput(
        "https://wiki.example.org".into(),
    )));
    let _ = app.update(Message::Import(ImportMsg::SiteAdd));
    assert_eq!(app.settings.wiki_sites.len(), 1);
    let names: Vec<String> = app.wiki_sites().into_iter().map(|s| s.name).collect();
    assert_eq!(
        &names[..3],
        ["AO3", "Fandom", "wiki.example.org"],
        "yours come right after Fandom"
    );
    let _ = app.update(Message::Import(ImportMsg::SiteInput(
        "https://wiki.example.org/w/".into(),
    )));
    let _ = app.update(Message::Import(ImportMsg::SiteAdd));
    assert_eq!(
        app.settings.wiki_sites.len(),
        1,
        "the same site is not added twice"
    );

    let _ = app.update(Message::Import(ImportMsg::SiteToggle("fandom".into())));
    assert!(app.wiki_sites_on().iter().all(|s| s.id != "fandom"));
    let _ = app.update(Message::Import(ImportMsg::SiteToggle("fandom".into())));
    assert_eq!(app.wiki_sites_on()[1].id, "fandom");
    let _ = app.update(Message::Import(ImportMsg::SiteRemove(
        "custom:wiki.example.org".into(),
    )));
    assert!(app.settings.wiki_sites.is_empty());
}

#[test]
fn a_failed_save_shows_an_error_prompt() {
    let mut app = app();
    app.dirty = true;
    let _ = app.update(Message::Saved {
        path: PathBuf::from("x.docx"),
        written: Box::new(app.written()),
        result: Err("disk full".into()),
    });
    assert!(matches!(app.modal, Some(Modal::Error(_))));
    assert!(app.dirty, "a failed save leaves the document edited");
}

pub(super) fn synced_folder_for_tags(name: &str) -> PathBuf {
    synced_folder(name)
}

fn synced_folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("libertum-app-sync-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create the folder");
    dir
}

#[test]
fn a_file_changed_on_disk_asks_before_it_is_overwritten() {
    let dir = synced_folder("changed");
    let path = dir.join("book.docx");
    let mut app = app();
    let doc = app.doc.as_ref().expect("doc").document().clone();
    std::fs::write(&path, Docx::new(doc).to_bytes().expect("docx")).expect("write");
    app.file = Some(path.clone());
    app.disk_stamp = libertum_library::DiskStamp::of(&path).expect("stamp");
    // Untouched: the save goes ahead without a prompt.
    let _ = app.write_document(path.clone());
    assert!(app.modal.is_none(), "no change, no prompt");
    app.saving = None;
    // Another device saves a different version.
    std::fs::write(&path, b"somebody else's version").expect("write");
    let _ = app.write_document(path.clone());
    assert!(
        matches!(app.modal, Some(Modal::ChangedOnDisk { .. })),
        "the user chooses first"
    );
    assert_eq!(
        std::fs::read(&path).expect("read"),
        b"somebody else's version",
        "nothing was overwritten"
    );
}

#[test]
fn saving_keeps_the_replaced_version_in_the_history_without_leftovers() {
    let dir = synced_folder("history");
    let path = dir.join("book.lbtd");
    let app = app();
    let doc = app.doc.as_ref().expect("doc").document().clone();
    let context = FileContext::new(Format::Native, doc);
    context.save(&path).expect("first save");
    let first = std::fs::read(&path).expect("read");
    context.save(&path).expect("second save");
    let kept = libertum_library::versions(&path);
    assert_eq!(kept.len(), 1, "the replaced file is kept");
    assert_eq!(std::fs::read(&kept[0].path).expect("read"), first);
    let visible: Vec<_> = std::fs::read_dir(&dir)
        .expect("list")
        .filter_map(Result::ok)
        .filter(|entry| !entry.file_name().to_string_lossy().starts_with(".libertum"))
        .collect();
    assert_eq!(visible.len(), 1, "no temporary file is left: {visible:?}");
}

#[test]
fn compare_mode_is_read_only_and_marks_keeps_and_reverts_changes_since_posting() {
    use libertum_model::{BlockId, Document, ParaProps, Paragraph, StyleId};
    let dir = synced_folder("compare");
    let path = dir.join("story.lbtd");
    let heading = Paragraph::new(BlockId(1), "Chapter One").with_props(ParaProps {
        style: StyleId::HEADING_1,
        outline_level: Some(1),
        ..ParaProps::default()
    });
    let document = Document::from_paragraphs(vec![
        heading,
        Paragraph::new(BlockId(2), "The quick brown fox."),
        Paragraph::new(BlockId(3), "It jumped."),
    ]);
    FileContext::new(Format::Native, document.clone())
        .save(&path)
        .expect("save");
    let mut app = app();
    let (doc, _rx) = DocView::open(document);
    app.doc = Some(doc);
    app.file = Some(path.clone());
    let text = |app: &App| {
        app.doc()
            .document()
            .paragraph_at(1)
            .expect("p")
            .text()
            .to_owned()
    };

    // Without a file there is nowhere to keep posted copies.
    app.file = None;
    let _ = app.update(Message::Compare(CompareMsg::Toggle));
    assert!(matches!(app.modal, Some(Modal::Error(_))));
    assert!(!app.doc().read_only);
    app.modal = None;
    app.file = Some(path.clone());

    let _ = app.update(Message::Compare(CompareMsg::Toggle));
    assert!(app.doc().read_only && app.state.compare);
    app.compare_now();
    assert_eq!(app.compare_visible(), 0, "nothing posted yet");
    let _ = app.update(Message::Compare(CompareMsg::MarkPosted));
    assert_eq!(libertum_library::list_posted(&path).len(), 1);
    app.compare_now();
    assert_eq!(app.compare_visible(), 0, "the posted copy matches");
    // Typing does nothing while comparing.
    let result = app.doc_mut().edit(|ed| ed.insert_text("x"));
    let _ = app.finish_edit(result);
    assert_eq!(text(&app), "The quick brown fox.");
    assert!(!app.dirty);

    let _ = app.update(Message::Compare(CompareMsg::Exit));
    assert!(!app.doc().read_only && !app.state.compare);
    let block = BlockId(2);
    let result = app
        .doc_mut()
        .edit(|ed| ed.replace_in_paragraph(block, &[(4..9, "slow".into())]));
    let _ = app.finish_edit(result);
    assert_eq!(text(&app), "The slow brown fox.");

    let _ = app.update(Message::Compare(CompareMsg::Toggle));
    app.compare_now();
    assert_eq!(app.compare_visible(), 1);
    let (added, removed) = app.compare_rects();
    assert!(
        !added.is_empty() || !removed.is_empty(),
        "the change is marked"
    );
    let _ = app.update(Message::Compare(CompareMsg::Next));
    let _ = app.update(Message::Compare(CompareMsg::Keep));
    assert_eq!(app.compare_visible(), 0, "kept");
    app.compare_now();
    assert_eq!(app.compare_visible(), 0, "a kept change stays kept");

    // Leaving and coming back forgets what was kept; Revert puts the posted text back.
    let _ = app.update(Message::Compare(CompareMsg::Exit));
    let _ = app.update(Message::Compare(CompareMsg::Toggle));
    app.compare_now();
    let _ = app.update(Message::Compare(CompareMsg::Next));
    let _ = app.update(Message::Compare(CompareMsg::Revert));
    assert_eq!(text(&app), "The quick brown fox.");
    assert!(app.dirty);
    app.compare_now();
    assert_eq!(app.compare_visible(), 0);
    // Escape leaves compare mode.
    let _ = app.update(Message::Shortcut(Shortcut::CloseMenu));
    assert!(!app.state.compare && !app.doc().read_only);
}

#[test]
fn mark_as_posted_in_the_chapter_window_keeps_the_posted_copy() {
    use libertum_model::{BlockId, Document, ParaProps, Paragraph, StyleId};
    let dir = synced_folder("ao3-post");
    let path = dir.join("Rainy Harbour.lbtd");
    let document = Document::from_paragraphs(vec![
        Paragraph::new(BlockId(1), "Chapter One").with_props(ParaProps {
            style: StyleId::HEADING_1,
            outline_level: Some(1),
            ..ParaProps::default()
        }),
        Paragraph::new(BlockId(2), "The rain had not stopped."),
    ]);
    let mut app = app();
    let (doc, _rx) = DocView::open(document);
    app.doc = Some(doc);
    let _ = app.update(Message::OpenAo3Chapters);
    let _ = app.update(Message::Ao3Chapter(0));
    // Without a file there is nowhere to keep it.
    let _ = app.update(Message::Ao3Post(Ao3PostMsg::MarkPosted));
    assert_eq!(app.ao3_post_notice.as_deref(), Some(s::AO3_POST_SAVE_FIRST));
    app.file = Some(path.clone());
    let _ = app.update(Message::Ao3Post(Ao3PostMsg::MarkPosted));
    let posted = libertum_library::list_posted(&path);
    assert_eq!(posted.len(), 1);
    assert_eq!(
        posted[0].paragraphs,
        ["Chapter One", "The rain had not stopped."]
    );
}

#[test]
fn underlines_follow_the_text_as_it_is_typed() {
    use libertum_model::{BlockId, Document, Paragraph};
    let mut app = app();
    let document = Document::from_paragraphs(vec![Paragraph::new(BlockId(1), "Teh cat sat.")]);
    let (doc, _rx) = DocView::open(document);
    app.doc = Some(doc);
    let block = app.doc().document().paragraph_at(0).expect("p").id;
    let span = |start: usize, end: usize, word: &str| spell::Span {
        block,
        start,
        end,
        word: word.to_owned(),
    };
    // A result for the current text is shown (the caret is away from the word).
    app.doc_mut().move_caret(|ed| ed.move_doc_end(false));
    app.spell_generation = 7;
    let _ = app.update(Message::SpellChecked {
        generation: 7,
        result: Ok(vec![span(0, 3, "Teh")]),
    });
    assert_eq!(app.spell_errors.len(), 1);
    // Typing in front of the word moves it: the old underline is dropped at once rather
    // than drawn under the wrong letters, and a check is asked for once typing pauses.
    *spell_timer().lock() = None;
    app.doc_mut().move_caret(|ed| ed.move_doc_start(false));
    let result = app.doc_mut().edit(|ed| ed.insert_text("So "));
    let _ = app.finish_edit(result);
    app.doc_mut().move_caret(|ed| ed.move_doc_end(false));
    assert!(app.spell_errors.is_empty(), "the stale underline is gone");
    assert!(spell_check_pending(), "a check is due when typing pauses");
    // A result that came back for older text keeps only the words still in place, and
    // asks for another look.
    app.spell_generation = 8;
    app.spell_signature = Some(1);
    let _ = app.update(Message::SpellChecked {
        generation: 8,
        result: Ok(vec![span(0, 3, "Teh"), span(3, 6, "Teh")]),
    });
    assert_eq!(app.spell_errors, vec![span(3, 6, "Teh")]);
    assert_eq!(app.spell_signature, None, "checks again");
}

#[test]
fn the_word_being_typed_is_not_underlined_until_the_caret_leaves_it() {
    use libertum_model::{BlockId, Document, Paragraph};
    let mut app = app();
    let document = Document::from_paragraphs(vec![Paragraph::new(BlockId(1), "Teh cat")]);
    let (doc, _rx) = DocView::open(document);
    app.doc = Some(doc);
    let block = app.doc().document().paragraph_at(0).expect("p").id;
    let span = spell::Span {
        block,
        start: 0,
        end: 3,
        word: "Teh".to_owned(),
    };
    // Caret at the end of "Teh": still being typed, so no underline.
    app.doc_mut().move_caret(|ed| ed.move_doc_start(false));
    app.doc_mut().move_caret(|ed| ed.move_right(false));
    app.doc_mut().move_caret(|ed| ed.move_right(false));
    app.doc_mut().move_caret(|ed| ed.move_right(false));
    app.spell_generation = 1;
    app.spell_signature = Some(5);
    let _ = app.update(Message::SpellChecked {
        generation: 1,
        result: Ok(vec![span.clone()]),
    });
    assert!(
        app.spell_errors.is_empty(),
        "the word at the caret is skipped"
    );
    assert_eq!(
        app.spell_signature,
        Some(5),
        "skipping the word being typed is not an out-of-date result: no recheck loop"
    );
    // Caret moved on to "cat": the word is now checked.
    app.doc_mut().move_caret(|ed| ed.move_doc_end(false));
    app.spell_generation = 2;
    let _ = app.update(Message::SpellChecked {
        generation: 2,
        result: Ok(vec![span]),
    });
    assert_eq!(app.spell_errors.len(), 1);
}

#[test]
fn the_spell_timer_sleeps_until_a_check_is_due_and_ticks_once() {
    let timer: &'static SpellTimer = Box::leak(Box::new(SpellTimer {
        deadline: std::sync::Mutex::new(None),
        wake: std::sync::Condvar::new(),
        epoch: std::sync::atomic::AtomicU64::new(0),
    }));
    let mut ticks = spell_ticks_for(timer);
    let pause = |ms| std::thread::sleep(Duration::from_millis(ms));
    // Nothing pending: no tick, however long it waits.
    pause(300);
    assert!(ticks.try_recv().is_err(), "an idle timer sends nothing");
    // A burst of activity is one tick after it goes quiet, not before. The first deadline
    // is long enough that a slow or descheduled test thread cannot let it fire before the
    // second set (Rosetta on a loaded runner used to).
    timer.set(Duration::from_millis(800), false);
    pause(100);
    timer.set(Duration::from_millis(800), false);
    pause(300);
    assert!(ticks.try_recv().is_err(), "still inside the quiet period");
    pause(700);
    assert!(ticks.try_recv().is_ok(), "one tick when quiet");
    pause(300);
    assert!(ticks.try_recv().is_err(), "and no repeat tick");
    // A retry never pushes back a sooner check.
    timer.set(Duration::from_millis(100), false);
    timer.set(Duration::from_secs(60), true);
    pause(250);
    assert!(ticks.try_recv().is_ok());
    // A newer timer thread retires the older one.
    let mut newer = spell_ticks_for(timer);
    pause(50);
    timer.set(Duration::from_millis(50), false);
    pause(200);
    assert!(newer.try_recv().is_ok());
    assert!(
        !ticks.try_recv().is_ok(),
        "the retired thread sends nothing"
    );
}

#[test]
fn an_unfocused_window_stops_the_blink_and_the_idle_autosave_timer() {
    let mut app = app();
    app.canvas_focused = true;
    let before = app.caret_activity;
    assert_eq!(app.blinking_since(), Some(before));
    assert!(
        app.autosave_interval().is_none(),
        "no autosave tick while the document is clean"
    );
    app.dirty = true;
    assert!(app.autosave_interval().is_some());
    let _ = app.update(Message::WindowFocus(false));
    assert_eq!(app.blinking_since(), None, "no blink while unfocused");
    // Unsaved work keeps its autosave timer even when unfocused, until snapshotted.
    app.dirty = true;
    app.autosave_pending = None;
    app.autosave_done = None;
    assert!(app.autosave_interval().is_some());
    app.dirty = false;
    assert!(
        app.autosave_interval().is_none(),
        "no autosave tick while unfocused and clean"
    );
    let _ = app.update(Message::WindowFocus(true));
    assert!(
        app.blinking_since().is_some_and(|since| since > before),
        "blinks again on return"
    );
    assert!(
        app.autosave_interval().is_none(),
        "still no autosave tick after returning to a clean document"
    );
}

#[test]
fn choosing_a_spelling_action_closes_the_context_menu() {
    let mut app = app();
    for message in [
        Message::SpellAddWord("smple".to_owned()),
        Message::SpellIgnoreDocument("smple".to_owned()),
    ] {
        app.context_menu = Some(ContextMenuState {
            x: 0.0,
            y: 0.0,
            target: crate::toolbar::ContextMenuTarget::Text { spelling: None },
            correction: None,
        });
        let _ = app.update(message);
        assert!(app.context_menu.is_none());
    }
}

#[test]
fn ignoring_a_word_for_the_document_is_saved_and_reopened_with_it() {
    let dir = synced_folder("doc-spelling");
    let path = dir.join("story.lbtd");
    let mut app = app();
    let _ = app.update(Message::SpellIgnoreDocument("Lorecraft".to_owned()));
    assert!(app.dirty, "saving a word for the document marks it unsaved");
    assert!(
        app.doc
            .as_ref()
            .expect("doc")
            .document()
            .ignored_words()
            .contains("lorecraft")
    );
    let doc = app.doc.as_ref().expect("doc").document().clone();
    FileContext::new(Format::Native, doc)
        .save(&path)
        .expect("save");
    let (_, reopened, _) = FileContext::open(&path).expect("reopen");
    assert!(reopened.ignored_words().contains("lorecraft"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A native document with `text` as its only paragraph, saved to `path`.
fn write_native(path: &std::path::Path, text: &str) {
    let doc = libertum_model::Document::from_paragraphs(vec![libertum_model::Paragraph::new(
        libertum_model::BlockId(1),
        text,
    )]);
    FileContext::new(Format::Native, doc)
        .save(path)
        .expect("save");
}

#[test]
fn the_library_lists_documents_and_settles_a_conflict_either_way() {
    let dir = synced_folder("library");
    let original = dir.join("novel.lbtd");
    let copy = dir.join("novel (1).lbtd");
    write_native(&original, "mine");
    write_native(&copy, "theirs");
    let mut app = app();
    app.settings.library_folder = Some(dir.clone());
    let _ = app.update(Message::OpenLibrary);
    match &app.modal {
        Some(Modal::Library { entries }) => {
            assert_eq!(entries.len(), 2);
            let found = entries.iter().find(|e| e.path == copy).expect("the copy");
            assert_eq!(found.conflict_of.as_deref(), Some("novel.lbtd"));
        }
        other => panic!("expected the library, got {other:?}"),
    }
    let before = std::fs::read(&copy).expect("read");
    let _ = app.update(Message::UseConflictCopy {
        original: original.clone(),
        copy: copy.clone(),
    });
    assert!(!copy.exists(), "the copy is gone");
    assert_eq!(std::fs::read(&original).expect("read"), before);
    assert_eq!(
        libertum_library::versions(&original).len(),
        1,
        "the replaced original is kept"
    );
    assert!(matches!(&app.modal, Some(Modal::Library { entries }) if entries.len() == 1));

    write_native(&copy, "another");
    let _ = app.update(Message::KeepOriginal {
        original: original.clone(),
        copy: copy.clone(),
    });
    assert!(!copy.exists());
    assert_eq!(std::fs::read(&original).expect("read"), before);
    assert_eq!(libertum_library::versions(&original).len(), 2);
    let _ = app.update(Message::CloseLibrary);
    assert!(app.modal.is_none());
}

#[test]
fn a_past_version_opens_as_an_unsaved_copy_and_can_be_restored() {
    let dir = synced_folder("restore");
    let path = dir.join("book.lbtd");
    write_native(&path, "first");
    let first = std::fs::read(&path).expect("read");
    let old = libertum_library::snapshot(&path, std::time::SystemTime::now())
        .expect("snapshot")
        .expect("taken")
        .path;
    write_native(&path, "second, longer");
    let mut app = app();
    // A document with no file has no history to show.
    app.file = None;
    let _ = app.update(Message::OpenHistory(None));
    assert!(matches!(app.modal, Some(Modal::Error(_))));
    app.modal = None;

    let _ = app.update(Message::OpenHistory(Some(path.clone())));
    assert!(matches!(&app.modal, Some(Modal::History { versions, .. }) if versions.len() == 1));
    let _ = app.update(Message::HistoryOpenCopy(old.clone()));
    assert!(app.file.is_none(), "a copy has no file of its own");
    assert!(app.modal.is_none());
    assert!(!app.settings.recent_files.contains(&old));
    assert_eq!(
        app.doc
            .as_ref()
            .expect("doc")
            .document()
            .paragraph_at(0)
            .expect("p")
            .text(),
        "first"
    );

    let _ = app.update(Message::HistoryRestore {
        original: path.clone(),
        version: old,
    });
    assert_eq!(std::fs::read(&path).expect("read"), first);
    assert_eq!(
        libertum_library::versions(&path).len(),
        2,
        "the file it replaced is kept"
    );
}

#[test]
fn restoring_over_an_open_document_with_unsaved_edits_is_refused() {
    let dir = synced_folder("restore-dirty");
    let path = dir.join("book.lbtd");
    write_native(&path, "first");
    let old = libertum_library::snapshot(&path, std::time::SystemTime::now())
        .expect("snapshot")
        .expect("taken")
        .path;
    write_native(&path, "second, longer");
    let on_disk = std::fs::read(&path).expect("read");
    let mut app = app();
    app.file = Some(path.clone());
    app.dirty = true;
    let _ = app.update(Message::HistoryRestore {
        original: path.clone(),
        version: old,
    });
    assert!(matches!(app.modal, Some(Modal::Error(_))));
    assert_eq!(std::fs::read(&path).expect("read"), on_disk, "untouched");
}

#[test]
fn saving_round_trips_the_open_document() {
    let app = app();
    let doc = app.doc.as_ref().expect("doc").document().clone();
    let writer = Docx::new(doc.clone());
    let bytes = writer.to_bytes().expect("write");
    let parsed = Docx::parse(&bytes).expect("read");
    assert_eq!(
        parsed.document().paragraph_at(0).expect("paragraph").text(),
        doc.paragraph_at(0).expect("paragraph").text()
    );
}

#[test]
fn saving_an_odt_round_trips_the_open_document() {
    let app = app();
    let doc = app.doc.as_ref().expect("doc").document().clone();
    let writer = Odt::new(doc.clone());
    let bytes = writer.to_bytes().expect("write");
    let parsed = Odt::parse(&bytes).expect("read");
    assert_eq!(
        parsed.document().paragraph_at(0).expect("paragraph").text(),
        doc.paragraph_at(0).expect("paragraph").text()
    );
}

#[test]
fn save_extensions_follow_the_format_the_user_typed() {
    assert_eq!(
        ensure_extension(PathBuf::from("Book"), Format::Odt),
        PathBuf::from("Book.odt")
    );
    assert_eq!(
        ensure_extension(PathBuf::from("Book.docx"), Format::Odt),
        PathBuf::from("Book.docx"),
        "a known extension is kept"
    );
    assert_eq!(
        ensure_extension(PathBuf::from("Book.txt"), Format::Docx),
        PathBuf::from("Book.docx"),
        "an unknown extension is replaced"
    );
    assert_eq!(Format::for_path(std::path::Path::new("a.ODT")), Format::Odt);
    assert_eq!(
        Format::for_path(std::path::Path::new("a.docx")),
        Format::Docx
    );
    assert_eq!(
        Format::for_path(std::path::Path::new("a.md")),
        Format::Markdown
    );
    assert_eq!(Format::for_path(std::path::Path::new("a.rtf")), Format::Rtf);
    assert_eq!(
        ensure_extension(PathBuf::from("Book"), Format::Markdown),
        PathBuf::from("Book.md")
    );
}

#[test]
fn margin_stays_in_hundredths() {
    let mut app = app();
    Field::Margin(crate::state::MarginSide::Left).set(&mut app.state, 3.0);
    assert_eq!(
        app.state.document.margin_left,
        Mixed::Value(crate::state::Margin(300))
    );
}

fn pointer(x_pt: f32, y_pt: f32, extend: bool) -> Message {
    Message::Canvas(CanvasEvent::Pointer {
        page: 0,
        x_pt,
        y_pt,
        extend,
        clicks: 1,
        command: false,
    })
}

fn pointer_clicks(x_pt: f32, y_pt: f32, clicks: u8) -> Message {
    Message::Canvas(CanvasEvent::Pointer {
        page: 0,
        x_pt,
        y_pt,
        extend: false,
        clicks,
        command: false,
    })
}

fn drag(x_pt: f32, y_pt: f32) -> Message {
    Message::Canvas(CanvasEvent::PointerDrag {
        page: 0,
        x_pt,
        y_pt,
    })
}

#[test]
fn clicking_a_page_sets_a_visible_caret() {
    let mut app = app();
    assert!(!app.canvas_focused);
    let _ = app.update(pointer(80.0, 80.0, false));
    assert!(app.canvas_focused);
    let caret = app
        .doc()
        .caret_rect()
        .expect("caret is visible after a click");
    assert_eq!(caret.page, 0);
    assert!(caret.height > 1.0);
    assert!(app.doc().selection_rects().is_empty());
}

#[test]
fn dragging_pointer_extends_a_selection() {
    let mut app = app();
    let _ = app.update(pointer(80.0, 20.0, false));
    let first = app.doc().editor().caret();
    let _ = app.update(drag(300.0, 200.0));
    let second = app.doc().editor().caret();
    assert_ne!(first, second, "the drag must move the caret head");
    assert!(app.doc().selection_rects().len() > 1, "line highlights");
    assert!(app.doc_mut().copy().is_some());
}

#[test]
fn selection_drag_keeps_the_anchor_from_the_press() {
    let mut app = app();
    let _ = app.update(pointer(80.0, 20.0, false));
    let anchor = app.doc().editor().ordered_selection().expect("selection").0;
    let _ = app.update(drag(500.0, 120.0));
    let (start, end) = app.doc().editor().ordered_selection().expect("selection");
    assert_eq!(start, anchor, "the anchor is fixed by the press");
    assert_ne!(end, start, "the pointer drag moved the head");
    assert!(app.canvas_focused);
}

#[test]
fn clicking_a_visible_line_does_not_scroll() {
    let mut app = app();
    let _ = app.update(Message::Canvas(CanvasEvent::Viewport(Size::new(
        940.0, 627.0,
    ))));
    app.scroll = (0.0, 0.0);
    let _ = app.update(pointer(80.0, 100.0, false));
    assert_eq!(app.scroll.1, 0.0, "the caret line was already visible");
}

#[test]
fn double_click_selects_one_word() {
    let mut app = app();
    // The demo document's first paragraph starts on page 1 inside the text area.
    let _ = app.update(pointer(240.0, 120.0, false));
    let _ = app.update(pointer_clicks(240.0, 120.0, 2));
    let text = app.doc_mut().copy().expect("a word is selected");
    assert!(!text.is_empty(), "the selected text is not empty");
    assert!(
        !text.trim().contains(char::is_whitespace),
        "a double click selects a single word, got {text:?}"
    );
}

#[test]
fn triple_click_selects_the_whole_paragraph() {
    let mut app = app();
    // Below the opening heading (which sits lower since space before is kept at the top
    // of the document), inside the first body paragraph.
    let _ = app.update(pointer(240.0, 200.0, false));
    let _ = app.update(pointer_clicks(240.0, 200.0, 3));
    let text = app.doc_mut().copy().expect("a paragraph is selected");
    assert!(
        text.len() > 40,
        "a triple click selects the paragraph, got {} bytes",
        text.len()
    );
}

#[test]
fn insert_table_puts_the_caret_in_a_cell_and_tab_adds_a_row() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    let _ = app.update(Message::Insert(InsertAction::Table));
    {
        let doc = app.doc();
        let table = doc
            .document()
            .body()
            .iter()
            .find_map(|block| block.as_table())
            .expect("table");
        assert_eq!(table.rows.len(), 3);
        assert_eq!(table.columns(), 3);
        assert!(doc.editor().in_table());
    }
    assert!(app.state.in_table);
    app.canvas_focused = true;
    for _ in 0..9 {
        let _ = app.update(named(keyboard::key::Named::Tab));
    }
    let rows = app
        .doc()
        .document()
        .body()
        .iter()
        .find_map(|block| block.as_table())
        .expect("table")
        .rows
        .len();
    assert_eq!(rows, 4, "Tab in the last cell adds a row");
}

#[test]
fn table_menu_commands_insert_and_delete_rows() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    let _ = app.update(Message::Insert(InsertAction::Table));
    let _ = app.update(Message::Table(TableAction::InsertRowBelow));
    let rows = app
        .doc()
        .document()
        .body()
        .iter()
        .find_map(|block| block.as_table())
        .expect("table")
        .rows
        .len();
    assert_eq!(rows, 4);
    let _ = app.update(Message::Table(TableAction::DeleteRow));
    let rows = app
        .doc()
        .document()
        .body()
        .iter()
        .find_map(|block| block.as_table())
        .expect("table")
        .rows
        .len();
    assert_eq!(rows, 3);
    let _ = app.update(Message::Table(TableAction::DeleteTable));
    assert!(
        app.doc()
            .document()
            .body()
            .iter()
            .all(|block| block.as_table().is_none())
    );
    app.doc.as_mut().expect("doc").undo().expect("undo");
    assert!(
        app.doc()
            .document()
            .body()
            .iter()
            .any(|block| block.as_table().is_some())
    );
}

#[test]
fn bookmarks_pane_adds_renames_jumps_and_removes() {
    let mut app = app();
    let _ = app.update(Message::ToggleInspector(Inspector::Bookmarks));
    assert_eq!(app.state.inspector, Inspector::Bookmarks);
    assert!(app.state.sidebar_visible);

    let _ = app.update(Message::AddBookmark);
    assert_eq!(app.bookmarks.len(), 1, "the pane cache is filled");
    let entry = app.bookmarks[0].clone();
    assert_eq!(entry.name, "Bookmark_1");

    let _ = app.update(Message::BookmarkName(
        entry.block,
        entry.index,
        "Chapter One".into(),
    ));
    let _ = app.update(Message::BookmarkNameCommit(entry.block, entry.index));
    assert_eq!(app.bookmarks[0].name, "Chapter_One");

    app.doc_mut().move_caret(|ed| ed.move_doc_end(false));
    let _ = app.update(Message::GoToBookmark(entry.block, entry.index));
    assert_eq!(app.doc().editor().caret().block, entry.block);
    assert_eq!(app.doc().editor().caret().offset, entry.offset);

    let _ = app.update(Message::RemoveBookmark(entry.block, entry.index));
    assert!(app.bookmarks.is_empty());
}

#[test]
fn bookmark_draft_is_not_written_until_return() {
    let mut app = app();
    let _ = app.update(Message::ToggleInspector(Inspector::Bookmarks));
    let _ = app.update(Message::AddBookmark);
    let entry = app.bookmarks[0].clone();
    let _ = app.update(Message::BookmarkName(
        entry.block,
        entry.index,
        "Half".into(),
    ));
    assert_eq!(
        app.bookmarks[0].name, "Bookmark_1",
        "the model is untouched"
    );
    assert_eq!(
        app.bookmark_draft
            .as_ref()
            .map(|(_, _, name)| name.as_str()),
        Some("Half")
    );
    let _ = app.update(Message::BookmarkNameCommit(entry.block, entry.index));
    assert_eq!(app.bookmarks[0].name, "Half");
    assert!(app.bookmark_draft.is_none());
}

/// The images of `block` as the document holds them.
fn images_of(app: &App, block: libertum_model::BlockId) -> Vec<libertum_model::InlineImage> {
    app.doc()
        .document()
        .paragraph(block)
        .map(|p| p.images().to_vec())
        .unwrap_or_default()
}

#[test]
fn inserting_an_image_reaches_the_document_and_the_image_group() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    let media = libertum_formats_common::media::sample_png(400, 300).expect("sample PNG");
    let path = std::env::temp_dir().join(format!("libertum-image-test-{}.png", std::process::id()));
    std::fs::write(&path, media.bytes()).expect("write the image file");

    let _ = app.insert_image_from(&path);
    let _ = std::fs::remove_file(&path);

    let block = app.doc().editor().caret().block;
    let images = images_of(&app, block);
    assert_eq!(images.len(), 1, "the image is in the caret's paragraph");
    assert_eq!(images[0].media.bytes(), media.bytes(), "bytes are kept");
    // 400 px at 96 dpi is 300 pt, narrower than the text column, so it is not scaled.
    assert!(
        (images[0].width_pt - 300.0).abs() < 0.01,
        "{}",
        images[0].width_pt
    );
    assert!((images[0].height_pt - 225.0).abs() < 0.01);
    assert_eq!(app.state.images.len(), 1, "the Image group lists it");
    assert_eq!(app.state.images[0].block, block);
    assert_eq!(app.state.images[0].index, 0);

    // Larger and Smaller step the width, keeping the proportions.
    let width = app.state.images[0].width_pt;
    let _ = app.update(Message::ImageStep(block, 0, 1));
    let larger = images_of(&app, block)[0].clone();
    assert!(larger.width_pt > width);
    assert!(
        (larger.height_pt / larger.width_pt - 0.75).abs() < 0.001,
        "the proportions are kept"
    );
    assert!((app.state.images[0].width_pt - larger.width_pt).abs() < 0.001);
    let _ = app.update(Message::ImageStep(block, 0, -1));
    assert!((images_of(&app, block)[0].width_pt - width).abs() < 0.01);

    // Alternative text is edited and read back into the pane.
    let _ = app.update(Message::ImageAlt(block, 0, "A grey checker".into()));
    assert_eq!(images_of(&app, block)[0].alt, "A grey checker");
    assert_eq!(app.state.images[0].alt, "A grey checker");

    // Remove takes it out of the document and the pane in one undoable step.
    let _ = app.update(Message::ImageRemove(block, 0));
    assert!(images_of(&app, block).is_empty());
    assert!(app.state.images.is_empty());
    app.doc_mut().undo().expect("undo the removal");
    assert_eq!(images_of(&app, block).len(), 1);
}

#[test]
fn inserting_a_cross_reference_shows_the_bookmark_text_and_page() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    let _ = app.update(Message::ToggleInspector(Inspector::Bookmarks));
    app.canvas_focused = true;
    let _ = app.update(Message::PasteText(Some("Chapter One".into())));

    // A bookmark on the heading, then a second paragraph that refers to it.
    app.doc_mut().move_caret(|ed| ed.move_doc_start(false));
    let _ = app.update(Message::AddBookmark);
    let name = app.bookmarks[0].name.clone();
    app.doc_mut().move_caret(|ed| ed.move_doc_end(false));
    let _ = app.update(named(keyboard::key::Named::Enter));

    let _ = app.update(Message::InsertCrossRef(
        name.clone(),
        libertum_model::CrossRefKind::Text,
    ));
    let last = paragraph_texts(&app).pop().expect("a paragraph");
    assert_eq!(
        last, "Chapter One",
        "the reference shows the heading's text"
    );

    let _ = app.update(Message::InsertCrossRef(
        name.clone(),
        libertum_model::CrossRefKind::Page,
    ));
    let last = paragraph_texts(&app).pop().expect("a paragraph");
    assert_eq!(last, "Chapter One1", "the page reference shows page 1");

    // Retitling the heading updates both references; refreshing again changes nothing.
    let heading = app
        .doc()
        .document()
        .body()
        .iter()
        .filter_map(|block| block.as_paragraph())
        .next()
        .map(|p| (p.id, p.len()))
        .expect("the heading");
    app.doc_mut().move_caret(|ed| {
        ed.set_caret(
            libertum_editor::DocPosition {
                block: heading.0,
                offset: heading.1,
            },
            false,
        );
    });
    let _ = app.update(Message::PasteText(Some(" Revised".into())));
    // The pane's Update References button brings both references up to date...
    let _ = app.update(Message::RefreshCrossRefs);
    let last = paragraph_texts(&app).pop().expect("a paragraph");
    assert_eq!(last, "Chapter One Revised1");
    // ...and updating again changes nothing.
    let _ = app.update(Message::RefreshCrossRefs);
    assert_eq!(paragraph_texts(&app).pop().expect("a paragraph"), last);
}

#[test]
fn the_table_menu_sets_and_clears_a_named_style() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    let _ = app.update(Message::Insert(InsertAction::Table));
    let builtins = libertum_model::TableStyle::builtins();
    let wanted = builtins[2].0.name.clone();

    let _ = app.update(Message::TableStyle(Some(2)));
    let style = app
        .doc()
        .document()
        .body()
        .iter()
        .find_map(|block| block.as_table())
        .expect("table")
        .style
        .as_ref()
        .map(|style| style.name.clone());
    assert_eq!(style, Some(wanted.clone()), "the style reaches the table");
    assert_eq!(app.state.table_style, Some(wanted), "and is read back");

    let _ = app.update(Message::TableStyle(None));
    let style = app
        .doc()
        .document()
        .body()
        .iter()
        .find_map(|block| block.as_table())
        .expect("table")
        .style
        .clone();
    assert!(style.is_none());
    assert!(app.state.table_style.is_none());

    // One undo step puts the style back.
    app.doc_mut().undo().expect("undo");
    assert!(
        app.doc()
            .document()
            .body()
            .iter()
            .find_map(|block| block.as_table())
            .expect("table")
            .style
            .is_some()
    );
}

#[test]
fn merge_and_split_cell_commands_reach_the_caret_table() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    let _ = app.update(Message::Insert(InsertAction::Table));
    assert!(app.state.can_merge_right && app.state.can_merge_below);
    assert!(
        !app.state.can_split_cell,
        "an ordinary cell cannot be split"
    );

    let _ = app.update(Message::Table(TableAction::MergeRight));
    let row = {
        let table = app
            .doc()
            .document()
            .body()
            .iter()
            .find_map(|block| block.as_table())
            .expect("table")
            .clone();
        assert_eq!(table.rows[0].cells.len(), 2, "two cells are now one");
        assert_eq!(table.rows[0].cells[0].col_span, 2);
        table.rows[0].clone()
    };
    assert!(app.state.can_split_cell, "the merged cell can be split");
    assert!(
        !app.state.can_merge_below,
        "the wide cell does not cover the same columns as the cells below"
    );
    assert_eq!(row.cells.len(), 2);

    let _ = app.update(Message::Table(TableAction::SplitCell));
    let table = app
        .doc()
        .document()
        .body()
        .iter()
        .find_map(|block| block.as_table())
        .expect("table")
        .clone();
    assert_eq!(table.rows[0].cells.len(), 3, "one cell per column again");
    assert!(!app.state.can_split_cell);

    let _ = app.update(Message::Table(TableAction::MergeBelow));
    let table = app
        .doc()
        .document()
        .body()
        .iter()
        .find_map(|block| block.as_table())
        .expect("table")
        .clone();
    assert!(table.rows[1].cells[0].merged_into_above);
    assert!(app.state.can_split_cell);
    let _ = app.update(Message::Table(TableAction::SplitCell));
    let table = app
        .doc()
        .document()
        .body()
        .iter()
        .find_map(|block| block.as_table())
        .expect("table")
        .clone();
    assert!(!table.rows[1].cells[0].merged_into_above);
}

#[test]
fn the_layout_pane_sets_a_table_column_width_and_equalises() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    let _ = app.update(Message::Insert(InsertAction::Table));
    assert!(app.state.in_table, "the Table group is shown in a table");
    let width = app.state.column_width_pt.expect("a column width");
    let total = |app: &App| -> f32 {
        app.doc()
            .document()
            .body()
            .iter()
            .find_map(|block| block.as_table())
            .expect("table")
            .widths_pt
            .iter()
            .sum()
    };
    let before = total(&app);

    let _ = app.update(Message::Table(TableAction::ColumnWider));
    let wider = app.state.column_width_pt.expect("a column width");
    assert!(wider > width, "{wider} is not wider than {width}");
    assert!(
        (total(&app) - before).abs() < 0.5,
        "the table keeps its overall width"
    );

    let _ = app.update(Message::Table(TableAction::ColumnNarrower));
    assert!((app.state.column_width_pt.expect("width") - width).abs() < 0.01);

    let _ = app.update(Message::Table(TableAction::ColumnWider));
    let _ = app.update(Message::Table(TableAction::EqualiseColumns));
    let widths = app
        .doc()
        .document()
        .body()
        .iter()
        .find_map(|block| block.as_table())
        .expect("table")
        .widths_pt
        .clone();
    assert!(
        widths
            .windows(2)
            .all(|pair| (pair[0] - pair[1]).abs() < 0.01),
        "{widths:?}"
    );
    assert!((widths.iter().sum::<f32>() - before).abs() < 0.5);
    assert!(
        (app.state.column_width_pt.expect("width") - widths[0]).abs() < 0.01,
        "the pane reads the width back"
    );
}

#[test]
fn mcp_switch_is_gated_by_dev_mode_and_saved() {
    let dir = std::env::temp_dir().join(format!("libertum-dev-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp folder");
    let path = dir.join("settings.toml");
    let mut app = App::new(Settings::default(), Some(path.clone()));

    let _ = app.update(Message::SetMcpEnabled(true));
    assert!(!app.settings.mcp_enabled, "refused while dev mode is off");

    let _ = app.update(Message::SetDevMode(true));
    let _ = app.update(Message::SetMcpEnabled(true));
    let saved = Settings::load_from(&path).expect("settings");
    assert!(saved.dev_mode && saved.mcp_enabled, "both are persisted");

    let _ = app.update(Message::SetDevMode(false));
    assert!(!app.settings.mcp_enabled, "closing the gate turns MCP off");
    let saved = Settings::load_from(&path).expect("settings");
    assert!(!saved.dev_mode && !saved.mcp_enabled);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn switching_mcp_on_serves_the_open_document_and_off_closes_the_port() {
    use libertum_mcp::{Reply, Request};
    use std::net::{SocketAddr, TcpStream};

    let mut app = App::new(Settings::default(), None);
    assert!(app.mcp.is_none(), "nothing runs by default");

    let _ = app.update(Message::SetDevMode(true));
    assert!(app.mcp.is_none(), "dev mode alone starts nothing");
    let _ = app.update(Message::SetMcpEnabled(true));
    let service = app.mcp.as_ref().expect("the server is running");
    let url = service.url();
    let addr: SocketAddr = url
        .trim_start_matches("http://")
        .trim_end_matches("/mcp")
        .parse()
        .expect("a loopback address");
    assert!(addr.ip().is_loopback());
    assert!(TcpStream::connect_timeout(&addr, Duration::from_secs(1)).is_ok());
    assert_eq!(service.token().len(), 64);

    // A client's question travels to the UI thread and is answered from the open document.
    let (host, queue) = libertum_mcp::channel(Duration::from_secs(5), Duration::from_secs(5));
    let client = libertum_mcp::ClientInfo::new("test", "1");
    let asker = std::thread::spawn(move || {
        libertum_mcp::Host::request(&*host, &client, Request::ListDocuments)
    });
    let pending = queue
        .recv_timeout(Duration::from_secs(5))
        .expect("a question");
    let _ = app.update(Message::McpRequest(mcp::McpRequest::new(pending)));
    let Ok(Reply::Documents(documents)) = asker.join().expect("the asker") else {
        panic!("a document listing");
    };
    assert_eq!(documents.len(), 1);
    assert_eq!(documents[0].id, app.doc.as_ref().expect("a document").id());

    let _ = app.update(Message::SetDevMode(false));
    assert!(app.mcp.is_none(), "closing the gate stops the server");
    assert!(
        TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_err(),
        "the port is closed"
    );
}

// ------------------------------------------------------------ MCP edits

use crate::mcp_runner::{CallResult, Link};
use libertum_mcp::{ClientInfo, Host as _, HostError, HostResult, Position, Reply, Request};

fn mcp_app(allow_edits: bool, settings_path: Option<std::path::PathBuf>) -> App {
    let mut app = App::new(Settings::default(), settings_path);
    let _ = app.update(Message::SetDevMode(true));
    let _ = app.update(Message::SetMcpEnabled(true));
    if allow_edits {
        let _ = app.update(Message::SetMcpAllowEdits(true));
    }
    app
}

fn insert_request(text: &str) -> Request {
    let at = Position {
        paragraph: 0,
        offset: 0,
    };
    Request::ReplaceRange {
        document: None,
        start: at,
        end: at,
        text: text.into(),
    }
}

/// Send `request` as `client` the way the server does, and hand it to the app. Returns the
/// client side, which finishes when the app answers.
fn send(app: &mut App, client: &str, request: Request) -> std::thread::JoinHandle<HostResult> {
    let (host, queue) = libertum_mcp::channel(Duration::from_secs(5), Duration::from_secs(30));
    let client = ClientInfo::new(client, "1");
    let asker = std::thread::spawn(move || host.request(&client, request));
    let pending = queue
        .recv_timeout(Duration::from_secs(5))
        .expect("a request");
    let _ = app.update(Message::McpRequest(mcp::McpRequest::new(pending)));
    asker
}

fn first_paragraph(app: &App) -> String {
    app.doc
        .as_ref()
        .expect("a document")
        .document()
        .paragraph_at(0)
        .expect("a paragraph")
        .text()
        .to_owned()
}

fn asking(app: &App) -> bool {
    matches!(app.modal, Some(Modal::McpApproval { .. }))
}

#[test]
fn edits_are_refused_while_allow_edits_is_off() {
    let mut app = mcp_app(false, None);
    let before = first_paragraph(&app);
    let asker = send(&mut app, "Test tool", insert_request("hello"));
    assert_eq!(asker.join().expect("asker"), Err(HostError::EditsDisabled));
    assert!(!asking(&app), "nothing to ask about: editing is off");
    assert_eq!(first_paragraph(&app), before);
    assert!(!app.dirty);
}

#[test]
fn allow_edits_cannot_be_switched_on_without_mcp() {
    let mut app = App::new(Settings::default(), None);
    let _ = app.update(Message::SetMcpAllowEdits(true));
    assert!(!app.settings.mcp_allow_edits);
    let _ = app.update(Message::SetDevMode(true));
    let _ = app.update(Message::SetMcpAllowEdits(true));
    assert!(!app.settings.mcp_allow_edits, "MCP itself is still off");
}

#[test]
fn a_first_edit_asks_and_then_is_one_undo_step() {
    let mut app = mcp_app(true, None);
    let before = first_paragraph(&app);
    let undo_before = app.doc.as_ref().expect("doc").editor().history().undo_len();

    let asker = send(&mut app, "Test tool", insert_request("hello "));
    assert!(asking(&app), "the writer is asked first");
    assert_eq!(first_paragraph(&app), before, "nothing changed yet");

    let _ = app.update(Message::McpDecision(McpDecision::AllowSession));
    let Ok(Reply::Edited { .. }) = asker.join().expect("asker") else {
        panic!("the edit was made");
    };
    assert!(!asking(&app));
    assert_eq!(first_paragraph(&app), format!("hello {before}"));
    assert!(app.dirty);
    let doc = app.doc.as_mut().expect("doc");
    assert_eq!(doc.editor().history().undo_len(), undo_before + 1);
    doc.undo().expect("undo");
    assert_eq!(first_paragraph(&app), before, "one Undo takes it back");
}

#[test]
fn a_client_allowed_for_the_session_is_not_asked_again_but_another_is() {
    let mut app = mcp_app(true, None);
    let first = send(&mut app, "Tool A", insert_request("a"));
    let _ = app.update(Message::McpDecision(McpDecision::AllowSession));
    assert!(first.join().expect("asker").is_ok());

    let second = send(&mut app, "Tool A", insert_request("b"));
    assert!(!asking(&app), "Tool A is trusted for the session");
    assert!(second.join().expect("asker").is_ok());

    let other = send(&mut app, "Tool B", insert_request("c"));
    assert!(asking(&app), "a different tool asks for itself");
    let _ = app.update(Message::McpDecision(McpDecision::Deny));
    assert_eq!(other.join().expect("asker"), Err(HostError::Denied));
}

#[test]
fn denying_changes_nothing_and_the_next_request_asks_again() {
    let mut app = mcp_app(true, None);
    let before = first_paragraph(&app);
    let asker = send(&mut app, "Test tool", insert_request("no"));
    let _ = app.update(Message::McpDecision(McpDecision::Deny));
    assert_eq!(asker.join().expect("asker"), Err(HostError::Denied));
    assert_eq!(first_paragraph(&app), before);
    assert!(!app.dirty);
    assert!(app.mcp_session_trusted.is_empty());

    let again = send(&mut app, "Test tool", insert_request("no"));
    assert!(asking(&app), "a denial is not remembered as trust");
    let _ = app.update(Message::ModalChoice(ModalChoice::Cancel));
    assert_eq!(
        again.join().expect("asker"),
        Err(HostError::Denied),
        "Escape or a click outside also refuses"
    );
}

#[test]
fn always_allow_is_saved_and_forgetting_clears_it() {
    let dir = std::env::temp_dir().join(format!("libertum-mcp-trust-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp folder");
    let path = dir.join("settings.toml");
    let mut app = mcp_app(true, Some(path.clone()));

    let asker = send(&mut app, "Test tool", insert_request("x"));
    let _ = app.update(Message::McpDecision(McpDecision::AllowAlways));
    assert!(asker.join().expect("asker").is_ok());
    let saved = Settings::load_from(&path).expect("settings");
    assert!(saved.mcp_trusts("Test tool"), "remembered across launches");

    let quiet = send(&mut app, "Test tool", insert_request("y"));
    assert!(!asking(&app));
    assert!(quiet.join().expect("asker").is_ok());

    let _ = app.update(Message::ForgetMcpClients);
    let saved = Settings::load_from(&path).expect("settings");
    assert!(!saved.mcp_trusts("Test tool"));
    let asks = send(&mut app, "Test tool", insert_request("z"));
    assert!(asking(&app), "it has to ask again");
    let _ = app.update(Message::McpDecision(McpDecision::Deny));
    let _ = asks.join();

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn switching_allow_edits_off_answers_a_waiting_request_and_closes_the_prompt() {
    let mut app = mcp_app(true, None);
    let before = first_paragraph(&app);
    let asker = send(&mut app, "Test tool", insert_request("late"));
    assert!(asking(&app));
    let _ = app.update(Message::SetMcpAllowEdits(false));
    assert!(!asking(&app));
    assert_eq!(asker.join().expect("asker"), Err(HostError::EditsDisabled));
    assert_eq!(first_paragraph(&app), before);
}

#[test]
fn an_edit_the_server_gave_up_on_is_never_applied() {
    let mut app = mcp_app(true, None);
    let before = first_paragraph(&app);
    // A client whose request times out before anyone answers.
    let (host, queue) = libertum_mcp::channel(Duration::from_millis(40), Duration::from_millis(40));
    let client = ClientInfo::new("Slow tool", "1");
    let asker = std::thread::spawn(move || host.request(&client, insert_request("stale")));
    let pending = queue
        .recv_timeout(Duration::from_secs(5))
        .expect("a request");
    assert!(matches!(
        asker.join().expect("asker"),
        Err(HostError::Unavailable(_))
    ));

    // The app only now sees it, and even a trusted tool must not get this edit made.
    app.mcp_session_trusted.insert("Slow tool".into());
    let _ = app.update(Message::McpRequest(mcp::McpRequest::new(pending)));
    assert_eq!(first_paragraph(&app), before);
    assert!(!app.dirty);
    assert!(app.mcp_approvals.is_empty() && !asking(&app));
}

#[test]
fn an_edit_that_times_out_while_the_prompt_is_open_is_not_applied_on_allow() {
    let mut app = mcp_app(true, None);
    let before = first_paragraph(&app);
    let (host, queue) = libertum_mcp::channel(Duration::from_millis(40), Duration::from_millis(40));
    let client = ClientInfo::new("Slow tool", "1");
    let asker = std::thread::spawn(move || host.request(&client, insert_request("stale")));
    let pending = queue
        .recv_timeout(Duration::from_secs(5))
        .expect("a request");
    let _ = app.update(Message::McpRequest(mcp::McpRequest::new(pending)));
    assert!(asking(&app));
    // The client gives up while the prompt is still on screen...
    assert!(matches!(
        asker.join().expect("asker"),
        Err(HostError::Unavailable(_))
    ));
    // ...so Allow must not make an edit the client was told failed.
    let _ = app.update(Message::McpDecision(McpDecision::AllowSession));
    assert_eq!(first_paragraph(&app), before);
    assert!(!app.dirty);
}

#[test]
fn queued_requests_are_asked_one_at_a_time() {
    let mut app = mcp_app(true, None);
    let first = send(&mut app, "Tool A", insert_request("1"));
    let second = send(&mut app, "Tool B", insert_request("2"));
    let Some(Modal::McpApproval { client, .. }) = &app.modal else {
        panic!("a prompt");
    };
    assert_eq!(client, "Tool A", "first come, first asked");
    let _ = app.update(Message::McpDecision(McpDecision::Deny));
    assert_eq!(first.join().expect("asker"), Err(HostError::Denied));
    let Some(Modal::McpApproval { client, .. }) = &app.modal else {
        panic!("the next prompt follows");
    };
    assert_eq!(client, "Tool B");
    let _ = app.update(Message::McpDecision(McpDecision::AllowSession));
    assert!(second.join().expect("asker").is_ok());
}

#[test]
fn a_prompt_waits_behind_another_and_shows_when_it_closes() {
    let mut app = mcp_app(true, None);
    app.modal = Some(Modal::Error("Something else".into()));
    let asker = send(&mut app, "Test tool", insert_request("w"));
    assert!(
        matches!(app.modal, Some(Modal::Error(_))),
        "the other prompt is not replaced"
    );
    let _ = app.update(Message::ModalChoice(ModalChoice::Cancel));
    assert!(
        asking(&app),
        "the edit prompt takes its turn: {:?}",
        app.modal
    );
    let _ = app.update(Message::McpDecision(McpDecision::Deny));
    let _ = asker.join();
}

#[test]
fn a_bad_range_is_an_error_and_changes_nothing() {
    let mut app = mcp_app(true, None);
    app.mcp_session_trusted.insert("Test tool".into());
    let before = first_paragraph(&app);
    let at = |paragraph, offset| Position { paragraph, offset };
    let far = Request::ReplaceRange {
        document: None,
        start: at(99, 0),
        end: at(99, 0),
        text: "x".into(),
    };
    let result = send(&mut app, "Test tool", far).join().expect("asker");
    assert!(matches!(result, Err(HostError::Other(m)) if m.contains("paragraph 99")));
    let past_end = Request::ReplaceRange {
        document: None,
        start: at(0, 10_000),
        end: at(0, 10_000),
        text: "x".into(),
    };
    let result = send(&mut app, "Test tool", past_end).join().expect("asker");
    assert!(matches!(result, Err(HostError::Other(_))), "{result:?}");
    assert_eq!(first_paragraph(&app), before);
    assert!(!app.dirty);
}

#[test]
fn format_and_style_edits_work_and_are_one_undo_step_each() {
    let mut app = mcp_app(true, None);
    app.mcp_session_trusted.insert("Test tool".into());
    let _ = send(&mut app, "Test tool", insert_request("Some title"))
        .join()
        .expect("asker");
    let steps = |app: &App| app.doc.as_ref().expect("doc").editor().history().undo_len();
    let base = steps(&app);
    let at = |paragraph, offset| Position { paragraph, offset };

    let italic = Request::FormatRange {
        document: None,
        start: at(0, 0),
        end: at(0, 4),
        format: libertum_mcp::FormatPatch {
            italic: Some(true),
            ..Default::default()
        },
    };
    assert!(
        send(&mut app, "Test tool", italic)
            .join()
            .expect("asker")
            .is_ok()
    );
    assert_eq!(steps(&app), base + 1);

    let style = Request::SetParagraphStyle {
        document: None,
        paragraph: 0,
        style: "heading 1".into(),
    };
    assert!(
        send(&mut app, "Test tool", style)
            .join()
            .expect("asker")
            .is_ok()
    );
    assert_eq!(steps(&app), base + 2);
    let level = app
        .doc
        .as_ref()
        .expect("doc")
        .document()
        .paragraph_at(0)
        .expect("paragraph")
        .props
        .outline_level;
    assert!(level.is_some(), "the heading style gives an outline level");

    let unknown = Request::SetParagraphStyle {
        document: None,
        paragraph: 0,
        style: "No such style".into(),
    };
    let result = send(&mut app, "Test tool", unknown).join().expect("asker");
    assert!(matches!(result, Err(HostError::Other(m)) if m.contains("No such style")));
    assert_eq!(steps(&app), base + 2);
}

#[test]
fn client_names_are_made_safe_before_they_are_shown_or_remembered() {
    assert_eq!(mcp::display_name("  Example\n\tEditor  "), "Example Editor");
    assert_eq!(mcp::display_name("\u{7}\u{0}"), "an unnamed tool");
    assert_eq!(mcp::display_name(&"x".repeat(500)).chars().count(), 61);
}

#[test]
fn update_settings_are_saved_and_muting_keeps_the_version() {
    let dir = std::env::temp_dir().join(format!("libertum-update-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp folder");
    let path = dir.join("settings.toml");
    let mut app = App::new(Settings::default(), Some(path.clone()));

    let _ = app.update(Message::SetCheckForUpdates(false));
    let saved = Settings::load_from(&path).expect("settings");
    assert!(!saved.check_for_updates, "the switch is persisted");

    app.modal = Some(Modal::UpdateAvailable {
        release: crate::update::Release {
            version: "0.1.3".to_owned(),
            url: "https://github.com/wyn-cmd/libertum/releases/tag/v0.1.3".to_owned(),
            assets: Vec::new(),
        },
        stage: UpdateStage::Ask,
    });
    let _ = app.update(Message::MuteUpdate(7 * 86_400));
    assert!(app.modal.is_none(), "the prompt closes");
    let saved = Settings::load_from(&path).expect("settings");
    let mute = saved.update_mute.expect("a mute is stored");
    assert_eq!(mute.version, "0.1.3");
    assert!(mute.until.is_some(), "a week is a deadline, not forever");

    app.modal = Some(Modal::UpdateAvailable {
        release: crate::update::Release {
            version: "0.1.3".to_owned(),
            url: "https://github.com/wyn-cmd/libertum/releases/tag/v0.1.3".to_owned(),
            assets: Vec::new(),
        },
        stage: UpdateStage::Ask,
    });
    let _ = app.update(Message::DisableUpdates);
    assert!(app.modal.is_none());
    let saved = Settings::load_from(&path).expect("settings");
    assert!(!saved.check_for_updates);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_update_prompt_follows_a_download_to_its_result() {
    let mut app = app();
    let release = crate::update::Release {
        version: "0.4.0".to_owned(),
        url: "https://github.com/wyn-cmd/libertum/releases/tag/v0.4.0".to_owned(),
        assets: Vec::new(),
    };
    app.modal = Some(Modal::UpdateAvailable {
        release: release.clone(),
        stage: UpdateStage::Working,
    });
    // A failed download keeps the prompt, with the reason and the release page to fall back on.
    let _ = app.update(Message::UpdatePrepared(Err("no network".to_owned())));
    assert!(matches!(
        &app.modal,
        Some(Modal::UpdateAvailable { stage: UpdateStage::Failed(why), .. }) if why == "no network"
    ));
    // A downloaded package shows its command and nothing is staged for quitting.
    let _ = app.update(Message::UpdatePrepared(Ok(
        crate::install::Prepared::Command {
            command: "sudo apt install '/tmp/a.deb'".to_owned(),
            file: PathBuf::from("/tmp/a.deb"),
        },
    )));
    assert!(matches!(
        &app.modal,
        Some(Modal::UpdateAvailable { stage: UpdateStage::Command { command, .. }, .. })
            if command == "sudo apt install '/tmp/a.deb'"
    ));
    assert!(app.staged_update.is_none());
    let _ = app.update(Message::DismissUpdate);
    assert!(app.modal.is_none(), "Close dismisses it");
    // A result that arrives after the prompt was closed is ignored.
    let _ = app.update(Message::UpdatePrepared(Err("late".to_owned())));
    assert!(app.modal.is_none());
}

fn html_fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/html")
        .join(name)
}

fn temp_file(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("libertum-html-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create the folder");
    dir.join(name)
}

#[test]
fn html_opens_pageless_and_keeps_its_page_colour_through_a_save() {
    let mut document =
        libertum_model::Document::from_paragraphs(vec![libertum_model::Paragraph::new(
            libertum_model::BlockId(1),
            "A web page",
        )]);
    document.sections[0].page_colour = Some([0xE1, 0xEE, 0xFA, 0xFF]);
    let path = temp_file("page.html");
    Html::new(document).save(&path).expect("write");
    let mut app = app();
    let _ = app.open_path(path.clone());
    assert!(app.state.pageless, "HTML opens pageless");
    assert_eq!(
        app.file.as_ref(),
        Some(&path),
        "a plain HTML file is opened, not imported"
    );
    assert_eq!(
        app.doc().editor().page_colour(),
        Some([0xE1, 0xEE, 0xFA, 0xFF])
    );
    let _ = app.update(Message::Document(DocumentMsg::PageColour(Some([
        0xFC, 0xE4, 0xE4, 0xFF,
    ]))));
    assert!(app.dirty);
    // The save itself runs on a task; write through the open file's package as it does.
    let mut context = app.file_context.clone().expect("the HTML package");
    assert_eq!(context.format(), Format::Html);
    context.set_document(app.doc().document().clone());
    context.save(&path).expect("save");
    let reopened = Html::open(&path).expect("read");
    assert_eq!(
        reopened.document().sections[0].page_colour,
        Some([0xFC, 0xE4, 0xE4, 0xFF])
    );
    assert_eq!(Format::for_path(&PathBuf::from("a.HTM")), Format::Html);
    assert_eq!(
        ensure_extension(PathBuf::from("book"), Format::Html),
        PathBuf::from("book.html")
    );
}

#[test]
fn an_ao3_download_and_an_epub_open_as_new_unsaved_documents() {
    let download = temp_file("ao3-download.html");
    std::fs::copy(html_fixture("ao3-download.html"), &download).expect("copy");
    let before = std::fs::read(&download).expect("read");
    let mut app = app();
    let _ = app.open_path(download.clone());
    assert!(app.file.is_none(), "an AO3 download is imported");
    assert!(matches!(&app.modal, Some(Modal::Notice { title, .. }) if title == s::IMPORTED_TITLE));
    assert!(app.state.pageless);
    assert_eq!(
        std::fs::read(&download).expect("read"),
        before,
        "the download is untouched"
    );
    app.modal = None;

    let book = libertum_model::Document::from_paragraphs(vec![
        libertum_model::Paragraph::new(libertum_model::BlockId(1), "Chapter One").with_props(
            libertum_model::ParaProps {
                style: libertum_model::StyleId::HEADING_1,
                outline_level: Some(1),
                ..libertum_model::ParaProps::default()
            },
        ),
        libertum_model::Paragraph::new(libertum_model::BlockId(2), "Once upon a time."),
    ]);
    let epub = temp_file("book.epub");
    let bytes = libertum_export::build_epub(
        &book,
        libertum_export::ChapterLevels::default(),
        "Book",
        "en-GB",
    )
    .expect("epub");
    std::fs::write(&epub, bytes).expect("write");
    let _ = app.open_path(epub);
    assert!(app.file.is_none(), "an EPUB is imported");
    let texts = paragraph_texts(&app);
    assert!(texts.iter().any(|t| t == "Once upon a time."), "{texts:?}");
}

#[test]
fn a_chapter_imports_after_the_caret_from_a_file_or_copied_html_and_undoes() {
    let mut app = app();
    let before = paragraph_texts(&app);
    let _ = app.import_chapter_file(&html_fixture("emphasis.html"));
    let after_file = paragraph_texts(&app);
    assert!(
        after_file.len() > before.len(),
        "the file's paragraphs are inserted"
    );
    assert!(app.dirty);
    let _ = app.update(Message::ImportChapterPasted(Some(
        "<h2>Chapter 2</h2><p>Hello <em>there</em>.</p>".to_owned(),
    )));
    let after_paste = paragraph_texts(&app);
    assert!(
        after_paste.iter().any(|t| t == "Hello there."),
        "{after_paste:?}"
    );
    let _ = app.undo();
    assert_eq!(
        paragraph_texts(&app),
        after_file,
        "one undo removes the paste"
    );
    // An empty clipboard says so.
    let _ = app.update(Message::ImportChapterPasted(None));
    assert!(matches!(app.modal, Some(Modal::Error(_))));
    app.modal = None;
    // Compare mode is read-only: importing waits until it is left.
    app.doc_mut().read_only = true;
    let _ = app.update(Message::ImportChapterClipboard);
    assert!(matches!(app.modal, Some(Modal::Error(_))));
}

#[test]
fn plain_html_export_writes_no_styles() {
    let mut document =
        libertum_model::Document::from_paragraphs(vec![libertum_model::Paragraph::new(
            libertum_model::BlockId(1),
            "Plain",
        )]);
    document.sections[0].page_colour = Some([0xF4, 0xB6, 0xB6, 0xFF]);
    let path = temp_file("plain.html");
    write_export(
        ExportFormat::PlainHtml,
        document,
        libertum_export::ChapterLevels::default(),
        "Plain".to_owned(),
        path.clone(),
    )
    .expect("export");
    let text = std::fs::read_to_string(&path).expect("read");
    assert!(text.contains("Plain"));
    assert!(!text.contains("style="), "{text}");
    assert!(!text.contains("<style"), "{text}");
}

#[test]
fn rtf_opens_pageless_docx_paged_and_the_view_menu_toggles() {
    let mut app = app();
    let document = libertum_model::Document::from_paragraphs(vec![libertum_model::Paragraph::new(
        libertum_model::BlockId(1),
        "Some text",
    )]);
    let rtf = std::env::temp_dir().join(format!("libertum-pageless-{}.rtf", std::process::id()));
    std::fs::write(&rtf, Rtf::new(document.clone()).to_bytes().expect("rtf")).expect("write rtf");
    let docx = std::env::temp_dir().join(format!("libertum-pageless-{}.docx", std::process::id()));
    std::fs::write(&docx, Docx::new(document).to_bytes().expect("docx")).expect("write docx");

    // RTF opens in the endless column: no page gap.
    let _ = app.open_path(rtf.clone());
    assert!(app.state.pageless, "an RTF opens pageless");
    assert_eq!(app.metrics().gap, 0.0, "no page gap in a pageless view");

    // The View menu turns it off again: pages with their gap back.
    let _ = app.update(Message::View(ViewAction::Pageless));
    assert!(!app.state.pageless);
    assert!(app.metrics().gap > 0.0, "pages are drawn again");

    // DOCX opens paged...
    let _ = app.open_path(docx.clone());
    assert!(!app.state.pageless, "a DOCX opens paged");
    assert!(app.metrics().gap > 0.0);
    // ...and pageless is one deliberate choice away.
    let _ = app.update(Message::View(ViewAction::Pageless));
    assert!(app.state.pageless, "deliberately enabled for this DOCX");
    assert_eq!(app.metrics().gap, 0.0);

    let _ = std::fs::remove_file(&rtf);
    let _ = std::fs::remove_file(&docx);
}

#[test]
fn find_and_replace_reach_the_document() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    app.canvas_focused = true;
    let _ = app.update(Message::PasteText(Some("cat sat on the cat mat".into())));
    let _ = app.update(Message::OpenFind);
    assert!(app.state.find.open, "the bar opens");
    // Typing the query already selects the first match and counts them all.
    find_typed(&mut app, "cat");
    assert_eq!(app.doc().editor().selection().anchor.offset, 0);
    assert_eq!(app.doc().editor().selection().head.offset, 3);
    assert_eq!(app.state.find.count, Some((Some(1), 2)));
    assert_eq!(s::find_count(Some(1), 2), "1 of 2");

    // Next selects the second match, then wraps to the first.
    let _ = app.update(Message::FindNext);
    assert_eq!(app.doc().editor().selection().head.offset, 18);
    assert_eq!(app.state.find.count, Some((Some(2), 2)));
    let _ = app.update(Message::FindNext);
    assert_eq!(app.doc().editor().selection().head.offset, 3);
    assert_eq!(app.state.find.count, Some((Some(1), 2)));
    // Previous goes back the other way.
    let _ = app.update(Message::FindPrevious);
    assert_eq!(app.doc().editor().selection().head.offset, 18);

    // Replace the selected match, then replace every remaining one.
    let _ = app.update(Message::ReplaceQuery("dog".into()));
    let _ = app.update(Message::ReplaceOne);
    let text = paragraph_texts(&app).join(" / ");
    assert_eq!(text, "cat sat on the dog mat");
    find_typed(&mut app, "cat");
    let _ = app.update(Message::ReplaceAll);
    assert_eq!(paragraph_texts(&app).join(" / "), "dog sat on the dog mat");
    assert_eq!(app.state.find.notice, Some(s::find_replaced(1)));

    // One undo step takes the whole replace-all back.
    app.doc_mut().undo().expect("undo the replace all");
    assert_eq!(paragraph_texts(&app).join(" / "), "cat sat on the dog mat");

    // Escape closes the bar and gives the canvas its keyboard back.
    let _ = app.update(Message::Shortcut(Shortcut::CloseMenu));
    assert!(!app.state.find.open);
    assert!(app.canvas_focused);
    let _ = app.view();
}

#[test]
fn find_reports_when_nothing_matches() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    app.canvas_focused = true;
    let _ = app.update(Message::PasteText(Some("nothing here".into())));
    let _ = app.update(Message::OpenFind);
    find_typed(&mut app, "zebra");
    let _ = app.update(Message::FindNext);
    assert_eq!(app.state.find.notice, Some(s::FIND_NO_MATCHES.to_owned()));
    let _ = app.update(Message::ToggleFindCase);
    assert!(app.state.find.match_case);
    let _ = app.update(Message::ToggleFindWord);
    assert!(app.state.find.whole_word);
}

#[test]
fn autosave_follows_the_setting_and_the_open_document() {
    let mut app = home();
    assert_eq!(app.autosave_interval(), None, "no document, no timer");
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    assert_eq!(app.autosave_interval(), None, "clean document, no timer");
    app.dirty = true;
    assert_eq!(app.autosave_interval(), Some(60), "the default period");
    let rev = app.doc.as_ref().unwrap().document().revision();
    app.autosave_done = Some(rev);
    assert_eq!(
        app.autosave_interval(),
        None,
        "already-snapshotted revision needs no timer"
    );
    app.autosave_done = None;
    app.settings.autosave_secs = 0;
    assert_eq!(app.autosave_interval(), None, "zero switches autosave off");
}

#[test]
fn autosave_skips_an_unchanged_dirty_document() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    app.dirty = true;
    let revision = app.doc().document().revision();
    app.autosave_done = Some(revision);
    let _ = app.update(Message::AutosaveTick);
    assert_eq!(
        app.autosave_pending, None,
        "the same revision already has a snapshot"
    );
    assert_eq!(app.autosave_done, Some(revision));
}

#[test]
fn autosave_waits_one_tick_while_the_writer_is_typing_then_saves() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    app.window_focused = true;
    app.dirty = true;
    app.caret_activity = Instant::now();
    let _ = app.update(Message::AutosaveTick);
    assert!(app.autosave_deferred, "typing just now: put off");
    assert_eq!(app.autosave_pending, None, "nothing was written");
    // Still typing at the next tick: it saves anyway, so nonstop typing is not unprotected.
    app.caret_activity = Instant::now();
    let _ = app.update(Message::AutosaveTick);
    assert!(!app.autosave_deferred);
    assert!(app.autosave_pending.is_some(), "the second tick saves");
}

#[test]
fn autosave_saves_at_once_when_the_writer_has_paused_or_left_the_window() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    app.window_focused = true;
    app.dirty = true;
    app.caret_activity = Instant::now() - AUTOSAVE_QUIET - Duration::from_secs(1);
    let _ = app.update(Message::AutosaveTick);
    assert!(app.autosave_pending.is_some(), "paused: saved at once");

    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    app.window_focused = true;
    app.dirty = true;
    app.caret_activity = Instant::now();
    let _ = app.update(Message::WindowFocus(false));
    assert!(
        app.autosave_pending.is_some(),
        "leaving the window snapshots at once even mid-typing"
    );
}

#[test]
fn a_recovery_snapshot_is_offered_and_restored() {
    let dir = std::env::temp_dir().join(format!("libertum-recovery-app-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let document = libertum_model::Document::from_paragraphs(vec![libertum_model::Paragraph::new(
        libertum_model::BlockId(1),
        "Recovered words",
    )]);
    let old = std::path::Path::new("C:/books/novel.odt");
    recovery::write_as(&dir, CRASHED_WINDOW, document.clone(), Some(old)).expect("a snapshot");

    let mut app = home();
    app.recovery_dir = dir.clone();
    app.check_recovery();
    assert!(
        matches!(app.modal, Some(Modal::Recovery)),
        "the prompt is offered on the home screen"
    );

    let _ = app.update(Message::ModalChoice(ModalChoice::Restore));
    assert_eq!(
        app.doc()
            .document()
            .paragraph_at(0)
            .expect("paragraph")
            .text(),
        "Recovered words"
    );
    assert!(app.dirty, "a recovered document stays unsaved");
    assert_eq!(
        app.file.as_deref(),
        Some(old),
        "Save writes back to its file"
    );
    assert!(recovery::load(&dir).is_none(), "the snapshot is consumed");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn discarding_a_recovery_snapshot_deletes_it() {
    let dir = std::env::temp_dir().join(format!("libertum-recovery-drop-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let document = libertum_model::Document::from_paragraphs(vec![libertum_model::Paragraph::new(
        libertum_model::BlockId(1),
        "Not wanted",
    )]);
    recovery::write_as(&dir, CRASHED_WINDOW, document.clone(), None).expect("a snapshot");

    let mut app = home();
    app.recovery_dir = dir.clone();
    app.check_recovery();
    let _ = app.update(Message::ModalChoice(ModalChoice::Discard));
    assert!(app.doc.is_none(), "still on the home screen");
    assert!(recovery::load(&dir).is_none(), "the snapshot is gone");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn opening_and_saving_remember_recent_files() {
    let mut opened = home();
    let dir = std::env::temp_dir().join(format!("libertum-recent-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let document = libertum_model::Document::from_paragraphs(vec![libertum_model::Paragraph::new(
        libertum_model::BlockId(1),
        "Recent words",
    )]);
    let write = |name: &str, document: &libertum_model::Document| {
        let path = dir.join(name);
        std::fs::write(&path, Odt::new(document.clone()).to_bytes().expect("odt")).expect("write");
        path
    };
    let first = write("first.odt", &document);
    let second = write("second.odt", &document);

    let _ = opened.open_path(first.clone());
    assert_eq!(opened.settings.recent_files, vec![first.clone()]);
    let _ = opened.open_path(second.clone());
    assert_eq!(
        opened.settings.recent_files,
        vec![second.clone(), first.clone()],
        "newest first"
    );
    let _ = opened.open_path(first.clone());
    assert_eq!(
        opened.settings.recent_files,
        vec![first.clone(), second.clone()],
        "re-opening moves a file up without duplicating it"
    );

    for index in 0..10 {
        opened.remember_recent(&dir.join(format!("file-{index}.odt")));
    }
    assert_eq!(opened.settings.recent_files.len(), 8, "the list is capped");
    assert_eq!(opened.settings.recent_files[0], dir.join("file-9.odt"));

    // The home screen draws the list, and choosing an entry opens it.
    let mut browsing = home();
    browsing.settings.recent_files = opened.settings.recent_files.clone();
    let _ = browsing.view();
    let _ = browsing.update(Message::OpenRecent(first.clone()));
    assert_eq!(browsing.file.as_deref(), Some(first.as_path()));

    // With unsaved changes, choosing a recent file asks first.
    let mut busy = app();
    busy.canvas_focused = true;
    let _ = busy.update(Message::PasteText(Some("changed".into())));
    assert!(busy.dirty);
    let _ = busy.update(Message::OpenRecent(second.clone()));
    assert!(
        matches!(busy.modal, Some(Modal::Unsaved { .. })),
        "the unsaved-changes prompt comes first"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn settings_open_from_the_start_screen_and_their_page_defaults_apply_to_the_next_document() {
    use crate::settings::{NewMargins, NewOrientation, NewPaper};
    let mut app = home();
    assert!(app.doc.is_none());
    let _ = app.update(Message::OpenSettings);
    assert!(app.settings_open);
    let _ = app.view();
    let _ = app.update(Message::SetNewPaper(NewPaper::Legal));
    let _ = app.update(Message::SetNewOrientation(NewOrientation::Landscape));
    let _ = app.update(Message::SetNewMargins(NewMargins::Wide));
    let _ = app.update(Message::CloseSettings);
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    let page = app
        .doc
        .as_ref()
        .expect("document")
        .editor()
        .document()
        .sections[0]
        .page;
    assert_eq!(page.paper, libertum_model::PaperSize::Legal);
    assert_eq!(page.orientation, libertum_model::Orientation::Landscape);
    assert_eq!(page.margins, libertum_model::Margins::uniform(108.0));
}

#[test]
fn the_ao3_beta_reader_shows_the_chapters_and_its_highlights_and_corrections_edit_the_document() {
    use libertum_model::{BlockId, Document, Paragraph};
    let mut app = app();
    let mut heading = Paragraph::new(BlockId(1), "One");
    heading.props.outline_level = Some(1);
    let body = Paragraph::new(BlockId(2), "Mara walked the harbour road.");
    let (view, _events) =
        crate::docview::DocView::open(Document::from_paragraphs(vec![heading, body]));
    app.doc = Some(view);
    let original_scroll = app.scroll;

    let _ = app.update(Message::OpenBeta);
    assert!(app.beta.is_some(), "the reader opens");
    assert!(
        app.doc().read_only && app.doc().pageless,
        "read-only and pageless"
    );
    let _ = app.view();

    // Editing is blocked: typing does nothing to the reader.
    let before = app
        .doc()
        .document()
        .paragraphs()
        .map(|p| p.text().to_owned())
        .collect::<Vec<_>>();
    let _ = app.update(Message::PasteText(Some("typed".into())));
    let after = app
        .doc()
        .document()
        .paragraphs()
        .map(|p| p.text().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(before, after);

    // Select "harbour" in the reader.
    let reader_block = app
        .doc()
        .document()
        .paragraphs()
        .find(|p| p.text() == "Mara walked the harbour road.")
        .expect("paragraph")
        .id;
    let start = "Mara walked the ".len();
    let selection = (
        libertum_editor::DocPosition {
            block: reader_block,
            offset: start,
        },
        libertum_editor::DocPosition {
            block: reader_block,
            offset: start + "harbour".len(),
        },
    );
    app.doc.as_mut().expect("doc").move_caret(|ed| {
        ed.set_selection(selection.0, selection.1);
    });
    // Right-clicking the selected words keeps them selected for the menu.
    let rects = app.doc().selection_rects_on(0..1);
    let rect = rects.first().expect("a highlighted line");
    let _ = app.update(right_click(
        rect.x + rect.width / 2.0,
        rect.y + rect.height / 2.0,
    ));
    assert!(matches!(
        app.context_menu.as_ref().map(|m| &m.target),
        Some(crate::toolbar::ContextMenuTarget::Reader)
    ));
    let _ = app.view();

    let _ = app.update(Message::BetaHighlight(Some([255, 235, 59, 255])));
    let original = &app.beta.as_ref().expect("reader").original;
    let paragraph = original.document().paragraph(BlockId(2)).expect("p");
    let highlighted = paragraph
        .runs()
        .iter()
        .any(|run| run.format.highlight.is_some_and(|h| h.is_some()));
    assert!(highlighted, "the writer's paragraph is highlighted");
    assert!(app.dirty, "the document counts as changed");

    // Correct it.
    let reader_block = app
        .doc()
        .document()
        .paragraphs()
        .find(|p| p.text() == "Mara walked the harbour road.")
        .expect("paragraph")
        .id;
    app.doc.as_mut().expect("doc").move_caret(|ed| {
        ed.set_selection(
            libertum_editor::DocPosition {
                block: reader_block,
                offset: start,
            },
            libertum_editor::DocPosition {
                block: reader_block,
                offset: start + "harbour".len(),
            },
        );
    });
    let _ = app.update(Message::BetaCorrectOpen);
    let _ = app.view();
    let _ = app.update(Message::BetaCorrectText("quay".into()));
    let _ = app.update(Message::BetaCorrectApply);
    assert_eq!(
        app.beta
            .as_ref()
            .expect("reader")
            .original
            .document()
            .paragraph(BlockId(2))
            .expect("p")
            .text(),
        "Mara walked the quay road."
    );
    assert!(
        app.doc()
            .document()
            .paragraphs()
            .any(|p| p.text() == "Mara walked the quay road."),
        "the reader is drawn again from the corrected text"
    );

    // Going back puts the writer's own view back, corrections kept.
    let _ = app.update(Message::BetaClose);
    assert!(app.beta.is_none());
    assert!(!app.doc().read_only);
    assert_eq!(app.scroll, original_scroll);
    assert_eq!(
        app.doc()
            .document()
            .paragraph(BlockId(2))
            .expect("p")
            .text(),
        "Mara walked the quay road."
    );
}

#[test]
fn the_beta_readers_own_settings_open_with_the_shortcut_and_switch_the_browser() {
    use libertum_model::{BlockId, Document, Paragraph};
    let mut app = app();
    let (view, _events) =
        crate::docview::DocView::open(Document::from_paragraphs(vec![Paragraph::new(
            BlockId(1),
            "Text",
        )]));
    app.doc = Some(view);
    let _ = app.update(Message::OpenBeta);
    let _ = app.update(Message::Shortcut(crate::shortcuts::Shortcut::Settings));
    assert!(
        app.beta.as_ref().expect("reader").settings_open,
        "its own settings"
    );
    assert!(!app.settings_open, "not the normal Settings window");
    let _ = app.view();
    let _ = app.update(Message::SetBetaBrowser(crate::beta::Browser::Safari));
    assert_eq!(app.settings.beta_browser, crate::beta::Browser::Safari);
    let _ = app.update(Message::Shortcut(crate::shortcuts::Shortcut::CloseMenu));
    assert!(
        !app.beta.as_ref().expect("reader").settings_open,
        "Escape closes them"
    );
    // Closing the document leaves the reader first.
    let _ = app.update(Message::Shortcut(crate::shortcuts::Shortcut::CloseDocument));
    assert!(app.beta.is_none());
}

#[test]
fn the_settings_window_changes_settings_and_applies_them() {
    let mut app = home();
    let _ = app.update(Message::OpenSettings);
    assert!(app.settings_open, "the window opens");
    let _ = app.view();

    let _ = app.update(Message::SetTheme(ThemePreference::Dark));
    assert_eq!(app.settings.theme, ThemePreference::Dark);
    assert_eq!(
        app.theme_preference,
        ThemePreference::Dark,
        "applied at once"
    );

    let _ = app.update(Message::SetDefaultFormat(DefaultFormat::Markdown));
    assert_eq!(app.settings.default_format, DefaultFormat::Markdown);

    let _ = app.update(Message::SetAutosave(30));
    assert_eq!(app.settings.autosave_secs, 30);

    let _ = app.update(Message::SetUnits(UnitsPreference::Inches));
    assert_eq!(app.settings.units, UnitsPreference::Inches);
    assert_eq!(app.state.units, Units::Inches, "the inspector follows");

    let _ = app.update(Message::CloseSettings);
    assert!(!app.settings_open);

    // The default format names a new document.
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    assert!(
        app.title().starts_with("Untitled.md"),
        "a new document follows the default format: {}",
        app.title()
    );
}

#[test]
fn a_dropped_document_opens_and_other_files_are_ignored() {
    let dir = std::env::temp_dir().join(format!("libertum-drop-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let document = libertum_model::Document::from_paragraphs(vec![libertum_model::Paragraph::new(
        libertum_model::BlockId(1),
        "Dropped words",
    )]);
    let odt = dir.join("dropped.odt");
    std::fs::write(&odt, Odt::new(document).to_bytes().expect("odt")).expect("write odt");

    let mut dropped = home();
    let _ = dropped.update(Message::FileDropped(odt.clone()));
    assert_eq!(
        dropped.doc().document().paragraph_at(0).expect("p").text(),
        "Dropped words"
    );
    assert_eq!(dropped.file.as_deref(), Some(odt.as_path()));

    // A file the app does not read is ignored rather than shown as an error.
    let other = dir.join("notes.txt");
    std::fs::write(&other, b"text").expect("write");
    let mut fresh = home();
    let _ = fresh.update(Message::FileDropped(other));
    assert!(fresh.doc.is_none(), "only document formats open");

    // Dropping onto a document with unsaved changes asks first.
    let mut busy = app();
    busy.canvas_focused = true;
    let _ = busy.update(Message::PasteText(Some("changed".into())));
    let _ = busy.update(Message::FileDropped(odt.clone()));
    assert!(matches!(busy.modal, Some(Modal::Unsaved { .. })));
    assert_eq!(busy.file, None, "nothing opened yet");
    let _ = std::fs::remove_dir_all(&dir);
}

fn right_click(x_pt: f32, y_pt: f32) -> Message {
    Message::Canvas(CanvasEvent::ContextMenu {
        page: 0,
        x_pt,
        y_pt,
        x: 300.0,
        y: 200.0,
    })
}

#[test]
fn right_clicking_selected_text_keeps_the_selection_and_the_menu_stays_until_a_click_elsewhere() {
    let mut app = app();
    app.canvas_focused = true;
    let _ = app.update(Message::SelectAll);
    assert!(app.doc().editor().has_selection());
    let selected = app.doc().editor().selected_text();
    let rects = app.doc().selection_rects_on(0..1);
    let r = rects.first().expect("a highlighted line");
    let (x, y) = (r.x + r.width / 2.0, r.y + r.height / 2.0);
    let _ = app.update(right_click(x, y));
    assert!(app.context_menu.is_some(), "the menu opens");
    assert_eq!(
        app.doc().editor().selected_text(),
        selected,
        "the selection stays"
    );
    let _ = app.view();

    // A right-click away from the selection places the caret there, as before.
    let _ = app.update(Message::Canvas(CanvasEvent::Pointer {
        page: 0,
        x_pt: x,
        y_pt: y,
        clicks: 1,
        extend: false,
        command: false,
    }));
    assert!(
        app.context_menu.is_none(),
        "a click elsewhere closes the menu"
    );
}

#[test]
fn right_click_opens_the_menu_for_what_is_under_the_pointer() {
    let mut app = app();
    let _ = app.update(right_click(150.0, 120.0));
    assert!(
        matches!(
            app.context_menu.as_ref().map(|menu| &menu.target),
            Some(crate::toolbar::ContextMenuTarget::Text { .. })
        ),
        "text commands over body text"
    );
    let _ = app.view();

    // Choosing a command runs it and closes the menu.
    let _ = app.update(Message::SelectAll);
    assert!(app.context_menu.is_none());
    let _ = app.update(right_click(150.0, 120.0));
    assert!(app.context_menu.is_some());
    // A left click anywhere else lands on the backdrop, which sends CloseMenu.
    let _ = app.update(Message::CloseMenu);
    assert!(
        app.context_menu.is_none(),
        "a click elsewhere closes the right-click menu"
    );
    let _ = app.update(right_click(150.0, 120.0));
    assert!(app.context_menu.is_some());
    let _ = app.update(Message::Shortcut(Shortcut::CloseMenu));
    assert!(app.context_menu.is_none(), "Escape closes it");
}

#[test]
fn right_click_in_a_table_offers_the_table_commands() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    let _ = app.update(Message::Insert(InsertAction::Table));
    let caret = app.doc().caret_rect().expect("a caret in the first cell");
    let _ = app.update(right_click(caret.x + 1.0, caret.y + caret.height * 0.5));
    assert!(
        matches!(
            app.context_menu.as_ref().map(|menu| &menu.target),
            Some(crate::toolbar::ContextMenuTarget::Table { .. })
        ),
        "table commands over a cell"
    );
    let _ = app.update(Message::Table(TableAction::InsertRowBelow));
    assert!(app.context_menu.is_none());
    let rows = app
        .doc()
        .document()
        .body()
        .iter()
        .find_map(|block| block.as_table())
        .expect("table")
        .rows
        .len();
    assert_eq!(rows, 4, "the menu command reached the table");
}

#[test]
fn right_click_on_an_image_offers_the_image_commands() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    let media = libertum_formats_common::media::sample_png(400, 300).expect("png");
    let path = std::env::temp_dir().join(format!("libertum-image-menu-{}.png", std::process::id()));
    std::fs::write(&path, media.bytes()).expect("write");
    let _ = app.insert_image_from(&path);
    let _ = std::fs::remove_file(&path);
    let block = app.doc().editor().caret().block;
    let caret = app
        .doc()
        .caret_rect()
        .expect("a caret in the image's paragraph");
    let _ = app.update(right_click(caret.x + 1.0, caret.y + caret.height * 0.5));
    match app.context_menu.as_ref().map(|menu| &menu.target) {
        Some(crate::toolbar::ContextMenuTarget::Image {
            block: found,
            index,
        }) => {
            assert_eq!(*found, block);
            assert_eq!(*index, 0);
        }
        _ => panic!("image commands over an image"),
    }
    let before = images_of(&app, block)[0].width_pt;
    let _ = app.update(Message::ImageStep(block, 0, 1));
    assert!(images_of(&app, block)[0].width_pt > before);
}

#[test]
fn a_native_document_keeps_its_pageless_view_and_zoom() {
    let dir = std::env::temp_dir().join(format!("libertum-native-app-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("novel.lbtd");
    let document = libertum_model::Document::from_paragraphs(vec![libertum_model::Paragraph::new(
        libertum_model::BlockId(1),
        "Native words",
    )]);
    let mut writer = FileContext::new(Format::Native, document.clone());
    writer.set_document(document);
    writer.set_view(ViewState {
        pageless: true,
        zoom_percent: 125,
        caret: None,
    });
    writer.save(&path).expect("save");
    assert_eq!(Format::for_path(&path), Format::Native);
    assert_eq!(
        ensure_extension(path.clone(), Format::Docx),
        path,
        "a .lbtd name is kept, not rewritten"
    );

    let (context, read, warnings) = FileContext::open(&path).expect("open");
    assert!(warnings.is_empty());
    assert_eq!(
        read.paragraph_at(0).expect("paragraph").text(),
        "Native words"
    );
    assert_eq!(
        context.view(),
        Some(ViewState {
            pageless: true,
            zoom_percent: 125,
            caret: None,
        })
    );

    // Opening it in the app applies the view it was saved with.
    let mut app = home();
    let _ = app.update(Message::OpenRecent(path.clone()));
    assert_eq!(
        app.doc()
            .document()
            .paragraph_at(0)
            .expect("paragraph")
            .text(),
        "Native words"
    );
    assert!(app.state.pageless, "opened pageless, as it was saved");
    assert_eq!(app.state.zoom, Zoom::Percent(125));
    assert_eq!(app.file.as_deref(), Some(path.as_path()));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A saved `.lbtd` in a fresh folder, read paged at 100%, with a checklist.
fn native_file_for_view_tests(name: &str) -> PathBuf {
    let dir = synced_folder(name);
    let path = dir.join("novel.lbtd");
    let document = two_chapter_document();
    let mut list = libertum_model::Checklist::default();
    list.add("Mara hides the ledger").expect("item");
    let mut writer = FileContext::new(Format::Native, document);
    writer.set_checklist(list);
    writer.set_view(ViewState {
        pageless: false,
        zoom_percent: 100,
        caret: None,
    });
    writer.save(&path).expect("save");
    path
}

fn view_of(path: &std::path::Path) -> ViewState {
    FileContext::open(path)
        .expect("open")
        .0
        .view()
        .expect("a native view")
}

#[test]
fn leaving_a_native_document_keeps_the_view_it_was_last_read_in() {
    let path = native_file_for_view_tests("view-kept");
    let mut app = home();
    let _ = app.update(Message::OpenRecent(path.clone()));
    assert!(!app.state.pageless);
    let content_before = FileContext::open(&path).expect("open").1;
    let history_before = libertum_library::versions(&path).len();

    let _ = app.update(Message::View(ViewAction::Pageless));
    let _ = app.update(Message::ZoomSet(150));
    assert!(!app.dirty, "a view change is not an edit");
    app.go_home();

    let view = view_of(&path);
    assert!(view.pageless, "remembered as pageless");
    assert_eq!(view.zoom_percent, 150);
    let (context, content_after, _) = FileContext::open(&path).expect("open");
    assert_eq!(content_after, content_before, "the text is untouched");
    assert_eq!(
        context.checklist(&path).items().len(),
        1,
        "so is the checklist"
    );
    assert_eq!(
        libertum_library::versions(&path).len(),
        history_before,
        "a view change adds no version to the history"
    );

    // Opening it again gives the same view back.
    let _ = app.update(Message::OpenRecent(path));
    assert!(app.state.pageless);
    assert_eq!(app.state.zoom, Zoom::Percent(150));
}

/// A native file whose caret was last in the second chapter's text.
fn native_file_with_caret(name: &str, caret: libertum_native::Caret) -> PathBuf {
    let dir = synced_folder(name);
    let path = dir.join("novel.lbtd");
    let mut writer = FileContext::new(Format::Native, two_chapter_document());
    writer.set_view(ViewState {
        pageless: false,
        zoom_percent: 100,
        caret: Some(caret),
    });
    writer.save(&path).expect("save");
    path
}

fn caret_of(app: &App) -> (u64, usize) {
    let caret = app.doc().editor().caret();
    (caret.block.0, caret.offset)
}

#[test]
fn a_native_document_opens_where_the_writer_left_off() {
    let path = native_file_with_caret(
        "caret-open",
        libertum_native::Caret {
            block: 4,
            offset: 11,
        },
    );
    let mut app = home();
    let _ = app.update(Message::OpenRecent(path));
    assert_eq!(caret_of(&app), (4, 11));
    assert!(
        app.reveal_caret_pending,
        "and the view scrolls to it once the layout has reached it"
    );
}

#[test]
fn a_saved_caret_that_no_longer_exists_opens_at_the_top_without_trouble() {
    for (name, caret) in [
        (
            "caret-gone",
            libertum_native::Caret {
                block: 999,
                offset: 0,
            },
        ),
        (
            "caret-far",
            libertum_native::Caret {
                block: 4,
                offset: 9999,
            },
        ),
    ] {
        let path = native_file_with_caret(name, caret);
        let mut app = home();
        let _ = app.update(Message::OpenRecent(path));
        assert_eq!(caret_of(&app), (1, 0), "{name}: the start of the document");
        assert!(!app.reveal_caret_pending);
    }
    // Other formats never had one: they open at the top as before.
    let dir = synced_folder("caret-docx");
    let docx = dir.join("novel.docx");
    FileContext::new(Format::Docx, two_chapter_document())
        .save(&docx)
        .expect("save");
    let mut app = home();
    let _ = app.update(Message::OpenRecent(docx));
    assert_eq!(caret_of(&app), (1, 0));
}

#[test]
fn leaving_a_native_document_keeps_where_the_caret_was() {
    let path = native_file_for_view_tests("caret-kept");
    let mut app = home();
    let _ = app.update(Message::OpenRecent(path.clone()));
    assert_eq!(caret_of(&app), (1, 0));
    app.doc
        .as_mut()
        .expect("doc")
        .move_caret(|ed| ed.move_doc_end(false));
    let (block, offset) = caret_of(&app);
    assert_ne!((block, offset), (1, 0));
    assert!(!app.dirty, "moving the caret is not an edit");
    app.go_home();
    assert_eq!(
        view_of(&path).caret,
        Some(libertum_native::Caret { block, offset })
    );

    // The next open carries on from there.
    let _ = app.update(Message::OpenRecent(path));
    assert_eq!(caret_of(&app), (block, offset));
}

#[test]
fn a_native_file_is_left_alone_when_the_view_did_not_change() {
    let path = native_file_for_view_tests("view-same");
    let before = std::fs::read(&path).expect("read");
    let mut app = home();
    let _ = app.update(Message::OpenRecent(path.clone()));
    // Away and back to where it started.
    let _ = app.update(Message::View(ViewAction::Pageless));
    let _ = app.update(Message::View(ViewAction::Pageless));
    app.go_home();
    assert_eq!(std::fs::read(&path).expect("read"), before);
}

#[test]
fn a_view_change_is_not_written_over_unsaved_edits_or_a_file_changed_elsewhere() {
    // Unsaved edits: Don't Save means the file stays as it is.
    let path = native_file_for_view_tests("view-dirty");
    let before = std::fs::read(&path).expect("read");
    let mut app = home();
    let _ = app.update(Message::OpenRecent(path.clone()));
    let _ = app.update(Message::View(ViewAction::Pageless));
    app.dirty = true;
    app.go_home();
    assert_eq!(std::fs::read(&path).expect("read"), before);

    // Another device saved a different version meanwhile.
    let path = native_file_for_view_tests("view-elsewhere");
    let mut app = home();
    let _ = app.update(Message::OpenRecent(path.clone()));
    let _ = app.update(Message::View(ViewAction::Pageless));
    let theirs = Native::new(Document::from_paragraphs(vec![
        libertum_model::Paragraph::new(libertum_model::BlockId(1), "Written on another machine"),
    ]))
    .to_bytes()
    .expect("bytes");
    std::fs::write(&path, &theirs).expect("write");
    app.go_home();
    assert_eq!(
        std::fs::read(&path).expect("read"),
        theirs,
        "their version is not overwritten"
    );
}

#[test]
fn closing_the_window_keeps_the_view_too() {
    let path = native_file_for_view_tests("view-close");
    let mut app = home();
    let _ = app.update(Message::OpenRecent(path.clone()));
    let _ = app.update(Message::View(ViewAction::Pageless));
    app.persist_view();
    assert!(view_of(&path).pageless);
    // Asking again changes nothing.
    let once = std::fs::read(&path).expect("read");
    app.persist_view();
    assert_eq!(std::fs::read(&path).expect("read"), once);
}

#[test]
fn the_native_format_can_be_the_default_for_new_documents() {
    let mut app = home();
    let _ = app.update(Message::SetDefaultFormat(DefaultFormat::Native));
    assert_eq!(app.settings.default_format, DefaultFormat::Native);
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    assert!(
        app.title().starts_with("Untitled.lbtd"),
        "a new document follows the default format: {}",
        app.title()
    );
}

#[test]
fn the_performance_overlay_is_off_until_switched_on_in_settings() {
    let mut app = app();
    assert!(!app.settings.show_performance);
    // Hidden: the canvas is drawn without the pill.
    let _ = app.view();
    let _ = app.update(Message::SetShowPerformance(true));
    assert!(app.settings.show_performance);
    // A fresh counter: it starts measuring rather than showing a stale rate.
    assert!(app.fps.label().is_none());
    let _ = app.view();
    let _ = app.update(Message::SetShowPerformance(false));
    assert!(!app.settings.show_performance);
}

#[test]
fn antialiasing_is_a_setting_that_changes_how_strips_are_keyed() {
    let _lock = crate::docview::lock_previews_for_test();
    let mut app = app();
    assert!(app.settings.antialiasing);
    assert!(crate::docview::antialias());
    let doc = libertum_layout::spike::generate_model_document(2, 3);
    let mut st = libertum_layout::LayoutState::from_document(
        &doc,
        libertum_layout::PageGeometry::a4(),
        libertum_layout::LayoutOptions::default(),
    );
    st.paginate_until(1);
    let smooth = crate::docview::plan_bands(&st, 0, 1.0).expect("plan");
    let _ = app.update(Message::SetAntialiasing(false));
    assert!(!app.settings.antialiasing);
    assert!(!crate::docview::antialias());
    let hard = crate::docview::plan_bands(&st, 0, 1.0).expect("plan");
    assert_ne!(smooth.keys, hard.keys, "pages are redrawn when it changes");
    let _ = app.view();
    let _ = app.update(Message::SetAntialiasing(true));
    assert!(crate::docview::antialias());
    assert_eq!(
        crate::docview::plan_bands(&st, 0, 1.0).expect("plan").keys,
        smooth.keys
    );
}

#[test]
fn page_previews_are_off_until_the_setting_turns_them_on() {
    let _lock = crate::docview::lock_previews_for_test();
    let mut app = app();
    assert!(!app.settings.page_previews);
    let _ = app.view();
    let _ = app.update(Message::SetPagePreviews(true));
    assert!(app.settings.page_previews);
    assert!(crate::docview::preview_factor() > 0.0);
    let _ = app.view();
    let _ = app.update(Message::SetPagePreviews(false));
    assert!(!app.settings.page_previews);
    assert_eq!(crate::docview::preview_factor(), 0.0);
}

#[test]
fn the_window_icon_follows_the_theme() {
    let mut app = home();
    assert_eq!(app.icon_scheme, Scheme::Light);
    let _ = app.update(Message::SystemTheme(theme::Mode::Dark));
    assert_eq!(app.icon_scheme, Scheme::Dark);
    let _ = app.update(Message::SetTheme(ThemePreference::Light));
    assert_eq!(app.icon_scheme, Scheme::Light, "the app's own theme wins");
    let _ = app.update(Message::SetTheme(ThemePreference::System));
    assert_eq!(app.icon_scheme, Scheme::Dark);
    // No live signal: the theme read from the desktop decides.
    let _ = app.update(Message::SystemTheme(theme::Mode::None));
    assert_eq!(app.icon_scheme, Scheme::Light);
    let _ = app.update(Message::FallbackTheme(Some(true)));
    assert_eq!(app.icon_scheme, Scheme::Dark);
}

#[test]
fn the_page_theme_is_a_view_only_setting_that_recolours_the_strips() {
    let _lock = crate::docview::lock_previews_for_test();
    let mut app = app();
    assert_eq!(app.settings.page_theme, PageTheme::Document);
    let colour = app.doc().editor().page_colour();
    let dirty = app.dirty;
    let mut st = libertum_layout::LayoutState::from_document(
        app.doc().editor().document(),
        libertum_layout::PageGeometry::a4(),
        libertum_layout::LayoutOptions::default(),
    );
    st.paginate_until(1);
    let plain = crate::docview::plan_bands_with(&st, 0, 1.0, PageTheme::Document).expect("plan");
    let dark = crate::docview::plan_bands_with(&st, 0, 1.0, PageTheme::Dark).expect("plan");
    let sepia = crate::docview::plan_bands_with(&st, 0, 1.0, PageTheme::Sepia).expect("plan");
    assert_ne!(plain.keys, dark.keys, "a theme change redraws the pages");
    assert_ne!(dark.keys, sepia.keys);

    let _ = app.update(Message::SetPageTheme(PageTheme::Dark));
    assert_eq!(app.settings.page_theme, PageTheme::Dark);
    assert_eq!(crate::docview::page_theme(), PageTheme::Dark);
    let _ = app.view();
    // View only: the document, its colour and its unsaved state are untouched.
    assert_eq!(app.doc().editor().page_colour(), colour);
    assert_eq!(app.dirty, dirty);
    let _ = app.update(Message::SetPageTheme(PageTheme::Document));
    assert_eq!(crate::docview::page_theme(), PageTheme::Document);
}

#[test]
fn the_frame_rate_counter_reports_a_rate() {
    let mut app = app();
    app.settings.show_performance = true;
    let start = Instant::now();
    for frame in 0..40u32 {
        let _ = app.update(Message::FpsFrame(
            start + Duration::from_millis(u64::from(frame) * 16),
        ));
    }
    assert!(
        app.fps.label().is_some(),
        "a rate is known after two windows"
    );
    let _ = app.view();
}

#[test]
fn ctrl_w_goes_home_and_asks_about_unsaved_changes() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    assert!(app.doc.is_some());
    let _ = app.update(Message::Shortcut(Shortcut::CloseDocument));
    assert!(app.doc.is_none(), "a clean document goes straight home");
    assert!(app.file.is_none());

    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    app.canvas_focused = true;
    let _ = app.update(Message::PasteText(Some("edited".into())));
    let _ = app.update(Message::Shortcut(Shortcut::CloseDocument));
    assert!(matches!(app.modal, Some(Modal::Unsaved { .. })));
    assert!(
        app.doc.is_some(),
        "nothing closes until the prompt is answered"
    );
    let _ = app.update(Message::ModalChoice(ModalChoice::Cancel));
    assert!(app.doc.is_some(), "Cancel keeps the document");
    let _ = app.update(Message::Shortcut(Shortcut::CloseDocument));
    let _ = app.update(Message::ModalChoice(ModalChoice::Discard));
    assert!(app.doc.is_none(), "Discard closes it");
}

#[test]
fn ctrl_n_goes_home_to_pick_a_template() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    assert!(app.doc.is_some());
    let _ = app.update(Message::Shortcut(Shortcut::NewDocument));
    assert!(app.doc.is_none(), "a clean document goes straight home");

    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    app.canvas_focused = true;
    let _ = app.update(Message::PasteText(Some("edited".into())));
    let _ = app.update(Message::Shortcut(Shortcut::NewDocument));
    assert!(matches!(app.modal, Some(Modal::Unsaved { .. })));
    assert!(app.doc.is_some(), "unsaved work is never dropped silently");

    // On the home screen itself it does nothing.
    let mut app = home();
    let _ = app.update(Message::Shortcut(Shortcut::NewDocument));
    assert!(app.doc.is_none());
    assert!(app.modal.is_none());
}

#[test]
fn ctrl_alt_digits_set_heading_styles() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    app.canvas_focused = true;
    for (level, style) in [
        (1, ParagraphStyle::Heading1),
        (2, ParagraphStyle::Heading2),
        (4, ParagraphStyle::Heading4),
        (0, ParagraphStyle::Body),
    ] {
        let _ = app.update(Message::Shortcut(Shortcut::Heading(level)));
        assert_eq!(app.state.format.paragraph_style, Mixed::Value(style));
    }
}

#[test]
fn page_colour_and_watermark_follow_the_format_a_save_would_use() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    let both = |app: &App| (app.state.keeps_page_colour, app.state.keeps_watermark);
    for (format, expected) in [
        (DefaultFormat::Docx, (true, true)),
        (DefaultFormat::Odt, (true, true)),
        (DefaultFormat::Native, (true, true)),
        (DefaultFormat::Rtf, (false, false)),
        (DefaultFormat::Markdown, (false, false)),
    ] {
        let _ = app.update(Message::SetDefaultFormat(format));
        assert_eq!(both(&app), expected, "new document, default {format:?}");
    }
    // A saved file's own format wins over the Settings default.
    let _ = app.update(Message::SetDefaultFormat(DefaultFormat::Rtf));
    for (name, expected) in [
        ("a.docx", (true, true)),
        ("a.odt", (true, true)),
        ("a.lbtd", (true, true)),
        ("a.html", (true, false)),
        ("a.rtf", (false, false)),
        ("a.md", (false, false)),
    ] {
        app.file = Some(std::path::PathBuf::from(name));
        app.refresh_format();
        assert_eq!(both(&app), expected, "{name}");
    }
}

fn language_temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("libertum-language-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create the folder");
    dir.join(name)
}

#[test]
fn each_document_keeps_its_own_language() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    // A new document is stamped with the Settings default, so the file keeps it.
    assert_eq!(app.spell_language(), Some(spell::Language::British));
    assert_eq!(app.doc().editor().language(), Some("en-GB"));

    let _ = app.update(Message::Document(DocumentMsg::Language(
        DocLanguage::American,
    )));
    assert_eq!(app.spell_language(), Some(spell::Language::American));
    assert_eq!(app.state.document.language, DocLanguage::American);
    assert_eq!(app.doc().editor().language(), Some("en-US"));
    assert_eq!(
        app.settings.spellcheck_language,
        spell::Language::British,
        "the choice belongs to the document, not to Settings"
    );
    assert!(app.dirty, "the file now differs from what is on disk");

    // Another document starts from the default again.
    let _ = app.update(Message::Shortcut(Shortcut::CloseDocument));
    let _ = app.update(Message::ModalChoice(ModalChoice::Discard));
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    assert_eq!(app.spell_language(), Some(spell::Language::British));

    // The Settings default only touches documents that do not say.
    let _ = app.update(Message::SetSpellLanguage(spell::Language::American));
    assert_eq!(
        app.spell_language(),
        Some(spell::Language::British),
        "this document already says British"
    );
    app.doc_mut()
        .edit(|ed| ed.set_language(None))
        .expect("clear");
    assert_eq!(
        app.spell_language(),
        Some(spell::Language::American),
        "a document with no language follows the default"
    );
}

#[test]
fn a_second_language_widens_the_dictionaries_and_is_kept_with_the_file() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    assert_eq!(app.spell_languages(), [spell::Language::British]);
    let _ = app.update(Message::Document(DocumentMsg::Language2(Some(
        DocLanguage::Ukrainian,
    ))));
    assert_eq!(app.doc().editor().language2(), Some("uk-UA"));
    assert_eq!(
        app.spell_languages(),
        [spell::Language::British, spell::Language::Ukrainian]
    );
    assert_eq!(app.state.document.language2, Some(DocLanguage::Ukrainian));
    // The same language twice is one dictionary, and the second drops out of the file.
    let _ = app.update(Message::Document(DocumentMsg::Language(
        DocLanguage::Ukrainian,
    )));
    assert_eq!(app.spell_languages(), [spell::Language::Ukrainian]);
    // A language with no dictionary adds none.
    let _ = app.update(Message::Document(DocumentMsg::Language2(Some(
        DocLanguage::Japanese,
    ))));
    assert_eq!(app.spell_languages(), [spell::Language::Ukrainian]);
    let _ = app.update(Message::Document(DocumentMsg::Language2(None)));
    assert_eq!(app.doc().editor().language2(), None);
    // A file that cannot hold it gets the pair back from the app's memory by path.
    let path = language_temp("pair.rtf");
    let _ = app.update(Message::Document(DocumentMsg::Language2(Some(
        DocLanguage::British,
    ))));
    app.file = Some(path.clone());
    app.remember_language_for_path(&path);
    assert_eq!(
        app.settings.language_for(&path),
        Some(DocLanguage::Ukrainian)
    );
    assert_eq!(
        app.settings.second_language_for(&path),
        Some(DocLanguage::British)
    );
}

#[test]
fn a_language_the_file_names_wins_and_one_without_a_dictionary_falls_back() {
    for (tag, expected) in [
        ("en-US", spell::Language::American),
        ("en-AU", spell::Language::British),
        ("fr-FR", spell::Language::British),
        ("en", spell::Language::British),
    ] {
        let mut document =
            libertum_model::Document::from_paragraphs(vec![libertum_model::Paragraph::new(
                libertum_model::BlockId(1),
                "Text",
            )]);
        document.sections[0].language = Some(tag.to_owned());
        let path = language_temp(&format!("{tag}.html"));
        Html::new(document).save(&path).expect("write");
        let mut app = app();
        let _ = app.open_path(path);
        assert_eq!(app.spell_language(), Some(expected), "{tag}");
        assert_eq!(
            app.doc().editor().language(),
            Some(tag),
            "{tag}: opening does not rewrite the file's own tag"
        );
        assert!(!app.dirty);
    }
}

#[test]
fn a_language_change_is_an_unsaved_change_only_if_the_file_can_hold_it() {
    for (format, holds) in [
        (DefaultFormat::Docx, true),
        (DefaultFormat::Odt, true),
        (DefaultFormat::Native, true),
        (DefaultFormat::Rtf, false),
        (DefaultFormat::Markdown, false),
    ] {
        let mut app = home();
        let _ = app.update(Message::SetDefaultFormat(format));
        let _ = app.update(Message::CreateDocument(TemplateId::Blank));
        assert!(!app.dirty);
        let _ = app.update(Message::Document(DocumentMsg::Language(
            DocLanguage::American,
        )));
        assert_eq!(app.dirty, holds, "{format:?}");
        assert_eq!(app.spell_language(), Some(spell::Language::American));
    }
}

#[test]
fn rtf_and_markdown_remember_their_language_by_path() {
    for (name, content) in [
        ("remembered.rtf", "{\\rtf1\\ansi Hello\\par}"),
        ("remembered.md", "# Hello\n\nA paragraph.\n"),
    ] {
        let path = language_temp(name);
        std::fs::write(&path, content).expect("write");
        let other = language_temp(&format!("other-{name}"));
        std::fs::write(&other, content).expect("write");
        let mut app = home();
        let _ = app.open_path(path.clone());
        assert_eq!(
            app.spell_language(),
            Some(spell::Language::British),
            "{name}"
        );
        let _ = app.update(Message::Document(DocumentMsg::Language(
            DocLanguage::American,
        )));
        assert!(!app.dirty, "{name}: nothing in the file changed");
        assert_eq!(
            app.settings.language_for(&path),
            Some(DocLanguage::American),
            "{name}: remembered at once"
        );
        assert_eq!(app.settings.language_for(&other), None);

        // Reopened, it is American; a different file is not.
        let _ = app.update(Message::Shortcut(Shortcut::CloseDocument));
        let _ = app.open_path(path.clone());
        assert_eq!(
            app.spell_language(),
            Some(spell::Language::American),
            "{name}"
        );
        assert!(!app.dirty);
        let _ = app.open_path(other);
        assert_eq!(
            app.spell_language(),
            Some(spell::Language::British),
            "{name}"
        );
    }
}

#[test]
fn saving_into_rtf_remembers_the_language_and_into_docx_does_not_need_to() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    let _ = app.update(Message::Document(DocumentMsg::Language(
        DocLanguage::American,
    )));
    let rtf = language_temp("saved-as.rtf");
    let _ = app.update(Message::Saved {
        path: rtf.clone(),
        written: Box::new(app.written()),
        result: Ok(None),
    });
    assert_eq!(app.settings.language_for(&rtf), Some(DocLanguage::American));
    let docx = language_temp("saved-as.docx");
    let _ = app.update(Message::Saved {
        path: docx.clone(),
        written: Box::new(app.written()),
        result: Ok(None),
    });
    assert_eq!(
        app.settings.language_for(&docx),
        None,
        "a Word file carries its own language"
    );
}

#[test]
fn east_asian_languages_can_be_chosen_and_turn_spell_checking_off() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    assert_eq!(app.doc_language(), DocLanguage::British);
    assert!(app.spell_language().is_some());
    for (language, tag) in [
        (DocLanguage::Japanese, "ja-JP"),
        (DocLanguage::Korean, "ko-KR"),
        (DocLanguage::ChineseSimplified, "zh-CN"),
        (DocLanguage::ChineseTraditional, "zh-TW"),
    ] {
        let _ = app.update(Message::Document(DocumentMsg::Language(language)));
        assert_eq!(app.doc_language(), language);
        assert_eq!(app.state.document.language, language);
        assert_eq!(app.doc().editor().language(), Some(tag));
        assert_eq!(app.spell_language(), None, "{language:?} has no dictionary");
        assert!(app.spell_errors.is_empty());
    }
    // Back to English brings the dictionary back, and the Settings default is untouched.
    let _ = app.update(Message::Document(DocumentMsg::Language(
        DocLanguage::American,
    )));
    assert_eq!(app.spell_language(), Some(spell::Language::American));
    assert_eq!(app.settings.spellcheck_language, spell::Language::British);
}

#[test]
fn ukrainian_and_russian_documents_are_checked_with_their_own_dictionaries() {
    let mut app = home();
    let _ = app.update(Message::SetDefaultFormat(DefaultFormat::Docx));
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    for (language, tag, dictionary) in [
        (DocLanguage::Ukrainian, "uk-UA", spell::Language::Ukrainian),
        (DocLanguage::Russian, "ru-RU", spell::Language::Russian),
    ] {
        let _ = app.update(Message::Document(DocumentMsg::Language(language)));
        assert_eq!(app.doc().editor().language(), Some(tag));
        assert_eq!(app.spell_language(), Some(dictionary));
        // The tag survives a Word file, and a Ukrainian reader on another machine uses it.
        let path = language_temp(&format!("{tag}.docx"));
        FileContext::new(Format::Docx, app.doc().document().clone())
            .save(&path)
            .expect("save");
        let mut elsewhere = home();
        let _ = elsewhere.open_path(path);
        assert_eq!(elsewhere.doc_language(), language);
        assert_eq!(elsewhere.spell_language(), Some(dictionary));
    }
}

#[test]
fn east_asian_text_is_counted_by_character_and_typed_in_by_the_input_method() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    app.canvas_focused = true;
    // A composition shows as it is typed, and nothing reaches the document until commit.
    let _ = app.update(Message::Ime(input_method::Event::Preedit(
        "ニホン".into(),
        None,
    )));
    assert_eq!(app.ime_preedit.as_deref(), Some("ニホン"));
    assert_eq!(app.state.word_count, 0);
    let _ = app.update(Message::Ime(input_method::Event::Commit("日本語".into())));
    assert_eq!(app.ime_preedit, None);
    assert_eq!(
        app.doc().document().paragraph_at(0).expect("p").text(),
        "日本語"
    );
    assert_eq!(app.state.word_count, 3);
    // Chinese, Korean and a mix, committed one after another, land in order.
    for text in ["，你好", " 안녕하세요 ", "Hello"] {
        let _ = app.update(Message::Ime(input_method::Event::Commit(text.into())));
    }
    assert_eq!(
        app.doc().document().paragraph_at(0).expect("p").text(),
        "日本語，你好 안녕하세요 Hello"
    );
    // 日本語 (3) + 你好 (2) + one Korean word + Hello.
    assert_eq!(app.state.word_count, 3 + 2 + 1 + 1);
    // The caret sits after the committed text, so more typing continues from there.
    let _ = app.update(Message::Ime(input_method::Event::Commit("!".into())));
    assert!(
        app.doc()
            .document()
            .paragraph_at(0)
            .expect("p")
            .text()
            .ends_with("Hello!")
    );
}

#[test]
fn deleting_and_moving_over_east_asian_text_works_a_character_at_a_time() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    app.canvas_focused = true;
    let _ = app.update(Message::Ime(input_method::Event::Commit(
        "你好한국어こんにちは".into(),
    )));
    let text = |app: &App| {
        app.doc()
            .document()
            .paragraph_at(0)
            .expect("p")
            .text()
            .to_owned()
    };
    let backspace = || {
        key_press(
            keyboard::Key::Named(keyboard::key::Named::Backspace),
            None,
            keyboard::Modifiers::default(),
        )
    };
    // Each Backspace removes one character, never half of one.
    let _ = app.update(backspace());
    assert_eq!(text(&app), "你好한국어こんにち");
    let left = key_press(
        keyboard::Key::Named(keyboard::key::Named::ArrowLeft),
        None,
        keyboard::Modifiers::default(),
    );
    for _ in 0..3 {
        let _ = app.update(left.clone());
    }
    let _ = app.update(backspace());
    assert_eq!(
        text(&app),
        "你好한국어んにち",
        "three steps left, then the one before the caret"
    );
    let _ = app.update(Message::Ime(input_method::Event::Commit("漢".into())));
    assert_eq!(text(&app), "你好한국어漢んにち");
}

#[test]
fn rtf_remembers_a_korean_document_by_path_and_a_docx_carries_japanese() {
    let rtf = language_temp("korean.rtf");
    std::fs::write(&rtf, "{\\rtf1\\ansi Hello\\par}").expect("write");
    let mut app = home();
    let _ = app.open_path(rtf.clone());
    let _ = app.update(Message::Document(DocumentMsg::Language(
        DocLanguage::Korean,
    )));
    assert_eq!(app.settings.language_for(&rtf), Some(DocLanguage::Korean));
    assert!(!app.dirty);
    let _ = app.update(Message::Shortcut(Shortcut::CloseDocument));
    let _ = app.open_path(rtf);
    assert_eq!(app.doc_language(), DocLanguage::Korean);

    let mut app = home();
    let _ = app.update(Message::SetDefaultFormat(DefaultFormat::Docx));
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    let _ = app.update(Message::Document(DocumentMsg::Language(
        DocLanguage::Japanese,
    )));
    let docx = language_temp("japanese.docx");
    FileContext::new(Format::Docx, app.doc().document().clone())
        .save(&docx)
        .expect("save");
    let mut elsewhere = home();
    let _ = elsewhere.open_path(docx);
    assert_eq!(elsewhere.doc_language(), DocLanguage::Japanese);
    assert_eq!(elsewhere.spell_language(), None);
}

#[test]
fn the_language_travels_inside_a_word_file() {
    let mut app = home();
    let _ = app.update(Message::SetDefaultFormat(DefaultFormat::Docx));
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    let _ = app.update(Message::Document(DocumentMsg::Language(
        DocLanguage::American,
    )));
    let path = language_temp("travels.docx");
    FileContext::new(Format::Docx, app.doc().document().clone())
        .save(&path)
        .expect("save");
    // A different app (another machine) whose default is British opens it.
    let mut elsewhere = home();
    let _ = elsewhere.open_path(path.clone());
    assert_eq!(elsewhere.spell_language(), Some(spell::Language::American));
    assert!(elsewhere.settings.document_languages.is_empty());
}

/// A key press on the given physical key of a non-Latin layout: the layout's own letter
/// as the logical key, as the platform reports it.
fn layout_key(
    letter: &str,
    code: keyboard::key::Code,
    modifiers: keyboard::Modifiers,
    text: Option<&str>,
) -> Message {
    Message::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Character(letter.into()),
        modified_key: keyboard::Key::Character(letter.into()),
        physical_key: keyboard::key::Physical::Code(code),
        location: keyboard::Location::Standard,
        modifiers,
        text: text.map(Into::into),
        repeat: false,
    })
}

#[test]
fn cyrillic_text_types_and_the_editing_shortcuts_work_on_a_cyrillic_layout() {
    use keyboard::key::Code;
    let ctrl = if cfg!(target_os = "macos") {
        keyboard::Modifiers::LOGO
    } else {
        keyboard::Modifiers::CTRL
    };
    let none = keyboard::Modifiers::default();
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    app.canvas_focused = true;
    // Typing Ukrainian letters, including ones English has no key for.
    for (letter, code) in [
        ("П", Code::KeyG),
        ("р", Code::KeyH),
        ("и", Code::KeyB),
        ("в", Code::KeyD),
        ("і", Code::KeyS),
        ("т", Code::KeyN),
        ("ї", Code::BracketRight),
        ("є", Code::Quote),
        ("ґ", Code::Backslash),
    ] {
        let _ = app.update(layout_key(letter, code, none, Some(letter)));
    }
    assert_eq!(first_text(&app), "Привітїєґ");

    // Ctrl+A, then Ctrl+X, on the keys that are "ф" and "ч" on this layout.
    let _ = app.update(layout_key("ф", Code::KeyA, ctrl, None));
    assert_eq!(
        app.doc().editor().selected_text().as_deref(),
        Some("Привітїєґ")
    );
    let _ = app.update(layout_key("ч", Code::KeyX, ctrl, None));
    assert_eq!(first_text(&app), "", "Ctrl+X cut the selection");
    // Ctrl+Z (the key that is "я") brings it back.
    let _ = app.update(layout_key("я", Code::KeyZ, ctrl, None));
    assert_eq!(first_text(&app), "Привітїєґ");
    // Ctrl+Shift+Z or Ctrl+Y (the key that is "н") redoes the cut.
    let _ = app.update(layout_key("н", Code::KeyY, ctrl, None));
    assert_eq!(first_text(&app), "");
}

#[test]
fn other_shortcuts_follow_the_key_position_on_a_cyrillic_layout() {
    use keyboard::key::Code;
    let ctrl = if cfg!(target_os = "macos") {
        keyboard::Modifiers::LOGO
    } else {
        keyboard::Modifiers::CTRL
    };
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    // Ctrl+N on a Ukrainian layout ("т") goes home.
    let _ = app.update(Message::Shortcut(
        crate::shortcuts::from_event(&keyboard::Event::KeyPressed {
            key: keyboard::Key::Character("т".into()),
            modified_key: keyboard::Key::Character("т".into()),
            physical_key: keyboard::key::Physical::Code(Code::KeyN),
            location: keyboard::Location::Standard,
            modifiers: ctrl,
            text: None,
            repeat: false,
        })
        .expect("Ctrl+N is a shortcut by position"),
    ));
    assert!(app.doc.is_none());
}

#[test]
fn text_direction_is_a_document_setting_kept_by_word_odt_and_libertum_files_only() {
    let mut app = home();
    for (format, keeps) in [
        (DefaultFormat::Docx, true),
        (DefaultFormat::Odt, true),
        (DefaultFormat::Native, true),
        (DefaultFormat::Rtf, false),
        (DefaultFormat::Markdown, false),
    ] {
        let _ = app.update(Message::SetDefaultFormat(format));
        let _ = app.update(Message::CreateDocument(TemplateId::Blank));
        assert_eq!(app.state.keeps_vertical, keeps, "{format:?}");
        let _ = app.update(Message::Shortcut(Shortcut::CloseDocument));
    }
    let _ = app.update(Message::SetDefaultFormat(DefaultFormat::Docx));
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    assert!(!app.doc().is_vertical());
    let _ = app.update(Message::Document(DocumentMsg::Vertical(true)));
    assert!(app.doc().is_vertical());
    assert!(app.state.document.vertical);
    assert!(app.dirty, "the file now differs from what is on disk");
    // It survives a Word file and is read back as vertical text.
    let path = language_temp("vertical.docx");
    FileContext::new(Format::Docx, app.doc().document().clone())
        .save(&path)
        .expect("save");
    let mut elsewhere = home();
    let _ = elsewhere.open_path(path);
    assert!(elsewhere.doc().is_vertical());
    assert!(elsewhere.state.document.vertical);
    // And turns off again.
    let _ = app.update(Message::Document(DocumentMsg::Vertical(false)));
    assert!(!app.doc().is_vertical());
}

#[test]
fn in_vertical_text_the_arrow_keys_follow_the_columns() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    app.canvas_focused = true;
    let _ = app.update(Message::PasteText(Some("縦書き日本語".repeat(60))));
    let _ = app.update(Message::Document(DocumentMsg::Vertical(true)));
    // Back in the page, as a click on it would leave things.
    app.canvas_focused = true;
    app.doc_mut().paginate_everything();
    app.doc_mut().move_caret(|ed| ed.move_doc_start(false));
    let none = keyboard::Modifiers::default();
    let arrow = |name: keyboard::key::Named| key_press(keyboard::Key::Named(name), None, none);
    let offset = |app: &App| app.doc().editor().caret().offset;
    use keyboard::key::Named;
    // Down steps along the column, one character (three bytes) at a time; Up goes back.
    let _ = app.update(arrow(Named::ArrowDown));
    assert_eq!(offset(&app), 3);
    let _ = app.update(arrow(Named::ArrowDown));
    assert_eq!(offset(&app), 6);
    let _ = app.update(arrow(Named::ArrowUp));
    assert_eq!(offset(&app), 3);
    // Left goes to the next column, the one on the left: further into the paragraph.
    let _ = app.update(arrow(Named::ArrowLeft));
    assert!(
        offset(&app) > 30,
        "the next column starts a column's length on: {}",
        offset(&app)
    );
    // Right returns to the column on the right.
    let _ = app.update(arrow(Named::ArrowRight));
    assert!(offset(&app) < 30, "{}", offset(&app));
}

#[test]
fn a_linked_picture_or_video_is_inserted_with_a_placeholder() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    let _ = app.update(Message::OpenLinkedMedia);
    assert!(matches!(app.modal, Some(Modal::LinkedMedia { .. })));
    // A bad address is refused with a message and nothing is inserted.
    let _ = app.update(Message::LinkedUrl("not an address".into()));
    let _ = app.update(Message::LinkedInsert);
    assert!(matches!(
        app.modal,
        Some(Modal::LinkedMedia { error: Some(_), .. })
    ));
    // A video address is recognised as a video; with no preview wanted it inserts at once.
    let _ = app.update(Message::LinkedUrl("https://example.com/clip.mp4".into()));
    let _ = app.update(Message::LinkedAlt("A clip".into()));
    let _ = app.update(Message::LinkedPreview(false));
    let _ = app.update(Message::LinkedInsert);
    assert!(app.modal.is_none(), "{:?}", app.modal.is_some());
    let (_, images) = app.doc().editor().caret_images();
    assert_eq!(images.len(), 1);
    let link = images[0].link().expect("a link");
    assert_eq!(link.url, "https://example.com/clip.mp4");
    assert_eq!(link.kind, libertum_model::MediaKind::Video);
    assert_eq!(images[0].alt, "A clip");
    assert_eq!(app.state.images[0].link, Some(link));
    // A video file has no picture to download.
    assert!(!app.state.images[0].previewable);
    // A failed preview download still inserts the link and says why.
    let _ = app.update(Message::LinkedInserted {
        link: libertum_model::MediaLink {
            url: "https://example.com/a.png".into(),
            kind: libertum_model::MediaKind::Image,
        },
        alt: String::new(),
        preview: Err("offline".into()),
    });
    assert!(matches!(app.modal, Some(Modal::Error(_))));
    let (_, images) = app.doc().editor().caret_images();
    assert_eq!(images.len(), 2);
    assert!(app.state.images.iter().any(|image| image.previewable));
}

#[test]
fn the_ruby_field_sets_a_reading_over_the_selection() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    app.canvas_focused = true;
    let _ = app.update(Message::PasteText(Some("漢字を読む".into())));
    app.doc_mut().move_caret(|ed| ed.move_doc_start(false));
    app.doc_mut().move_caret(|ed| {
        for _ in 0..2 {
            ed.move_right(true);
        }
    });
    let _ = app.update(Message::RubyEdit("かんじ".into()));
    let doc = app.doc();
    let paragraph = doc.editor().document().paragraph_at(0).expect("paragraph");
    assert_eq!(paragraph.ruby().len(), 1);
    assert_eq!(paragraph.ruby()[0].range, 0..6);
    assert_eq!(app.state.ruby.as_deref(), Some("かんじ"));
    // Word, OpenDocument, HTML and Libertum files keep it; RTF and Markdown do not.
    assert!(Format::Docx.keeps_ruby() && Format::Native.keeps_ruby());
    assert!(!Format::Rtf.keeps_ruby() && !Format::Markdown.keeps_ruby());
    // Clearing the reading removes it.
    let _ = app.update(Message::RubyEdit(String::new()));
    let paragraph = app
        .doc()
        .editor()
        .document()
        .paragraph_at(0)
        .expect("paragraph");
    assert!(paragraph.ruby().is_empty());
}

#[test]
fn in_horizontal_text_the_arrow_keys_are_unchanged() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    app.canvas_focused = true;
    let _ = app.update(Message::PasteText(Some("abcdef".into())));
    app.doc_mut().move_caret(|ed| ed.move_doc_start(false));
    let none = keyboard::Modifiers::default();
    let _ = app.update(key_press(
        keyboard::Key::Named(keyboard::key::Named::ArrowRight),
        None,
        none,
    ));
    assert_eq!(app.doc().editor().caret().offset, 1);
}

#[test]
fn three_escapes_go_home() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    let _ = app.update(Message::Shortcut(Shortcut::CloseMenu));
    let _ = app.update(Message::Shortcut(Shortcut::CloseMenu));
    assert!(app.doc.is_some(), "two Escapes do nothing");
    let _ = app.update(Message::Shortcut(Shortcut::CloseMenu));
    assert!(app.doc.is_none(), "the third goes home");
}

#[test]
fn a_wheel_notch_glides_exactly_one_step_and_a_trackpad_is_followed_directly() {
    let mut app = scrolling_app();
    app.scroll = (0.0, 0.0);
    let notch = 100.0; // logical pixels per notch at scale 1
    let _ = app.update(Message::Canvas(CanvasEvent::Wheel {
        dx: 0.0,
        dy: notch,
        stepped: true,
    }));
    assert_eq!(app.scroll.1, 0.0, "nothing jumps: the view glides");
    assert_eq!(app.scroll_pending.1, notch);
    // Frames at 60 Hz: the position only ever moves forward, each step smaller than
    // the one before, and it ends on the notch exactly.
    let start = app.last_frame.expect("the glide is timed from the notch");
    let mut previous = 0.0f32;
    let mut last_step = f32::MAX;
    let mut frames = 0u32;
    while app.scroll_pending != (0.0, 0.0) && frames < 120 {
        frames += 1;
        app.coast(start + Duration::from_millis(u64::from(frames) * 16));
        let step = app.scroll.1 - previous;
        // (The last pixel is taken in one go, so that final step may be the larger.)
        assert!(
            step > 0.0 && (step <= last_step + 0.01 || step <= 1.0),
            "eases out: {step}"
        );
        last_step = step;
        previous = app.scroll.1;
    }
    assert!(
        (app.scroll.1 - notch).abs() < 0.01,
        "ends on the notch: {}",
        app.scroll.1
    );
    assert!(frames < 30, "within half a second: {frames} frames");
    let first_frame = 1.0 - (-SCROLL_GLIDE_RATE * 0.016f32).exp();
    assert!(first_frame > 0.2, "it starts moving at once");

    // Three quick notches travel three notches in all.
    for _ in 0..3 {
        let _ = app.update(Message::Canvas(CanvasEvent::Wheel {
            dx: 0.0,
            dy: notch,
            stepped: true,
        }));
    }
    let start = app.last_frame.expect("timed");
    for frame in 1..=120u32 {
        app.coast(start + Duration::from_millis(u64::from(frame) * 16));
    }
    assert!(
        (app.scroll.1 - 4.0 * notch).abs() < 0.01,
        "{}",
        app.scroll.1
    );

    // A notch the other way cancels a glide in progress instead of fighting it.
    let _ = app.update(Message::Canvas(CanvasEvent::Wheel {
        dx: 0.0,
        dy: notch,
        stepped: true,
    }));
    let _ = app.update(Message::Canvas(CanvasEvent::Wheel {
        dx: 0.0,
        dy: -notch,
        stepped: true,
    }));
    assert_eq!(app.scroll_pending.1, -notch);

    // A trackpad delta is queued and ends any glide; the next frame applies all of it.
    let before = app.scroll.1;
    let _ = app.update(Message::Canvas(CanvasEvent::Wheel {
        dx: 0.0,
        dy: 7.5,
        stepped: false,
    }));
    assert_eq!(app.scroll.1, before, "not applied until a frame");
    assert_eq!(app.trackpad_pending.1, 7.5);
    assert_eq!(app.scroll_pending, (0.0, 0.0));
    app.coast(Instant::now());
    assert_eq!(app.scroll.1, before + 7.5);
    assert_eq!(app.trackpad_pending, (0.0, 0.0));

    // At the top edge a notch upwards asks for nothing, so no frames are run for it.
    app.scroll = (0.0, 0.0);
    let _ = app.update(Message::Canvas(CanvasEvent::Wheel {
        dx: 0.0,
        dy: -notch,
        stepped: true,
    }));
    assert_eq!(app.scroll_pending, (0.0, 0.0));
    // Moving the caret into view ends a glide.
    let _ = app.update(Message::Canvas(CanvasEvent::Wheel {
        dx: 0.0,
        dy: notch,
        stepped: true,
    }));
    app.ensure_caret_visible();
    assert_eq!(app.scroll_pending, (0.0, 0.0));
}

#[test]
fn trackpad_events_arriving_between_frames_move_the_page_once_and_the_clock_stops_when_still() {
    let mut app = scrolling_app();
    app.scroll = (0.0, 100.0);
    let wheel = |dy| {
        Message::Canvas(CanvasEvent::Wheel {
            dx: 0.0,
            dy,
            stepped: false,
        })
    };
    // Three events within one frame: the page moves by their sum, once.
    let _ = app.update(wheel(4.0));
    let _ = app.update(wheel(5.0));
    let _ = app.update(wheel(6.0));
    assert_eq!(app.scroll.1, 100.0);
    assert!(
        app.trackpad_active(Instant::now()),
        "frames run during the gesture"
    );
    app.coast(Instant::now());
    assert_eq!(app.scroll.1, 115.0);
    // A programmatic jump drops anything still queued.
    let _ = app.update(wheel(9.0));
    let _ = app.update(Message::GoToPage(0));
    let at = app.scroll.1;
    app.coast(Instant::now());
    assert_eq!(
        app.scroll.1, at,
        "a stale delta must not move the page after a jump"
    );
    // Once the events stop and the queue is empty, the gesture is over and nothing asks
    // for frames: an idle window costs no GPU work.
    let later = Instant::now() + Duration::from_millis(500);
    assert!(!app.trackpad_active(later));
}

#[test]
fn a_trackpad_flick_carries_the_page_on_and_slows_to_rest() {
    let mut app = scrolling_app();
    app.scroll = (0.0, 100.0);
    let t0 = Instant::now();
    // Fingers moving at 10 px per 8 ms (1,250 px/s), as the OS reports them.
    for i in 0..6u32 {
        app.track_fling(t0 + Duration::from_millis(u64::from(i) * 8), (0.0, 10.0));
    }
    let lift = t0 + Duration::from_millis(40);
    assert!(app.fling.1 > 600.0, "velocity measured: {}", app.fling.1);
    // A finger that slows down and stops leaves the page where it is: no glide.
    let mut slowing = app.fling;
    let held_at = app.scroll.1;
    for (i, moved) in [3.0f32, 2.0, 1.0].into_iter().enumerate() {
        app.track_fling(t0 + Duration::from_millis(48 + 10 * i as u64), (0.0, moved));
    }
    assert!(app.fling.1 < FLING_MIN_SPEED, "slowed: {}", app.fling.1);
    app.fling_step(t0 + Duration::from_millis(200), 0.016);
    assert_eq!(app.fling, (0.0, 0.0));
    assert_eq!(app.scroll.1, held_at, "it does not move on");
    // Restore the flick for the rest of the test.
    app.fling = std::mem::take(&mut slowing);
    app.trackpad_at = Some(t0 + Duration::from_millis(40));
    // While events are still arriving, nothing extra is added.
    let held = app.scroll.1;
    app.fling_step(lift + Duration::from_millis(10), 0.016);
    assert_eq!(app.scroll.1, held);
    // After the fingers lift, the page keeps moving, each frame by less than the last.
    app.trackpad_at = Some(lift);
    let mut now = lift + Duration::from_millis(60);
    let mut last_step = f32::MAX;
    let mut frames = 0;
    while app.fling != (0.0, 0.0) && frames < 600 {
        let before = app.scroll.1;
        app.fling_step(now, 0.016);
        let step = app.scroll.1 - before;
        assert!(step >= 0.0 && step <= last_step + 0.01, "slows: {step}");
        last_step = step;
        now += Duration::from_millis(16);
        frames += 1;
    }
    assert_eq!(app.fling, (0.0, 0.0), "comes to rest");
    assert!(
        app.scroll.1 > held + 50.0,
        "it glided: {}",
        app.scroll.1 - held
    );
    assert!(frames < 120, "within about two seconds: {frames}");

    // A new touch after a pause starts afresh and cancels a fling in progress.
    app.fling = (0.0, 900.0);
    app.track_fling(now + Duration::from_secs(1), (0.0, 5.0));
    assert_eq!(app.fling, (0.0, 0.0));
    // A wheel notch ends a fling too.
    app.fling = (0.0, 900.0);
    let _ = app.update(Message::Canvas(CanvasEvent::Wheel {
        dx: 0.0,
        dy: 100.0,
        stepped: true,
    }));
    assert_eq!(app.fling, (0.0, 0.0));
}

#[test]
fn a_trackpad_glide_eases_out_instead_of_stopping_from_a_visible_speed() {
    for start in [400.0f32, 1_250.0, 6_000.0] {
        let mut app = scrolling_app();
        app.scroll = (0.0, 100.0);
        let t0 = Instant::now();
        app.fling = (0.0, start);
        app.trackpad_at = Some(t0);
        let mut now = t0 + Duration::from_millis(60);
        let mut steps = Vec::new();
        while app.fling != (0.0, 0.0) && steps.len() < 600 {
            let before = app.scroll.1;
            app.fling_step(now, 0.016);
            steps.push(app.scroll.1 - before);
            now += Duration::from_millis(16);
        }
        assert_eq!(app.fling, (0.0, 0.0), "comes to rest from {start}");
        let last = steps
            .iter()
            .rev()
            .find(|step| **step > 0.0)
            .copied()
            .unwrap_or(0.0);
        // The last real frame moves under a pixel: no jolt where the page halts. (The old
        // glide ended while still moving 300 px/s, nearly 5 px per frame.)
        assert!(last < 1.0, "the final step from {start} is {last} px");
        // And the tail does not crawl on: well within three seconds.
        assert!(steps.len() < 190, "{} frames from {start}", steps.len());
    }
}

#[test]
fn stitching_joins_the_chosen_documents_into_a_new_one() {
    let dir = std::env::temp_dir().join(format!("libertum-stitch-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let write = |name: &str, text: &str| {
        let path = dir.join(name);
        let document =
            libertum_model::Document::from_paragraphs(vec![libertum_model::Paragraph::new(
                libertum_model::BlockId(1),
                text,
            )]);
        std::fs::write(&path, Odt::new(document).to_bytes().expect("odt")).expect("write");
        path
    };
    let one = write("one.odt", "Chapter One");
    let two = write("two.odt", "Chapter Two");

    let mut app = home();
    let _ = app.update(Message::StitchAdd(vec![one.clone(), two.clone()]));
    assert!(matches!(app.modal, Some(Modal::Stitch)), "the dialog opens");
    assert_eq!(app.stitch_sources.len(), 2);
    let _ = app.view();

    // The order can be changed before stitching.
    let _ = app.update(Message::StitchMove(0, 1));
    assert_eq!(app.stitch_sources[0].path, two);
    let _ = app.update(Message::StitchMove(1, -1));
    assert_eq!(app.stitch_sources[0].path, one);

    let _ = app.update(Message::StitchGo);
    assert_eq!(
        paragraph_texts(&app),
        vec!["Chapter One".to_owned(), "Chapter Two".to_owned()]
    );
    assert!(app.dirty, "a stitched book is a new, unsaved document");
    assert!(app.file.is_none());
    assert!(app.modal.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_stitch_source_can_be_removed_and_the_dialog_cancelled() {
    let mut app = home();
    let document = libertum_model::Document::from_paragraphs(vec![libertum_model::Paragraph::new(
        libertum_model::BlockId(1),
        "Only",
    )]);
    app.stitch_sources = vec![crate::stitch::Source {
        path: std::path::PathBuf::from("only.odt"),
        document,
    }];
    app.modal = Some(Modal::Stitch);
    let _ = app.update(Message::StitchRemove(0));
    assert!(app.stitch_sources.is_empty());
    let _ = app.update(Message::CloseStitch);
    assert!(app.modal.is_none(), "Cancel closes the dialog");
}

/// A document long enough to scroll, in a 900 x 600 window at scale 1.
fn scrolling_app() -> App {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    app.canvas_focused = true;
    let body = (0..400)
        .map(|i| format!("Line {i} of a long document with a needle{i} in it."))
        .collect::<Vec<_>>()
        .join("\n");
    let _ = app.update(Message::PasteText(Some(body)));
    app.viewport = Some(Size::new(900.0, 600.0));
    app.scale_factor = 1.0;
    app.doc_mut().paginate_everything();
    app
}

/// Top and bottom of the caret in viewport pixels (0 is the top edge of the canvas).
fn caret_in_viewport(app: &App) -> (f32, f32) {
    let caret = app.doc().caret_rect().expect("caret");
    let m = app.metrics();
    let top = m.page_top(caret.page) + caret.y * m.scale - app.scroll.1;
    (top, top + caret.height * m.scale)
}

#[test]
fn the_caret_is_shown_above_the_word_count_pill() {
    let mut app = scrolling_app();
    // From the top of the document, walk the caret down past the first screen.
    app.doc_mut().move_caret(|ed| ed.move_doc_start(false));
    app.scroll = (0.0, 0.0);
    app.state.show_word_count = true;
    let mut lowest: f32 = 0.0;
    for _ in 0..60 {
        app.doc_mut().move_caret(|ed| ed.move_paragraph(1, false));
        app.ensure_caret_visible();
        let (_, bottom) = caret_in_viewport(&app);
        lowest = lowest.max(bottom);
    }
    assert!(app.scroll.1 > 0.0, "the view scrolled");
    let limit = 600.0 - WORD_COUNT_PILL_COVER;
    assert!(
        lowest <= limit + 0.5,
        "the caret never sits under the pill: lowest bottom {lowest}, limit {limit}"
    );
    // With the pill hidden the caret may use the room it took.
    app.state.show_word_count = false;
    let mut lowest_without: f32 = 0.0;
    for _ in 0..60 {
        app.doc_mut().move_caret(|ed| ed.move_paragraph(1, false));
        app.ensure_caret_visible();
        lowest_without = lowest_without.max(caret_in_viewport(&app).1);
    }
    assert!(lowest_without > limit, "{lowest_without} vs {limit}");
}

#[test]
fn a_found_match_is_highlighted_exactly_and_clear_of_the_find_bar_and_pill() {
    let mut app = scrolling_app();
    app.doc_mut().move_caret(|ed| ed.move_doc_start(false));
    app.scroll = (0.0, 0.0);
    let _ = app.update(Message::OpenFind);
    // Far down the document: the view has to scroll to it.
    find_typed(&mut app, "needle300");
    let found = app.state.find.last.clone().expect("a match");
    assert_eq!(found.range.len(), "needle300".len());
    assert_eq!(app.state.find.count, Some((Some(1), 1)));
    // The highlight is the match and nothing else: its rectangles are the selection's,
    // and the selection is exactly the matched bytes.
    let (start, end) = app.doc().editor().ordered_selection().expect("selection");
    assert_eq!(
        (start.offset, end.offset),
        (found.range.start, found.range.end)
    );
    let rects = app.find_match_rects();
    assert!(!rects.is_empty(), "the match is highlighted");
    assert_eq!(rects, app.doc().selection_rects());
    let width: f32 = rects.iter().map(|r| r.width).sum();
    assert!(
        width > 20.0 && width < 120.0,
        "nine characters wide: {width}"
    );
    // It sits below the Find bar and above the pill.
    let m = app.metrics();
    for r in &rects {
        let top = m.page_top(r.page) + r.y * m.scale - app.scroll.1;
        let bottom = top + r.height * m.scale;
        assert!(top >= FIND_BAR_COVER - 0.5, "under the Find bar: {top}");
        assert!(
            bottom <= 600.0 - WORD_COUNT_PILL_COVER + 0.5,
            "under the pill: {bottom}"
        );
    }
    // A match above the view comes back down below the Find bar too.
    find_typed(&mut app, "needle2 ");
    let rects = app.find_match_rects();
    assert!(!rects.is_empty());
    let top = m.page_top(rects[0].page) + rects[0].y * m.scale - app.scroll.1;
    assert!(top >= FIND_BAR_COVER - 0.5 || app.scroll.1 == 0.0, "{top}");
    // Moving the caret away ends the highlight; so does closing the bar.
    app.doc_mut().move_caret(|ed| ed.move_doc_start(false));
    assert!(app.find_match_rects().is_empty());
    let _ = app.update(Message::FindNext);
    assert!(!app.find_match_rects().is_empty());
    let _ = app.update(Message::CloseFind);
    assert!(app.find_match_rects().is_empty());
}

#[test]
fn the_find_count_follows_the_query_and_its_options() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    app.canvas_focused = true;
    let _ = app.update(Message::PasteText(Some("Cat cat concat\ncat".into())));
    let _ = app.update(Message::OpenFind);
    find_typed(&mut app, "cat");
    assert_eq!(app.state.find.count.map(|c| c.1), Some(4));
    let _ = app.update(Message::ToggleFindWord);
    assert_eq!(app.state.find.count.map(|c| c.1), Some(3));
    let _ = app.update(Message::ToggleFindCase);
    assert_eq!(app.state.find.count.map(|c| c.1), Some(2));
    // Nothing found: the count goes and the notice says so.
    find_typed(&mut app, "dog");
    assert_eq!(app.state.find.count, None);
    assert_eq!(app.state.find.notice, Some(s::FIND_NO_MATCHES.to_owned()));
    // An empty query is not a search.
    let _ = app.update(Message::FindQuery(String::new()));
    assert_eq!(app.state.find.count, None);
    assert_eq!(app.state.find.notice, None);
    assert_eq!(s::find_count(None, 5), "5 found");
    let _ = app.view();
}

#[test]
fn the_stitch_dialog_opens_and_works_from_the_home_screen() {
    let dir = std::env::temp_dir().join(format!("libertum-home-stitch-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let one = dir.join("one.md");
    let two = dir.join("two.md");
    std::fs::write(&one, "# First\n\nBody one.\n").expect("write");
    std::fs::write(&two, "# Second\n\nBody two.\n").expect("write");

    let mut app = home();
    assert!(app.doc.is_none(), "on the home screen");
    let _ = app.update(Message::StitchAdd(vec![one.clone(), two.clone()]));
    assert!(matches!(app.modal, Some(Modal::Stitch)));
    assert_eq!(app.stitch_sources.len(), 2);
    // The home screen draws the dialog (it used to return the bare home view, so the
    // dialog was open but invisible). Building the view must not panic either way.
    let _ = app.view();
    let _ = app.update(Message::StitchGo);
    assert!(app.modal.is_none());
    let texts = paragraph_texts(&app);
    assert!(texts.iter().any(|t| t == "Body one."), "{texts:?}");
    assert!(texts.iter().any(|t| t == "Body two."), "{texts:?}");
    assert!(app.dirty, "a stitched document is new and unsaved");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_save_dialog_offers_every_format_with_the_current_one_first() {
    for current in [
        Format::Native,
        Format::Odt,
        Format::Docx,
        Format::Rtf,
        Format::Markdown,
        Format::Html,
    ] {
        let filters = save_filters(current);
        assert_eq!(filters.len(), 6);
        assert_eq!(
            filters[0].1,
            current.extension(),
            "the current format leads"
        );
        let mut extensions: Vec<&str> = filters.iter().map(|f| f.1).collect();
        extensions.sort_unstable();
        assert_eq!(extensions, vec!["docx", "html", "lbtd", "md", "odt", "rtf"]);
    }
    // The native format is in the list by name, not only by extension.
    assert!(
        save_filters(Format::Odt)
            .iter()
            .any(|(label, extension)| *label == s::FILE_FILTER_NATIVE && *extension == "lbtd")
    );
    // A name typed without an extension gets the current format's.
    let path = ensure_extension(PathBuf::from("book"), Format::Native);
    assert_eq!(path, PathBuf::from("book.lbtd"));
    let kept = ensure_extension(PathBuf::from("book.lbtd"), Format::Odt);
    assert_eq!(kept, PathBuf::from("book.lbtd"));
}

#[test]
fn large_files_in_three_formats_stitch_into_one_book() {
    let dir = std::env::temp_dir().join(format!("libertum-big-stitch-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let pages = 150;
    let sources: Vec<(PathBuf, usize)> = ["odt", "docx", "rtf"]
        .iter()
        .enumerate()
        .map(|(i, extension)| {
            let document = libertum_layout::spike::generate_model_document(pages, 11 + i as u64);
            let count = document.paragraph_count();
            let path = dir.join(format!("part{i}.{extension}"));
            FileContext::new(Format::for_path(&path), document)
                .save(&path)
                .expect("write a source");
            (path, count)
        })
        .collect();
    let expected: usize = sources.iter().map(|(_, count)| count).sum();

    let mut app = home();
    let started = Instant::now();
    let _ = app.update(Message::StitchAdd(
        sources.iter().map(|(path, _)| path.clone()).collect(),
    ));
    let read = started.elapsed();
    assert!(matches!(app.modal, Some(Modal::Stitch)), "all three opened");
    let started = Instant::now();
    let _ = app.update(Message::StitchGo);
    let stitched = started.elapsed();
    println!("stitch of 3 x {pages} pages: read {read:?}, stitch and open {stitched:?}");

    let document = app.doc().editor().document();
    assert_eq!(
        document.paragraph_count(),
        expected,
        "every paragraph arrived"
    );
    let starts = document
        .paragraphs()
        .filter(|p| p.props.section_start)
        .count();
    assert_eq!(starts, 2, "each later file opens a section");
    assert_eq!(document.sections.len(), 3);
    let ids: std::collections::HashSet<u64> = document.paragraphs().map(|p| p.id.0).collect();
    assert_eq!(ids.len(), expected, "ids are unique");
    // Every paragraph's style exists in the book's sheet.
    assert!(
        document
            .paragraphs()
            .all(|p| document.styles.get(p.props.style).is_some())
    );
    // The first screen is laid out at once; the rest paginates to the end.
    assert!(app.doc().page_total() >= 1);
    app.doc_mut().paginate_everything();
    assert!(
        app.doc().page_total() > 300,
        "{} pages",
        app.doc().page_total()
    );
    // The last paragraph is reachable and has a place on a page.
    app.doc_mut().move_caret(|ed| ed.move_doc_end(false));
    assert!(app.doc().caret_rect().is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_file_that_fails_to_open_returns_to_the_stitch_list() {
    let dir = std::env::temp_dir().join(format!("libertum-bad-stitch-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let good = dir.join("good.md");
    let bad = dir.join("bad.odt");
    std::fs::write(
        &good,
        "# Good

Text.
",
    )
    .expect("write");
    std::fs::write(&bad, "this is not a zip package").expect("write");
    let mut app = home();
    let _ = app.update(Message::StitchAdd(vec![good, bad]));
    assert!(
        matches!(app.modal, Some(Modal::Error(_))),
        "the failure is shown"
    );
    assert_eq!(app.stitch_sources.len(), 1, "the good file is kept");
    let _ = app.update(Message::ModalChoice(ModalChoice::Cancel));
    assert!(matches!(app.modal, Some(Modal::Stitch)), "back to the list");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn full_screen_toggles_from_the_button_the_key_and_escape() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    assert!(!app.state.fullscreen);
    let _ = app.update(Message::ToggleFullScreen);
    assert!(app.state.fullscreen);
    let _ = app.view();
    // Escape with a menu open closes the menu first and stays in full screen.
    app.state.open_menu = Some(Menu::View);
    let _ = app.update(Message::Shortcut(Shortcut::CloseMenu));
    assert!(app.state.open_menu.is_none());
    assert!(app.state.fullscreen);
    // With nothing else open, Escape leaves full screen, and does not count towards
    // the three Escapes that go home.
    let _ = app.update(Message::Shortcut(Shortcut::CloseMenu));
    assert!(!app.state.fullscreen);
    assert!(app.doc.is_some());
    let _ = app.update(Message::Shortcut(Shortcut::FullScreen));
    assert!(app.state.fullscreen);
    let _ = app.update(Message::ToggleFullScreen);
    assert!(!app.state.fullscreen);
    if !cfg!(target_os = "macos") {
        let f11 = keyboard::Key::Named(keyboard::key::Named::F11);
        assert_eq!(
            crate::shortcuts::lookup(&f11, keyboard::Modifiers::empty()),
            Some(Shortcut::FullScreen)
        );
    }
}

#[test]
fn page_thumbnails_render_the_pages_in_view_and_jump_to_a_page() {
    let mut app = scrolling_app();
    app.state.current_page = 1;
    assert!(!app.state.thumbnails);
    let _ = app.update(Message::ToggleThumbnails);
    assert!(app.state.thumbnails);
    // The column shows about three rows in a 600 px window: those are rendered.
    let _ = app.update(Message::ThumbScrolled(0.0, 600.0));
    let total = app.doc().page_total();
    assert!(total > 5, "a long document: {total} pages");
    let mut rendered: Vec<usize> = app.thumb_cache.keys().copied().collect();
    rendered.sort_unstable();
    assert!(!rendered.is_empty(), "thumbnails were rendered");
    assert!(
        rendered.iter().all(|p| *p < 6),
        "only pages in view: {rendered:?}"
    );
    let _ = app.view();
    // Scrolling the column renders the pages that come into view.
    let _ = app.update(Message::ThumbScrolled(4.0 * THUMB_ROW_H, 600.0));
    assert!(app.thumb_cache.contains_key(&4));
    // An edit on a page redraws its thumbnail (its content hash changes).
    let _ = app.update(Message::ThumbScrolled(0.0, 600.0));
    let before = app.thumb_cache.get(&0).map(|(hash, _)| *hash);
    app.doc_mut().move_caret(|ed| ed.move_doc_start(false));
    app.canvas_focused = true;
    let _ = app.update(Message::PasteText(Some("New words ".into())));
    // Cached thumbnails defer during active typing and catch up once typing pauses.
    app.caret_activity = Instant::now() - Duration::from_secs(1);
    let _ = app.update(Message::SpellTick);
    let after = app.thumb_cache.get(&0).map(|(hash, _)| *hash);
    assert!(before.is_some() && after.is_some());
    assert_ne!(before, after, "the first page thumbnail was redrawn");
    // Clicking a thumbnail shows that page.
    let _ = app.update(Message::GoToPage(5));
    let m = app.metrics();
    assert!((app.scroll.1 - (m.page_top(5) - m.pad)).abs() < 1.0);
    assert_eq!(app.state.current_page, 6);
    // Closing the column frees the images.
    let _ = app.update(Message::ToggleThumbnails);
    assert!(!app.state.thumbnails);
    assert!(app.thumb_cache.is_empty());
    assert_eq!(thumb_range(0.0, 600.0, 2), (0, 2));
    assert_eq!(thumb_range(10_000.0, 600.0, 3), (3, 3));
}

#[test]
fn the_watermark_is_typed_applied_turned_and_removed_from_the_document_pane() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    let _ = app.update(Message::Document(DocumentMsg::WatermarkText(
        "Draft copy".into(),
    )));
    assert!(
        app.doc().editor().watermark().is_none(),
        "typing does not apply it"
    );
    let _ = app.update(Message::Document(DocumentMsg::WatermarkApply));
    let applied = app.doc().editor().watermark().cloned().expect("applied");
    assert_eq!(applied.text, "Draft copy");
    assert!(applied.diagonal);
    assert!(app.state.document.watermark_on);
    assert!(app.dirty);
    let _ = app.update(Message::Document(DocumentMsg::WatermarkDiagonal(false)));
    assert_eq!(
        app.doc().editor().watermark().map(|w| w.diagonal),
        Some(false)
    );
    let _ = app.view();
    let _ = app.update(Message::Document(DocumentMsg::WatermarkRemove));
    assert!(app.doc().editor().watermark().is_none());
    assert!(!app.state.document.watermark_on);
    assert_eq!(app.state.document.watermark_text, "");
    // Blank text applies nothing.
    let _ = app.update(Message::Document(DocumentMsg::WatermarkText("   ".into())));
    let _ = app.update(Message::Document(DocumentMsg::WatermarkApply));
    assert!(app.doc().editor().watermark().is_none());
}

#[test]
fn a_file_given_at_start_opens_straight_into_the_editor() {
    let dir = std::env::temp_dir().join(format!("libertum-argv-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let file = dir.join("Double clicked.md");
    std::fs::write(
        &file,
        "# Chapter

Opened from Explorer.
",
    )
    .expect("write");
    let settings = test_settings();
    let (app, _task) = App::boot(settings.clone(), None, Some(file.clone()));
    assert!(app.doc.is_some(), "the editor is open, not the home screen");
    assert_eq!(app.file.as_deref(), Some(file.as_path()));
    assert!(!app.dirty);
    assert!(
        paragraph_texts(&app)
            .iter()
            .any(|t| t == "Opened from Explorer.")
    );
    assert!(app.modal.is_none(), "unexpected modal: {:?}", app.modal);
    // A file that cannot be opened shows the error over the home screen.
    let (app, _task) = App::boot(settings.clone(), None, Some(dir.join("missing.odt")));
    assert!(app.doc.is_none());
    assert!(matches!(app.modal, Some(Modal::Error(_))));
    // No argument: the home screen.
    let (app, _task) = App::boot(settings, None, None);
    assert!(app.doc.is_none() || demo_requested());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn find_waits_for_a_pause_and_never_searches_an_empty_query() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    app.canvas_focused = true;
    let _ = app.update(Message::PasteText(Some("cat sat on the cat mat".into())));
    let _ = app.update(Message::OpenFind);
    // Typing schedules a search but does not run one.
    let _ = app.update(Message::FindQuery("ca".into()));
    let first = app.find_generation;
    let _ = app.update(Message::FindQuery("cat".into()));
    assert!(
        app.state.find.last.is_none(),
        "nothing searched while typing"
    );
    // The search scheduled for the shorter query is out of date and does nothing.
    let _ = app.update(Message::FindTyped(first));
    assert!(app.state.find.last.is_none());
    let current = app.find_generation;
    let _ = app.update(Message::FindTyped(current));
    assert_eq!(app.state.find.count, Some((Some(1), 2)));
    // Deleting the query to nothing searches nothing and clears the result.
    let _ = app.update(Message::FindQuery(String::new()));
    let empty = app.find_generation;
    let _ = app.update(Message::FindTyped(empty));
    assert!(app.state.find.last.is_none());
    assert_eq!(app.state.find.count, None);
    assert_eq!(app.state.find.notice, None);
    // Enter still searches at once.
    let _ = app.update(Message::FindQuery("mat".into()));
    let _ = app.update(Message::FindNext);
    assert_eq!(app.state.find.count, Some((Some(1), 1)));
}

#[test]
fn keys_a_text_field_used_never_reach_the_document() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    app.canvas_focused = true;
    let _ = app.update(Message::PasteText(Some("cat sat on the cat mat".into())));
    let _ = app.update(Message::OpenFind);
    find_typed(&mut app, "cat");
    let _ = app.update(Message::FindNext);
    let before = paragraph_texts(&app);
    let press = |text: &str, key: keyboard::Key| {
        Event::Keyboard(keyboard::Event::KeyPressed {
            key: key.clone(),
            modified_key: key,
            physical_key: keyboard::key::Physical::Unidentified(
                keyboard::key::NativeCode::Unidentified,
            ),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::empty(),
            text: Some(text.into()),
            repeat: false,
        })
    };
    let id = window::Id::unique();
    // Captured by the Find field: dropped.
    let typed = press("x", keyboard::Key::Character("x".into()));
    assert!(key_event(typed.clone(), event::Status::Captured, id).is_none());
    // Not captured (the document has the keyboard): delivered as before.
    assert!(matches!(
        key_event(typed, event::Status::Ignored, id),
        Some(Message::Keyboard(_))
    ));
    // Escape still closes the bar even though the field used it.
    let escape = press("", keyboard::Key::Named(keyboard::key::Named::Escape));
    assert!(matches!(
        key_event(escape, event::Status::Captured, id),
        Some(Message::Shortcut(Shortcut::CloseMenu))
    ));
    // A click on the bar outside its controls keeps the keyboard in the bar.
    app.canvas_focused = true;
    let _ = app.update(Message::FindBarPressed);
    assert!(!app.canvas_focused);
    assert_eq!(paragraph_texts(&app), before, "the document is untouched");
}

#[test]
fn subscriptions_hear_of_key_presses_and_close_requests_but_not_of_releases() {
    use iced_winit::is_broadcast;
    let key = keyboard::Key::Character("x".into());
    let Message::Keyboard(press) = key_press(key.clone(), Some("x"), keyboard::Modifiers::empty())
    else {
        unreachable!()
    };
    let release = keyboard::Event::KeyReleased {
        key: key.clone(),
        modified_key: key,
        physical_key: keyboard::key::Physical::Unidentified(
            keyboard::key::NativeCode::Unidentified,
        ),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::empty(),
    };
    let modifiers = keyboard::Event::ModifiersChanged(keyboard::Modifiers::CTRL);
    assert!(is_broadcast(&Event::Keyboard(press)));
    assert!(!is_broadcast(&Event::Keyboard(release)));
    assert!(!is_broadcast(&Event::Keyboard(modifiers)));

    let close = Event::Window(window::Event::CloseRequested);
    assert!(is_broadcast(&close));
    assert!(matches!(
        key_event(close, event::Status::Ignored, window::Id::unique()),
        Some(Message::CloseRequested)
    ));
}

#[test]
fn a_crashed_window_is_offered_over_a_document_opened_from_explorer() {
    let dir = std::env::temp_dir().join(format!("libertum-recover-open-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    let file = dir.join("opened.md");
    std::fs::write(&file, "Opened text.\n").expect("write");
    let lost = libertum_model::Document::from_paragraphs(vec![libertum_model::Paragraph::new(
        libertum_model::BlockId(1),
        "Unsaved before the crash",
    )]);
    let snapshots = dir.join("snapshots");
    recovery::write_as(&snapshots, CRASHED_WINDOW, lost.clone(), None).expect("a snapshot");

    // Opened from Explorer: the document shows, and the offer is over it.
    let mut app = App::with_doc(test_settings(), None, None);
    app.recovery_dir = snapshots.clone();
    let _ = app.open_path(file.clone());
    app.check_recovery();
    assert!(app.doc.is_some());
    assert!(matches!(app.modal, Some(Modal::Recovery)));
    let _ = app.update(Message::ModalChoice(ModalChoice::Restore));
    assert!(
        paragraph_texts(&app)
            .iter()
            .any(|t| t == "Unsaved before the crash")
    );
    assert!(
        recovery::load(&snapshots).is_none(),
        "the snapshot is consumed"
    );

    // A file that will not open: the error first, then the offer.
    recovery::write_as(&snapshots, CRASHED_WINDOW, lost.clone(), None).expect("a snapshot");
    let mut app = App::with_doc(test_settings(), None, None);
    app.recovery_dir = snapshots.clone();
    let _ = app.open_path(dir.join("missing.odt"));
    app.check_recovery();
    assert!(
        matches!(app.modal, Some(Modal::Error(_))),
        "the error is not hidden"
    );
    let _ = app.update(Message::ModalChoice(ModalChoice::Cancel));
    assert!(matches!(app.modal, Some(Modal::Recovery)), "then the offer");
    let _ = app.update(Message::ModalChoice(ModalChoice::Discard));
    assert!(recovery::load(&snapshots).is_none());

    // The snapshot of a window that is still running (this one) is never offered.
    recovery::write(&snapshots, lost.clone(), None).expect("our own snapshot");
    let mut app = App::with_doc(test_settings(), None, None);
    app.recovery_dir = snapshots.clone();
    app.check_recovery();
    assert!(app.modal.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------ MCP tool runner

fn runner_app() -> App {
    let mut app = mcp_app(false, None);
    let _ = app.update(Message::Runner(RunnerMsg::Open));
    app
}

/// Save a server the way the window's Add button does.
fn add_server(app: &mut App, name: &str, command: &str) {
    let _ = app.update(Message::Runner(RunnerMsg::Name(name.into())));
    let _ = app.update(Message::Runner(RunnerMsg::Command(command.into())));
    let _ = app.update(Message::Runner(RunnerMsg::Add));
}

fn notice(app: &App) -> Option<&str> {
    app.runner.as_ref().and_then(|r| r.notice.as_deref())
}

#[test]
fn the_runner_opens_only_while_mcp_is_on_and_closes_with_it() {
    let mut off = App::new(Settings::default(), None);
    let _ = off.update(Message::Runner(RunnerMsg::Open));
    assert!(off.runner.is_none(), "closed gate, no window");

    let mut dev_only = App::new(Settings::default(), None);
    let _ = dev_only.update(Message::SetDevMode(true));
    let _ = dev_only.update(Message::Runner(RunnerMsg::Open));
    assert!(dev_only.runner.is_none(), "dev mode alone is not enough");

    let mut app = runner_app();
    assert!(app.runner.is_some());
    let _ = app.update(Message::SetMcpEnabled(false));
    assert!(app.runner.is_none(), "switching MCP off closes the window");
    let _ = app.update(Message::Runner(RunnerMsg::Run));
    assert!(app.runner.is_none(), "a late message does not reopen it");
}

#[test]
fn adding_a_server_checks_the_command_and_leaves_it_unapproved() {
    let mut app = runner_app();
    add_server(&mut app, "Notes", "npx -y \"some server\"");
    assert_eq!(app.settings.mcp_servers.len(), 1);
    assert!(!app.settings.mcp_servers[0].is_approved());
    assert_eq!(app.runner.as_ref().expect("runner").selected, Some(0));
    assert!(app.runner.as_ref().expect("runner").name_draft.is_empty());

    add_server(&mut app, "Broken", "tool \"open");
    assert_eq!(notice(&app), Some(s::RUNNER_ERR_COMMAND_QUOTE));
    add_server(&mut app, "", "tool");
    assert_eq!(notice(&app), Some(s::RUNNER_ERR_ADD));
    add_server(&mut app, "Empty", "   ");
    assert_eq!(notice(&app), Some(s::RUNNER_ERR_COMMAND_EMPTY));
    assert_eq!(app.settings.mcp_servers.len(), 1, "nothing bad was saved");
}

#[test]
fn a_token_typed_with_a_web_address_is_saved_and_the_draft_cleared() {
    let mut app = runner_app();
    let _ = app.update(Message::Runner(RunnerMsg::Token("tok-abc".into())));
    add_server(&mut app, "Web", "https://example.com/mcp");
    assert_eq!(
        app.settings.mcp_servers[0].token.as_deref(),
        Some("tok-abc")
    );
    assert!(app.runner.as_ref().expect("runner").token_draft.is_empty());
    assert_eq!(notice(&app), None);

    // A program takes no token: the server is saved, the token is not, and the writer is told.
    let _ = app.update(Message::Runner(RunnerMsg::Token("tok-xyz".into())));
    add_server(&mut app, "Prog", "libertum-no-such-program-0f3a");
    assert_eq!(app.settings.mcp_servers[1].token, None);
    assert!(notice(&app).is_some_and(|n| n.contains("token")));
    assert!(app.runner.as_ref().expect("runner").token_draft.is_empty());
}

#[test]
fn a_program_is_never_started_without_approval() {
    let mut app = runner_app();
    add_server(&mut app, "Notes", "libertum-no-such-program-0f3a");
    let _ = app.update(Message::Runner(RunnerMsg::Connect(0)));
    let runner = app.runner.as_ref().expect("runner");
    assert!(
        matches!(runner.link, Link::Idle),
        "Connect alone does nothing"
    );
    assert_eq!(runner.generation, 0, "no attempt was even begun");
}

#[test]
fn approval_starts_one_attempt_and_a_failed_start_is_reported() {
    let mut app = runner_app();
    add_server(&mut app, "Notes", "libertum-no-such-program-0f3a");
    let _ = app.update(Message::Runner(RunnerMsg::ApproveAndConnect(0)));
    assert!(app.settings.mcp_servers[0].is_approved());
    let runner = app.runner.as_ref().expect("runner");
    assert!(matches!(runner.link, Link::Connecting(0)));
    let generation = runner.generation;

    // An answer to some older attempt changes nothing.
    let _ = app.update(Message::Runner(RunnerMsg::Connected(
        generation + 7,
        Err("old".into()),
    )));
    assert!(matches!(
        app.runner.as_ref().expect("runner").link,
        Link::Connecting(0)
    ));

    let _ = app.update(Message::Runner(RunnerMsg::Connected(
        generation,
        Err("no such file".into()),
    )));
    let runner = app.runner.as_ref().expect("runner");
    assert!(matches!(runner.link, Link::Idle));
    assert!(
        notice(&app)
            .is_some_and(|n| n.starts_with(s::RUNNER_ERR_CONNECT) && n.contains("no such file"))
    );
}

#[test]
fn changing_the_command_asks_for_approval_again() {
    let mut app = runner_app();
    add_server(&mut app, "Notes", "libertum-no-such-program-0f3a");
    let _ = app.update(Message::Runner(RunnerMsg::ApproveAndConnect(0)));
    let _ = app.update(Message::Runner(RunnerMsg::Disconnect));
    // The file is edited by hand to run something else.
    app.settings.mcp_servers[0].command_line = "libertum-other-program".into();
    let _ = app.update(Message::Runner(RunnerMsg::Connect(0)));
    assert!(
        matches!(app.runner.as_ref().expect("runner").link, Link::Idle),
        "the new command was never approved"
    );
}

#[test]
fn removing_a_server_ends_the_connection_and_the_selection() {
    let mut app = runner_app();
    add_server(&mut app, "One", "a");
    add_server(&mut app, "Two", "b");
    let _ = app.update(Message::Runner(RunnerMsg::ApproveAndConnect(1)));
    let before = app.runner.as_ref().expect("runner").generation;
    let _ = app.update(Message::Runner(RunnerMsg::Remove(0)));
    let runner = app.runner.as_ref().expect("runner");
    assert!(matches!(runner.link, Link::Idle));
    assert!(runner.selected.is_none());
    assert!(
        runner.generation > before,
        "an answer still on its way is ignored"
    );
    assert_eq!(app.settings.mcp_servers.len(), 1);
    assert_eq!(app.settings.mcp_servers[0].name, "Two");
}

#[test]
fn tools_fill_the_list_and_picking_one_builds_its_form() {
    let mut app = runner_app();
    let generation = app.runner.as_ref().expect("runner").generation;
    let tool = libertum_mcp::ToolInfo {
        name: "search".into(),
        description: "Find things".into(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {"query": {"type": "string"}},
            "required": ["query"]
        }),
    };
    let _ = app.update(Message::Runner(RunnerMsg::Tools(
        generation + 1,
        Ok(vec![tool.clone()]),
    )));
    assert!(
        app.runner.as_ref().expect("runner").tools.is_empty(),
        "a stale list is ignored"
    );
    let _ = app.update(Message::Runner(RunnerMsg::Tools(
        generation,
        Ok(vec![tool]),
    )));
    let _ = app.update(Message::Runner(RunnerMsg::PickTool(0)));
    let _ = app.update(Message::Runner(RunnerMsg::Field(0, "needle".into())));
    let runner = app.runner.as_ref().expect("runner");
    assert_eq!(runner.fields.len(), 1);
    assert_eq!(runner.fields[0].value, "needle");
    // Not connected, so Run does nothing rather than failing.
    let _ = app.update(Message::Runner(RunnerMsg::Run));
    assert!(!app.runner.as_ref().expect("runner").running);
}

#[test]
fn inserting_a_result_is_one_undo_step() {
    let mut app = runner_app();
    let before = first_paragraph(&app);
    let undo_before = app.doc.as_ref().expect("doc").editor().history().undo_len();
    app.runner.as_mut().expect("runner").result = Some(CallResult {
        text: "from a tool".into(),
        is_error: false,
        truncated: false,
    });
    let _ = app.update(Message::Runner(RunnerMsg::Insert));
    assert_eq!(first_paragraph(&app), format!("from a tool{before}"));
    assert!(app.dirty);
    let doc = app.doc.as_mut().expect("doc");
    assert_eq!(doc.editor().history().undo_len(), undo_before + 1);
    doc.undo().expect("undo");
    assert_eq!(first_paragraph(&app), before);
}

/// Put a recipe in the open runner window, as if it had been read from the folder.
fn add_recipe(app: &mut App, toml: &str) -> usize {
    let runner = app.runner.as_mut().expect("runner");
    runner.macros.push(crate::macros::RecipeFile {
        file: "test.toml".into(),
        recipe: crate::macros::parse(toml),
    });
    runner.macros.len() - 1
}

fn macro_status(app: &App) -> String {
    app.runner
        .as_ref()
        .and_then(|r| r.macro_status.clone())
        .unwrap_or_default()
}

const SHOUT: &str = "name = 'Shout'
        [[steps]]
kind = 'get_selection'
save_as = 't'
        [[steps]]
kind = 'replace_selection'
text = '{{t}}!'
        [[steps]]
kind = 'insert'
text = ' [done]'
";

#[test]
fn a_macro_run_is_one_undo_step_and_undo_restores_the_text() {
    let mut app = runner_app();
    let index = add_recipe(&mut app, SHOUT);
    let before = first_paragraph(&app);
    app.doc_mut().move_caret(|ed| ed.select_all());
    let undo_before = app.doc.as_ref().expect("doc").editor().history().undo_len();
    let _ = app.update(Message::Runner(RunnerMsg::RunMacro(index)));
    assert!(
        macro_status(&app).starts_with("Finished"),
        "{}",
        macro_status(&app)
    );
    assert!(app.runner.as_ref().expect("runner").macro_run.is_none());
    assert!(app.dirty);
    assert!(
        paragraph_texts(&app).iter().any(|t| t.contains("! [done]")),
        "the text was replaced and the insert came after it"
    );
    let doc = app.doc.as_mut().expect("doc");
    assert_eq!(doc.editor().history().undo_len(), undo_before + 1);
    doc.undo().expect("undo");
    assert_eq!(first_paragraph(&app), before);
}

#[test]
fn a_script_step_transforms_the_selection_and_a_failing_one_changes_nothing() {
    let mut app = runner_app();
    let good = add_recipe(
        &mut app,
        "name = 'Upper'
             [[steps]]
kind = 'get_selection'
save_as = 't'
             [[steps]]
kind = 'script'
save_as = 'u'
code = 't.to_uppercase()'
             [[steps]]
kind = 'replace_selection'
text = '{{u}}'
",
    );
    let before = first_paragraph(&app);
    app.doc_mut().move_caret(|ed| ed.select_all());
    let _ = app.update(Message::Runner(RunnerMsg::RunMacro(good)));
    assert!(
        macro_status(&app).starts_with("Finished"),
        "{}",
        macro_status(&app)
    );
    assert_eq!(first_paragraph(&app), before.to_uppercase());
    let doc = app.doc.as_mut().expect("doc");
    doc.undo().expect("undo");
    assert_eq!(first_paragraph(&app), before);

    // A script that fails at run time stops the recipe before it edits anything.
    let bad = add_recipe(
        &mut app,
        "name = 'Bad'
             [[steps]]
kind = 'get_selection'
save_as = 't'
             [[steps]]
kind = 'script'
save_as = 'u'
code = 't.no_such_method()'
             [[steps]]
kind = 'replace_selection'
text = '{{u}}'
",
    );
    app.doc_mut().move_caret(|ed| ed.select_all());
    let _ = app.update(Message::Runner(RunnerMsg::RunMacro(bad)));
    assert!(
        macro_status(&app).starts_with("Stopped"),
        "{}",
        macro_status(&app)
    );
    assert_eq!(first_paragraph(&app), before);
}

#[test]
fn a_macro_without_a_selection_stops_before_changing_anything() {
    let mut app = runner_app();
    let index = add_recipe(&mut app, SHOUT);
    let before = first_paragraph(&app);
    app.doc_mut().move_caret(|ed| ed.move_doc_start(false));
    let _ = app.update(Message::Runner(RunnerMsg::RunMacro(index)));
    assert!(
        macro_status(&app).starts_with("Stopped"),
        "{}",
        macro_status(&app)
    );
    assert_eq!(first_paragraph(&app), before);
    assert!(!app.dirty);
}

#[test]
fn a_recipe_with_a_stray_field_is_not_runnable() {
    let mut app = runner_app();
    let index = add_recipe(
        &mut app,
        "name = 'x'
[[steps]]
kind = 'get_selection'
save_as = 't'
             [[steps]]
kind = 'call_tool'
tool = 'noop'
             [[steps]]
kind = 'replace_selection'
text = 'y'
server = 'S'
",
    );
    // That recipe is invalid (a step with a stray field); it must not be runnable.
    assert!(
        app.runner.as_ref().expect("runner").macros[index]
            .recipe
            .is_err()
    );
    let _ = app.update(Message::Runner(RunnerMsg::RunMacro(index)));
    assert!(app.runner.as_ref().expect("runner").macro_run.is_none());
}

#[test]
fn a_recipe_that_needs_a_program_waits_for_it_to_be_connected() {
    let mut app = runner_app();
    let index = add_recipe(
        &mut app,
        "name = 'x'
server = 'Notes'
[[steps]]
kind = 'call_tool'
tool = 't'
",
    );
    let _ = app.update(Message::Runner(RunnerMsg::RunMacro(index)));
    assert!(macro_status(&app).contains("Connect this program first"));
    assert!(app.runner.as_ref().expect("runner").macro_run.is_none());
}

#[test]
fn editing_while_a_macro_waits_stops_it_and_keeps_the_writers_edit_apart() {
    let mut app = runner_app();
    let index = add_recipe(&mut app, SHOUT);
    app.doc_mut().move_caret(|ed| ed.select_all());
    let _ = app.update(Message::Runner(RunnerMsg::RunMacro(index)));
    // Start a fresh run by hand at the insert step, as if a tool call were out, then let
    // the writer type before it resumes.
    let runner = app.runner.as_mut().expect("runner");
    let recipe = crate::macros::parse(SHOUT).expect("recipe");
    let undo_now = app.doc.as_ref().expect("doc").editor().history().undo_len();
    runner.macro_serial += 1;
    runner.macro_run = Some(crate::mcp_runner::MacroRun {
        recipe,
        serial: runner.macro_serial,
        next: 2,
        vars: Default::default(),
        pending_save: None,
        selection: None,
        undo_before: undo_now,
        expected_undo: undo_now,
        edited: false,
    });
    app.doc
        .as_mut()
        .expect("doc")
        .edit(|ed| ed.insert_text("typed"))
        .expect("typing");
    let serial = app.runner.as_ref().expect("runner").macro_serial;
    let _ = app.update(Message::Runner(RunnerMsg::MacroCalled(
        serial,
        Ok(libertum_mcp::ToolOutput {
            text: "answer".into(),
            is_error: false,
            truncated: false,
        }),
    )));
    assert!(
        macro_status(&app).contains("edited while"),
        "{}",
        macro_status(&app)
    );
    assert!(
        !first_paragraph(&app).contains("[done]"),
        "nothing was inserted"
    );
    // A stale answer for a run that is over changes nothing.
    let _ = app.update(Message::Runner(RunnerMsg::MacroCalled(
        serial,
        Ok(libertum_mcp::ToolOutput {
            text: "late".into(),
            is_error: false,
            truncated: false,
        }),
    )));
    assert!(!first_paragraph(&app).contains("late"));
}

#[test]
fn a_cut_tool_result_is_never_used() {
    let mut app = runner_app();
    let index = add_recipe(&mut app, SHOUT);
    app.doc_mut().move_caret(|ed| ed.select_all());
    let _ = app.update(Message::Runner(RunnerMsg::RunMacro(index)));
    let runner = app.runner.as_mut().expect("runner");
    runner.macro_serial += 1;
    runner.macro_run = Some(crate::mcp_runner::MacroRun {
        recipe: crate::macros::parse(SHOUT).expect("recipe"),
        serial: runner.macro_serial,
        next: 2,
        vars: Default::default(),
        pending_save: Some("v".into()),
        selection: None,
        undo_before: 0,
        expected_undo: 0,
        edited: false,
    });
    let serial = runner.macro_serial;
    let _ = app.update(Message::Runner(RunnerMsg::MacroCalled(
        serial,
        Ok(libertum_mcp::ToolOutput {
            text: "partial".into(),
            is_error: false,
            truncated: true,
        }),
    )));
    assert!(macro_status(&app).contains("cut"), "{}", macro_status(&app));
}

#[test]
fn escape_closes_the_runner_first() {
    let mut app = runner_app();
    let _ = app.update(Message::Shortcut(Shortcut::CloseMenu));
    assert!(app.runner.is_none());
}

#[test]
fn the_link_dialog_links_the_selection_and_removes_it_again() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    app.canvas_focused = true;
    let _ = app.update(Message::PasteText(Some("read the docs today".into())));
    app.doc_mut().move_caret(|ed| ed.move_doc_start(false));
    app.doc_mut().move_caret(|ed| {
        for _ in 0..5 {
            ed.move_right(false);
        }
        for _ in 0..8 {
            ed.move_right(true);
        }
    });
    let _ = app.update(Message::OpenLink);
    assert!(matches!(
        app.modal,
        Some(Modal::Link {
            has_text: true,
            existing: false,
            ..
        })
    ));
    let _ = app.update(Message::LinkAddress("example.org/docs".into()));
    let _ = app.update(Message::ApplyLink);
    assert!(app.modal.is_none());
    let paragraph = app
        .doc()
        .editor()
        .document()
        .paragraph_at(0)
        .expect("paragraph");
    assert_eq!(paragraph.links().len(), 1);
    assert_eq!(paragraph.links()[0].url, "https://example.org/docs");
    assert_eq!(
        &paragraph.text()[paragraph.links()[0].range.clone()],
        "the docs"
    );
    // The dialog reopens on the link with its address; Remove takes it off.
    let _ = app.update(Message::OpenLink);
    assert!(matches!(
        &app.modal,
        Some(Modal::Link { existing: true, url, .. }) if url == "https://example.org/docs"
    ));
    let _ = app.update(Message::RemoveLink);
    let paragraph = app
        .doc()
        .editor()
        .document()
        .paragraph_at(0)
        .expect("paragraph");
    assert!(paragraph.links().is_empty());
}

#[test]
fn copying_inside_the_app_keeps_the_link_and_paste_as_plain_text_drops_it() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    app.canvas_focused = true;
    let _ = app.update(Message::PasteText(Some("read the docs today".into())));
    app.doc_mut().move_caret(|ed| ed.move_doc_start(false));
    app.doc_mut().move_caret(|ed| {
        for _ in 0..5 {
            ed.move_right(false);
        }
        for _ in 0..8 {
            ed.move_right(true);
        }
    });
    let _ = app.update(Message::OpenLink);
    let _ = app.update(Message::LinkAddress("example.org/docs".into()));
    let _ = app.update(Message::ApplyLink);
    let _ = app.update(Message::Copy);
    assert!(app.clip.is_some(), "the copy keeps its formatting");
    let link_count = |app: &App| {
        app.doc()
            .editor()
            .document()
            .paragraphs()
            .map(|p| p.links().len())
            .sum::<usize>()
    };
    assert_eq!(link_count(&app), 1);

    // The clipboard still holds the copy's text: pasting brings the link along.
    app.doc_mut().move_caret(|ed| ed.move_doc_end(false));
    let _ = app.update(Message::PasteText(Some("the docs".into())));
    assert_eq!(link_count(&app), 2);

    // Paste as plain text drops it.
    let _ = app.update(Message::PasteTextPlain(Some("the docs".into())));
    assert_eq!(link_count(&app), 2);

    // Text copied elsewhere in the meantime pastes as text.
    let _ = app.update(Message::PasteText(Some("something else".into())));
    assert_eq!(link_count(&app), 2);
    let text = app
        .doc()
        .editor()
        .document()
        .paragraph_at(0)
        .expect("paragraph")
        .text()
        .to_owned();
    assert!(text.ends_with("the docsthe docssomething else"), "{text}");
}

#[test]
fn a_bad_address_keeps_the_link_dialog_open_with_a_message() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    app.canvas_focused = true;
    let _ = app.update(Message::OpenLink);
    let _ = app.update(Message::LinkText("click".into()));
    let _ = app.update(Message::LinkAddress("javascript:alert(1)".into()));
    let _ = app.update(Message::ApplyLink);
    assert!(matches!(
        &app.modal,
        Some(Modal::Link { error: Some(_), .. })
    ));
    let _ = app.update(Message::LinkAddress("https://example.org".into()));
    let _ = app.update(Message::ApplyLink);
    assert!(app.modal.is_none());
    let paragraph = app
        .doc()
        .editor()
        .document()
        .paragraph_at(0)
        .expect("paragraph");
    assert_eq!(paragraph.text(), "click");
    assert_eq!(paragraph.links()[0].range, 0..5);
}

#[test]
fn a_qr_service_is_only_used_after_it_is_acknowledged_and_only_the_one_picked() {
    use libertum_qr::Service;
    let mut app = home();
    let _ = app.update(Message::OpenSettings);
    assert_eq!(app.settings.qr_service, None);
    // Picking a service does not turn it on.
    let _ = app.update(Message::SelectQrService(Some(Service::GoQr)));
    assert_eq!(app.settings.qr_service, None);
    assert_eq!(app.qr_pending, Some(Service::GoQr));
    let _ = app.view();
    // Acknowledging does.
    let _ = app.update(Message::AcknowledgeQrService);
    assert_eq!(app.settings.qr_service, Some(Service::GoQr));
    assert_eq!(app.qr_pending, None);
    // Acknowledging with nothing picked changes nothing.
    let _ = app.update(Message::AcknowledgeQrService);
    assert_eq!(app.settings.qr_service, Some(Service::GoQr));
    // Picking the other service switches the first off until the second is acknowledged.
    let _ = app.update(Message::SelectQrService(Some(Service::QrGen)));
    assert_eq!(app.settings.qr_service, None);
    let _ = app.update(Message::AcknowledgeQrService);
    assert_eq!(app.settings.qr_service, Some(Service::QrGen));
    // Back to the text block.
    let _ = app.update(Message::SelectQrService(None));
    assert_eq!(app.settings.qr_service, None);
    assert_eq!(app.qr_pending, None);
    let _ = app.view();
}

#[test]
fn clicking_the_no_provider_notice_in_the_reader_opens_the_qr_setting_and_a_provider_rebuilds_it() {
    use libertum_model::{BlockId, Document, InlineImage, Media, Paragraph};
    let mut app = app();
    let mut paragraph = Paragraph::new(BlockId(1), "");
    let qr = libertum_qr::Qr::new("dummy", libertum_qr::Level::Medium).expect("qr");
    let mut image = InlineImage::fitted(
        0,
        std::sync::Arc::new(Media::new(qr.png(4)).expect("png")),
        100.0,
    );
    image.name = InlineImage::qr_name("dummy");
    paragraph.set_images(vec![image]);
    let (view, _events) = crate::docview::DocView::open(Document::from_paragraphs(vec![paragraph]));
    app.doc = Some(view);
    app.canvas_focused = true;
    let _ = app.update(Message::OpenBeta);
    let _ = app.view();
    let notice = crate::strings::BETA_QR_UNAVAILABLE;
    let block = app
        .doc()
        .document()
        .paragraphs()
        .find(|p| p.text().contains(notice))
        .expect("the notice is in the reader")
        .id;
    app.doc.as_mut().expect("doc").move_caret(|ed| {
        ed.set_selection(
            libertum_editor::DocPosition { block, offset: 1 },
            libertum_editor::DocPosition { block, offset: 5 },
        );
    });
    let rects = app.doc().selection_rects_on(0..1);
    let r = rects.first().expect("the notice is drawn");
    let (x, y) = (r.x + r.width / 2.0, r.y + r.height / 2.0);
    assert!(!app.beta.as_ref().expect("reader").settings_open);
    let _ = app.update(Message::Canvas(CanvasEvent::Pointer {
        page: 0,
        x_pt: x,
        y_pt: y,
        extend: false,
        clicks: 1,
        command: false,
    }));
    assert!(
        app.beta.as_ref().expect("reader").settings_open,
        "the click opens the reader's settings, where the provider is"
    );
    let _ = app.view();

    // Choosing and acknowledging a provider rebuilds the reader without the notice.
    let _ = app.update(Message::SelectQrService(Some(libertum_qr::Service::GoQr)));
    let _ = app.update(Message::AcknowledgeQrService);
    assert_eq!(app.settings.qr_service, Some(libertum_qr::Service::GoQr));
    let text: String = app
        .doc()
        .document()
        .paragraphs()
        .map(|p| p.text().to_owned())
        .collect();
    assert!(!text.contains(notice), "{text}");
    assert!(text.contains("api.qrserver.com"), "{text}");
}

#[test]
fn the_qr_pop_ups_limit_is_exactly_what_a_document_code_holds() {
    use super::qr_popup::{DOCUMENT_LEVEL, DOCUMENT_MAX_BYTES};
    let most = "a".repeat(DOCUMENT_MAX_BYTES);
    assert!(libertum_qr::Qr::new(&most, DOCUMENT_LEVEL).is_ok());
    assert!(libertum_qr::Qr::new(&format!("{most}a"), DOCUMENT_LEVEL).is_err());
}

#[test]
fn chapter_items_and_text_boxes_insert_below_the_caret_without_overwriting() {
    use libertum_model::BoxKind;
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    let before = app.doc().document().paragraph_count();
    let _ = app.update(Message::OpenChapterItems);
    assert!(app.state.chapter_items_open);
    assert_eq!(app.state.open_menu, Some(Menu::Insert));
    let _ = app.update(Message::InsertBox(BoxKind::ChapterSummary));
    assert!(
        !app.state.chapter_items_open,
        "the menu closes after a pick"
    );
    assert_eq!(app.state.open_menu, None);
    let _ = app.update(Message::InsertBox(BoxKind::Plain));
    let kinds: Vec<_> = app
        .doc()
        .document()
        .body()
        .iter()
        .filter_map(|block| block.as_table())
        .map(|table| table.box_kind())
        .collect();
    assert_eq!(kinds, [Some(BoxKind::ChapterSummary), Some(BoxKind::Plain)]);
    // The paragraph that was there is still there; the boxes only added to the document.
    assert!(app.doc().document().paragraph_count() > before);
    app.doc_mut().undo().expect("undo the text box");
    app.doc_mut().undo().expect("undo the chapter summary");
    assert_eq!(app.doc().document().paragraph_count(), before);
}

#[test]
fn the_ao3_chapter_window_has_a_copy_button_for_each_chapter_item() {
    use libertum_model::BoxKind;
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Book));
    let _ = app.update(Message::InsertBox(BoxKind::ChapterNotes));
    let _ = app.doc_mut().edit(|ed| ed.insert_text("Read this first"));
    let _ = app.update(Message::OpenAo3Chapters);
    let _ = app.update(Message::Ao3Chapter(0));
    let Some(Modal::Ao3Chapter { items, html, .. }) = &app.modal else {
        panic!("the chapter window is open");
    };
    // Which chapter the box landed in depends on the caret; find the one that holds it.
    let _ = (items, html);
    let mut found = false;
    for index in 0..app.state.ao3_chapters.len() {
        let _ = app.update(Message::Ao3Chapter(index));
        if let Some(Modal::Ao3Chapter { items, html, .. }) = &app.modal
            && let Some(item) = items.iter().find(|item| item.kind == BoxKind::ChapterNotes)
        {
            assert!(item.html.contains("Read this first"), "{}", item.html);
            assert!(
                !html.contains("Read this first"),
                "kept out of the chapter text"
            );
            let _ = app.update(Message::CopyAo3Item(BoxKind::ChapterNotes));
            assert!(matches!(
                app.modal,
                Some(Modal::Ao3Chapter {
                    item_copied: Some(BoxKind::ChapterNotes),
                    ..
                })
            ));
            found = true;
            break;
        }
    }
    assert!(found, "a chapter holds the notes box");
}

#[test]
fn focus_mode_is_a_view_only_pageless_column_that_hands_the_view_back_on_exit() {
    let _lock = crate::docview::lock_previews_for_test();
    let mut app = app();
    assert!(!app.state.pageless);
    assert!(!app.doc().pageless);
    let dirty = app.dirty;

    let _ = app.update(Message::View(ViewAction::Focus));
    assert!(app.state.focus);
    assert!(app.doc().pageless, "the document reads as one column");
    assert!(
        !app.state.pageless,
        "the writer's own choice is kept, so a save does not record focus"
    );
    assert!(
        crate::docview::lite(),
        "pages are drawn the lightweight way"
    );
    let _ = app.view();
    assert_eq!(app.dirty, dirty, "focus mode is not an edit");

    // The Pageless menu item is not reachable in focus mode, and does nothing if sent.
    let _ = app.update(Message::View(ViewAction::Pageless));
    assert!(app.doc().pageless && !app.state.pageless);

    // Escape with nothing else in front leaves focus mode.
    let _ = app.update(Message::Shortcut(Shortcut::CloseMenu));
    assert!(!app.state.focus);
    assert!(!app.doc().pageless, "the paged view is back");
    assert!(!app.state.pageless);
    assert!(!crate::docview::lite());
    assert_eq!(app.dirty, dirty);
}

#[test]
fn focus_mode_gives_back_a_pageless_view_that_was_already_on() {
    let _lock = crate::docview::lock_previews_for_test();
    let mut app = app();
    let _ = app.update(Message::View(ViewAction::Pageless));
    assert!(app.state.pageless);
    let _ = app.update(Message::Shortcut(Shortcut::Focus));
    assert!(app.state.focus && app.doc().pageless && app.state.pageless);
    let _ = app.update(Message::Shortcut(Shortcut::Focus));
    assert!(!app.state.focus);
    assert!(
        app.doc().pageless && app.state.pageless,
        "still pageless, as it was chosen"
    );
}

#[test]
fn focus_mode_redraws_the_pages_and_ends_with_the_document() {
    let _lock = crate::docview::lock_previews_for_test();
    let mut app = app();
    let doc = libertum_layout::spike::generate_model_document(2, 3);
    let mut st = libertum_layout::LayoutState::from_document(
        &doc,
        libertum_layout::PageGeometry::a4(),
        libertum_layout::LayoutOptions::default(),
    );
    st.paginate_until(1);
    let theme = PageTheme::Document;
    let full = crate::docview::plan_bands_for(&st, 0, 1.0, theme, false).expect("plan");
    let lite = crate::docview::plan_bands_for(&st, 0, 1.0, theme, true).expect("plan");
    assert_ne!(
        full.keys, lite.keys,
        "switching weight redraws without clearing anything"
    );

    let _ = app.update(Message::View(ViewAction::Focus));
    assert!(crate::docview::lite());
    // Going to the home screen ends focus mode: the next document opens as it always does.
    app.go_home();
    assert!(!app.state.focus);
    assert!(!crate::docview::lite());
}

/// Nothing but the clear fills the area behind the pages, so its colour has to follow the view.
#[test]
fn the_window_is_cleared_to_the_colour_behind_the_pages() {
    let _lock = crate::docview::lock_previews_for_test();
    let clear = |app: &App| {
        let colour = app.style(&app.theme()).background_color;
        assert_eq!(colour.a, 1.0, "partial redraws need an opaque background");
        colour
    };
    let mut app = app();
    for (preference, tokens) in [
        (ThemePreference::Light, Tokens::LIGHT),
        (ThemePreference::Dark, Tokens::DARK),
    ] {
        app.theme_preference = preference;
        assert_eq!(clear(&app), tokens.canvas);
    }
    let mut start = home();
    start.theme_preference = ThemePreference::Dark;
    assert_eq!(clear(&start), Tokens::DARK.canvas);

    // Focus mode reads on the paper itself, as the page theme and the document colour it.
    let _ = app.update(Message::View(ViewAction::Focus));
    assert_eq!(clear(&app), iced::Color::WHITE);
    app.settings.page_theme = PageTheme::Sepia;
    assert_eq!(clear(&app), iced::Color::from_rgb8(0xF4, 0xEC, 0xD8));
    app.settings.page_theme = PageTheme::Document;
    let _ = app.update(Message::Document(DocumentMsg::PageColour(Some([
        200, 220, 240, 255,
    ]))));
    assert_eq!(clear(&app), iced::Color::from_rgb8(200, 220, 240));

    let _ = app.update(Message::View(ViewAction::Focus));
    assert_eq!(clear(&app), Tokens::DARK.canvas);
}

#[test]
fn auto_is_held_to_60_on_battery_only_and_fixed_caps_never_are() {
    let mut app = app();
    iced_winit::frame_cap::set_display_millihertz(Some(120_000));
    for _ in 0..4 {
        app.auto_cap.window(60.0, Some(120.0));
    }
    app.settings.frame_cap = FrameCap::Auto;
    app.on_battery = false;
    assert_eq!(app.effective_cap(), Some(120), "plugged in");
    app.on_battery = true;
    assert_eq!(app.effective_cap(), Some(60), "on battery");
    app.settings.frame_cap = FrameCap::Fps120;
    assert_eq!(
        app.effective_cap(),
        Some(120),
        "a fixed choice is respected"
    );
}

#[test]
fn a_message_alone_does_not_have_the_interface_built() {
    use iced_winit::needs_interfaces;
    use iced_winit::runtime::{Action, window::Action as Window};
    assert!(!needs_interfaces(&Action::Output(())));
    assert!(!needs_interfaces(&Action::<()>::Window(Window::RedrawAll)));
    // These look at the interface or change it, and would silently do nothing without one.
    let focus = iced::advanced::widget::operation::focusable::focus_next::<()>();
    for action in [
        Action::<()>::widget(focus),
        Action::Window(Window::RelayoutAll),
        Action::Window(Window::Close(window::Id::unique())),
        Action::Reload,
    ] {
        assert!(needs_interfaces(&action), "{action:?}");
    }
}

#[test]
fn finished_strips_ask_for_a_frame_and_send_no_message() {
    use iced::futures::{StreamExt, channel::mpsc, executor::block_on};
    use iced_winit::runtime::{Action, task::into_stream, window::Action as Window};
    let (doc, _worker) = DocView::open(libertum_layout::spike::generate_model_document(1, 1));
    let run = || {
        let (tx, events) = mpsc::unbounded();
        let pages = DocEvent::Pagination {
            pages: 1,
            complete: true,
        };
        for event in [DocEvent::PageReady, pages] {
            tx.unbounded_send(event).expect("listening");
        }
        drop(tx);
        let stream = into_stream(doc_events(Some(&doc), events)).expect("a stream");
        block_on(stream.collect::<Vec<_>>())
    };
    let is_pagination = |action: &Action<Message>| {
        matches!(
            action,
            Action::Output(Message::Doc(DocEvent::Pagination { .. }))
        )
    };

    doc.source.request(&[0], 1.0);
    let started = Instant::now();
    while doc.source.frame_started() == 0 && started.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(5));
    }
    let actions = run();
    assert!(matches!(actions[0], Action::Window(Window::RedrawAll)));
    assert!(is_pagination(&actions[1]) && actions.len() == 2);

    // A frame that already showed them needs no other.
    doc.source.frame_drawn(u64::MAX);
    let actions = run();
    assert!(is_pagination(&actions[0]) && actions.len() == 1);
}

#[test]
fn spelling_waits_for_the_page_to_stop_moving() {
    let mut app = scrolling_app();
    app.scroll = (0.0, 0.0);
    app.settings.spellcheck = true;
    let _ = app.update(Message::Canvas(CanvasEvent::Wheel {
        dx: 0.0,
        dy: 500.0,
        stepped: true,
    }));
    let before = app.spell_generation;
    let _ = app.update(Message::SpellTick);
    assert_eq!(app.spell_generation, before, "no check while gliding");
    assert!(spell_check_pending(), "it is put off, not dropped");
    app.scroll_pending = (0.0, 0.0);
    let _ = app.update(Message::SpellTick);
    assert_ne!(app.spell_generation, before, "checked at rest");
}

#[test]
fn the_app_takes_over_where_the_canvas_scrolled_to() {
    let mut app = scrolling_app();
    app.scroll = (0.0, 0.0);
    let _ = app.update(Message::Canvas(CanvasEvent::Wheel {
        dx: 0.0,
        dy: 400.0,
        stepped: true,
    }));
    let max = app.metrics().max_scroll(app.viewport_physical());
    let mut now = app.last_frame.expect("timed from the notch");
    for _ in 0..5 {
        now += Duration::from_millis(16);
        app.live_scroll.frame(now, max);
    }
    let shown = app.live_scroll.scroll().expect("published");
    assert!(shown.1 > 0.0);
    let _ = app.update(Message::Canvas(CanvasEvent::Scrolled));
    assert_eq!(app.scroll, shown);
    assert_ne!(
        app.scroll_pending,
        (0.0, 0.0),
        "the rest of the glide goes on"
    );
}

#[test]
fn a_modifier_with_backspace_or_delete_removes_a_word() {
    use keyboard::key::Named;
    let word = if cfg!(target_os = "macos") {
        keyboard::Modifiers::ALT
    } else {
        keyboard::Modifiers::CTRL
    };
    let mut app = app();
    app.canvas_focused = true;
    app.doc_mut().move_caret(|ed| ed.move_doc_start(false));
    let before = first_text(&app);
    let _ = app.update(Message::PasteTextPlain(Some("one two three ".into())));
    let press = |app: &mut App, key: Named| {
        let _ = app.update(key_press(keyboard::Key::Named(key), None, word));
    };

    press(&mut app, Named::Backspace);
    assert_eq!(first_text(&app), format!("one two {before}"));
    app.doc_mut().move_caret(|ed| ed.move_doc_start(false));
    press(&mut app, Named::Delete);
    assert_eq!(first_text(&app), format!("two {before}"));
    let _ = app.undo();
    assert_eq!(
        first_text(&app),
        format!("one two {before}"),
        "one undo step"
    );

    // While another control has the keyboard the document is left alone.
    app.canvas_focused = false;
    press(&mut app, Named::Delete);
    press(&mut app, Named::Backspace);
    assert_eq!(first_text(&app), format!("one two {before}"));
}

// ---------------------------------------------------------------- corrections while typing

/// A blank document with `text` typed into it, key by key.
fn typed(text: &str) -> App {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    app.canvas_focused = true;
    type_keys(&mut app, text);
    app
}

fn type_keys(app: &mut App, text: &str) {
    for c in text.chars() {
        let (key, text) = match c {
            '\n' => (keyboard::Key::Named(keyboard::key::Named::Enter), None),
            _ => (
                keyboard::Key::Character(c.to_string().into()),
                Some(c.to_string()),
            ),
        };
        let _ = app.update(key_press(
            key,
            text.as_deref(),
            keyboard::Modifiers::default(),
        ));
    }
}

fn press(app: &mut App, key: keyboard::key::Named) {
    let _ = app.update(key_press(
        keyboard::Key::Named(key),
        None,
        keyboard::Modifiers::default(),
    ));
}

/// The middle of the first dotted line.
fn first_mark(app: &App) -> (f32, f32) {
    let rects = app.correction_rects();
    let r = rects.first().expect("a dotted line");
    (r.x + r.width / 2.0, r.y + r.height / 2.0)
}

#[test]
fn the_word_after_a_full_stop_is_capitalised_and_marked_when_it_is_finished() {
    let mut app = typed("It rained. then");
    assert_eq!(first_text(&app), "It rained. then", "not while it is typed");
    assert!(app.correction_rects().is_empty());
    type_keys(&mut app, " it stopped. so\nwe");
    assert_eq!(
        paragraph_texts(&app),
        ["It rained. Then it stopped. So", "we"]
    );
    assert_eq!(app.correction_rects().len(), 2);
    let _ = app.view();
}

#[test]
fn undo_takes_the_capital_back_before_the_typing_and_it_stays_back() {
    let mut app = typed("It rained. then ");
    let _ = app.undo();
    assert_eq!(first_text(&app), "It rained. then ");
    assert!(app.correction_rects().is_empty());
    // Finishing the same word again does not bring it back.
    press(&mut app, keyboard::key::Named::Backspace);
    type_keys(&mut app, ", ");
    assert_eq!(first_text(&app), "It rained. then, ");
}

#[test]
fn only_the_caret_takes_the_dotted_line_away() {
    let mut app = typed("It rained. then it stopped.");
    assert_eq!(app.correction_rects().len(), 1);
    press(&mut app, keyboard::key::Named::ArrowLeft);
    assert_eq!(app.correction_rects().len(), 1, "somewhere else");
    for _ in 0.." it stopped".len() {
        press(&mut app, keyboard::key::Named::ArrowLeft);
    }
    assert!(app.correction_rects().is_empty());
    assert_eq!(first_text(&app), "It rained. Then it stopped.");
}

#[test]
fn a_right_click_on_a_corrected_word_can_change_it_back() {
    let mut app = typed("It rained. then it stopped");
    let (x, y) = first_mark(&app);
    let _ = app.update(right_click(x, y));
    let correction = |app: &App| {
        app.context_menu
            .as_ref()
            .and_then(|menu| menu.correction.clone())
    };
    assert!(correction(&app).is_some());
    let _ = app.view();
    // The caret went there with the click, so the line is gone, but the menu still offers it.
    assert!(app.correction_rects().is_empty());
    let _ = app.update(Message::CloseMenu);
    let _ = app.update(right_click(x, y));
    let made = correction(&app).expect("still offered");
    assert_eq!(made.original, "then");
    let _ = app.update(Message::CorrectionUndo(made.clone()));
    assert_eq!(first_text(&app), "It rained. then it stopped");
    assert!(app.context_menu.is_none());
    assert!(app.dirty);
    // A stale command does nothing.
    let _ = app.update(Message::CorrectionUndo(made));
    assert_eq!(first_text(&app), "It rained. then it stopped");
    let _ = app.update(right_click(x, y));
    assert!(correction(&app).is_none(), "nothing left to change back");
}

#[test]
fn turning_capitals_off_stops_them_and_clears_the_lines() {
    let mut app = typed("It rained. then it stopped. ");
    assert!(app.settings.auto_capitals, "on by default");
    let _ = app.update(Message::SetCorrects(corrections::Kind::Capital, false));
    assert!(app.correction_rects().is_empty());
    type_keys(&mut app, "so we left");
    assert_eq!(
        first_text(&app),
        "It rained. Then it stopped. so we left",
        "what was corrected stays corrected"
    );
}

#[test]
fn a_paragraph_starts_with_a_capital_but_not_a_list_item_or_a_table_cell() {
    let mut app = typed("it rained\nthen it stopped\n");
    assert_eq!(paragraph_texts(&app), ["It rained", "Then it stopped", ""]);
    assert_eq!(app.correction_rects().len(), 2);
    let _ = app.update(Message::Format(FormatMsg::ListKind(ListKind::Numbered)));
    type_keys(&mut app, "milk and eggs. then bread");
    assert_eq!(paragraph_texts(&app)[2], "milk and eggs. Then bread");

    let mut app = typed("");
    let _ = app.update(Message::Insert(InsertAction::Table));
    app.canvas_focused = true;
    type_keys(&mut app, "milk and eggs");
    let caret = app.doc().editor().caret();
    let cell = app.doc().document().paragraph(caret.block).expect("a cell");
    assert_eq!(cell.text(), "milk and eggs");
}

#[test]
fn pasted_text_is_not_corrected() {
    let mut app = typed("");
    let _ = app.update(Message::PasteText(Some(
        "It rained. then it stopped.".into(),
    )));
    assert_eq!(first_text(&app), "It rained. then it stopped.");
}

#[test]
fn a_dotted_line_follows_its_word_and_stays_with_its_document() {
    let mut app = typed("It rained. then it stopped");
    let before = first_mark(&app);
    press(&mut app, keyboard::key::Named::Home);
    type_keys(&mut app, "Oh ");
    assert!(first_mark(&app).0 > before.0);
    app.go_home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    assert!(app.correction_rects().is_empty());
}

/// Writing a long document takes a while, and the writer may type on or open another meanwhile.
#[test]
fn what_is_typed_while_a_save_runs_is_not_taken_for_saved() {
    let mut app = app();
    app.canvas_focused = true;
    let type_x = |app: &mut App| {
        let key = keyboard::Key::Character("x".into());
        let _ = app.update(key_press(key, Some("x"), keyboard::Modifiers::NONE));
    };
    let saved = |written: Written| Message::Saved {
        path: PathBuf::from("Book.docx"),
        written: Box::new(written),
        result: Ok(None),
    };
    type_x(&mut app);
    let written = app.written();
    type_x(&mut app);
    app.after_save = Some(Pending::Home);
    let _ = app.update(saved(written));
    assert!(app.dirty, "the second letter is in no file yet");
    assert!(app.doc.is_some());
    assert!(
        matches!(app.modal, Some(Modal::Unsaved { .. })),
        "asks again"
    );
    let _ = app.update(saved(app.written()));
    assert!(!app.dirty);

    let written = app.written();
    app.go_home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    let _ = app.update(saved(written));
    assert_eq!(app.file, None, "that file holds the other document");
}

#[test]
fn a_file_opened_and_saved_again_keeps_its_text_in_every_format() {
    let document = libertum_model::Document::from_paragraphs(vec![libertum_model::Paragraph::new(
        libertum_model::BlockId(1),
        "Kept to the last word.",
    )]);
    for extension in ["lbtd", "docx", "odt", "rtf", "md", "html"] {
        let name = format!("libertum-reopen-{}.{extension}", std::process::id());
        let path = std::env::temp_dir().join(name);
        FileContext::new(Format::for_path(&path), document.clone())
            .save_in_place(&path)
            .expect("first save");
        let (mut context, opened, _) = FileContext::open(&path).expect("opens");
        context.set_document(opened);
        context.save_in_place(&path).expect("second save");
        let (_, again, _) = FileContext::open(&path).expect("opens again");
        let text: Vec<_> = again.paragraphs().map(|p| p.text().to_owned()).collect();
        assert_eq!(text, ["Kept to the last word."], "{extension}");
        let _ = std::fs::remove_file(&path);
    }
}

/// Two saves at once would share a temporary file, and quitting cuts a running save short.
#[test]
fn saves_run_one_at_a_time_and_quitting_waits_for_them() {
    let path = PathBuf::from("/nonexistent/Book.docx");
    let done = |path: &Path, written: Written| Message::Saved {
        path: path.to_owned(),
        written: Box::new(written),
        result: Ok(None),
    };
    let mut app = app();
    app.file = Some(PathBuf::from("/nonexistent/Old.docx"));
    app.dirty = true;
    let _ = app.write_document(PathBuf::from("/nonexistent/Old.docx"));
    let first = app.written();
    assert!(app.saving.is_some());
    // Save As while the old file is still being written: it waits, and has the last word.
    let _ = app.write_document(path.clone());
    assert!(app.save_next.is_some());
    let _ = app.update(done(Path::new("/nonexistent/Old.docx"), first));
    assert!(app.saving.is_some() && app.save_next.is_none());
    let _ = app.update(done(&path, app.written()));
    assert_eq!(app.file, Some(path.clone()));
    assert!(app.saving.is_none() && !app.dirty);

    // Closing an unchanged document waits for its copy to be written; asking twice does not.
    let _ = app.write_document(path.clone());
    let _ = app.update(Message::CloseRequested);
    assert!(app.exit_after_save.is_some() && app.modal.is_none());
    assert!(!app.quits_after_save(), "a second request quits at once");
    let _ = app.update(done(&path, app.written()));
    assert!(app.exit_after_save.is_none());

    // A question asked while the save ran is answered by it; other windows stay open.
    app.dirty = true;
    let _ = app.write_document(path.clone());
    app.modal = Some(Modal::Unsaved {
        pending: Pending::Home,
    });
    let _ = app.update(done(&path, app.written()));
    assert!(app.modal.is_none() && app.doc.is_none(), "went home");
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    let _ = app.write_document(path.clone());
    app.modal = Some(Modal::Stitch);
    let _ = app.update(done(&path, app.written()));
    assert!(matches!(app.modal, Some(Modal::Stitch)));
}

#[test]
fn a_save_that_ends_while_the_reader_is_open_still_counts() {
    let mut app = app();
    app.dirty = true;
    let path = PathBuf::from("/nonexistent/Book.docx");
    let _ = app.write_document(path.clone());
    let written = app.written();
    let _ = app.update(Message::OpenBeta);
    assert!(app.beta.is_some());
    let _ = app.update(Message::Saved {
        path: path.clone(),
        written: Box::new(written),
        result: Ok(None),
    });
    assert!(app.beta.is_some(), "the reader stays open");
    assert!(!app.dirty && app.saving.is_none());
    assert_eq!(app.file, Some(path));
}
