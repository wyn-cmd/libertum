//! The AO3 beta reader inside the app: a read-only, pageless view of every chapter as AO3
//! would draw it. While it is open the reader's view stands in `App::doc` and the writer's own
//! view waits in [`BetaState::original`]; leaving puts it back. Highlights and corrections
//! made here are made to the writer's document, then the reader is drawn again.

use std::collections::HashMap;

use iced::widget::{button, column, container, mouse_area, row, space, stack, text, text_input};
use iced::{Center, Element, Length, border};

use libertum_editor::DocPosition;
use libertum_model::{BlockId, CharFormat};

use super::{App, Message};
use crate::beta::{self, Browser, ReaderWidth};
use crate::docview::DocView;
use crate::icons::{Icon, icon};
use crate::strings as s;
use crate::theme::Tokens;
use crate::widgets::controls::{self, flat};
use crate::widgets::segmented::{self, Content, Look};

/// The highlight colours the reader offers (straight RGBA).
pub const HIGHLIGHTS: [(&str, [u8; 4]); 4] = [
    (s::BETA_HIGHLIGHT_YELLOW, [255, 235, 59, 255]),
    (s::BETA_HIGHLIGHT_GREEN, [165, 214, 167, 255]),
    (s::BETA_HIGHLIGHT_PINK, [244, 143, 177, 255]),
    (s::BETA_HIGHLIGHT_BLUE, [144, 202, 249, 255]),
];

/// What the reader holds while it is open.
pub struct BetaState {
    /// The writer's own view, set aside until the reader closes.
    pub original: DocView,
    pub original_scroll: (f32, f32),
    pub links: HashMap<BlockId, BlockId>,
    pub notices: Vec<String>,
    pub settings_open: bool,
    /// The replacement being typed in the Correct pop-up.
    pub correcting: Option<String>,
    /// The last thing that could not be done, shown on the bar.
    pub status: Option<&'static str>,
}

impl App {
    pub(super) fn beta_open(&mut self) -> iced::Task<Message> {
        if self.beta.is_some() || self.doc.is_none() || self.bench.is_some() {
            return iced::Task::none();
        }
        let Some(doc) = self.doc.as_ref() else {
            return iced::Task::none();
        };
        let fonts = doc.font_families();
        let reader = beta::build(
            doc.document(),
            self.settings.chapter_headings,
            self.settings.beta_browser,
            self.settings.beta_width,
            &fonts,
            self.settings.qr_service,
        );
        let (view, events) =
            DocView::open_reader(reader.document, self.settings.beta_width.points());
        // AO3's page is white whatever page theme the writer reads their own pages in.
        crate::docview::set_page_theme(crate::settings::PageTheme::Document);
        let Some(original) = self.doc.replace(view) else {
            return iced::Task::none();
        };
        self.beta = Some(BetaState {
            original,
            original_scroll: self.scroll,
            links: reader.links,
            notices: reader.notices,
            settings_open: false,
            correcting: None,
            status: None,
        });
        self.scroll = (0.0, 0.0);
        self.state.open_menu = None;
        self.context_menu = None;
        self.settings_open = false;
        self.refresh_view();
        iced::Task::run(events, Message::Doc)
    }

    pub(super) fn beta_close(&mut self) {
        let Some(beta) = self.beta.take() else {
            return;
        };
        crate::docview::set_page_theme(self.settings.page_theme);
        self.doc = Some(beta.original);
        self.scroll = beta.original_scroll;
        self.context_menu = None;
        self.refresh_document();
        self.refresh_view();
        self.refresh_format();
    }

    /// Draws the reader again from the writer's document (a setting changed, or an edit was
    /// made), keeping the reading place.
    pub(super) fn beta_rebuild(&mut self) -> iced::Task<Message> {
        let scroll = self.scroll;
        let Some(beta) = self.beta.as_mut() else {
            return iced::Task::none();
        };
        let fonts = beta.original.font_families();
        let reader = beta::build(
            beta.original.document(),
            self.settings.chapter_headings,
            self.settings.beta_browser,
            self.settings.beta_width,
            &fonts,
            self.settings.qr_service,
        );
        beta.links = reader.links;
        beta.notices = reader.notices;
        let (view, events) =
            DocView::open_reader(reader.document, self.settings.beta_width.points());
        self.doc = Some(view);
        self.scroll = scroll;
        self.refresh_view();
        iced::Task::run(events, Message::Doc)
    }

    /// Makes the reader's selection a highlight (or clears one) in the writer's document.
    pub(super) fn beta_highlight(&mut self, colour: Option<[u8; 4]>) -> iced::Task<Message> {
        self.beta_edit(|ed, a, b| {
            ed.set_selection(a, b);
            ed.format_selection(&CharFormat {
                highlight: Some(colour),
                ..CharFormat::default()
            })
        })
    }

    /// Replaces the reader's selection with `replacement` in the writer's document.
    pub(super) fn beta_correct(&mut self, replacement: String) -> iced::Task<Message> {
        if let Some(beta) = self.beta.as_mut() {
            beta.correcting = None;
        }
        self.beta_edit(move |ed, a, b| ed.replace_range(a, b, &replacement))
    }

    fn beta_edit(
        &mut self,
        command: impl FnOnce(
            &mut libertum_editor::Editor,
            DocPosition,
            DocPosition,
        ) -> Result<libertum_model::ChangeSet, libertum_editor::EditorError>,
    ) -> iced::Task<Message> {
        let (Some(beta), Some(reader)) = (self.beta.as_mut(), self.doc.as_ref()) else {
            return iced::Task::none();
        };
        beta.status = None;
        let Some((start, end)) = reader.editor().ordered_selection() else {
            return iced::Task::none();
        };
        if start == end {
            return iced::Task::none();
        }
        if start.block != end.block {
            beta.status = Some(s::BETA_ONE_PARAGRAPH);
            return iced::Task::none();
        }
        let Some(original_id) = beta.links.get(&start.block).copied() else {
            beta.status = Some(s::BETA_NOT_FOUND);
            return iced::Task::none();
        };
        let reader_text = reader
            .document()
            .paragraph(start.block)
            .map(|p| p.text().to_owned())
            .unwrap_or_default();
        let original_text = beta
            .original
            .document()
            .paragraph(original_id)
            .map(|p| p.text().to_owned())
            .unwrap_or_default();
        let Some((from, to)) = beta::locate(&original_text, &reader_text, start.offset, end.offset)
        else {
            beta.status = Some(s::BETA_NOT_FOUND);
            return iced::Task::none();
        };
        let a = DocPosition {
            block: original_id,
            offset: from,
        };
        let b = DocPosition {
            block: original_id,
            offset: to,
        };
        if let Err(error) = beta.original.edit(|ed| command(ed, a, b)) {
            tracing::warn!(%error, "beta reader edit failed");
            beta.status = Some(s::BETA_NOT_FOUND);
            return iced::Task::none();
        }
        self.dirty = true;
        self.beta_rebuild()
    }

    /// The bar over the reader: the gear for its own settings at the left, what is being
    /// imitated, and the way back to editing.
    pub(super) fn beta_bar(&self, t: Tokens) -> Element<'_, Message> {
        let Some(beta) = &self.beta else {
            return space().into();
        };
        let gear = button(icon(Icon::Settings, 20.0, t.text_secondary))
            .padding(8)
            .style(move |_, status| flat(t, status))
            .on_press(Message::BetaSettingsToggle);
        let back = button(text(s::BETA_CLOSE).size(13))
            .padding([6, 16])
            .style(move |_, status| flat(t, status))
            .on_press(Message::BetaClose);
        let hint = beta.status.unwrap_or(s::BETA_SELECTION_HINT);
        let mut bar = column![
            row![
                gear,
                text(format!(
                    "{} \u{00b7} {} \u{00b7} {}",
                    s::BETA_TITLE,
                    self.settings.beta_browser.label(),
                    self.settings.beta_width.label()
                ))
                .size(14)
                .font(controls::bold())
                .color(t.text),
                space::horizontal(),
                text(hint).size(12).color(if beta.status.is_some() {
                    t.accent
                } else {
                    t.text_secondary
                }),
                back,
            ]
            .spacing(12)
            .align_y(Center)
        ]
        .padding([6, 12])
        .spacing(4);
        for notice in &beta.notices {
            bar = bar.push(text(notice.clone()).size(12).color(t.accent));
        }
        container(bar)
            .width(Length::Fill)
            .style(move |_| container::background(t.chrome))
            .into()
    }

    /// The reader's own settings: which browser and screen it imitates, and what is known
    /// not to work there.
    pub(super) fn beta_settings_layer(&self, t: Tokens) -> Element<'_, Message> {
        let browser = segmented::select(
            t,
            Look::Raised,
            &Browser::ALL.map(|b| (b, Content::Label(b.label()))),
            Some(self.settings.beta_browser),
            Message::SetBetaBrowser,
        );
        let width = segmented::select(
            t,
            Look::Raised,
            &ReaderWidth::ALL.map(|w| (w, Content::Label(w.label()))),
            Some(self.settings.beta_width),
            Message::SetBetaWidth,
        );
        let issues = self.settings.beta_browser.known_issues();
        let mut known = column![
            text(s::BETA_KNOWN_ISSUES)
                .size(12)
                .font(controls::bold())
                .color(t.text)
        ]
        .spacing(6);
        if issues.is_empty() {
            known = known.push(controls::caption(t, s::BETA_NO_ISSUES));
        }
        for issue in issues {
            known = known.push(controls::caption(t, format!("\u{2022} {issue}")));
        }
        let done = button(text(s::SETTINGS_CLOSE).size(13))
            .padding([6, 18])
            .style(move |_, _| button::Style {
                background: Some(t.accent.into()),
                text_color: t.on_accent,
                border: border::rounded(6),
                ..button::Style::default()
            })
            .on_press(Message::BetaSettingsToggle);
        fn labelled<'a>(
            t: Tokens,
            label: &'static str,
            control: Element<'a, Message>,
        ) -> Element<'a, Message> {
            column![text(label).size(12).color(t.text_secondary), control]
                .spacing(5)
                .into()
        }
        let card = container(
            column![
                text(s::BETA_SETTINGS_TITLE)
                    .size(16)
                    .font(controls::bold())
                    .color(t.text),
                labelled(t, s::BETA_BROWSER, browser),
                labelled(t, s::BETA_WIDTH, width),
                labelled(t, s::SETTINGS_QR_SERVICE, self.qr_service_section(t)),
                known,
                controls::caption(t, s::BETA_FONTS_HINT),
                row![space::horizontal(), done],
            ]
            .spacing(16),
        )
        .padding(20)
        .width(Length::Fixed(520.0))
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
                .on_press(Message::BetaSettingsToggle),
            container(iced::widget::opaque(card))
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .center_y(Length::Fill),
        ]
        .into()
    }

    /// The pop-up that takes the words to put in place of the selection.
    pub(super) fn beta_correct_layer<'a>(
        &'a self,
        draft: &'a str,
        t: Tokens,
    ) -> Element<'a, Message> {
        let selected = self
            .doc
            .as_ref()
            .and_then(|doc| doc.editor().selected_text())
            .unwrap_or_default();
        let apply = Message::BetaCorrectApply;
        let field = text_input(s::BETA_CORRECT_PLACEHOLDER, draft)
            .on_input(Message::BetaCorrectText)
            .on_submit(apply.clone())
            .size(13)
            .padding(8);
        let cancel = button(text(s::CANCEL).size(13))
            .padding([6, 16])
            .style(move |_, status| flat(t, status))
            .on_press(Message::BetaCorrectCancel);
        let go = button(text(s::BETA_CORRECT_APPLY).size(13))
            .padding([6, 18])
            .style(move |_, _| button::Style {
                background: Some(t.accent.into()),
                text_color: t.on_accent,
                border: border::rounded(6),
                ..button::Style::default()
            })
            .on_press(apply);
        let card = container(
            column![
                text(s::BETA_CORRECT_TITLE)
                    .size(15)
                    .font(controls::bold())
                    .color(t.text),
                text(format!("\u{201c}{selected}\u{201d}"))
                    .size(12)
                    .color(t.text_secondary),
                field,
                row![space::horizontal(), cancel, go].spacing(8),
            ]
            .spacing(12),
        )
        .padding(18)
        .width(Length::Fixed(460.0))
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
                .on_press(Message::BetaCorrectCancel),
            container(iced::widget::opaque(card))
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .center_y(Length::Fill),
        ]
        .into()
    }
}
