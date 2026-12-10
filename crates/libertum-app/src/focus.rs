//! Focus mode's top bar: bold, italic, underline, three heading levels, bullets, and the way
//! out. Everything else (the toolbar, the sidebar, thumbnails) is hidden while it is on.

use iced::widget::{button, container, row, space, text};
use iced::{Border, Center, Element, Length, Padding};

use crate::app::{FormatMsg, Message};
use crate::icons::{Icon, icon};
use crate::state::{AppState, ListKind, ParagraphStyle, ViewAction};
use crate::strings as s;
use crate::theme::Tokens;
use crate::toolbar::{LEFT_INSET, tool_style};

pub const HEIGHT: f32 = 40.0;
const BUTTON_W: f32 = 34.0;
const EXIT_W: f32 = 104.0;
const GLYPH: f32 = 16.0;
const RIGHT_INSET: f32 = 12.0;

fn tool<'a>(
    content: Element<'a, Message>,
    width: f32,
    active: bool,
    on_press: Message,
    t: Tokens,
) -> Element<'a, Message> {
    button(
        container(content)
            .center_x(Length::Fill)
            .center_y(Length::Fill),
    )
    .width(Length::Fixed(width))
    .height(Length::Fixed(HEIGHT - 10.0))
    .padding(0)
    .style(move |_, status| tool_style(t, active, status))
    .on_press(on_press)
    .into()
}

fn glyph_button<'a>(
    glyph: Icon,
    active: bool,
    on_press: Message,
    t: Tokens,
) -> Element<'a, Message> {
    let colour = if active { t.accent } else { t.text };
    tool(
        icon(glyph, GLYPH, colour).into(),
        BUTTON_W,
        active,
        on_press,
        t,
    )
}

fn heading_button<'a>(
    label: &'static str,
    style: ParagraphStyle,
    current: Option<ParagraphStyle>,
    t: Tokens,
) -> Element<'a, Message> {
    let active = current == Some(style);
    let colour = if active { t.accent } else { t.text };
    // Pressing the active level again goes back to body text.
    let target = if active { ParagraphStyle::Body } else { style };
    tool(
        text(label).size(13).color(colour).into(),
        BUTTON_W,
        active,
        Message::Format(FormatMsg::Style(target)),
        t,
    )
}

fn divider<'a>(t: Tokens) -> Element<'a, Message> {
    container(space())
        .width(Length::Fixed(1.0))
        .height(Length::Fixed(16.0))
        .style(move |_| container::background(t.chrome_border))
        .into()
}

/// The focus bar.
pub fn bar<'a>(state: &AppState, t: Tokens) -> Element<'a, Message> {
    let f = &state.format;
    let bulleted = f.list_kind.value() == Some(ListKind::Bulleted);
    let style = f.paragraph_style.value();
    let group = |items: Vec<Element<'a, Message>>| row(items).spacing(2).align_y(Center);

    let marks = group(vec![
        glyph_button(
            Icon::Bold,
            f.bold.value() == Some(true),
            Message::Format(FormatMsg::ToggleBold),
            t,
        ),
        glyph_button(
            Icon::Italic,
            f.italic.value() == Some(true),
            Message::Format(FormatMsg::ToggleItalic),
            t,
        ),
        glyph_button(
            Icon::Underline,
            f.underline.value() == Some(true),
            Message::Format(FormatMsg::ToggleUnderline),
            t,
        ),
    ]);
    let headings = group(vec![
        heading_button("H1", ParagraphStyle::Heading1, style, t),
        heading_button("H2", ParagraphStyle::Heading2, style, t),
        heading_button("H3", ParagraphStyle::Heading3, style, t),
    ]);
    // Pressing the active list again takes the paragraph out of it.
    let list = glyph_button(
        Icon::List,
        bulleted,
        Message::Format(FormatMsg::ListKind(if bulleted {
            ListKind::None
        } else {
            ListKind::Bulleted
        })),
        t,
    );
    let exit = tool(
        row![
            icon(Icon::Minimize, GLYPH, t.text),
            text(s::FOCUS_EXIT).size(13).color(t.text)
        ]
        .spacing(6)
        .align_y(Center)
        .into(),
        EXIT_W,
        false,
        Message::View(ViewAction::Focus),
        t,
    );

    let bar = container(
        row![
            // The same width as the exit button, so the formatting group sits in the middle.
            space::horizontal().width(Length::Fixed(EXIT_W)),
            space::horizontal(),
            row![marks, divider(t), headings, divider(t), list]
                .spacing(8)
                .align_y(Center),
            space::horizontal(),
            exit,
        ]
        .align_y(Center),
    )
    .padding(Padding {
        top: 0.0,
        bottom: 0.0,
        left: LEFT_INSET,
        right: RIGHT_INSET,
    })
    .width(Length::Fill)
    .height(Length::Fixed(HEIGHT))
    .center_y(Length::Fixed(HEIGHT))
    .style(move |_| container::Style {
        background: Some(t.chrome.into()),
        border: Border {
            color: t.chrome_border,
            width: 0.0,
            radius: 0.0.into(),
        },
        ..container::Style::default()
    });
    iced::widget::column![bar, crate::widgets::controls::hairline(t.chrome_border)].into()
}
