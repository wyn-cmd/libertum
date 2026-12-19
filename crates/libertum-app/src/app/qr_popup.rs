//! The pop-up for Insert > QR Code, and for editing a code already in the document: its text, a
//! live picture of the code, and a note on where AO3's text version works.

use iced::widget::image::{FilterMethod, Handle};
use iced::widget::{button, column, container, mouse_area, space, stack, text, text_input};
use iced::{Element, Length, border};

use libertum_model::BlockId;
use libertum_qr::{Level, Qr, QrError};

use super::{App, Message};
use crate::strings as s;
use crate::theme::Tokens;
use crate::widgets::controls::{self, flat};

/// The level of error correction of a code in a document: the middle one, which the standard's
/// tools default to. (An AO3 picture always uses the lowest: see `libertum_qr::Service`.)
pub const DOCUMENT_LEVEL: Level = Level::Medium;
/// The most text a code holds at [`DOCUMENT_LEVEL`] (version 40, byte mode): the pop-up
/// stops there. (The standard's larger figure is for the lowest level.)
pub const DOCUMENT_MAX_BYTES: usize = 2331;
/// The width the code is shown at, in points, unless the text column is narrower.
pub const DEFAULT_WIDTH_PT: f32 = 144.0;
/// How wide the code's PNG is made, in pixels: a whole number of pixels to a module, so its
/// edges are sharp, at about this size.
const PNG_TARGET_PX: usize = 480;
/// How large the live picture in the pop-up is drawn, in pixels.
const PREVIEW_PX: usize = 200;

/// A code being written in its pop-up. Nothing changes in the document until Insert or Save.
#[derive(Clone, Debug)]
pub struct QrDraft {
    pub text: String,
    /// The code being edited: its paragraph and index among that paragraph's images. `None`
    /// inserts a new one at the caret.
    pub target: Option<(BlockId, usize)>,
    preview: Option<Preview>,
    error: Option<QrError>,
    /// The text was cut at the most a code holds ([`DOCUMENT_MAX_BYTES`]).
    pub capped: bool,
}

#[derive(Clone, Debug)]
struct Preview {
    handle: Handle,
    side_px: u32,
    version: u8,
    modules: usize,
}

impl QrDraft {
    pub fn new(text: &str, target: Option<(BlockId, usize)>) -> Self {
        let mut draft = Self {
            text: String::new(),
            target,
            preview: None,
            error: None,
            capped: false,
        };
        draft.set_text(text.to_owned());
        draft
    }

    pub fn set_text(&mut self, mut text: String) {
        // More than a code holds is not accepted: the text stops at the limit.
        self.capped = text.len() > DOCUMENT_MAX_BYTES;
        if self.capped {
            let mut end = DOCUMENT_MAX_BYTES;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
        }
        self.text = text;
        self.preview = None;
        self.error = None;
        if self.text.is_empty() {
            return;
        }
        match Qr::new(&self.text, DOCUMENT_LEVEL) {
            Ok(qr) => {
                let scale = (PREVIEW_PX / (qr.size() + 8)).max(1);
                let (pixels, side) = qr.rgba(scale);
                self.preview = Some(Preview {
                    handle: Handle::from_rgba(side, side, pixels),
                    side_px: side,
                    version: qr.version(),
                    modules: qr.size(),
                });
            }
            Err(error) => self.error = Some(error),
        }
    }

    pub fn can_save(&self) -> bool {
        self.preview.is_some()
    }

    /// The PNG for the document and the text it stands for.
    pub fn picture(&self) -> Option<Vec<u8>> {
        let qr = Qr::new(&self.text, DOCUMENT_LEVEL).ok()?;
        Some(qr.png(qr.scale_for(PNG_TARGET_PX)))
    }
}

impl App {
    pub(super) fn qr_layer<'a>(&'a self, draft: &'a QrDraft, t: Tokens) -> Element<'a, Message> {
        let save_message = draft.can_save().then_some(Message::QrSave);
        let mut field = text_input(s::QR_TEXT_PLACEHOLDER, &draft.text)
            .on_input(Message::QrText)
            .size(13)
            .padding(8);
        if let Some(message) = save_message.clone() {
            field = field.on_submit(message);
        }

        let mut body = column![field].spacing(10);
        if let Some(preview) = &draft.preview {
            let side = preview.side_px as f32;
            body = body.push(
                container(
                    iced::widget::image(preview.handle.clone())
                        .width(Length::Fixed(side))
                        .height(Length::Fixed(side))
                        .filter_method(FilterMethod::Nearest),
                )
                .width(Length::Fill)
                .center_x(Length::Fill),
            );
            body = body.push(
                text(format!(
                    "{} {} \u{00b7} {} \u{00d7} {} {}",
                    s::QR_VERSION,
                    preview.version,
                    preview.modules,
                    preview.modules,
                    s::QR_MODULES,
                ))
                .size(11.5)
                .color(t.text_secondary),
            );
        } else if draft.error.is_some() {
            body = body.push(text(s::QR_TOO_LONG).size(12).color(t.accent));
        }
        if draft.capped {
            body = body.push(
                text(format!(
                    "{} {} {}",
                    s::QR_LIMIT_REACHED,
                    DOCUMENT_MAX_BYTES,
                    s::QR_LIMIT_UNIT
                ))
                .size(12)
                .color(t.accent),
            );
        }
        if draft.text.len() > libertum_qr::SERVICE_MAX_BYTES {
            body = body.push(
                text(format!(
                    "{} {} {}",
                    s::QR_AO3_TOO_LONG,
                    libertum_qr::SERVICE_MAX_BYTES,
                    s::QR_LIMIT_UNIT
                ))
                .size(12)
                .color(t.accent),
            );
        }

        let editing = draft.target.is_some();
        let cancel = button(text(s::CANCEL).size(13))
            .padding([6, 16])
            .style(move |_, status| flat(t, status))
            .on_press(Message::QrCancel);
        let save = button(text(if editing { s::QR_SAVE } else { s::QR_INSERT }).size(13))
            .padding([6, 18])
            .style(move |_, status| {
                let on = !matches!(status, button::Status::Disabled);
                button::Style {
                    background: Some(if on { t.accent } else { t.control }.into()),
                    text_color: if on { t.on_accent } else { t.text_secondary },
                    border: border::rounded(6),
                    ..button::Style::default()
                }
            })
            .on_press_maybe(save_message);

        let card = container(
            column![
                text(if editing {
                    s::QR_EDIT_TITLE
                } else {
                    s::QR_ADD_TITLE
                })
                .size(15)
                .font(controls::bold())
                .color(t.text),
                text(s::QR_HINT).size(11.5).color(t.text_secondary),
                body,
                iced::widget::row![space::horizontal(), cancel, save].spacing(8),
            ]
            .spacing(14),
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
                .on_press(Message::QrCancel),
            container(iced::widget::opaque(card))
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .center_y(Length::Fill),
        ]
        .into()
    }
}
