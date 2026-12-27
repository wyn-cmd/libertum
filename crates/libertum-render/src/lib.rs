//! CPU page rasterisation for Libertum: parley glyph runs -> swash glyph bitmaps -> tiny-skia
//! pixmaps, with a glyph bitmap cache. The app caches the strips it draws (PLAN §4.4).

mod glyphs;
mod hasher;
pub mod images;
pub mod pdf;
mod renderer;
mod vertical;

pub use renderer::{PageRenderer, RenderStats, page_pixel_size, render_page};
pub use tiny_skia::Pixmap;
