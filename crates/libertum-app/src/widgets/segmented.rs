//! Segmented control: a rounded track of equal segments, each a label or an icon.
//!
//! Used for the Style / Layout / More and Document / Section tabs (one selected, raised
//! look), alignment and orientation (accent look), and the B I U S toggles (each segment
//! independent).

use iced::font::{Style as FontStyle, Weight};
use iced::widget::text::Wrapping;
use iced::widget::{button, container, responsive, row, text};
use iced::{Border, Center, Element, Font, Length, Shadow, Vector};

use crate::icons::{Icon, icon};
use crate::theme::Tokens;

const HEIGHT: f32 = 24.0;

/// Space kept either side of a label, in logical pixels. A segment gets its label's width plus
/// this on both sides, then the spare room in the track is shared out in the same proportion.
const LABEL_PAD: f32 = 8.0;

/// The width given to a segment that holds an icon or a single styled letter. Segments of
/// these alone come out equal, as they always did.
const GLYPH_WEIGHT: f32 = 30.0;

/// About how wide `label` is at the segment's text size. The face is proportional, so a rough
/// per-character width is enough to tell "Timeline" from "Characters"; the padding absorbs the
/// error.
fn label_width(label: &str) -> f32 {
    label
        .chars()
        .map(|c| match c {
            'i' | 'j' | 'l' | 'I' | '.' | ',' | ':' | ';' | '\'' | '!' | '|' => 3.4,
            't' | 'f' | 'r' | ' ' | '(' | ')' | '-' => 4.8,
            'm' | 'w' => 10.4,
            'M' | 'W' => 11.8,
            c if c.is_uppercase() => 8.4,
            _ => 7.0,
        })
        .sum()
}

/// What a segment shows.
#[derive(Debug, Clone, Copy)]
pub enum Content<'a> {
    Label(&'a str),
    /// A styled letter (B, I, U, S).
    Styled(&'a str, Weight, FontStyle),
    Icon(Icon),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    /// Selected segment is raised and light (tab style).
    Raised,
    /// Selected segment is filled with the accent colour.
    Accent,
}

#[derive(Clone)]
pub struct Segment<'a, M> {
    pub content: Content<'a>,
    pub on: bool,
    /// Indeterminate: drawn outlined, neither on nor off.
    pub mixed: bool,
    pub on_press: M,
}

impl<'a, M> Segment<'a, M> {
    pub fn new(content: Content<'a>, on: bool, on_press: M) -> Self {
        Self {
            content,
            on,
            mixed: false,
            on_press,
        }
    }

    pub fn mixed(mut self, mixed: bool) -> Self {
        self.mixed = mixed;
        self
    }
}

/// The least width a segment needs: its label and the padding either side of it.
fn minimum(content: &Content<'_>) -> f32 {
    match content {
        Content::Label(label) => label_width(label) + 2.0 * LABEL_PAD,
        Content::Styled(..) | Content::Icon(_) => GLYPH_WEIGHT,
    }
}

/// The width of each segment in a track `room` wide. Each keeps at least its minimum (its
/// label and padding). When the room allows, they are all the same width, so the control looks
/// even; when the widest label needs more than an equal share, every segment keeps its
/// minimum and the spare room is shared out equally on top. Never narrower than the room.
fn widths(minimums: &[f32], room: f32) -> Vec<f32> {
    let count = minimums.len().max(1) as f32;
    let needed: f32 = minimums.iter().sum();
    if room <= needed {
        // Not enough room for the padding: shrink everything in proportion.
        return minimums
            .iter()
            .map(|m| m * room.max(0.0) / needed.max(1.0))
            .collect();
    }
    let widest = minimums.iter().copied().fold(0.0, f32::max);
    let equal = room / count;
    if equal >= widest {
        return vec![equal; minimums.len()];
    }
    let extra = (room - needed) / count;
    minimums.iter().map(|m| m + extra).collect()
}

fn segment_button<'a, M: Clone + 'a>(
    t: Tokens,
    look: Look,
    seg: Segment<'a, M>,
    width: Length,
) -> Element<'a, M> {
    {
        let (fg, bg) = match (look, seg.on) {
            (Look::Accent, true) => (t.on_accent, Some(t.accent)),
            (Look::Raised, true) => (t.text, Some(t.segment_selected)),
            (_, false) => (t.text, None),
        };
        let body: Element<'a, M> = match seg.content {
            Content::Label(label) => text(label)
                .size(13)
                .color(fg)
                .wrapping(Wrapping::None)
                .into(),
            Content::Styled(label, weight, style) => text(label)
                .size(13)
                .color(fg)
                .font(Font {
                    weight,
                    style,
                    ..Font::DEFAULT
                })
                .into(),
            Content::Icon(glyph) => icon(glyph, 15.0, fg).into(),
        };
        let raised = look == Look::Raised && seg.on;
        let mixed = seg.mixed;
        button(
            container(body)
                .center_x(Length::Fill)
                .center_y(Length::Fill),
        )
        .width(width)
        .height(Length::Fixed(HEIGHT - 2.0))
        .padding([0.0, 4.0])
        .style(move |_, status| {
            let hover = matches!(status, button::Status::Hovered | button::Status::Pressed);
            let background = match (bg, hover) {
                (Some(c), _) => Some(c.into()),
                (None, true) => Some(t.hover.into()),
                (None, false) => None,
            };
            button::Style {
                background,
                text_color: fg,
                border: Border {
                    radius: 5.0.into(),
                    width: if mixed { 1.0 } else { 0.0 },
                    color: t.accent,
                },
                shadow: if raised {
                    Shadow {
                        color: iced::Color::from_rgba(
                            0.0,
                            0.0,
                            0.0,
                            if t.dark { 0.35 } else { 0.14 },
                        ),
                        offset: Vector::new(0.0, 0.5),
                        blur_radius: 1.5,
                    }
                } else {
                    Shadow::default()
                },
                ..button::Style::default()
            }
        })
        .on_press(seg.on_press)
        .into()
    }
}

pub fn view<'a, M: Clone + 'a>(
    t: Tokens,
    look: Look,
    segments: Vec<Segment<'a, M>>,
) -> Element<'a, M> {
    let minimums: Vec<f32> = segments.iter().map(|s| minimum(&s.content)).collect();
    // The track's own width decides each segment's: it is only known when it is laid out.
    let track = responsive(move |size| {
        let count = segments.len().max(1) as f32;
        let room = size.width - (count - 1.0);
        let buttons = segments
            .iter()
            .cloned()
            .zip(widths(&minimums, room))
            .map(|(seg, width)| segment_button(t, look, seg, Length::Fixed(width)));
        row(buttons).spacing(1).align_y(Center).into()
    });
    container(track)
        .padding(1)
        .width(Length::Fill)
        .height(Length::Fixed(HEIGHT))
        .style(move |_| container::Style {
            background: Some(t.segment_track.into()),
            border: Border {
                radius: 6.0.into(),
                ..Border::default()
            },
            ..container::Style::default()
        })
        .into()
}

/// A single-selection control over a list of values.
pub fn select<'a, V, M>(
    t: Tokens,
    look: Look,
    items: &[(V, Content<'a>)],
    selected: Option<V>,
    on_select: impl Fn(V) -> M,
) -> Element<'a, M>
where
    V: Copy + PartialEq,
    M: Clone + 'a,
{
    view(
        t,
        look,
        items
            .iter()
            .map(|&(value, content)| {
                Segment::new(content, selected == Some(value), on_select(value))
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn portion(content: Content<'_>) -> f32 {
        minimum(&content)
    }

    #[test]
    fn a_longer_label_gets_a_wider_segment_and_every_label_keeps_its_padding() {
        let short = portion(Content::Label("Story"));
        let long = portion(Content::Label("Characters"));
        assert!(long > short);
        // The label's own width plus a margin each side is always asked for.
        assert!(short >= label_width("Story") + 2.0 * LABEL_PAD - 1.0);
    }

    #[test]
    fn wide_room_makes_every_segment_equal_and_tight_room_keeps_each_label_padded() {
        let minimums = [40.0, 100.0, 60.0];
        // Plenty of room: equal widths.
        let wide = widths(&minimums, 600.0);
        assert!(wide.iter().all(|w| (*w - 200.0).abs() < 0.01), "{wide:?}");
        // Room for the labels but not for equal thirds: each keeps its minimum, plus an
        // equal share of what is left, and the whole fills the track.
        let tight = widths(&minimums, 240.0);
        for (width, minimum) in tight.iter().zip(minimums) {
            assert!(*width >= minimum, "{tight:?}");
        }
        assert!((tight.iter().sum::<f32>() - 240.0).abs() < 0.01);
        assert!(
            ((tight[0] - 40.0) - (tight[1] - 100.0)).abs() < 0.01,
            "equal extra"
        );
        // Less room than the labels need: shrink to fit rather than overflow.
        let cramped = widths(&minimums, 100.0);
        assert!((cramped.iter().sum::<f32>() - 100.0).abs() < 0.01);
    }

    #[test]
    fn icons_and_letters_stay_equal() {
        let letter = portion(Content::Styled("B", Weight::Bold, FontStyle::Normal));
        assert_eq!(
            letter,
            portion(Content::Styled("I", Weight::Normal, FontStyle::Italic))
        );
        assert_eq!(letter, portion(Content::Icon(Icon::Bold)));
    }

    #[test]
    fn the_notes_tabs_fit_the_narrowest_sidebar() {
        // The sidebar's narrowest width less its padding and the track's edges.
        let room = crate::settings::SIDEBAR_MIN_WIDTH - 28.0 - 2.0 - 3.0;
        for labels in [
            ["Story", "Characters", "Footnotes", "Endnotes"].as_slice(),
            ["Least covered", "Most relevant", "Timeline"].as_slice(),
        ] {
            let need: f32 = labels
                .iter()
                .map(|l| label_width(l) + 2.0 * LABEL_PAD)
                .sum();
            assert!(need <= room, "{labels:?} needs {need} of {room}");
        }
    }
}
