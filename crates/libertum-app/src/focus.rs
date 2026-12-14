//! Focus mode top bar with bold, italic, underline, heading levels, body style, bullets, and exit.
//! Everything else (the toolbar, sidebar, and thumbnails) is hidden while it is on.

use iced::font::{Style as FontStyle, Weight};
use iced::widget::{button, container, row, space, text};
use iced::{Border, Center, Element, Length, Padding};

use crate::app::{FormatMsg, Message};
use crate::icons::{Icon, icon};
use crate::state::{AppState, ListKind, Mixed, ParagraphStyle, ViewAction};
use crate::strings as s;
use crate::theme::Tokens;
use crate::toolbar::{LEFT_INSET, tool_style};
use crate::widgets::segmented::{self, Content, Look, Segment};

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

/// One mark of the B / I / U selector, filled when on and outlined when mixed like the sidebar.
fn mark<'a>(
    label: &'static str,
    value: Mixed<bool>,
    msg: FormatMsg,
    weight: Weight,
    style: FontStyle,
) -> Segment<'a, Message> {
    Segment::new(
        Content::Styled(label, weight, style),
        value == Mixed::Value(true),
        Message::Format(msg),
    )
    .mixed(value.is_mixed())
}

/// One heading level (or Body) of the paragraph-style selector. Pressing the active heading
/// again goes back to body text.
fn level<'a>(
    label: &'static str,
    style: ParagraphStyle,
    current: Option<ParagraphStyle>,
) -> Segment<'a, Message> {
    let active = current == Some(style);
    let target = if active && style != ParagraphStyle::Body {
        ParagraphStyle::Body
    } else {
        style
    };
    Segment::new(
        Content::Label(label),
        active,
        Message::Format(FormatMsg::Style(target)),
    )
}

/// Outer width of each segmented selector, fixed here because segmented::view fills its container.
const MARKS_W: f32 = 94.0;
const LEVELS_W: f32 = 152.0;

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

    let marks = container(segmented::view(
        t,
        Look::Accent,
        vec![
            mark(
                "B",
                f.bold,
                FormatMsg::ToggleBold,
                Weight::Bold,
                FontStyle::Normal,
            ),
            mark(
                "I",
                f.italic,
                FormatMsg::ToggleItalic,
                Weight::Normal,
                FontStyle::Italic,
            ),
            mark(
                "U",
                f.underline,
                FormatMsg::ToggleUnderline,
                Weight::Normal,
                FontStyle::Normal,
            ),
        ],
    ))
    .width(Length::Fixed(MARKS_W));
    let headings = container(segmented::view(
        t,
        Look::Accent,
        vec![
            level("H1", ParagraphStyle::Heading1, style),
            level("H2", ParagraphStyle::Heading2, style),
            level("H3", ParagraphStyle::Heading3, style),
            level(s::STYLE_BODY, ParagraphStyle::Body, style),
        ],
    ))
    .width(Length::Fixed(LEVELS_W));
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
