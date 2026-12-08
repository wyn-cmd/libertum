//! The story checklist tab of the Notes pane: the writer's points, ranked by how little of
//! their wording the open chapter uses (or how much).

use iced::widget::text::{Rich, Span};
use iced::widget::{button, column, container, mouse_area, row, space, span, text, text_input};
use iced::{Border, Center, Element, Font, Length, Padding, mouse};

use crate::app::Message;
use crate::strings as s;
use crate::theme::Tokens;
use crate::widgets::controls::{checkbox_row, divider};
use crate::widgets::segmented::{self, Content, Look};

use libertum_model::{ChapterRef, Checklist, ChecklistItem, ChecklistOrder, Ranked, Scope};

/// The width of the column the timeline's line and circles run down.
const GUTTER: f32 = 18.0;
/// The size of a circle on the line.
const NODE: f32 = 12.0;
/// How far the line starts above a circle, so the circle sits on the first line of text.
const NODE_TOP: f32 = 3.0;

/// What the tab draws. The app owns all of it; this only borrows.
pub struct ChecklistView<'a> {
    pub checklist: &'a Checklist,
    /// The items in the order to show them.
    pub rows: &'a [Ranked],
    /// The chapter being scored against, if the document has one.
    pub chapter: Option<&'a str>,
    pub order: ChecklistOrder,
    /// The text of the point being typed.
    pub draft: &'a str,
    /// Every chapter of the document, for working out whether a point has happened.
    pub chapters: &'a [ChapterRef],
}

pub fn body<'a>(view: ChecklistView<'a>, t: Tokens) -> Element<'a, Message> {
    let pad = |top: f32, bottom: f32| Padding {
        top,
        bottom,
        left: 14.0,
        right: 14.0,
    };

    let order = segmented::select(
        t,
        Look::Raised,
        &[
            (
                ChecklistOrder::LeastCovered,
                Content::Label(s::CHECKLIST_ORDER_LEAST),
            ),
            (
                ChecklistOrder::MostRelevant,
                Content::Label(s::CHECKLIST_ORDER_MOST),
            ),
            (
                ChecklistOrder::Timeline,
                Content::Label(s::CHECKLIST_ORDER_TIMELINE),
            ),
        ],
        Some(view.order),
        Message::ChecklistOrder,
    );

    let add = row![
        text_input(s::CHECKLIST_ADD_PLACEHOLDER, view.draft)
            .on_input(Message::ChecklistDraft)
            .on_submit(Message::ChecklistAdd)
            .size(12)
            .padding(6)
            .width(Length::Fill),
        button(text(s::CHECKLIST_ADD).size(12.0).color(t.accent))
            .padding(Padding {
                top: 5.0,
                bottom: 5.0,
                left: 8.0,
                right: 8.0,
            })
            .style(button::text)
            .on_press_maybe((!view.draft.trim().is_empty()).then_some(Message::ChecklistAdd)),
    ]
    .spacing(4)
    .align_y(Center);

    if view.order == ChecklistOrder::Timeline {
        let mut content = column![container(order).padding(pad(10.0, 8.0))];
        content = content.push(container(add).padding(pad(0.0, 10.0)));
        content = content.push(divider(t));
        content = content.push(timeline(view.checklist, view.chapters, t));
        return content.into();
    }

    let mut list = column![].spacing(10.0);
    for ranked in view.rows {
        let Some(item) = view.checklist.get(ranked.id) else {
            continue;
        };
        let id = item.id;

        let tick = checkbox_row(t, &item.text, ranked.done, false, move |done| {
            Message::ChecklistDone(id, done)
        });
        let score = match ranked.score.coverage {
            Some(coverage) => {
                let percent = (coverage * 100.0).round().clamp(0.0, 100.0) as u16;
                let filled = container(space().height(Length::Fixed(4.0)))
                    .width(Length::FillPortion(percent.max(1)))
                    .style(move |_| container::background(t.accent));
                let rest = container(space().height(Length::Fixed(4.0)))
                    .width(Length::FillPortion(101 - percent.max(1)))
                    .style(move |_| container::background(t.segment_track));
                let bar = container(row![filled, rest])
                    .width(Length::Fill)
                    .style(move |_| container::Style {
                        border: Border {
                            radius: 2.0.into(),
                            ..Border::default()
                        },
                        ..container::Style::default()
                    })
                    .clip(true);
                column![
                    bar,
                    text(format!(
                        "{percent}% {} \u{00b7} {} {}",
                        s::CHECKLIST_COVERAGE,
                        ranked.score.mentions,
                        s::CHECKLIST_MENTIONS
                    ))
                    .size(10.5)
                    .color(t.text_secondary),
                ]
                .spacing(3)
            }
            None => column![
                text(s::CHECKLIST_NO_KEYWORDS)
                    .size(10.5)
                    .color(t.text_secondary)
            ],
        };

        let mut entry = column![tick, score].spacing(4);
        let scope_label = match &item.scope {
            Scope::Story => None,
            Scope::Chapters { chapters, onward } => Some(match (chapters.len(), onward) {
                (1, false) => s::CHECKLIST_SCOPE_ONLY_HERE,
                (_, false) => s::CHECKLIST_SCOPE_SOME,
                (_, true) => s::CHECKLIST_SCOPE_ONWARD,
            }),
        };
        if let Some(label) = scope_label {
            entry = entry.push(text(label).size(10.5).color(t.text_secondary));
        }
        // Right-click opens a menu with Edit and Delete.
        list = list.push(mouse_area(entry).on_right_press(Message::ChecklistContext(id)));
    }

    let mut content = column![container(order).padding(pad(10.0, 8.0))];
    // Just the chapter's title: it is the chapter the points are scored against.
    if let Some(title) = view.chapter {
        content = content
            .push(container(text(title).size(11.0).color(t.text_secondary)).padding(pad(0.0, 8.0)));
    }
    content = content.push(container(add).padding(pad(0.0, 10.0)));
    content = content.push(divider(t));
    if view.rows.is_empty() {
        content = content.push(
            container(text(s::CHECKLIST_EMPTY).size(12.0).color(t.text_secondary))
                .padding(pad(12.0, 12.0)),
        );
    } else {
        content = content.push(container(list).padding(pad(12.0, 14.0)));
    }
    content.into()
}

/// The timeline: an orange line down the left with a circle at each point, in story order, then
/// the points that are not on it yet. Clicking a point crosses it off, and clicking again undoes
/// it.
fn timeline<'a>(
    checklist: &'a Checklist,
    chapters: &[ChapterRef],
    t: Tokens,
) -> Element<'a, Message> {
    let placed: Vec<&ChecklistItem> = checklist.timeline().collect();
    let unplaced: Vec<&ChecklistItem> = checklist.unplaced().collect();
    let pad = Padding {
        top: 12.0,
        bottom: 12.0,
        left: 14.0,
        right: 14.0,
    };
    if placed.is_empty() && unplaced.is_empty() {
        return container(text(s::TIMELINE_EMPTY).size(12.0).color(t.text_secondary))
            .padding(pad)
            .into();
    }

    let mut content = column![];
    if !placed.is_empty() {
        let mut line = column![];
        for (at, item) in placed.iter().enumerate() {
            line = line.push(event(
                item,
                item.has_happened(chapters),
                at == 0,
                at + 1 == placed.len(),
                t,
            ));
        }
        if placed.iter().all(|item| item.has_happened(chapters)) {
            line = line.push(
                container(
                    text(s::TIMELINE_ALL_DONE)
                        .size(10.5)
                        .color(t.text_secondary),
                )
                .padding(Padding {
                    left: GUTTER + 8.0,
                    ..Padding::ZERO
                }),
            );
        }
        content = content.push(container(line).padding(pad));
    }
    if !unplaced.is_empty() {
        let mut list = column![
            text(s::TIMELINE_UNPLACED)
                .size(11.0)
                .color(t.text_secondary)
        ]
        .spacing(8.0);
        for item in unplaced {
            let id = item.id;
            list = list.push(
                row![
                    text(item.text.as_str())
                        .size(12.5)
                        .color(t.text)
                        .width(Length::Fill),
                    button(text(s::TIMELINE_PLACE).size(12.0).color(t.accent))
                        .padding(Padding {
                            top: 2.0,
                            bottom: 2.0,
                            left: 6.0,
                            right: 6.0,
                        })
                        .style(button::text)
                        .on_press(Message::ChecklistPlaceOpen(id)),
                ]
                .spacing(6)
                .align_y(Center),
            );
        }
        content = content.push(divider(t));
        content = content.push(container(list).padding(pad));
    }
    content.into()
}

/// One point on the line. The line runs through the gutter from the first circle to the last.
fn event<'a>(
    item: &'a ChecklistItem,
    done: bool,
    first: bool,
    last: bool,
    t: Tokens,
) -> Element<'a, Message> {
    let id = item.id;

    let segment = |height: Length, shown: bool| {
        container(space().width(Length::Fixed(2.0)).height(height)).style(move |_| {
            container::background(if shown {
                t.accent
            } else {
                iced::Color::TRANSPARENT
            })
        })
    };
    let node = container(
        space()
            .width(Length::Fixed(NODE))
            .height(Length::Fixed(NODE)),
    )
    .style(move |_| container::Style {
        background: Some(if done { t.accent } else { t.inspector }.into()),
        border: Border {
            color: t.accent,
            width: 2.0,
            radius: (NODE / 2.0).into(),
        },
        ..container::Style::default()
    });
    let gutter = column![
        segment(Length::Fixed(NODE_TOP), !first),
        node,
        segment(Length::Fill, !last),
    ]
    .align_x(Center)
    .width(Length::Fixed(GUTTER))
    .height(Length::Fill);

    let mut body = column![].spacing(2.0).width(Length::Fill);
    let chapter = item.chapter.as_ref().map(|chapter| chapter.title.as_str());
    let meta = match (item.time.as_str(), chapter) {
        ("", None) => None,
        ("", Some(chapter)) => Some(chapter.to_owned()),
        (time, None) => Some(time.to_owned()),
        (time, Some(chapter)) => Some(format!("{time} \u{00b7} {chapter}")),
    };
    if let Some(meta) = meta {
        body = body.push(text(meta).size(10.5).color(t.accent));
    }
    let spans: Vec<Span<'a, (), Font>> = vec![
        span(item.text.as_str())
            .size(12.5)
            .color(if done { t.text_secondary } else { t.text })
            .strikethrough(done),
    ];
    body = body.push(Rich::<(), Message>::with_spans(spans));

    let line = row![
        gutter,
        container(body).padding(Padding {
            bottom: if last { 0.0 } else { 14.0 },
            left: 8.0,
            ..Padding::ZERO
        })
    ]
    .width(Length::Fill);
    mouse_area(line)
        .on_press(Message::ChecklistHappened(id, !done))
        .on_right_press(Message::ChecklistContext(id))
        .interaction(mouse::Interaction::Pointer)
        .into()
}
