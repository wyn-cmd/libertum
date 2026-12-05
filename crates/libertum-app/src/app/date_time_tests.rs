//! Tests for the Date & Time chooser, moved out of `app.rs` unchanged.

use super::tests::{app, home, three_paragraph_doc};
use super::*;

fn open_chooser(app: &mut App) {
    let _ = app.update(Message::OpenDateTime);
    assert!(
        matches!(app.modal, Some(Modal::DateTime { .. })),
        "the Insert menu opens the Date & Time chooser"
    );
}

#[test]
fn the_chooser_inserts_the_chosen_format_and_source() {
    let mut app = three_paragraph_doc();
    app.doc_mut().move_caret(|ed| ed.move_doc_start(false));
    open_chooser(&mut app);
    let _ = app.update(Message::DateTimeFormat(DateTimeFormat::DateIso));
    let _ = app.update(Message::DateTimeInsert);
    assert!(app.modal.is_none(), "the chooser closes after inserting");
    let paragraph = app
        .doc()
        .document()
        .paragraph_at(0)
        .expect("the first paragraph");
    assert_eq!(paragraph.date_fields().len(), 1);
    let field = &paragraph.date_fields()[0];
    assert_eq!(field.format, DateTimeFormat::DateIso);
    assert_eq!(field.source, DateTimeSource::Inserted);
    let shown = &paragraph.text()[field.range.clone()];
    assert_eq!(shown.len(), 10, "an ISO date: {shown}");
    assert!(shown.starts_with("20") && shown.matches('-').count() == 2);
}

#[test]
fn an_updated_field_is_rewritten_by_a_save_and_a_fixed_one_is_not() {
    let mut app = three_paragraph_doc();
    app.doc_mut().move_caret(|ed| ed.move_doc_start(false));
    // The document was saved in 2023.
    app.doc_mut()
        .edit(|ed| {
            ed.mark_saved_at(1_700_000_000);
            Ok(Default::default())
        })
        .expect("mark");
    open_chooser(&mut app);
    let _ = app.update(Message::DateTimeFormat(DateTimeFormat::DateIso));
    let _ = app.update(Message::DateTimeUpdated(true));
    let _ = app.update(Message::DateTimeInsert);
    let before = app
        .doc()
        .document()
        .paragraph_at(0)
        .expect("the first paragraph")
        .text()
        .to_owned();
    let old = libertum_editor::format_date_time(1_700_000_000, DateTimeFormat::DateIso);
    assert!(
        before.contains(&old),
        "the field shows the last save: {before}"
    );
    assert_eq!(
        app.doc()
            .document()
            .paragraph_at(0)
            .expect("paragraph")
            .date_fields()[0]
            .source,
        DateTimeSource::Updated
    );

    // Saving refreshes the field before the document is written (the write itself runs on
    // a task the test does not poll; the refresh is synchronous).
    let path = std::env::temp_dir().join(format!("libertum-date-save-{}.lbtd", std::process::id()));
    app.file = Some(path);
    let _ = app.save_document(false);
    let after = app
        .doc()
        .document()
        .paragraph_at(0)
        .expect("the first paragraph")
        .text()
        .to_owned();
    assert_ne!(before, after, "the updated field changed with the save");
    assert_eq!(
        app.doc()
            .document()
            .paragraph_at(0)
            .expect("paragraph")
            .date_fields()
            .len(),
        1,
        "it is still a field"
    );

    // A fixed field keeps its text through a save.
    let mut fixed = three_paragraph_doc();
    fixed.doc_mut().move_caret(|ed| ed.move_doc_start(false));
    open_chooser(&mut fixed);
    let _ = fixed.update(Message::DateTimeFormat(DateTimeFormat::DateIso));
    let _ = fixed.update(Message::DateTimeInsert);
    let before = fixed
        .doc()
        .document()
        .paragraph_at(0)
        .expect("paragraph")
        .text()
        .to_owned();
    fixed.file =
        Some(std::env::temp_dir().join(format!("libertum-date-fixed-{}.lbtd", std::process::id())));
    let _ = fixed.save_document(false);
    assert_eq!(
        fixed
            .doc()
            .document()
            .paragraph_at(0)
            .expect("paragraph")
            .text(),
        before,
        "an inserted field does not change on save"
    );
}

#[test]
fn escape_closes_the_date_time_chooser() {
    let mut app = three_paragraph_doc();
    open_chooser(&mut app);
    let _ = app.update(Message::Shortcut(Shortcut::CloseMenu));
    assert!(app.modal.is_none(), "Escape closes the chooser");
}

#[test]
fn the_ao3_chapter_list_opens_and_copies_the_chapter_html() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Book));
    let _ = app.update(Message::OpenAo3Chapters);
    assert!(app.state.ao3_open);
    assert!(
        !app.state.ao3_chapters.is_empty(),
        "the Book template has headings"
    );
    let title = app.state.ao3_chapters[0].title.clone();
    let _ = app.update(Message::Ao3Chapter(0));
    match &app.modal {
        Some(Modal::Ao3Chapter {
            title: shown,
            html,
            copied,
            words,
            ..
        }) => {
            assert_eq!(shown, &title);
            assert!(!html.is_empty());
            assert!(html.contains('<'), "the fragment is HTML");
            assert!(!copied);
            assert_eq!(*words, 0, "the template chapter has no text yet");
        }
        _ => panic!("the AO3 chapter window is open"),
    }
    let _ = app.update(Message::CopyAo3);
    assert!(matches!(
        app.modal,
        Some(Modal::Ao3Chapter { copied: true, .. })
    ));
    let _ = app.update(Message::CloseAo3);
    assert!(app.modal.is_none());
}

/// A document whose first paragraph is a Heading 1 and whose body talks about dragons,
/// with a small local AO3 vocabulary, for the tag-suggestion tests.
fn tagged_chapter_app() -> App {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    let _ = app.update(Message::PasteText(Some(
        "Chapter One\nThe dragon circled the keep.\nAnother dragon answered.".into(),
    )));
    app.doc_mut().move_caret(|ed| ed.move_doc_start(false));
    let _ = app.update(Message::Format(FormatMsg::Style(ParagraphStyle::Heading1)));
    app.settings.tags = vec![
        Tag::new("Dragons", TagCategory::Character),
        Tag::new("Slow Burn", TagCategory::Freeform),
    ];
    app
}

/// The position of a suggested tag in the open chapter window.
fn suggestion_index(app: &App, name: &str) -> usize {
    match &app.modal {
        Some(Modal::Ao3Chapter { suggestions, .. }) => suggestions
            .iter()
            .position(|suggestion| suggestion.tag.name == name)
            .unwrap_or_else(|| panic!("{name} is suggested")),
        _ => panic!("the AO3 chapter window is open"),
    }
}

#[test]
fn a_chapter_window_suggests_tags_from_the_vocabulary_and_explains_them() {
    let mut app = tagged_chapter_app();
    let _ = app.update(Message::OpenAo3Chapters);
    let _ = app.update(Message::Ao3Chapter(0));
    let Some(Modal::Ao3Chapter {
        suggestions,
        selected,
        ..
    }) = &app.modal
    else {
        panic!("the AO3 chapter window is open");
    };
    assert!(!suggestions.is_empty(), "the chapter is about a dragon");
    let dragons = suggestions
        .iter()
        .find(|suggestion| suggestion.tag.name == "Dragons")
        .expect("Dragons is suggested");
    assert_eq!(dragons.tag.category, TagCategory::Character);
    assert_eq!(dragons.matched[0].term, "dragon");
    assert!(dragons.matched[0].count >= 2);
    assert!(
        !suggestions.iter().any(|s| s.tag.name == "Slow Burn"),
        "a tag the chapter never mentions is not suggested"
    );
    assert!(
        selected.iter().all(|on| !on),
        "nothing is ticked until the writer says so"
    );
}

#[test]
fn ticking_a_suggested_tag_and_copying_writes_the_comma_separated_list() {
    let mut app = tagged_chapter_app();
    let _ = app.update(Message::OpenAo3Chapters);
    let _ = app.update(Message::Ao3Chapter(0));
    let index = suggestion_index(&app, "Dragons");
    let _ = app.update(Message::ToggleSuggestedTag(index));
    assert!(
        matches!(&app.modal, Some(Modal::Ao3Chapter { selected, .. }) if selected[index]),
        "the tick reaches the window"
    );
    let _ = app.update(Message::CopySuggestedTags);
    assert!(matches!(
        &app.modal,
        Some(Modal::Ao3Chapter {
            tags_copied: true,
            ..
        })
    ));
    // Unticking clears the note, so it cannot claim a stale copy.
    let _ = app.update(Message::ToggleSuggestedTag(index));
    assert!(matches!(
        &app.modal,
        Some(Modal::Ao3Chapter {
            tags_copied: false,
            ..
        })
    ));
}

/// An app showing a two-chapter story, for the tag library tests.
fn library_app(paragraphs: &[(&str, bool)]) -> App {
    use libertum_model::{BlockId, Document, ParaProps, Paragraph, StyleId};
    let mut app = app();
    let document = Document::from_paragraphs(
        paragraphs
            .iter()
            .enumerate()
            .map(|(i, (text, heading))| {
                let p = Paragraph::new(BlockId(i as u64 + 1), *text);
                if *heading {
                    p.with_props(ParaProps {
                        style: StyleId::HEADING_1,
                        outline_level: Some(1),
                        ..ParaProps::default()
                    })
                } else {
                    p
                }
            })
            .collect(),
    );
    let (doc, _rx) = DocView::open(document);
    app.doc = Some(doc);
    app
}

fn library_suggested(app: &App) -> Vec<(TagCategory, String)> {
    match &app.modal {
        Some(Modal::Ao3Chapter { suggestions, .. }) => suggestions
            .iter()
            .map(|s| (s.tag.category, s.tag.name.clone()))
            .collect(),
        _ => Vec::new(),
    }
}

#[test]
fn full_names_come_from_the_whole_story_and_copied_tags_are_remembered() {
    let mut app = library_app(&[
        ("One", true),
        ("Mara Ellison met Tomas Reyes at the harbour.", false),
        ("Later Mara Ellison wrote to Tomas Reyes.", false),
        ("Two", true),
        ("Then Mara kissed Tomas.", false),
        ("And Mara held Tomas, her love.", false),
        ("So Mara watched Tomas sleep; she kissed him.", false),
    ]);
    let _ = app.update(Message::OpenAo3Chapters);
    let _ = app.update(Message::Ao3Chapter(1));
    let tags = library_suggested(&app);
    assert!(
        tags.contains(&(TagCategory::Character, "Mara Ellison".into())),
        "{tags:?}"
    );
    assert!(
        tags.contains(&(TagCategory::Character, "Tomas Reyes".into())),
        "{tags:?}"
    );
    assert!(
        tags.contains(&(TagCategory::Relationship, "Mara Ellison/Tomas Reyes".into())),
        "{tags:?}"
    );
    // Ticking the characters and copying them puts them in the library.
    let index = suggestion_index(&app, "Mara Ellison");
    let _ = app.update(Message::ToggleSuggestedTag(index));
    let _ = app.update(Message::CopySuggestedTags);
    assert_eq!(
        app.tag_cache
            .names(TagCategory::Character)
            .collect::<Vec<_>>(),
        ["Mara Ellison"]
    );

    // Another story that never writes the full name still finds it from the library.
    app.tag_cache.learn(&[libertum_export::Tag::new(
        "Tomas Reyes/Mara Ellison",
        TagCategory::Relationship,
    )]);
    app.tag_cache.learn(&[libertum_export::Tag::new(
        "Tomas Reyes",
        TagCategory::Character,
    )]);
    let mut other = library_app(&[
        ("Three", true),
        ("Then Mara kissed Tomas.", false),
        ("And Mara held Tomas, her love.", false),
        ("So Mara watched Tomas sleep; she kissed him.", false),
    ]);
    other.tag_cache = app.tag_cache.clone();
    let _ = other.update(Message::OpenAo3Chapters);
    let _ = other.update(Message::Ao3Chapter(0));
    let tags = library_suggested(&other);
    assert!(
        tags.contains(&(TagCategory::Character, "Mara Ellison".into())),
        "{tags:?}"
    );
    // The pairing comes back written the writer's way, once.
    let pairs: Vec<&String> = tags
        .iter()
        .filter(|(c, _)| *c == TagCategory::Relationship)
        .map(|(_, n)| n)
        .collect();
    assert_eq!(pairs, ["Tomas Reyes/Mara Ellison"], "{tags:?}");
}

#[test]
fn copied_and_removed_tags_are_hidden_for_the_work_until_shown_again() {
    let story = [
        ("One", true),
        ("Mara Ellison met Tomas Reyes at the harbour.", false),
        ("Later Mara Ellison wrote to Tomas Reyes.", false),
        ("Then Mara kissed Tomas.", false),
        ("Two", true),
        ("Then Mara kissed Tomas.", false),
        ("And Mara held Tomas, her love.", false),
        ("So Mara watched Tomas sleep; she kissed him.", false),
    ];
    let mut app = library_app(&story);
    let has = |app: &App, name: &str| library_suggested(app).iter().any(|(_, n)| n == name);
    let _ = app.update(Message::OpenAo3Chapters);
    let _ = app.update(Message::Ao3Chapter(1));
    assert!(has(&app, "Mara Ellison") && has(&app, "Tomas Reyes"));
    // Copying Mara: it stays in view now, and is gone the next time.
    let index = suggestion_index(&app, "Mara Ellison");
    let _ = app.update(Message::ToggleSuggestedTag(index));
    let _ = app.update(Message::CopySuggestedTags);
    assert!(has(&app, "Mara Ellison"), "still shown right after copying");
    let _ = app.update(Message::CloseAo3);
    let _ = app.update(Message::OpenAo3Chapters);
    let _ = app.update(Message::Ao3Chapter(0));
    assert!(!has(&app, "Mara Ellison"), "already on the work");
    // The – button hides at once, and in every chapter.
    let index = suggestion_index(&app, "Tomas Reyes");
    let _ = app.update(Message::DismissSuggestedTag(index));
    assert!(!has(&app, "Tomas Reyes"));
    let _ = app.update(Message::Ao3Chapter(1));
    assert!(!has(&app, "Tomas Reyes"), "hidden for the whole work");
    assert_eq!(app.work_tags.hidden(), 2);
    // Show Again brings both back.
    let _ = app.update(Message::ShowHiddenTags);
    assert!(has(&app, "Mara Ellison") && has(&app, "Tomas Reyes"));

    // Kept beside the file: the unsaved document's list is written on its first save
    // and read back for the same file later.
    let index = suggestion_index(&app, "Tomas Reyes");
    let _ = app.update(Message::DismissSuggestedTag(index));
    let dir = super::tests::synced_folder_for_tags("work-tags");
    let path = dir.join("story.lbtd");
    app.file = Some(path.clone());
    let _ = app.update(Message::Ao3Chapter(1));
    let mut again = library_app(&story);
    again.file = Some(path);
    let _ = again.update(Message::OpenAo3Chapters);
    let _ = again.update(Message::Ao3Chapter(1));
    assert!(
        !has(&again, "Tomas Reyes"),
        "read back from beside the file"
    );
    assert!(has(&again, "Mara Ellison"));
}

#[test]
fn starter_and_imported_tags_are_suggested_from_the_chapters_words() {
    let mut app = library_app(&[
        ("One", true),
        ("She pressed a bandage to the wound.", false),
        ("The fever broke at dawn; the wound was clean.", false),
        ("He changed the bandage again and held her.", false),
    ]);
    app.settings.use_starter_tags = true;
    let _ = app.update(Message::OpenAo3Chapters);
    let _ = app.update(Message::Ao3Chapter(0));
    let tags = library_suggested(&app);
    assert!(
        tags.contains(&(TagCategory::Freeform, "Hurt/Comfort".into())),
        "the starter list knows Hurt/Comfort: {tags:?}"
    );
    let _ = app.update(Message::SetStarterTags(false));
    assert!(!library_suggested(&app).contains(&(TagCategory::Freeform, "Hurt/Comfort".into())));

    // An imported tag is suggested once the chapter uses its words twice.
    let imported = libertum_export::parse_tag_import("Freeform: Field Medicine\n".as_bytes());
    let _ = app.update(Message::TagFileImported(Ok(imported)));
    assert_eq!(app.tag_cache.counts(), (0, 1));
    assert!(app.tag_cache_notice.is_some());
    let _ = app.update(Message::Ao3Chapter(0));
    let _ = app.update(Message::TagFileImported(Ok(Vec::new())));
    let mut medic = library_app(&[
        ("One", true),
        ("The medicine was in the field kit.", false),
        ("Out in the field, medicine ran short.", false),
    ]);
    medic.tag_cache = app.tag_cache.clone();
    let _ = medic.update(Message::OpenAo3Chapters);
    let _ = medic.update(Message::Ao3Chapter(0));
    assert!(
        library_suggested(&medic).contains(&(TagCategory::Freeform, "Field Medicine".into())),
        "{:?}",
        library_suggested(&medic)
    );
    let _ = app.update(Message::ForgetLearnedTags);
    assert_eq!(app.tag_cache.counts(), (0, 1), "imported tags stay");
}

#[test]
fn the_rating_and_warnings_can_only_be_added_by_their_fixed_names() {
    let mut app = tagged_chapter_app();
    let _ = app.update(Message::OpenTagVocabulary);
    let before = app.settings.tags.len();
    // A typed rating is not one of AO3's, so it is not added.
    let _ = app.update(Message::TagCategoryPicked(TagCategory::Rating));
    let _ = app.update(Message::TagDraft("Teen".into()));
    let _ = app.update(Message::AddTag);
    assert_eq!(app.settings.tags.len(), before);
    // Picked from the list, it is added in AO3's own spelling, whatever case was given.
    let _ = app.update(Message::FixedTagPicked("Explicit"));
    let _ = app.update(Message::AddTag);
    assert!(
        app.settings
            .tags
            .iter()
            .any(|tag| tag.name == "Explicit" && tag.category == TagCategory::Rating)
    );
    // Switching to a category with a fixed list drops a name typed for another.
    let _ = app.update(Message::TagCategoryPicked(TagCategory::Freeform));
    let _ = app.update(Message::TagDraft("Mood piece".into()));
    let _ = app.update(Message::TagCategoryPicked(TagCategory::Warning));
    assert!(app.tag_draft.is_empty());
    // A name that is fine for the new category is kept.
    let _ = app.update(Message::TagCategoryPicked(TagCategory::Freeform));
    let _ = app.update(Message::TagDraft("Mood piece".into()));
    let _ = app.update(Message::TagCategoryPicked(TagCategory::Relationship));
    assert_eq!(app.tag_draft, "Mood piece");
}

#[test]
fn a_chapter_with_a_heading_can_copy_its_title_and_the_whole_document_cannot() {
    let mut chaptered = tagged_chapter_app();
    let _ = chaptered.update(Message::OpenAo3Chapters);
    let _ = chaptered.update(Message::Ao3Chapter(0));
    let Some(Modal::Ao3Chapter {
        title, has_title, ..
    }) = &chaptered.modal
    else {
        panic!("the chapter window is open");
    };
    assert!(*has_title, "a chapter that starts at a heading has a title");
    assert!(!title.trim().is_empty());
    let _ = chaptered.update(Message::CopyAo3Title);
    assert!(matches!(
        &chaptered.modal,
        Some(Modal::Ao3Chapter {
            title_copied: true,
            ..
        })
    ));

    // A document with no matching heading is one "Whole document" chapter: that name is
    // a label, not a title, so there is nothing to copy and the button does nothing.
    let mut plain = app();
    let _ = plain.update(Message::OpenAo3Chapters);
    let _ = plain.update(Message::Ao3Chapter(0));
    assert!(matches!(
        &plain.modal,
        Some(Modal::Ao3Chapter {
            has_title: false,
            ..
        })
    ));
    let _ = plain.update(Message::CopyAo3Title);
    assert!(matches!(
        &plain.modal,
        Some(Modal::Ao3Chapter {
            title_copied: false,
            ..
        })
    ));
}

/// A chapter with two recurring characters who share romantic scenes and a recurring word,
/// and no vocabulary at all, for the suggestions drawn from the text.
fn story_app() -> App {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Blank));
    let story = "Chapter One\n\
            Mara watched the dragon circle the keep. Voss stood beside her.\n\
            \"The dragon is early,\" Mara said. Voss nodded and Mara frowned.\n\
            Voss looked at Mara and smiled. The dragon landed, and the dragon roared.\n\
            Voss kissed Mara, and the dragon watched. Mara loved the dragon.\n\
            Voss held Mara close. The dragon slept.\n\
            Voss whispered that he loved her, and Mara kissed Voss.";
    let _ = app.update(Message::PasteText(Some(story.into())));
    app.doc_mut().move_caret(|ed| ed.move_doc_start(false));
    let _ = app.update(Message::Format(FormatMsg::Style(ParagraphStyle::Heading1)));
    app.settings.tags = Vec::new();
    app
}

fn open_first_chapter(app: &mut App) {
    let _ = app.update(Message::OpenAo3Chapters);
    let _ = app.update(Message::Ao3Chapter(0));
}

fn suggested(app: &App, category: TagCategory) -> Vec<String> {
    match &app.modal {
        Some(Modal::Ao3Chapter { suggestions, .. }) => suggestions
            .iter()
            .filter(|s| s.tag.category == category)
            .map(|s| s.tag.name.clone())
            .collect(),
        _ => panic!("the AO3 chapter window is open"),
    }
}

#[test]
fn the_chapter_window_suggests_characters_pairings_and_keywords_from_the_text_alone() {
    let mut app = story_app();
    assert!(app.settings.auto_suggest_tags, "on by default");
    open_first_chapter(&mut app);
    let characters = suggested(&app, TagCategory::Character);
    assert!(characters.contains(&"Mara".to_owned()), "{characters:?}");
    assert!(characters.contains(&"Voss".to_owned()), "{characters:?}");
    assert_eq!(
        suggested(&app, TagCategory::Relationship),
        vec!["Mara/Voss".to_owned()]
    );
    assert!(suggested(&app, TagCategory::Freeform).contains(&"Dragon".to_owned()));
    // Never a rating or a warning, and nothing is ticked for the writer.
    assert!(suggested(&app, TagCategory::Rating).is_empty());
    assert!(suggested(&app, TagCategory::Warning).is_empty());
    assert!(matches!(
        &app.modal,
        Some(Modal::Ao3Chapter { selected, .. }) if selected.iter().all(|on| !on)
    ));
}

#[test]
fn saved_characters_and_fandoms_lead_the_suggestions_in_ao3_form() {
    let mut app = story_app();
    app.characters
        .list
        .add("Mara Voss (Tides)", "", "", Vec::new())
        .expect("character");
    app.characters.list.set_fandoms(["Tides".to_owned()]);
    app.settings.tags = vec![Tag::new("Tides", TagCategory::Fandom)];
    open_first_chapter(&mut app);
    let Some(Modal::Ao3Chapter { suggestions, .. }) = &app.modal else {
        panic!("the chapter window is open");
    };
    let names: Vec<(&str, TagCategory)> = suggestions
        .iter()
        .map(|s| (s.tag.name.as_str(), s.tag.category))
        .collect();
    assert_eq!(
        &names[..2],
        &[
            ("Tides", TagCategory::Fandom),
            ("Mara Voss (Tides)", TagCategory::Character)
        ],
        "{names:?}"
    );
    // The saved character replaces the bare names worked out from the text, and the
    // fandom is not offered twice.
    let characters = suggested(&app, TagCategory::Character);
    assert!(!characters.contains(&"Mara".to_owned()), "{characters:?}");
    assert!(!characters.contains(&"Voss".to_owned()), "{characters:?}");
    assert_eq!(
        suggested(&app, TagCategory::Fandom),
        vec!["Tides".to_owned()]
    );
}

#[test]
fn switching_the_text_suggestions_off_drops_them_and_keeps_the_writers_ticks() {
    let mut app = story_app();
    app.settings.tags = vec![Tag::new("Dragon", TagCategory::Freeform)];
    open_first_chapter(&mut app);
    let dragon = suggestion_index(&app, "Dragon");
    let _ = app.update(Message::ToggleSuggestedTag(dragon));
    let _ = app.update(Message::SetAutoTags(false));
    assert!(!app.settings.auto_suggest_tags);
    assert!(suggested(&app, TagCategory::Character).is_empty());
    assert!(suggested(&app, TagCategory::Relationship).is_empty());
    // The vocabulary's own suggestion, and its tick, are still there.
    let dragon = suggestion_index(&app, "Dragon");
    assert!(matches!(
        &app.modal,
        Some(Modal::Ao3Chapter { selected, .. }) if selected[dragon]
    ));
    // And back on again.
    let _ = app.update(Message::SetAutoTags(true));
    assert!(suggested(&app, TagCategory::Character).contains(&"Mara".to_owned()));
    // A tag the vocabulary has is not offered a second time as a keyword.
    assert_eq!(
        suggested(&app, TagCategory::Freeform)
            .iter()
            .filter(|name| name.eq_ignore_ascii_case("dragon"))
            .count(),
        1
    );
}

#[test]
fn the_ao3_chapter_list_opens_on_hover_and_closes_without_closing_the_menu() {
    let mut app = tagged_chapter_app();
    let _ = app.update(Message::OpenAo3Chapters);
    assert!(app.state.ao3_open);
    assert_eq!(app.state.open_menu, Some(Menu::Export));
    assert!(
        !app.state.ao3_chapters.is_empty(),
        "the chapters are listed"
    );
    // The pointer moves to another row: the list goes, the Export menu stays.
    let _ = app.update(Message::CloseAo3List);
    assert!(!app.state.ao3_open);
    assert_eq!(app.state.open_menu, Some(Menu::Export));
    // And back onto the AO3 row.
    let _ = app.update(Message::OpenAo3Chapters);
    assert!(app.state.ao3_open);
}

#[test]
fn the_tag_vocabulary_window_adds_and_removes_tags() {
    let mut app = tagged_chapter_app();
    let _ = app.update(Message::OpenTagVocabulary);
    assert!(app.vocabulary_open, "the window opens over the document");
    let _ = app.update(Message::TagDraft("  Enemies to Lovers  ".into()));
    let _ = app.update(Message::TagCategoryPicked(TagCategory::Relationship));
    let _ = app.update(Message::AddTag);
    assert!(app.settings.tags.iter().any(
            |tag| tag.name == "Enemies to Lovers" && tag.category == TagCategory::Relationship
        ));
    assert!(
        app.tag_draft.is_empty(),
        "the field clears for the next tag"
    );
    let before = app.settings.tags.len();
    let _ = app.update(Message::TagDraft("dragons".into()));
    let _ = app.update(Message::AddTag);
    assert_eq!(
        app.settings.tags.len(),
        before,
        "a tag already in the list is not added twice"
    );
    let index = app
        .settings
        .tags
        .iter()
        .position(|tag| tag.name == "Slow Burn")
        .expect("seeded");
    let _ = app.update(Message::RemoveTag(index));
    assert!(
        !app.settings.tags.iter().any(|tag| tag.name == "Slow Burn"),
        "Remove takes the tag out"
    );
    let _ = app.update(Message::CloseTagVocabulary);
    assert!(!app.vocabulary_open);
}

#[test]
fn closing_the_vocabulary_reranks_the_open_chapter_and_keeps_the_ticks() {
    let mut app = tagged_chapter_app();
    let _ = app.update(Message::OpenAo3Chapters);
    let _ = app.update(Message::Ao3Chapter(0));
    let index = suggestion_index(&app, "Dragons");
    let _ = app.update(Message::ToggleSuggestedTag(index));
    // "Keep" is not in the vocabulary yet, so the chapter cannot suggest it.
    assert!(matches!(
        &app.modal,
        Some(Modal::Ao3Chapter { suggestions, .. })
            if !suggestions.iter().any(|s| s.tag.name == "Keep")
    ));
    let _ = app.update(Message::OpenTagVocabulary);
    let _ = app.update(Message::TagDraft("Keep".into()));
    let _ = app.update(Message::AddTag);
    let _ = app.update(Message::CloseTagVocabulary);
    let Some(Modal::Ao3Chapter {
        suggestions,
        selected,
        ..
    }) = &app.modal
    else {
        panic!("the chapter window is still open under the vocabulary");
    };
    let keep = suggestions
        .iter()
        .position(|suggestion| suggestion.tag.name == "Keep")
        .expect("the chapter says 'keep', so the new tag is ranked");
    assert!(suggestions[keep].matched[0].count >= 1);
    let dragons = suggestions
        .iter()
        .position(|suggestion| suggestion.tag.name == "Dragons")
        .expect("Dragons is still suggested");
    assert!(
        selected[dragons],
        "the writer's tick survived the re-ranking"
    );
}

#[test]
fn chapter_heading_settings_toggle_independently() {
    let mut app = app();
    assert!(app.settings.chapter_headings.h1);
    assert!(app.settings.chapter_headings.h2);
    let _ = app.update(Message::SetChapterHeading(1, false));
    assert!(!app.settings.chapter_headings.h1);
    assert!(app.settings.chapter_headings.h2);
    let _ = app.update(Message::SetChapterHeading(4, true));
    assert!(app.settings.chapter_headings.h4);
}

#[test]
fn a_typed_line_spacing_is_applied_when_the_writer_clicks_elsewhere() {
    // Regression: typing 1.4 and then clicking the page (or another part of the inspector)
    // left the paragraph at 2.0 and put 2.0 back in the box, because only Enter and the
    // arrow buttons applied a typed value.
    let click_page = Message::Canvas(CanvasEvent::Pointer {
        page: 0,
        x_pt: 100.0,
        y_pt: 100.0,
        extend: false,
        clicks: 1,
        command: false,
    });
    for next in [
        click_page,
        Message::Canvas(CanvasEvent::Blur),
        Message::FieldCommit,
    ] {
        let mut app = home();
        let _ = app.update(Message::CreateDocument(TemplateId::Manuscript));
        assert_eq!(
            app.doc().editor().para_summary().line_spacing,
            Some(LineSpacing::Multiple(2.0))
        );
        let _ = app.update(Message::FieldText(Field::LineSpacing, "1.4".into()));
        let _ = app.update(next.clone());
        // A click moves the caret, so look at both ends of the document for the paragraph
        // the edit was made in (the caret starts in one of them).
        let mut seen = Vec::new();
        for end in [true, false] {
            app.doc_mut().move_caret(|ed| {
                if end {
                    ed.move_doc_end(false)
                } else {
                    ed.move_doc_start(false)
                }
            });
            seen.push(app.doc().editor().para_summary().line_spacing);
        }
        assert!(
            seen.contains(&Some(LineSpacing::Multiple(1.4))),
            "after {next:?}: {seen:?}"
        );
        assert_eq!(app.state.editing, None);
    }
}

#[test]
fn export_writes_text_epub_and_pdf_files() {
    let mut app = home();
    let _ = app.update(Message::CreateDocument(TemplateId::Manuscript));
    let document = app.doc().editor().document().clone();
    let dir = std::env::temp_dir().join(format!("libertum-export-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let levels = libertum_export::ChapterLevels::default();
    let text = write_export(
        ExportFormat::Text,
        document.clone(),
        levels,
        "Book".into(),
        dir.join("book.txt"),
    )
    .expect("text export");
    assert!(
        std::fs::read_to_string(text)
            .expect("read text")
            .contains(s::MANUSCRIPT_TITLE)
    );
    let epub = write_export(
        ExportFormat::Epub,
        document.clone(),
        levels,
        "Book".into(),
        dir.join("book.epub"),
    )
    .expect("epub export");
    let bytes = std::fs::read(epub).expect("read epub");
    assert_eq!(&bytes[..4], b"PK");
    let rtf = write_export(
        ExportFormat::Rtf,
        document.clone(),
        levels,
        "Book".into(),
        dir.join("book.rtf"),
    )
    .expect("rtf export");
    assert!(
        std::fs::read_to_string(rtf)
            .expect("read rtf")
            .starts_with("{\\rtf")
    );
    let markdown = write_export(
        ExportFormat::Markdown,
        document.clone(),
        levels,
        "Book".into(),
        dir.join("book.md"),
    )
    .expect("markdown export");
    assert!(
        std::fs::read_to_string(markdown)
            .expect("read markdown")
            .contains(s::MANUSCRIPT_TITLE)
    );
    let pdf = write_export(
        ExportFormat::Pdf,
        document,
        levels,
        "Book".into(),
        dir.join("book.pdf"),
    )
    .expect("pdf export");
    assert!(std::fs::read(pdf).expect("read pdf").starts_with(b"%PDF-"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The names a fresh scan of the open document gives.
fn fresh_names(app: &App) -> libertum_export::NameBook {
    let document = app.doc.as_ref().expect("a document is open").document();
    libertum_export::NameBook::from_text(&libertum_export::document_text(document))
}

#[test]
fn the_story_names_are_scanned_once_per_revision_and_match_a_fresh_scan() {
    let mut app = story_app();
    open_first_chapter(&mut app);
    // Opening the chapter filled the cache, and what it holds is what a fresh scan gives.
    let (id, revision) = {
        let open = app.doc.as_ref().expect("a document is open");
        (open.id(), open.document().revision())
    };
    {
        let cache = app.name_book_cache.lock().expect("cache");
        let (cached_id, cached_revision, book) = cache.as_ref().expect("the scan was kept");
        assert_eq!((*cached_id, *cached_revision), (id, revision));
        assert_eq!(*book, fresh_names(&app));
    }
    // At the same revision the kept names are used, not scanned again: a planted book is
    // handed back as it is.
    let mut planted = libertum_export::NameBook::default();
    planted.remember(["Zed Quill"]);
    *app.name_book_cache.lock().expect("cache") = Some((id, revision, planted.clone()));
    let document = app.doc.as_ref().expect("a document is open").document();
    assert_eq!(app.story_names(document), planted);
    // A revision the cache was not made at is scanned again.
    *app.name_book_cache.lock().expect("cache") =
        Some((id, revision.wrapping_add(1), planted.clone()));
    let document = app.doc.as_ref().expect("a document is open").document();
    assert_eq!(app.story_names(document), fresh_names(&app));
}

#[test]
fn an_edit_makes_the_next_chapter_window_read_the_new_names() {
    let mut app = story_app();
    open_first_chapter(&mut app);
    let before = app
        .name_book_cache
        .lock()
        .expect("cache")
        .clone()
        .expect("kept")
        .2;
    assert!(
        !before.names().contains(&"Mara Ellison".to_owned()),
        "{:?}",
        before.names()
    );
    // The writer names Mara in full, twice; the old names must not be reused.
    let _ = app.update(Message::PasteText(Some(
        "\nThen Mara Ellison laughed, and Mara Ellison left.\n".into(),
    )));
    open_first_chapter(&mut app);
    let after = app
        .name_book_cache
        .lock()
        .expect("cache")
        .clone()
        .expect("kept")
        .2;
    assert_eq!(after, fresh_names(&app));
    assert!(
        after.names().contains(&"Mara Ellison".to_owned()),
        "{:?}",
        after.names()
    );
}

#[test]
fn a_document_that_is_not_the_open_one_is_never_served_from_the_cache() {
    let mut app = story_app();
    open_first_chapter(&mut app);
    let mut planted = libertum_export::NameBook::default();
    planted.remember(["Zed Quill"]);
    let (id, revision) = {
        let open = app.doc.as_ref().expect("a document is open");
        (open.id(), open.document().revision())
    };
    *app.name_book_cache.lock().expect("cache") = Some((id, revision, planted.clone()));
    // A copy has the same revision but is not the open document: it is scanned on its own.
    let copy = app
        .doc
        .as_ref()
        .expect("a document is open")
        .document()
        .clone();
    assert_eq!(app.story_names(&copy), fresh_names(&app));
    assert_ne!(app.story_names(&copy), planted);
}
