//! Build window-based GUI applications.
pub mod icon;
pub mod screenshot;
pub mod settings;

mod direction;
mod event;
mod id;
mod level;
mod mode;
mod position;
mod redraw_request;
mod user_attention;

pub use direction::Direction;
pub use event::Event;
pub use icon::Icon;
pub use id::Id;
pub use level::Level;
pub use mode::Mode;
pub use position::Position;
pub use redraw_request::RedrawRequest;
pub use screenshot::Screenshot;
pub use settings::Settings;
pub use user_attention::UserAttention;

use std::sync::atomic::{AtomicBool, Ordering};

/// Whether only the display paces the windows, with no timer of our own (Libertum patch).
/// The frame loop knows it and the renderer needs it to choose how frames are handed over.
static PACED_BY_DISPLAY: AtomicBool = AtomicBool::new(false);

/// Records whether windows are drawn at the pace of the display alone.
pub fn set_paced_by_display(paced: bool) {
    PACED_BY_DISPLAY.store(paced, Ordering::Relaxed);
}

/// Whether windows are drawn at the pace of the display alone.
pub fn paced_by_display() -> bool {
    PACED_BY_DISPLAY.load(Ordering::Relaxed)
}
