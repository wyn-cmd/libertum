//! Document canvas: a custom Iced widget that shows rasterised page bitmaps (PLAN §4.4).
//!
//! The rest of the app talks to the canvas through [`view`], [`CanvasProps`] and
//! [`CanvasEvent`]. The widget owns no document state:
//!
//! - **Scroll offset and zoom live in `App`** and are passed in. The widget turns wheel,
//!   scrollbar-drag and resize input into [`CanvasEvent`]s. `App` clamps and stores them.
//! - **Pages come from a [`PageSource`]** (`docview.rs`), which hands back a cached
//!   `image::Handle` per (page, content hash, scale), a stale stand-in, or nothing (blank page).
//!   The widget only *draws* the pages that intersect the viewport. It never renders.
//! - Cursor, selection and IME overlays (Phase 1+) will be drawn here on top of the bitmaps as
//!   Iced primitives, so caret blinking never touches the bitmap cache.
//!
//! # Units
//! All geometry is computed in **physical pixels** ([`Metrics`]) so that every page bitmap is
//! drawn 1:1 on a whole-pixel boundary (crisp text). Iced works in logical pixels, so the
//! widget divides by the window scale factor when it draws. Page bitmaps are rasterised at
//! `zoom * 96/72 * scale_factor` device pixels per point.

use std::cell::Cell;
use std::ops::Range;
use std::sync::{Arc, Mutex};

use iced::advanced::image::{self, Image};
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad};
use iced::advanced::text::{self, Text};
use iced::advanced::widget::{Tree, tree};
use iced::advanced::{Clipboard, Shell, Widget, mouse};
use iced::{
    Border, Color, Element, Event, Length, Pixels, Point, Rectangle, Size, Theme, keyboard, window,
};
use libertum_layout::{CaretRect, PageGeometry, SelectionRect};

use crate::docview::{BandImage, PageSource};
use crate::perf;
use crate::state::Zoom;

/// Gap between pages and padding around the page strip, in logical pixels.
const PAGE_GAP: f32 = 24.0;
const STRIP_PADDING: f32 = 24.0;
/// Logical pixels per wheel "line": one notch of a mouse wheel moves the page this far, the
/// distance browsers and Word use on Windows (three lines of text at the default setting).
const LINE_PX: f32 = 100.0;

/// Whether a wheel event is a notch of a mouse wheel rather than a trackpad's fine motion.
/// A wheel reports whole lines. A precision trackpad reports pixels (macOS, Linux) or small
/// fractions of a line many times a second (Windows), already smoothed by the system.
fn wheel_is_stepped(delta: &mouse::ScrollDelta) -> bool {
    match *delta {
        mouse::ScrollDelta::Lines { x, y } => {
            let whole = |v: f32| v != 0.0 && v.fract() == 0.0;
            (whole(x) || x == 0.0) && (whole(y) || y == 0.0) && (x != 0.0 || y != 0.0)
        }
        mouse::ScrollDelta::Pixels { .. } => false,
    }
}

/// Whether a wheel event carries no movement. Wayland sends an axis-source and an axis-stop
/// event around every touchpad gesture as zero-delta wheels. Treating one as movement would
/// zero the fling velocity just as the fingers lift.
fn wheel_is_empty(delta: &mouse::ScrollDelta) -> bool {
    match *delta {
        mouse::ScrollDelta::Lines { x, y } => x == 0.0 && y == 0.0,
        mouse::ScrollDelta::Pixels { x, y } => x == 0.0 && y == 0.0,
    }
}
/// Logical px per point at 100% zoom (CSS 96 dpi over 72 pt per inch).
const PX_PER_PT: f32 = 96.0 / 72.0;
/// Scrollbar thickness and minimum thumb length, logical pixels.
const BAR: f32 = 10.0;
const MIN_THUMB: f32 = 28.0;
/// A second press within this window and slop counts as a double-click (third: triple).
const DOUBLE_CLICK_MAX: std::time::Duration = std::time::Duration::from_millis(400);
const CLICK_SLOP: f32 = 4.0;
/// Tint of the text Find found last (amber, translucent so the glyphs stay readable).
const FIND_MATCH_COLOUR: iced::Color = iced::Color {
    r: 1.0,
    g: 0.78,
    b: 0.0,
    a: 0.5,
};
/// Compare mode: text added since posting (green, translucent so the glyphs stay readable on
/// white or coloured paper in both themes).
const COMPARE_ADDED_COLOUR: iced::Color = iced::Color {
    r: 0.2,
    g: 0.72,
    b: 0.35,
    a: 0.3,
};
/// Compare mode: where posted text was removed (a solid red bar).
const COMPARE_REMOVED_COLOUR: iced::Color = iced::Color {
    r: 0.85,
    g: 0.12,
    b: 0.12,
    a: 1.0,
};
/// Misspelling underline. Readable on white paper in both themes.
const SPELL_COLOUR: iced::Color = iced::Color {
    r: 0.82,
    g: 0.16,
    b: 0.16,
    a: 1.0,
};

/// The dots under a word that was corrected while typing: the coral of the dark theme's accent,
/// which shows on white, sepia and dark paper alike.
const CORRECTION_COLOUR: iced::Color = iced::Color {
    r: 0.91,
    g: 0.41,
    b: 0.26,
    a: 1.0,
};
/// Width of a dot and the distance between two of them, logical pixels.
const DOT: f32 = 2.0;
const DOT_PITCH: f32 = 4.0;

/// Caret blink half-period (on, then off). 530 ms is the long-standing Windows default.
const BLINK_INTERVAL: std::time::Duration = std::time::Duration::from_millis(530);
/// The caret blinks this long after the last keystroke, click or edit, then stays solid and no
/// more frames are asked for, so an idle document costs no CPU (PLAN §2, the Windows caret does
/// the same). Agreed 2026-11-09.
const BLINK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Whether the caret shows at `now`, and when that next changes (`None`: it stays solid).
/// See [`CanvasProps::caret_activity`].
fn blink(
    activity: Option<std::time::Instant>,
    now: std::time::Instant,
) -> (bool, Option<std::time::Instant>) {
    let Some(activity) = activity else {
        return (true, None);
    };
    let since = now.saturating_duration_since(activity);
    let half = (since.as_millis() / BLINK_INTERVAL.as_millis()) as u32;
    if BLINK_INTERVAL * half >= BLINK_TIMEOUT {
        return (true, None);
    }
    (
        half.is_multiple_of(2),
        Some(activity + BLINK_INTERVAL * (half + 1)),
    )
}

/// Drag-selection auto-scroll: minimum step and cap per pointer move, logical pixels.
const DRAG_SCROLL_MIN: f32 = 10.0;
const DRAG_SCROLL_MAX: f32 = 60.0;

// ---------------------------------------------------------------- metrics

/// Page strip geometry in physical pixels for one (zoom, scale factor, viewport) state.
#[derive(Debug, Clone, PartialEq)]
pub struct Metrics {
    pub sf: f32,
    /// Device pixels per point: what the page renderer is asked for.
    pub scale: f32,
    pub page_w: f32,
    pub page_h: f32,
    pub gap: f32,
    pub pad: f32,
    pub pages: usize,
    /// Booklet view: page 1 alone, then pages 2-3, 4-5... side by side (left, right).
    pub booklet: bool,
    /// Markdown mode: no page gap or shadow, so the pages read as one continuous column.
    pub continuous: bool,
    /// Per-page sizes in physical pixels, index-aligned with the page count.
    pub sizes: Vec<(f32, f32)>,
    /// Per-page used heights in physical pixels. Only the pageless (continuous) view fills
    /// this: pages are stacked by how much of each is filled, so the blank tail of a page
    /// where a paragraph or table continued does not show as a gap. Empty otherwise.
    pub used: Vec<f32>,
    /// Running totals of the heights `page_top` uses: `tops[i]` is the height of pages
    /// `0..i`, and the last entry is the whole document. A page's top is then one lookup, so
    /// scrolling deep into a long document costs the same as at the start (it used to sum
    /// every page before it on every call, which made a frame quadratic in the page number).
    tops: Vec<f32>,
}

impl Metrics {
    #[cfg(test)]
    pub fn new(
        geometry: &PageGeometry,
        zoom: Zoom,
        sf: f32,
        viewport_logical_width: f32,
        viewport_logical_height: f32,
        pages: usize,
    ) -> Self {
        Self::new_with_layout(
            geometry,
            zoom,
            sf,
            viewport_logical_width,
            viewport_logical_height,
            pages,
            false,
            false,
            &[],
            &[],
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_with_layout(
        geometry: &PageGeometry,
        zoom: Zoom,
        sf: f32,
        viewport_logical_width: f32,
        viewport_logical_height: f32,
        pages: usize,
        booklet: bool,
        continuous: bool,
        geometries: &[PageGeometry],
        used_heights: &[f32],
    ) -> Self {
        let sf = sf.max(0.5);
        let (max_w, max_h) = geometries.iter().fold(
            (geometry.width_pt, geometry.height_pt),
            |(w, h), geometry| (w.max(geometry.width_pt), h.max(geometry.height_pt)),
        );
        let logical_per_pt = match zoom {
            Zoom::Percent(p) => f32::from(p) / 100.0 * PX_PER_PT,
            Zoom::FitWidth => {
                let per_view = if booklet { 2.0 } else { 1.0 };
                let available =
                    (viewport_logical_width - 2.0 * STRIP_PADDING - (per_view - 1.0) * PAGE_GAP)
                        .max(100.0);
                (available / (max_w * per_view)).clamp(0.1 * PX_PER_PT, 4.0 * PX_PER_PT)
            }
            Zoom::FitPage => {
                let per_view = if booklet { 2.0 } else { 1.0 };
                let across =
                    (viewport_logical_width - 2.0 * STRIP_PADDING - (per_view - 1.0) * PAGE_GAP)
                        .max(100.0);
                let down = (viewport_logical_height - 2.0 * STRIP_PADDING).max(100.0);
                (across / (max_w * per_view))
                    .min(down / max_h)
                    .clamp(0.1 * PX_PER_PT, 4.0 * PX_PER_PT)
            }
        };
        // Round to 0.01 so a window drag in fit-width mode does not mint a new cache key for
        // every pixel of width.
        let scale = (logical_per_pt * sf * 100.0).round() / 100.0;
        let sizes: Vec<(f32, f32)> = if geometries.is_empty() {
            vec![(
                (geometry.width_pt * scale).ceil().max(1.0),
                (geometry.height_pt * scale).ceil().max(1.0),
            )]
        } else {
            geometries
                .iter()
                .map(|geometry| {
                    (
                        (geometry.width_pt * scale).ceil().max(1.0),
                        (geometry.height_pt * scale).ceil().max(1.0),
                    )
                })
                .collect()
        };
        let page_w = sizes.iter().map(|(w, _)| *w).fold(0.0, f32::max);
        let page_h = sizes.iter().map(|(_, h)| *h).fold(0.0, f32::max);
        // Used heights arrive in points (what pagination measures); the canvas works in
        // physical pixels, capped to the page they belong to. Only the pageless view needs
        // them; in the paged view every page uses its full height and the vector stays empty.
        let count = pages.max(1);
        let mut used = Vec::new();
        if continuous {
            used.reserve(count);
        }
        // Prefix totals of the very heights `page_top` used to add up each time.
        let mut tops = Vec::with_capacity(count + 1);
        tops.push(0.0);
        let mut total = 0.0;
        for page in 0..count {
            let full = sizes.get(page).map_or(page_h, |(_, h)| *h);
            let height = if continuous {
                used_heights
                    .get(page)
                    .map(|points| (points * scale).ceil().clamp(0.0, full))
                    .unwrap_or(full)
            } else {
                full
            };
            if continuous {
                used.push(height);
            }
            total += height;
            tops.push(total);
        }
        Self {
            sf,
            scale,
            page_w,
            page_h,
            gap: if continuous {
                0.0
            } else {
                (PAGE_GAP * sf).round()
            },
            pad: (STRIP_PADDING * sf).round(),
            pages: pages.max(1),
            booklet,
            continuous,
            sizes,
            used,
            tops,
        }
    }

    /// The effective zoom as a whole percentage (what the toolbar shows, also for fit modes).
    pub fn percent(&self) -> u16 {
        (self.scale / self.sf / PX_PER_PT * 100.0)
            .round()
            .clamp(1.0, 9999.0) as u16
    }

    /// Distance between the tops of two page rows.
    pub fn pitch(&self) -> f32 {
        self.page_h + self.gap
    }

    /// Number of page rows: every page in the strip, or one page plus pairs in booklet view.
    fn rows(&self) -> usize {
        if self.booklet {
            1 + self.pages.saturating_sub(1).div_ceil(2)
        } else {
            self.pages
        }
    }

    /// Row of `page` (0-based).
    fn row_of(&self, page: usize) -> usize {
        if self.booklet {
            if page == 0 { 0 } else { page.div_ceil(2) }
        } else {
            page
        }
    }

    /// Booklet column: the lone first page sits on the right, then odd pages left, even right.
    fn column_of(&self, page: usize) -> usize {
        if !self.booklet {
            return 0;
        }
        match page {
            0 => 1,
            p if p % 2 == 1 => 0,
            _ => 1,
        }
    }

    /// Width of one row's pages, including the gap between a pair.
    fn block_width(&self) -> f32 {
        if self.booklet {
            2.0 * self.page_w + self.gap
        } else {
            self.page_w
        }
    }

    fn size(&self, page: usize) -> (f32, f32) {
        self.sizes
            .get(page)
            .copied()
            .unwrap_or((self.page_w, self.page_h))
    }

    pub fn content_height(&self) -> f32 {
        if self.booklet {
            return 2.0 * self.pad
                + self.rows() as f32 * self.page_h
                + (self.rows() - 1) as f32 * self.gap;
        }
        let pages = self.pages;
        2.0 * self.pad + self.tops[pages] + pages.saturating_sub(1) as f32 * self.gap
    }

    pub fn content_width(&self, viewport_w: f32) -> f32 {
        viewport_w.max(self.block_width() + 2.0 * self.pad)
    }

    pub fn page_top(&self, page: usize) -> f32 {
        if self.booklet {
            return self.pad + self.row_of(page) as f32 * self.pitch();
        }
        let page = page.min(self.pages);
        self.pad + self.tops[page] + page as f32 * self.gap
    }

    /// Left edge of `page`'s rectangle in content coordinates.
    pub fn page_left(&self, page: usize, viewport_w: f32) -> f32 {
        if self.booklet {
            let x0 = ((self.content_width(viewport_w) - self.block_width()) * 0.5).floor();
            return x0 + self.column_of(page) as f32 * (self.page_w + self.gap);
        }
        let width = self.size(page).0;
        ((self.content_width(viewport_w) - width) * 0.5).floor()
    }

    /// Largest scroll offsets for a physical viewport size.
    pub fn max_scroll(&self, viewport: Size) -> (f32, f32) {
        (
            (self.content_width(viewport.width) - viewport.width).max(0.0),
            (self.content_height() - viewport.height).max(0.0),
        )
    }

    /// Pages whose rectangle intersects the viewport.
    pub fn visible_pages(&self, scroll_y: f32, viewport_h: f32) -> Range<usize> {
        if !self.booklet {
            let first = self.page_at_or_before(scroll_y);
            let last = self
                .last_page_before(scroll_y + viewport_h)
                .unwrap_or(first)
                .max(first);
            return first.min(self.pages - 1)..(last + 1).min(self.pages);
        }
        let rows = self.rows();
        let row = |y: f32| {
            (((y - self.pad) / self.pitch()).floor().max(0.0) as usize).min(rows.saturating_sub(1))
        };
        let first_row = row(scroll_y);
        let last_row = row(scroll_y + viewport_h);
        let (first, last) = if !self.booklet {
            (first_row, last_row)
        } else {
            let first = if first_row == 0 { 0 } else { 2 * first_row - 1 };
            let last = if last_row == 0 {
                0
            } else {
                (2 * last_row).min(self.pages - 1)
            };
            (first, last)
        };
        first.min(self.pages - 1)..(last + 1).min(self.pages)
    }

    /// The last page whose top is at or above `y` (page 0 when `y` is above the first page).
    /// Binary search over the running totals: O(log pages) at any depth.
    fn page_at_or_before(&self, y: f32) -> usize {
        let (mut lo, mut hi) = (0usize, self.pages);
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.page_top(mid) <= y {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo.saturating_sub(1).min(self.pages - 1)
    }

    /// The last page whose top is strictly above `y`, if any is.
    fn last_page_before(&self, y: f32) -> Option<usize> {
        let (mut lo, mut hi) = (0usize, self.pages);
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.page_top(mid) < y {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo.checked_sub(1)
    }

    /// The page under a content-space point (physical pixels).
    pub fn page_at(&self, x: f32, y: f32, viewport_w: f32) -> usize {
        if !self.booklet {
            return self.page_at_or_before(y);
        }
        let rows = self.rows();
        let row =
            (((y - self.pad) / self.pitch()).floor().max(0.0) as usize).min(rows.saturating_sub(1));
        if row == 0 {
            return 0;
        }
        let left = self.page_left(2 * row - 1, viewport_w);
        let middle = left + self.page_w + self.gap * 0.5;
        let page = if x < middle { 2 * row - 1 } else { 2 * row };
        page.min(self.pages - 1)
    }

    /// The page under the middle of the viewport (0-based).
    pub fn current_page(&self, scroll_y: f32, viewport_h: f32, viewport_w: f32) -> usize {
        let mid_x = self.content_width(viewport_w) * 0.5;
        let mid_y = scroll_y + viewport_h * 0.5;
        self.page_at(mid_x, mid_y, viewport_w)
    }

    /// Scroll position of the viewport middle as a fractional page row (whole = row top).
    pub fn anchor_of(&self, scroll_y: f32, viewport_h: f32) -> f32 {
        (scroll_y + viewport_h * 0.5 - self.pad) / self.pitch()
    }

    /// Inverse of [`anchor_of`](Self::anchor_of).
    pub fn scroll_for_anchor(&self, anchor: f32, viewport_h: f32) -> f32 {
        anchor * self.pitch() + self.pad - viewport_h * 0.5
    }

    /// Page rectangle in content coordinates (physical pixels).
    fn page_rect(&self, page: usize, viewport_w: f32) -> Rectangle {
        let (width, height) = self.size(page);
        Rectangle::new(
            Point::new(self.page_left(page, viewport_w), self.page_top(page)),
            Size::new(width, height),
        )
    }
}

/// One cached `Metrics`, keyed by every input that can change it. The page-geometry slices
/// are compared by identity: a new layout generation publishes new `Arc`s.
struct CachedMetrics {
    geometry: PageGeometry,
    zoom: Zoom,
    scale_factor: f32,
    width: f32,
    height: f32,
    page_count: usize,
    booklet: bool,
    continuous: bool,
    geometries: Arc<[PageGeometry]>,
    used_heights: Arc<[f32]>,
    metrics: Arc<Metrics>,
}

/// Cache for [`Metrics`]. A long document's metrics hold several page-sized vectors, so
/// rebuilding them for every draw or scroll event was O(pages) per frame. The cache makes a
/// hit a comparison and an `Arc` clone.
#[derive(Default)]
pub struct MetricsCache(Mutex<Option<CachedMetrics>>);

/// Builds or reuses [`Metrics`] for one set of page-strip inputs.
#[allow(clippy::too_many_arguments)]
pub fn cached_metrics(
    cache: &MetricsCache,
    geometry: &PageGeometry,
    zoom: Zoom,
    scale_factor: f32,
    width: f32,
    height: f32,
    page_count: usize,
    booklet: bool,
    continuous: bool,
    geometries: &Arc<[PageGeometry]>,
    used_heights: &Arc<[f32]>,
) -> Arc<Metrics> {
    let mut slot = cache.0.lock().unwrap_or_else(|error| error.into_inner());
    if let Some(cached) = slot.as_ref()
        && cached.geometry == *geometry
        && cached.zoom == zoom
        && cached.scale_factor.to_bits() == scale_factor.to_bits()
        && cached.width.to_bits() == width.to_bits()
        && cached.height.to_bits() == height.to_bits()
        && cached.page_count == page_count
        && cached.booklet == booklet
        && cached.continuous == continuous
        && Arc::ptr_eq(&cached.geometries, geometries)
        && Arc::ptr_eq(&cached.used_heights, used_heights)
    {
        return cached.metrics.clone();
    }
    let metrics = Arc::new(Metrics::new_with_layout(
        geometry,
        zoom,
        scale_factor,
        width,
        height,
        page_count,
        booklet,
        continuous,
        geometries,
        used_heights,
    ));
    *slot = Some(CachedMetrics {
        geometry: *geometry,
        zoom,
        scale_factor,
        width,
        height,
        page_count,
        booklet,
        continuous,
        geometries: geometries.clone(),
        used_heights: used_heights.clone(),
        metrics: metrics.clone(),
    });
    metrics
}

// ---------------------------------------------------------------- widget API

/// Input to the canvas, owned by `App`.
#[derive(Clone)]
pub struct CanvasProps {
    pub zoom: Zoom,
    pub geometry: PageGeometry,
    pub page_count: usize,
    pub scale_factor: f32,
    /// Scroll offset in physical pixels.
    pub scroll: (f32, f32),
    /// The motion shared with the app. Its position wins over `scroll` once the app published it.
    pub live: Arc<crate::motion::LiveScroll>,
    pub source: PageSource,
    /// The document's page colour (straight RGBA). `None` is white paper. Drawn under each
    /// page so a page that is still rendering already shows its colour.
    pub paper: Option<[u8; 4]>,
    /// Caret rectangle in page coordinates, drawn as an overlay (never baked into the bitmap).
    /// The IME candidate window sits there too.
    pub caret: Option<CaretRect>,
    /// The last keystroke, click or edit, while the document has the keyboard: the caret blinks
    /// for a few seconds after it. `None` is a solid caret.
    pub caret_activity: Option<std::time::Instant>,
    /// The caret's weight and slant, following the text typed there.
    pub caret_style: CaretStyle,
    /// Selection highlight rectangles in page coordinates.
    pub selection: Vec<SelectionRect>,
    /// The text Find found last, in page coordinates: drawn in a stronger colour over the
    /// selection so the match stands out exactly.
    pub find: Vec<SelectionRect>,
    /// Misspelling underline rectangles, page coordinates.
    pub spell: Arc<[SelectionRect]>,
    /// Words corrected while typing, underlined with dots, page coordinates.
    pub corrections: Arc<[SelectionRect]>,
    /// The music players on the pages in view, drawn over the picture that stands for each.
    pub players: Vec<PlayerOverlay>,
    /// Compare mode: text added since the chapter was posted, page coordinates.
    pub compare_added: Vec<SelectionRect>,
    /// Compare mode: thin bars where posted text was removed, page coordinates.
    pub compare_removed: Vec<SelectionRect>,
    /// IME composition text, drawn inline at the caret until it is committed.
    pub preedit: Option<PreeditOverlay>,
    /// Keep requesting a redraw every frame (autoscroll test, `App` ticks on `window::frames`).
    pub animate: bool,
    /// Booklet view: page 1 alone, then pairs side by side.
    pub booklet: bool,
    /// Markdown mode: no page gap or shadow.
    pub continuous: bool,
    /// Per-page geometry, index-aligned with the page count.
    pub geometries: std::sync::Arc<[PageGeometry]>,
    /// How much of each page is used, in points (pageless pages are stacked by this, so a
    /// paragraph or table that continues leaves no page-sized gap).
    pub used_heights: std::sync::Arc<[f32]>,
    /// The document has keyboard focus, so the OS input method (IME) must stay enabled.
    pub ime_enabled: bool,
    /// The text runs vertically: a misspelling is underlined down the side of its column, not
    /// along the bottom of a line, and the caret is a bar across the column.
    pub vertical_text: bool,
    /// The caret is in vertical text (not in an upright table cell): an input method's
    /// composition then runs down the column.
    pub composition_vertical: bool,
    /// Shared cache for the page-strip metrics, so a draw or a pointer event does not
    /// rebuild the document's page-sized vectors.
    pub metrics_cache: Arc<MetricsCache>,
}

/// Thickness of the caret bar in logical pixels, and of a bold one.
const CARET_THICKNESS: f32 = 1.5;
const CARET_THICKNESS_BOLD: f32 = 2.5;

/// The quads (bounds in logical pixels, opacity) that draw the caret in `rect`.
///
/// - Upright text: one bar.
/// - Bold text: a heavier bar.
/// - Italic text: a bar leaning right by the style's angle. A quad cannot be sheared, so it
///   is drawn one *physical* pixel row at a time, each row shifted to the right place, with the
///   pixels at either end of a row partly covered where the edge falls inside them. That gives
///   the smooth edge of a slanted line at the display's own resolution, not a staircase.
/// - Vertical text, where lines run down the page: a bar across the column, horizontal and
///   never slanted.
///
/// `sf` is the number of physical pixels to a logical pixel.
fn caret_quads(
    rect: Rectangle,
    sf: f32,
    style: CaretStyle,
    vertical: bool,
) -> Vec<(Rectangle, f32)> {
    let thickness = if style.bold {
        CARET_THICKNESS_BOLD
    } else {
        CARET_THICKNESS
    };
    if vertical {
        let bar = Rectangle::new(rect.position(), Size::new(rect.width, thickness));
        return vec![(bar, 1.0)];
    }
    let tan = style.slant_deg.clamp(0.0, 30.0).to_radians().tan();
    if tan <= 0.0 {
        let bar = Rectangle::new(rect.position(), Size::new(thickness, rect.height));
        return vec![(bar, 1.0)];
    }
    let sf = sf.max(0.1);
    // Everything below is in physical pixels, then divided back.
    let width = thickness * sf;
    let x_base = rect.x * sf;
    let y_top = (rect.y * sf).round();
    let rows = ((rect.height * sf).round() as usize).max(1);
    // The lean pivots near the baseline (three quarters of the way down), as italic text does.
    let pivot = rows as f32 * 0.75;
    let mut quads = Vec::with_capacity(rows * 2);
    for row in 0..rows {
        let start = x_base + (pivot - (row as f32 + 0.5)) * tan;
        let end = start + width;
        let first = start.floor();
        let last = end.floor();
        let y = (y_top + row as f32) / sf;
        let mut put = |from: f32, to: f32, alpha: f32| {
            if to > from && alpha > 0.0 {
                quads.push((
                    Rectangle::new(
                        Point::new(from / sf, y),
                        Size::new((to - from) / sf, 1.0 / sf),
                    ),
                    alpha,
                ));
            }
        };
        if first == last {
            // Inside one pixel: partly covered.
            put(first, first + 1.0, end - start);
        } else {
            put(first, first + 1.0, first + 1.0 - start);
            put(first + 1.0, last, 1.0);
            put(last, last + 1.0, end - last);
        }
    }
    quads
}

/// The slant used for the caret when italic is on but the text before it is upright, so the
/// angle of the italic text to come is not known yet: the usual synthetic oblique.
pub const FALLBACK_SLANT_DEG: f32 = 14.0;

/// How the caret is drawn to match the text typed at it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CaretStyle {
    /// Bold text: a heavier bar.
    pub bold: bool,
    /// Italic text: how far the bar leans to the right, in degrees (0 upright).
    pub slant_deg: f32,
}

/// Where a music player stands.
#[derive(Clone, Debug, PartialEq)]
pub enum PlayerStatus {
    /// Not playing and not started.
    Idle,
    /// Fetching the audio to play it.
    Loading,
    Playing,
    Paused,
    /// It could not be played. The text says why.
    Failed(String),
}

/// A music player to draw: its place on the page (points) and what to show.
#[derive(Clone, Debug, PartialEq)]
pub struct PlayerOverlay {
    pub page: usize,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub title: String,
    pub status: PlayerStatus,
    /// How far through, 0 to 1, when the length is known.
    pub fraction: Option<f32>,
    /// `1:07` and, when known, `3:45`.
    pub elapsed: String,
    pub total: Option<String>,
}

const PLAYER_BACKGROUND: Color = Color::from_rgb(0.933, 0.941, 0.957);
const PLAYER_BORDER: Color = Color::from_rgb(0.78, 0.80, 0.83);
const PLAYER_INK: Color = Color::from_rgb(0.235, 0.26, 0.31);
const PLAYER_MUTED: Color = Color::from_rgb(0.42, 0.45, 0.50);
const PLAYER_TRACK: Color = Color::from_rgb(0.80, 0.82, 0.85);
const PLAYER_ACCENT: Color = Color::from_rgb(0.84, 0.31, 0.17);

fn player_quad<R: iced::advanced::Renderer>(
    renderer: &mut R,
    bounds: Rectangle,
    colour: Color,
    radius: f32,
    border: Option<Color>,
) {
    renderer.fill_quad(
        Quad {
            bounds,
            border: Border {
                color: border.unwrap_or(Color::TRANSPARENT),
                width: if border.is_some() { 1.0 } else { 0.0 },
                radius: radius.into(),
            },
            ..Quad::default()
        },
        colour,
    );
}

#[allow(clippy::too_many_arguments)]
fn player_text<R: iced::advanced::text::Renderer>(
    renderer: &mut R,
    clip: Rectangle,
    content: &str,
    at: Point,
    width: f32,
    size: f32,
    colour: Color,
    align: text::Alignment,
) {
    renderer.fill_text(
        Text {
            content: content.to_owned(),
            bounds: Size::new(width.max(1.0), size * 1.4),
            size: Pixels(size),
            line_height: text::LineHeight::Relative(1.0),
            font: renderer.default_font(),
            align_x: align,
            align_y: iced::alignment::Vertical::Top,
            shaping: text::Shaping::Advanced,
            wrapping: text::Wrapping::None,
        },
        at,
        colour,
        clip,
    );
}

/// Draws one player inside `rect` (window pixels). Everything is in points scaled by `f`, so it
/// grows and shrinks with the zoom like the picture under it.
fn draw_player<R: iced::advanced::text::Renderer>(
    renderer: &mut R,
    clip: Rectangle,
    rect: Rectangle,
    player: &PlayerOverlay,
) {
    // Laid out on a 440 by 40 design and scaled to the line it fills.
    let f = rect.height / 40.0;
    let design_width = rect.width / f.max(0.001);
    let at = |x: f32, y: f32| Point::new(rect.x + x * f, rect.y + y * f);
    let boxed = |x: f32, y: f32, w: f32, h: f32| Rectangle::new(at(x, y), Size::new(w * f, h * f));

    player_quad(
        renderer,
        rect,
        PLAYER_BACKGROUND,
        8.0 * f,
        Some(PLAYER_BORDER),
    );

    // The button: a disc with a play triangle or two pause bars.
    player_quad(
        renderer,
        boxed(6.0, 6.0, 28.0, 28.0),
        PLAYER_ACCENT,
        14.0 * f,
        None,
    );
    let playing = player.status == PlayerStatus::Playing;
    if playing {
        for left in [14.0, 21.0] {
            player_quad(
                renderer,
                boxed(left, 12.0, 5.0, 16.0),
                Color::WHITE,
                0.0,
                None,
            );
        }
    } else if player.status == PlayerStatus::Loading {
        for left in [13.0, 18.5, 24.0] {
            player_quad(
                renderer,
                boxed(left, 18.0, 3.0, 4.0),
                Color::WHITE,
                1.0 * f,
                None,
            );
        }
    } else {
        // A triangle drawn as one-point columns that shrink towards the tip.
        for column in 0..11 {
            let height = 16.0 * (1.0 - column as f32 / 11.0);
            player_quad(
                renderer,
                boxed(15.0 + column as f32, 20.0 - height / 2.0, 1.1, height),
                Color::WHITE,
                0.0,
                None,
            );
        }
    }

    // The title, and the time (or what went wrong) on the right.
    let inner = (design_width - 52.0 - 14.0).max(10.0);
    let right_text = match &player.status {
        PlayerStatus::Failed(why) => why.clone(),
        PlayerStatus::Loading => "Fetching\u{2026}".to_owned(),
        _ => match &player.total {
            Some(total) => format!("{} / {total}", player.elapsed),
            None => player.elapsed.clone(),
        },
    };
    let right_width = if matches!(player.status, PlayerStatus::Failed(_)) {
        inner * 0.6
    } else {
        92.0
    };
    player_text(
        renderer,
        clip,
        &player.title,
        at(52.0, 5.0),
        (inner - right_width - 6.0) * f,
        12.0 * f,
        PLAYER_INK,
        text::Alignment::Left,
    );
    player_text(
        renderer,
        clip,
        &right_text,
        at(52.0 + inner - right_width, 6.0),
        right_width * f,
        11.0 * f,
        PLAYER_MUTED,
        text::Alignment::Right,
    );

    // The progress bar.
    let top = 40.0 - 15.0;
    player_quad(
        renderer,
        boxed(52.0, top, inner, 4.0),
        PLAYER_TRACK,
        2.0 * f,
        None,
    );
    if let Some(fraction) = player.fraction {
        let fraction = fraction.clamp(0.0, 1.0);
        player_quad(
            renderer,
            boxed(52.0, top, inner * fraction, 4.0),
            PLAYER_ACCENT,
            2.0 * f,
            None,
        );
        player_quad(
            renderer,
            boxed(52.0 + inner * fraction - 5.0, top - 3.0, 10.0, 10.0),
            PLAYER_ACCENT,
            5.0 * f,
            None,
        );
    }
}

/// IME pre-edit text positioned in page coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct PreeditOverlay {
    pub page: usize,
    pub x_pt: f32,
    pub y_pt: f32,
    pub height_pt: f32,
    pub text: String,
}

/// What the canvas reports back to `App`.
#[derive(Debug, Clone, Copy)]
pub enum CanvasEvent {
    /// Wheel scrolling, in logical pixels (positive y scrolls down).
    /// Scroll by this many logical pixels. `stepped` is true for a mouse wheel's notches,
    /// which the app glides to. A trackpad's fine deltas (and a drag past the edge) are
    /// applied as they come, because the system already smooths them.
    Wheel { dx: f32, dy: f32, stepped: bool },
    /// The canvas carried the scroll on by itself, so it is time to look at where the page is now.
    Scrolled,
    /// Scrollbar drag: absolute offsets in physical pixels (`None` leaves an axis alone).
    ScrollTo { x: Option<f32>, y: Option<f32> },
    /// The widget's size in logical pixels changed.
    Viewport(Size),
    /// A right click on the page point (`x`/`y` are window logical pixels, where the menu
    /// goes).
    ContextMenu {
        page: usize,
        x_pt: f32,
        y_pt: f32,
        x: f32,
        y: f32,
    },
    /// A left click inside the page strip, in page points. `extend` is shift-click and
    /// `clicks` is the consecutive click count (2 = double, 3 = triple).
    Pointer {
        page: usize,
        x_pt: f32,
        y_pt: f32,
        extend: bool,
        clicks: u8,
        /// Ctrl (Cmd on a Mac) was held: a click on a link opens it.
        command: bool,
    },
    /// The pointer moved while the left button is held: extend the selection to this point.
    PointerDrag { page: usize, x_pt: f32, y_pt: f32 },
    /// A click landed on the inspector (right of the canvas, below its top edge): document
    /// keystrokes must stop until the canvas is clicked again. iced 0.14's `text_input` has
    /// no focus event, and it captures the click, so the canvas reports it instead.
    Blur,
    /// Ctrl/Cmd + wheel (a trackpad pinch on Windows) or a Wayland pinch gesture: zoom by
    /// `factor` around a page point.
    Zoom {
        factor: f32,
        page: usize,
        x_pt: f32,
        y_pt: f32,
        /// Pointer position in physical pixels inside the canvas.
        cursor: Point,
    },
}

/// True when a press at `p` (window coordinates) is in the inspector column: to the right of
/// the canvas `bounds` and not above them (the toolbar is above and keeps document focus).
pub fn press_is_in_inspector(bounds: Rectangle, p: Point) -> bool {
    p.x >= bounds.x + bounds.width && p.y >= bounds.y
}

/// Zoom factor for one pinch update. The gesture reports its scale from the start, and winit
/// gives the change since the previous update, so the new factor is `1 + delta`.
fn pinch_zoom_factor(delta: f32) -> f32 {
    (1.0 + delta).clamp(0.8, 1.25)
}

/// Zoom factor for one wheel event used as Ctrl/Cmd + wheel (a Windows trackpad pinch):
/// up zooms in, down zooms out, and pixel deltas zoom proportionally.
fn wheel_zoom_factor(delta: &mouse::ScrollDelta) -> f32 {
    match *delta {
        mouse::ScrollDelta::Lines { y, .. } => {
            if y > 0.0 {
                1.1
            } else {
                1.0 / 1.1
            }
        }
        mouse::ScrollDelta::Pixels { y, .. } => (-y * 0.002).exp().clamp(0.8, 1.25),
    }
}

pub fn view<'a, Message: 'a>(
    props: CanvasProps,
    on_event: impl Fn(CanvasEvent) -> Message + 'a,
) -> Element<'a, Message> {
    Element::new(DocCanvas {
        props,
        on_event: Box::new(on_event),
    })
}

struct DocCanvas<'a, Message> {
    props: CanvasProps,
    on_event: Box<dyn Fn(CanvasEvent) -> Message + 'a>,
}

#[derive(Clone, Copy, PartialEq)]
enum Axis {
    Vertical,
    Horizontal,
}

#[derive(Default)]
struct State {
    reported: Option<Size>,
    /// Active scrollbar drag: axis and the cursor's offset inside the thumb (logical px).
    drag: Option<(Axis, f32)>,
    /// A text selection drag is in progress (the button went down inside the page strip).
    selecting: bool,
    /// Previous press, for double- and triple-click detection.
    last_press: Option<(std::time::Instant, Point, u8)>,
    shift: bool,
    command: bool,
    /// The caret is in the off half of a blink.
    caret_off: bool,
    /// Scroll offset at the previous draw, to tell "scrolling" frames from idle ones.
    last_drawn_scroll: Cell<(f32, f32)>,
}

struct Bar {
    track: Rectangle,
    thumb: Rectangle,
    /// Largest scroll offset on this axis, physical pixels.
    max: f32,
}

impl<Message> DocCanvas<'_, Message> {
    fn metrics(&self, bounds: Rectangle) -> Arc<Metrics> {
        cached_metrics(
            &self.props.metrics_cache,
            &self.props.geometry,
            self.props.zoom,
            self.props.scale_factor,
            bounds.width,
            bounds.height,
            self.props.page_count,
            self.props.booklet,
            self.props.continuous,
            &self.props.geometries,
            &self.props.used_heights,
        )
    }

    /// Scroll offset clamped to the current extent (physical pixels).
    /// The input-method request for `event`: on every redraw while the document is focused.
    fn ime_request(
        &self,
        event: &Event,
        bounds: Rectangle,
    ) -> Option<iced::advanced::InputMethod<String>> {
        let redraw = matches!(event, Event::Window(window::Event::RedrawRequested(_)));
        (self.props.ime_enabled && redraw).then(|| iced::advanced::InputMethod::Enabled {
            cursor: self.ime_cursor_area(bounds),
            purpose: iced::advanced::input_method::Purpose::Normal,
            preedit: None,
        })
    }

    /// The caret in window coordinates (logical pixels), for placing the IME candidate
    /// window. Falls back to the canvas's top-left corner when the caret is unknown.
    fn ime_cursor_area(&self, bounds: Rectangle) -> Rectangle {
        let m = self.metrics(bounds);
        let viewport = Size::new(bounds.width * m.sf, bounds.height * m.sf);
        let (sx, sy) = self.clamped_scroll(&m, viewport);
        self.props
            .caret
            .and_then(|c| {
                page_point_rect(
                    &m,
                    viewport,
                    bounds,
                    sx,
                    sy,
                    c.page,
                    c.x,
                    c.y,
                    c.width.max(1.0),
                    c.height,
                )
            })
            .unwrap_or_else(|| Rectangle::new(bounds.position(), Size::new(2.0, 18.0)))
    }

    /// The scroll position to draw at, in whole device pixels. Page strips snap to those anyway, so
    /// a step of less than one, as at the end of a glide, would only redraw the same picture.
    fn clamped_scroll(&self, m: &Metrics, viewport: Size) -> (f32, f32) {
        let (mx, my) = m.max_scroll(viewport);
        let (x, y) = self.props.live.scroll().unwrap_or(self.props.scroll);
        (x.clamp(0.0, mx).round(), y.clamp(0.0, my).round())
    }

    /// Maps a point inside the widget (logical pixels) to a page and page point (points).
    fn page_point(&self, bounds: Rectangle, p: Point) -> (usize, f32, f32) {
        let m = self.metrics(bounds);
        let viewport = Size::new(bounds.width * m.sf, bounds.height * m.sf);
        let (sx, sy) = self.clamped_scroll(&m, viewport);
        let cx = p.x * m.sf + sx;
        let cy = p.y * m.sf + sy;
        let page = m.page_at(cx, cy, viewport.width);
        let pr = m.page_rect(page, viewport.width);
        (page, (cx - pr.x) / m.scale, (cy - pr.y) / m.scale)
    }

    /// Scrollbars in logical coordinates relative to the widget's top-left.
    fn bars(&self, bounds: Rectangle) -> (Option<Bar>, Option<Bar>) {
        let m = self.metrics(bounds);
        let sf = m.sf;
        let viewport = Size::new(bounds.width * sf, bounds.height * sf);
        let (mx, my) = m.max_scroll(viewport);
        let (sx, sy) = self.clamped_scroll(&m, viewport);
        let h_visible = mx > 0.0;

        let v = (my > 0.0).then(|| {
            let track_h = bounds.height - if h_visible { BAR } else { 0.0 };
            let ratio = (viewport.height / m.content_height()).clamp(0.0, 1.0);
            let thumb_h = (track_h * ratio).clamp(MIN_THUMB.min(track_h), track_h);
            let y = (track_h - thumb_h) * (sy / my);
            Bar {
                track: Rectangle::new(Point::new(bounds.width - BAR, 0.0), Size::new(BAR, track_h)),
                thumb: Rectangle::new(Point::new(bounds.width - BAR, y), Size::new(BAR, thumb_h)),
                max: my,
            }
        });
        let h = h_visible.then(|| {
            let track_w = bounds.width - if v.is_some() { BAR } else { 0.0 };
            let ratio = (viewport.width / m.content_width(viewport.width)).clamp(0.0, 1.0);
            let thumb_w = (track_w * ratio).clamp(MIN_THUMB.min(track_w), track_w);
            let x = (track_w - thumb_w) * (sx / mx);
            Bar {
                track: Rectangle::new(
                    Point::new(0.0, bounds.height - BAR),
                    Size::new(track_w, BAR),
                ),
                thumb: Rectangle::new(Point::new(x, bounds.height - BAR), Size::new(thumb_w, BAR)),
                max: mx,
            }
        });
        (v, h)
    }
}

/// The part of page rectangle `page` (logical pixels) that a strip covers. Fractions of the
/// same plan meet exactly, so adjacent strips leave no seam.
fn band_rect(page: Rectangle, band: &BandImage) -> Rectangle {
    let top = page.y + band.top * page.height;
    let bottom = page.y + band.bottom * page.height;
    Rectangle::new(Point::new(page.x, top), Size::new(page.width, bottom - top))
}

/// The dots that underline the text line `rect` (logical pixels), or run down the left of a column
/// of vertical text. They sit on whole device pixels, so they are all alike.
fn underline_dots(rect: Rectangle, sf: f32, vertical: bool) -> impl Iterator<Item = Rectangle> {
    let size = (DOT * sf).round().max(1.0);
    let pitch = (DOT_PITCH * sf).round().max(size + 1.0);
    let (start, length, across) = if vertical {
        (rect.y, rect.height, rect.x * sf)
    } else {
        (rect.x, rect.width, (rect.y + rect.height) * sf - size)
    };
    let (start, across) = ((start * sf).round(), across.round());
    let count = ((length * sf - size) / pitch).floor().max(0.0) as usize + 1;
    (0..count).map(move |i| {
        let along = start + i as f32 * pitch;
        let (x, y) = if vertical {
            (across, along)
        } else {
            (along, across)
        };
        Rectangle::new(Point::new(x / sf, y / sf), Size::new(size / sf, size / sf))
    })
}

/// Whether `[top, bottom]` (in page-height fractions) is completely covered by opaque strips
/// in `over` (which are ordered top-to-bottom).
fn band_covered(top: f32, bottom: f32, over: &[BandImage]) -> bool {
    if over.is_empty() {
        return false;
    }
    let mut covered = top;
    for band in over {
        if band.bottom <= covered {
            continue;
        }
        if band.top > covered + 1e-6 {
            return false;
        }
        covered = band.bottom;
        if covered >= bottom - 1e-6 {
            return true;
        }
    }
    covered >= bottom - 1e-6
}

/// `smooth` is for a strip rendered at another scale than the screen's (a preview): drawn
/// pixel for pixel it would be blocky.
fn page_image(handle: image::Handle, smooth: bool) -> Image {
    let filter = if smooth {
        image::FilterMethod::Linear
    } else {
        page_filter()
    };
    Image::new(handle).snap(true).filter_method(filter)
}

/// Soft page shadow from thin translucent strips on all four sides (light from the top, so
/// the shadow is offset down by 2 px).
///
/// Not `Quad::shadow`: the tiny-skia backend does not clip quad shadows to the layer, so a page
/// below the viewport darkened the status bar (the "dark strip" of old bug 2c). Large stacked
/// translucent quads were also tried first and cost about 60 ms per frame in tiny-skia, so
/// only edge strips are drawn.
fn draw_shadow<R: iced::advanced::Renderer>(renderer: &mut R, rect: Rectangle) {
    // Two 2-px rings (8 quads/page instead of 16): cuts shadow GPU time by ~33% and halves
    // shadow instance uploads while keeping a soft edge with no overdraw under the page.
    const ALPHAS: [f32; 2] = [0.10, 0.04];
    const THICKNESS: f32 = 2.0;
    for (i, alpha) in ALPHAS.into_iter().enumerate() {
        let d = i as f32 * THICKNESS;
        let colour = Color::from_rgba(0.0, 0.0, 0.0, alpha);
        let strips = [
            // right, left, bottom, top
            Rectangle::new(
                Point::new(rect.x + rect.width + d, rect.y + 2.0),
                Size::new(THICKNESS, rect.height),
            ),
            Rectangle::new(
                Point::new(rect.x - THICKNESS - d, rect.y + 2.0),
                Size::new(THICKNESS, rect.height),
            ),
            Rectangle::new(
                Point::new(rect.x - d, rect.y + rect.height + 2.0 + d),
                Size::new(rect.width + 2.0 * d, THICKNESS),
            ),
            Rectangle::new(
                Point::new(rect.x - d, rect.y - THICKNESS - d + 2.0),
                Size::new(rect.width + 2.0 * d, THICKNESS),
            ),
        ];
        for bounds in strips {
            renderer.fill_quad(
                Quad {
                    bounds,
                    ..Quad::default()
                },
                colour,
            );
        }
    }
}

/// Page bitmaps are drawn 1:1 in device pixels, so no resampling is wanted.
/// `LIBERTUM_FILTER=linear` restores bilinear for comparison runs.
fn page_filter() -> image::FilterMethod {
    use std::sync::OnceLock;
    static F: OnceLock<image::FilterMethod> = OnceLock::new();
    *F.get_or_init(|| {
        if std::env::var("LIBERTUM_FILTER").is_ok_and(|v| v == "linear") {
            image::FilterMethod::Linear
        } else {
            image::FilterMethod::Nearest
        }
    })
}

fn contains(r: Rectangle, p: Point) -> bool {
    p.x >= r.x && p.x <= r.x + r.width && p.y >= r.y && p.y <= r.y + r.height
}

/// Converts a rectangle in page points to logical window coordinates.
#[allow(clippy::too_many_arguments)]
fn page_point_rect(
    m: &Metrics,
    viewport: Size,
    bounds: Rectangle,
    sx: f32,
    sy: f32,
    page: usize,
    x_pt: f32,
    y_pt: f32,
    width_pt: f32,
    height_pt: f32,
) -> Option<Rectangle> {
    if page >= m.pages {
        return None;
    }
    let pr = m.page_rect(page, viewport.width);
    let x = pr.x + x_pt * m.scale;
    let y = pr.y + y_pt * m.scale;
    Some(Rectangle::new(
        Point::new(bounds.x + (x - sx) / m.sf, bounds.y + (y - sy) / m.sf),
        Size::new(
            (width_pt * m.scale).max(0.0) / m.sf,
            (height_pt * m.scale).max(0.0) / m.sf,
        ),
    ))
}

impl<Message, Renderer> Widget<Message, Theme, Renderer> for DocCanvas<'_, Message>
where
    Renderer: iced::advanced::Renderer
        + image::Renderer<Handle = image::Handle>
        + iced::advanced::text::Renderer,
{
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::Node::new(limits.max())
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        let bounds = layout.bounds();

        // Report the widget size to `App` (it needs it for scroll clamping and zoom anchors).
        if matches!(event, Event::Window(window::Event::RedrawRequested(_)))
            && state.reported != Some(bounds.size())
        {
            state.reported = Some(bounds.size());
            shell.publish((self.on_event)(CanvasEvent::Viewport(bounds.size())));
        }

        // A wheel glide, a trackpad gesture or a fling: move the page here, frame by frame. The app
        // is told only when it has something to do (other pages to render, or the end).
        if let Event::Window(window::Event::RedrawRequested(now)) = event {
            use crate::motion::FrameStep;
            let m = self.metrics(bounds);
            let viewport = Size::new(bounds.width * m.sf, bounds.height * m.sf);
            let step = self.props.live.frame(*now, m.max_scroll(viewport));
            if step != FrameStep::Still {
                let pages = |y: f32| m.visible_pages(y, viewport.height);
                if step == FrameStep::Sync
                    || pages(self.clamped_scroll(&m, viewport).1)
                        != pages(self.props.scroll.1.round())
                {
                    shell.publish((self.on_event)(CanvasEvent::Scrolled));
                }
                shell.request_redraw();
            }

            // The caret blinks here, so a blink costs one small redraw and no update of the app.
            // The next one is asked for on a redraw only: the event loop keeps one time per
            // window, and a request between frames would replace the wait of a frame that is held
            // for the text being typed (`frame_cap::hold_redraw`).
            let (shown, next) = blink(self.props.caret_activity, *now);
            state.caret_off = !shown;
            if let Some(next) = next
                && self.props.caret.is_some()
                && self.ime_cursor_area(bounds).intersects(&bounds)
            {
                shell.request_redraw_at(next);
            }
        }

        if self.props.animate && matches!(event, Event::Window(window::Event::RedrawRequested(_))) {
            shell.request_redraw();
        }

        // Palm rejection: while the writer is typing, a palm on the trackpad must not move
        // the caret, scroll or zoom. A button release still gets through so a drag that began
        // before the first key never sticks.
        if matches!(
            event,
            Event::Mouse(
                mouse::Event::WheelScrolled { .. }
                    | mouse::Event::Pinch { .. }
                    | mouse::Event::ButtonPressed(_)
                    | mouse::Event::CursorMoved { .. }
            )
        ) && crate::palm::typing_recently()
        {
            if cursor.is_over(bounds) {
                shell.capture_event();
            }
            return;
        }

        // iced_winit 0.14 applies the input-method requests of each redraw pass and *disables*
        // the IME when no widget asks (as iced's own `text_input` re-asks on every redraw while
        // focused). Asking only on click let the next redraw switch Korean, Chinese and
        // Japanese input straight off again.
        if let Some(ime) = self.ime_request(event, bounds) {
            shell.request_input_method(&ime);
        }

        match event {
            Event::Keyboard(keyboard::Event::ModifiersChanged(m)) => {
                state.shift = m.shift();
                state.command = m.command();
            }
            Event::Mouse(mouse::Event::WheelScrolled { delta }) if cursor.is_over(bounds) => {
                let moved_here = |dx: f32, dy: f32, stepped: bool| {
                    let m = self.metrics(bounds);
                    let viewport = Size::new(bounds.width * m.sf, bounds.height * m.sf);
                    self.props.live.wheel(
                        (dx * m.sf, dy * m.sf),
                        stepped,
                        std::time::Instant::now(),
                        m.max_scroll(viewport),
                    )
                };
                if wheel_is_empty(delta) {
                    if moved_here(0.0, 0.0, false) {
                        shell.request_redraw();
                        shell.capture_event();
                        return;
                    }
                    // Wayland's axis-stop: the fingers lifted. The app starts any fling at
                    // once instead of waiting to be sure the touch has paused.
                    shell.publish((self.on_event)(CanvasEvent::Wheel {
                        dx: 0.0,
                        dy: 0.0,
                        stepped: false,
                    }));
                    shell.capture_event();
                    return;
                }
                // Ctrl/Cmd + wheel zooms around the pointer. Windows trackpads report a pinch
                // as Ctrl+wheel, so this is also the trackpad pinch path there; Wayland
                // pinches arrive as `mouse::Event::Pinch` below.
                if state.command
                    && let Some(p) = cursor.position_in(bounds)
                {
                    let m = self.metrics(bounds);
                    let (page, x_pt, y_pt) = self.page_point(bounds, p);
                    let factor = wheel_zoom_factor(delta);
                    shell.publish((self.on_event)(CanvasEvent::Zoom {
                        factor,
                        page,
                        x_pt,
                        y_pt,
                        cursor: Point::new(p.x * m.sf, p.y * m.sf),
                    }));
                    shell.capture_event();
                    return;
                }
                let stepped = wheel_is_stepped(delta);
                let (mut dx, mut dy) = match *delta {
                    mouse::ScrollDelta::Lines { x, y } => (-x * LINE_PX, -y * LINE_PX),
                    mouse::ScrollDelta::Pixels { x, y } => (-x, -y),
                };
                if state.shift && dx == 0.0 {
                    (dx, dy) = (dy, 0.0);
                }
                if moved_here(dx, dy, stepped) {
                    shell.request_redraw();
                } else {
                    shell.publish((self.on_event)(CanvasEvent::Wheel { dx, dy, stepped }));
                }
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::Pinch { delta }) if cursor.is_over(bounds) => {
                // A Wayland touchpad pinch. Each event carries the change in scale since the
                // previous update, so it zooms like Ctrl/Cmd + wheel does on other platforms.
                if let Some(p) = cursor.position_in(bounds) {
                    let m = self.metrics(bounds);
                    let (page, x_pt, y_pt) = self.page_point(bounds, p);
                    let factor = pinch_zoom_factor(*delta);
                    shell.publish((self.on_event)(CanvasEvent::Zoom {
                        factor,
                        page,
                        x_pt,
                        y_pt,
                        cursor: Point::new(p.x * m.sf, p.y * m.sf),
                    }));
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) => {
                let (Some(window), Some(inside)) = (cursor.position(), cursor.position_in(bounds))
                else {
                    return;
                };
                let (page, x_pt, y_pt) = self.page_point(bounds, inside);
                shell.publish((self.on_event)(CanvasEvent::ContextMenu {
                    page,
                    x_pt,
                    y_pt,
                    x: window.x,
                    y: window.y,
                }));
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(at) = cursor.position()
                    && press_is_in_inspector(bounds, at)
                {
                    shell.publish((self.on_event)(CanvasEvent::Blur));
                    return;
                }
                let Some(p) = cursor.position_in(bounds) else {
                    return;
                };
                let (v, h) = self.bars(bounds);
                let hit = [(Axis::Vertical, v), (Axis::Horizontal, h)]
                    .into_iter()
                    .find_map(|(axis, bar)| {
                        let bar = bar?;
                        contains(bar.thumb, p).then(|| {
                            let grab = match axis {
                                Axis::Vertical => p.y - bar.thumb.y,
                                Axis::Horizontal => p.x - bar.thumb.x,
                            };
                            (axis, grab)
                        })
                    });
                if let Some(drag) = hit {
                    state.drag = Some(drag);
                    shell.capture_event();
                } else {
                    // A click in the page strip moves the caret. A second and third click at
                    // the same spot select the word and the paragraph. Ask the OS to enable
                    // the input method so IME composition events arrive at the app.
                    let now = std::time::Instant::now();
                    let clicks = match state.last_press {
                        Some((then, last, n))
                            if now.duration_since(then) <= DOUBLE_CLICK_MAX
                                && last.distance(p) <= CLICK_SLOP =>
                        {
                            (n + 1).min(3)
                        }
                        _ => 1,
                    };
                    state.last_press = Some((now, p, clicks));
                    let (page, x_pt, y_pt) = self.page_point(bounds, p);
                    shell.publish((self.on_event)(CanvasEvent::Pointer {
                        page,
                        x_pt,
                        y_pt,
                        extend: state.shift,
                        clicks,
                        command: state.command,
                    }));
                    // A single click starts a text selection drag; a double/triple click
                    // selects a word/paragraph and is not dragged.
                    state.selecting = clicks == 1;
                    shell.request_input_method(&iced::advanced::InputMethod::<String>::Enabled {
                        cursor: Rectangle::new(p, Size::new(2.0, 18.0)),
                        purpose: iced::advanced::input_method::Purpose::Normal,
                        preedit: None,
                    });
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                let was_selecting = std::mem::replace(&mut state.selecting, false);
                let was_dragging = state.drag.take().is_some();
                if was_dragging {
                    // Ensure the final scrollbar drag position is synced back to `App`.
                    shell.publish((self.on_event)(CanvasEvent::Scrolled));
                }
                if was_dragging || was_selecting {
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let Some(pos) = cursor.position() else {
                    return;
                };
                let p = Point::new(pos.x - bounds.x, pos.y - bounds.y);
                if state.selecting {
                    // Extend the selection to the pointer. Dragging past the top or bottom
                    // edge also scrolls, so a selection can run beyond one screen.
                    let (page, x_pt, y_pt) = self.page_point(bounds, p);
                    shell.publish((self.on_event)(CanvasEvent::PointerDrag {
                        page,
                        x_pt,
                        y_pt,
                    }));
                    let over = if p.y < 0.0 {
                        p.y
                    } else if p.y > bounds.height {
                        p.y - bounds.height
                    } else {
                        0.0
                    };
                    if over != 0.0 {
                        let m = self.metrics(bounds);
                        let viewport = Size::new(bounds.width * m.sf, bounds.height * m.sf);
                        let (_, my) = m.max_scroll(viewport);
                        let (_, sy) = self.clamped_scroll(&m, viewport);
                        let dy =
                            over.signum() * (over.abs().min(DRAG_SCROLL_MAX) + DRAG_SCROLL_MIN);
                        shell.publish((self.on_event)(CanvasEvent::ScrollTo {
                            x: None,
                            y: Some((sy + dy * m.sf).clamp(0.0, my)),
                        }));
                    }
                    shell.capture_event();
                    return;
                }
                let Some((axis, grab)) = state.drag else {
                    return;
                };
                let (v, h) = self.bars(bounds);
                let bar = match axis {
                    Axis::Vertical => v,
                    Axis::Horizontal => h,
                };
                let Some(bar) = bar else { return };
                let (along, track_len, thumb_len) = match axis {
                    Axis::Vertical => (p.y - grab, bar.track.height, bar.thumb.height),
                    Axis::Horizontal => (p.x - grab, bar.track.width, bar.thumb.width),
                };
                let travel = (track_len - thumb_len).max(1.0);
                let target = (along / travel).clamp(0.0, 1.0) * bar.max;
                let m = self.metrics(bounds);
                let viewport = Size::new(bounds.width * m.sf, bounds.height * m.sf);
                let (sx, sy) = self.clamped_scroll(&m, viewport);
                let next = match axis {
                    Axis::Vertical => (sx, target),
                    Axis::Horizontal => (target, sy),
                };
                if let Some(due) = self.props.live.drag_to(next, std::time::Instant::now()) {
                    shell.request_redraw();
                    if due
                        || m.visible_pages(next.1, viewport.height)
                            != m.visible_pages(self.props.scroll.1, viewport.height)
                    {
                        shell.publish((self.on_event)(CanvasEvent::Scrolled));
                    }
                } else {
                    shell.publish((self.on_event)(match axis {
                        Axis::Vertical => CanvasEvent::ScrollTo {
                            x: None,
                            y: Some(target),
                        },
                        Axis::Horizontal => CanvasEvent::ScrollTo {
                            x: Some(target),
                            y: None,
                        },
                    }));
                }
                shell.capture_event();
            }
            _ => {}
        }
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &Renderer,
    ) -> mouse::Interaction {
        let bounds = layout.bounds();
        let Some(p) = cursor.position_in(bounds) else {
            return mouse::Interaction::None;
        };
        let (v, h) = self.bars(bounds);
        if [v, h].iter().flatten().any(|b| contains(b.thumb, p)) {
            mouse::Interaction::Idle
        } else if contains(Rectangle::new(Point::new(0.0, 0.0), bounds.size()), p) {
            mouse::Interaction::Text
        } else {
            mouse::Interaction::None
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let started = std::time::Instant::now();
        let state = tree.state.downcast_ref::<State>();
        let bounds = layout.bounds();
        let m = self.metrics(bounds);
        let sf = m.sf;
        let viewport = Size::new(bounds.width * sf, bounds.height * sf);
        let (sx, sy) = self.clamped_scroll(&m, viewport);

        let scrolling = state.last_drawn_scroll.get() != (sx, sy);
        state.last_drawn_scroll.set((sx, sy));
        perf::frame(scrolling);

        let strips_ready = self.props.source.frame_started();
        let mut blank = false;
        let mut stale = false;
        // At some display scales the canvas starts between two pixels. Strip edges are then rounded
        // either way, and a row of pixels between two of them can stay uncovered.
        let on_pixels = [bounds.x * sf, bounds.y * sf]
            .iter()
            .all(|edge| (edge - edge.round()).abs() < 0.01);
        renderer.with_layer(bounds, |renderer| {
            for page in m.visible_pages(sy, viewport.height) {
                let r = m.page_rect(page, viewport.width);
                // Physical content coordinates to logical window coordinates.
                let rect = Rectangle::new(
                    Point::new(bounds.x + (r.x - sx) / sf, bounds.y + (r.y - sy) / sf),
                    Size::new(r.width / sf, r.height / sf),
                );
                if !m.continuous {
                    draw_shadow(renderer, rect);
                }
                let bands = self.props.source.bands(page, m.scale);
                // Paper under the page (white, or the document's page colour). Quads paint below
                // images in a layer, so it only shows where no strip is drawn yet: a page with all
                // its strips goes without, which saves filling most of the window twice.
                if !bands.complete || !on_pixels {
                    renderer.fill_quad(
                        Quad {
                            bounds: rect,
                            ..Quad::default()
                        },
                        self.props
                            .paper
                            .map_or(Color::WHITE, |[r, g, b, _]| Color::from_rgb8(r, g, b)),
                    );
                }
                // Older strips first, current strips over them (images in one layer paint in
                // submission order), so a strip that is re-rendering after an edit keeps
                // showing its previous pixels instead of white. Strips outside the window and older
                // strips wholly behind current ones are left out so they are not uploaded to the
                // graphics card.
                let under = bands
                    .under
                    .iter()
                    .filter(|band| !band_covered(band.top, band.bottom, &bands.over));
                for band in under.chain(&bands.over) {
                    let target = band_rect(rect, band);
                    if target.intersects(&bounds) {
                        renderer.draw_image(
                            page_image(band.handle.clone(), band.smooth),
                            target,
                            bounds,
                        );
                    }
                }
                if !bands.complete {
                    if bands.under.is_empty() && bands.over.is_empty() {
                        blank = true;
                    } else {
                        stale = true;
                    }
                }
            }
        });

        // Iced records a layer's primitives in *type* order (quads, then images, then text),
        // so a quad added after an image still draws underneath it. The overlays therefore
        // need their own layer, opened after the page bitmaps: a quads-only layer cannot be
        // merged back into the layer that holds the images, so it is painted on top.
        renderer.with_layer(bounds, |renderer| {
            // Overlays (PLAN §4.4): selection, caret and IME composition are Iced primitives,
            // never baked into the page bitmap, so blinking/moving never re-rasterises.
            let palette = theme.extended_palette();
            // The accent at 28%. `primary.weak` is already mixed 40% towards the window
            // background, which made the highlight nearly invisible (it read as "selection
            // does not work" rather than "the highlight is faint").
            let selection_colour = palette.primary.base.color.scale_alpha(0.28);
            for s in &self.props.selection {
                if let Some(rect) = page_point_rect(
                    &m, viewport, bounds, sx, sy, s.page, s.x, s.y, s.width, s.height,
                ) && rect.intersects(&bounds)
                {
                    renderer.fill_quad(
                        Quad {
                            bounds: rect,
                            ..Quad::default()
                        },
                        selection_colour,
                    );
                }
            }

            // The current Find match: amber over the selection tint, so it reads as "found
            // here" rather than as an ordinary selection, on white pages in both themes.
            // Compare mode: added text tinted green, removed text marked by a red bar.
            for (rects, colour) in [
                (&self.props.compare_added, COMPARE_ADDED_COLOUR),
                (&self.props.compare_removed, COMPARE_REMOVED_COLOUR),
            ] {
                for s in rects {
                    if let Some(rect) = page_point_rect(
                        &m, viewport, bounds, sx, sy, s.page, s.x, s.y, s.width, s.height,
                    ) && rect.intersects(&bounds)
                    {
                        renderer.fill_quad(
                            Quad {
                                bounds: Rectangle::new(
                                    rect.position(),
                                    Size::new(rect.width.max(2.0), rect.height),
                                ),
                                ..Quad::default()
                            },
                            colour,
                        );
                    }
                }
            }

            for s in &self.props.find {
                if let Some(rect) = page_point_rect(
                    &m, viewport, bounds, sx, sy, s.page, s.x, s.y, s.width, s.height,
                ) && rect.intersects(&bounds)
                {
                    renderer.fill_quad(
                        Quad {
                            bounds: rect,
                            ..Quad::default()
                        },
                        FIND_MATCH_COLOUR,
                    );
                }
            }

            // Misspellings: a thin red underline at the bottom of each word's line boxes.
            for s in self.props.spell.iter() {
                if let Some(rect) = page_point_rect(
                    &m, viewport, bounds, sx, sy, s.page, s.x, s.y, s.width, s.height,
                ) && rect.intersects(&bounds)
                {
                    // Along the baseline side of the text: the bottom of a horizontal line, and
                    // the left of a column (the layout's bottom, turned a quarter turn).
                    let line = if self.props.vertical_text {
                        Rectangle::new(Point::new(rect.x, rect.y), Size::new(1.5, rect.height))
                    } else {
                        Rectangle::new(
                            Point::new(rect.x, rect.y + rect.height - 1.5),
                            Size::new(rect.width, 1.5),
                        )
                    };
                    renderer.fill_quad(
                        Quad {
                            bounds: line,
                            ..Quad::default()
                        },
                        SPELL_COLOUR,
                    );
                }
            }

            // Corrections: dots where a misspelling has its line.
            for s in self.props.corrections.iter() {
                if let Some(rect) = page_point_rect(
                    &m, viewport, bounds, sx, sy, s.page, s.x, s.y, s.width, s.height,
                ) && rect.intersects(&bounds)
                {
                    for dot in underline_dots(rect, sf, self.props.vertical_text) {
                        renderer.fill_quad(
                            Quad {
                                bounds: dot,
                                // Rounding a dot of two pixels only makes it faint.
                                border: iced::border::rounded(if dot.width * sf < 3.0 {
                                    0.0
                                } else {
                                    dot.width / 2.0
                                }),
                                ..Quad::default()
                            },
                            CORRECTION_COLOUR,
                        );
                    }
                }
            }

            // Music players: drawn over the picture that stands for each.
            for player in &self.props.players {
                if let Some(rect) = page_point_rect(
                    &m,
                    viewport,
                    bounds,
                    sx,
                    sy,
                    player.page,
                    player.x,
                    player.y,
                    player.width,
                    player.height,
                ) && rect.intersects(&bounds)
                {
                    draw_player(renderer, bounds, rect, player);
                }
            }

            if !state.caret_off
                && let Some(caret) = self.props.caret
                && let Some(rect) = page_point_rect(
                    &m,
                    viewport,
                    bounds,
                    sx,
                    sy,
                    caret.page,
                    caret.x,
                    caret.y,
                    // A zero-width rect never intersects the viewport (`Rectangle::intersects`
                    // needs a positive overlap), which used to hide the caret completely.
                    caret.width.max(0.75),
                    caret.height,
                )
                && rect.intersects(&bounds)
            {
                let colour = palette.primary.strong.color;
                for (bounds, alpha) in caret_quads(
                    rect,
                    m.sf,
                    self.props.caret_style,
                    self.props.composition_vertical,
                ) {
                    renderer.fill_quad(
                        Quad {
                            bounds,
                            snap: false,
                            ..Quad::default()
                        },
                        colour.scale_alpha(alpha),
                    );
                }
            }

            // Vertical text: the composition runs down the column from the caret, a character to
            // a cell, upright, with its underline down the left side like a misspelling's.
            if self.props.composition_vertical
                && let Some(pre) = &self.props.preedit
                && let Some(rect) = page_point_rect(
                    &m,
                    viewport,
                    bounds,
                    sx,
                    sy,
                    pre.page,
                    pre.x_pt,
                    pre.y_pt,
                    pre.height_pt,
                    // Not zero: `Rectangle::intersects` requires a positive overlap.
                    1.0,
                )
                && rect.intersects(&bounds)
            {
                let cell = rect.width.max(6.0);
                let colour = palette.primary.strong.color;
                let font = renderer.default_font();
                let paper = self
                    .props
                    .paper
                    .map_or(Color::WHITE, |[r, g, b, _]| Color::from_rgb8(r, g, b));
                let length = cell * pre.text.chars().count() as f32;
                renderer.fill_quad(
                    Quad {
                        bounds: Rectangle::new(rect.position(), Size::new(cell, length)),
                        ..Quad::default()
                    },
                    paper,
                );
                for (index, character) in pre.text.chars().enumerate() {
                    renderer.fill_text(
                        Text {
                            content: character.to_string(),
                            bounds: Size::new(cell, cell * 1.4),
                            size: Pixels(cell * 0.8),
                            line_height: text::LineHeight::Relative(1.0),
                            font,
                            align_x: text::Alignment::Left,
                            align_y: iced::alignment::Vertical::Top,
                            shaping: text::Shaping::Advanced,
                            wrapping: text::Wrapping::None,
                        },
                        // A full-width character is 0.8 of the cell wide: centre it.
                        Point::new(rect.x + cell * 0.1, rect.y + cell * index as f32),
                        colour,
                        bounds,
                    );
                }
                renderer.fill_quad(
                    Quad {
                        bounds: Rectangle::new(rect.position(), Size::new(1.5, length)),
                        ..Quad::default()
                    },
                    colour,
                );
            }
            if let Some(pre) = &self.props.preedit
                && !self.props.composition_vertical
                && let Some(rect) = page_point_rect(
                    &m,
                    viewport,
                    bounds,
                    sx,
                    sy,
                    pre.page,
                    pre.x_pt,
                    pre.y_pt,
                    // Not zero: `Rectangle::intersects` requires a positive overlap.
                    1.0,
                    pre.height_pt,
                )
                && rect.intersects(&bounds)
            {
                let size = (pre.height_pt * m.scale / m.sf).max(6.0);
                let colour = palette.primary.strong.color;
                let font = renderer.default_font();
                let shape = |content: &str| Text {
                    content: content.to_owned(),
                    bounds: Size::new(bounds.width, size * 1.4),
                    size: Pixels(size),
                    line_height: text::LineHeight::Relative(1.0),
                    font,
                    align_x: text::Alignment::Left,
                    align_y: iced::alignment::Vertical::Top,
                    shaping: text::Shaping::Advanced,
                    wrapping: text::Wrapping::None,
                };
                // How wide the composition is, so its background and underline cover all of
                // it (the text is not part of the page layout, which has no room for it).
                let measured = {
                    use text::Paragraph as _;
                    <Renderer as text::Renderer>::Paragraph::with_text(shape(&pre.text).as_ref())
                        .min_width()
                };
                let width = measured.max(2.0);
                // Typing in the middle of a line draws the composition over the text to its
                // right, so it gets the paper colour behind it to stay readable.
                let paper = self
                    .props
                    .paper
                    .map_or(Color::WHITE, |[r, g, b, _]| Color::from_rgb8(r, g, b));
                renderer.fill_quad(
                    Quad {
                        bounds: Rectangle::new(
                            rect.position(),
                            Size::new(width + 2.0, rect.height),
                        ),
                        ..Quad::default()
                    },
                    paper,
                );
                renderer.fill_text(shape(&pre.text), rect.position(), colour, bounds);
                renderer.fill_quad(
                    Quad {
                        bounds: Rectangle::new(
                            Point::new(rect.x, rect.y + rect.height),
                            Size::new(width, 1.0),
                        ),
                        ..Quad::default()
                    },
                    colour,
                );
            }

            // Scrollbars (overlay, so they never reflow the page strip).
            let (v, h) = self.bars(bounds);
            let hover = cursor.position_in(bounds);
            for (axis, bar) in [(Axis::Vertical, v), (Axis::Horizontal, h)] {
                let Some(bar) = bar else { continue };
                let active = state.drag.is_some_and(|(a, _)| a == axis)
                    || hover.is_some_and(|p| contains(bar.thumb, p));
                let alpha = if active { 0.65 } else { 0.35 };
                let thumb = Rectangle::new(
                    Point::new(bounds.x + bar.thumb.x + 2.0, bounds.y + bar.thumb.y + 2.0),
                    Size::new(bar.thumb.width - 4.0, bar.thumb.height - 4.0),
                );
                renderer.fill_quad(
                    Quad {
                        bounds: thumb,
                        border: Border {
                            radius: 3.0.into(),
                            ..Border::default()
                        },
                        ..Quad::default()
                    },
                    palette.background.strongest.color.scale_alpha(alpha),
                );
            }
        });
        self.props.source.frame_drawn(strips_ready);
        perf::draw_done(started.elapsed(), blank, stale);
        perf::event("draw", started.elapsed().as_secs_f64() * 1000.0, || {
            format!(
                "scroll y {sy:.0}{}{}",
                if blank { ", blank page" } else { "" },
                if stale { ", stale strips" } else { "" }
            )
        });
        if !blank && !stale {
            perf::screen_current();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docview::DocView;

    fn m(zoom: Zoom, sf: f32, vw: f32, pages: usize) -> Metrics {
        Metrics::new(&PageGeometry::a4(), zoom, sf, vw, 700.0, pages)
    }

    fn booklet(vw: f32, pages: usize) -> Metrics {
        Metrics::new_with_layout(
            &PageGeometry::a4(),
            Zoom::FitWidth,
            1.0,
            vw,
            700.0,
            pages,
            true,
            false,
            &[],
            &[],
        )
    }

    #[test]
    fn the_dots_under_a_word_are_whole_pixels_inside_its_line() {
        for sf in [1.0, 1.25, 1.5, 2.0] {
            for vertical in [false, true] {
                let line = Rectangle::new(Point::new(10.3, 20.7), Size::new(40.0, 40.0));
                let dots: Vec<_> = underline_dots(line, sf, vertical).collect();
                assert!((8..=12).contains(&dots.len()), "{} at {sf}", dots.len());
                for dot in &dots {
                    for edge in [dot.x, dot.y, dot.width, dot.height] {
                        assert!(
                            (edge * sf - (edge * sf).round()).abs() < 0.01,
                            "{dot:?} {sf}"
                        );
                    }
                    assert!(dot.x >= line.x - 1.0 && dot.x + dot.width <= line.x + 41.0);
                    assert!(dot.y >= line.y - 1.0 && dot.y + dot.height <= line.y + 41.0);
                }
            }
        }
        // A word too narrow for two still has one.
        let narrow = Rectangle::new(Point::ORIGIN, Size::new(1.0, 20.0));
        assert_eq!(underline_dots(narrow, 1.0, false).count(), 1);
    }

    #[test]
    fn metrics_are_reused_until_an_input_changes() {
        let geometry = PageGeometry::a4();
        let geometries: Arc<[PageGeometry]> = vec![geometry; 3].into();
        let used: Arc<[f32]> = Arc::default();
        let cache = MetricsCache::default();
        let first = cached_metrics(
            &cache,
            &geometry,
            Zoom::Percent(100),
            1.0,
            1000.0,
            700.0,
            3,
            false,
            false,
            &geometries,
            &used,
        );
        let again = cached_metrics(
            &cache,
            &geometry,
            Zoom::Percent(100),
            1.0,
            1000.0,
            700.0,
            3,
            false,
            false,
            &geometries,
            &used,
        );
        assert!(
            Arc::ptr_eq(&first, &again),
            "the second call is a cache hit"
        );
        let wider = cached_metrics(
            &cache,
            &geometry,
            Zoom::Percent(100),
            1.0,
            1001.0,
            700.0,
            3,
            false,
            false,
            &geometries,
            &used,
        );
        assert!(
            !Arc::ptr_eq(&first, &wider),
            "a different viewport rebuilds the metrics"
        );
    }

    #[test]
    fn booklet_puts_page_one_alone_then_pairs_left_and_right() {
        let m = booklet(1400.0, 5);
        let w = m.page_w;
        let gap = m.gap;
        // Page 0 is alone on row 0, in the right column.
        assert_eq!(m.page_top(0), m.pad);
        assert_eq!(m.page_top(1), m.page_top(2), "pages 2 and 3 share a row");
        let r0 = m.page_rect(0, 1400.0);
        let r1 = m.page_rect(1, 1400.0);
        let r2 = m.page_rect(2, 1400.0);
        assert!(r0.x > r1.x, "the lone first page sits on the right");
        assert!(
            (r2.x - r1.x - (w + gap)).abs() < 1.0,
            "pair is left to right"
        );
        // Hit testing maps a point to the page under it.
        assert_eq!(m.page_at(r1.x + 10.0, r1.y + 10.0, 1400.0), 1);
        assert_eq!(m.page_at(r2.x + 10.0, r2.y + 10.0, 1400.0), 2);
        assert_eq!(m.visible_pages(m.page_top(0), 700.0).start, 0);
    }

    #[test]
    fn wheel_with_command_maps_to_zoom() {
        let up = mouse::ScrollDelta::Lines { x: 0.0, y: 1.0 };
        let down = mouse::ScrollDelta::Lines { x: 0.0, y: -1.0 };
        assert!(wheel_zoom_factor(&up) > 1.0);
        assert!(wheel_zoom_factor(&down) < 1.0);
        // Pixel deltas are proportional and clamped per event.
        let pixels = |y| wheel_zoom_factor(&mouse::ScrollDelta::Pixels { x: 0.0, y });
        assert!(pixels(10.0) < 1.0, "pixels down zoom out");
        assert!((pixels(10.0) - (-10.0f32 * 0.002).exp()).abs() < 1e-6);
        assert!((pixels(10_000.0) - 0.8).abs() < 1e-6, "clamped");
    }

    #[test]
    fn a4_aspect_ratio_is_kept() {
        let m = m(Zoom::Percent(100), 1.0, 1000.0, 3);
        assert!((m.page_h / m.page_w - 841.89 / 595.276).abs() < 2e-3);
    }

    #[test]
    fn hidpi_scales_the_bitmap_not_the_layout() {
        let a = m(Zoom::Percent(100), 1.0, 1000.0, 3);
        let b = m(Zoom::Percent(100), 1.25, 1000.0, 3);
        // Scale is rounded to 0.01 (cache-key stability), worth up to ~0.005 x page width.
        assert!((b.page_w / b.sf - a.page_w).abs() <= 4.0);
        assert!((b.scale / a.scale - 1.25).abs() < 0.01);
    }

    fn props(view: &DocView, ime_enabled: bool) -> CanvasProps {
        CanvasProps {
            zoom: Zoom::Percent(100),
            geometry: view.geometry,
            page_count: view.page_total(),
            scale_factor: 1.0,
            scroll: (0.0, 0.0),
            live: Arc::default(),
            source: view.source.clone(),
            paper: None,
            caret: view.caret_rect(),
            caret_activity: None,
            caret_style: CaretStyle::default(),
            selection: Vec::new(),
            find: Vec::new(),
            spell: Arc::from([]),
            corrections: Arc::from([]),
            players: Vec::new(),
            compare_added: Vec::new(),
            compare_removed: Vec::new(),
            preedit: None,
            animate: false,
            booklet: false,
            continuous: false,
            geometries: Vec::new().into(),
            used_heights: Vec::new().into(),
            ime_enabled,
            vertical_text: false,
            composition_vertical: false,
            metrics_cache: Arc::new(MetricsCache::default()),
        }
    }

    #[test]
    fn the_caret_blinks_on_redraws_then_stays_solid() {
        use window::RedrawRequest::{At, Wait};
        let (view, _rx) = DocView::open(libertum_layout::spike::generate_model_document(1, 1));
        let start = std::time::Instant::now();
        let mut canvas = DocCanvas {
            props: CanvasProps {
                caret_activity: Some(start),
                ..props(&view, true)
            },
            on_event: Box::new(|e: CanvasEvent| e),
        };
        let bounds = Rectangle::new(Point::new(0.0, 52.0), Size::new(900.0, 700.0));
        let node = layout::Node::new(bounds.size()).move_to(bounds.position());
        let mut tree = Tree::empty();
        tree.state = tree::State::new(State::default());
        // Whether the caret shows after `event`, and when the next redraw is asked for.
        let mut after = |canvas: &mut DocCanvas<'_, CanvasEvent>, event: Event| {
            let mut messages = Vec::new();
            let mut shell = Shell::new(&mut messages);
            Widget::<CanvasEvent, Theme, ()>::update(
                canvas,
                &mut tree,
                &event,
                Layout::new(&node),
                mouse::Cursor::Unavailable,
                &(),
                &mut iced::advanced::clipboard::Null,
                &mut shell,
                &bounds,
            );
            let asked = shell.redraw_request();
            (!tree.state.downcast_ref::<State>().caret_off, asked)
        };
        let at = |half: u32| start + BLINK_INTERVAL * half;
        let redraw = |now| Event::Window(window::Event::RedrawRequested(now));

        assert_eq!(after(&mut canvas, redraw(start)), (true, At(at(1))));
        // A frame for something else in between keeps the time of the change.
        let between = start + BLINK_INTERVAL / 2;
        assert_eq!(after(&mut canvas, redraw(between)), (true, At(at(1))));
        assert_eq!(after(&mut canvas, redraw(at(1))), (false, At(at(2))));
        assert_eq!(after(&mut canvas, redraw(at(2))), (true, At(at(3))));
        // Between frames nothing is asked for: it would replace the wait of a held frame.
        let key = Event::Keyboard(keyboard::Event::ModifiersChanged(
            keyboard::Modifiers::default(),
        ));
        assert_eq!(after(&mut canvas, key), (true, Wait));
        // After the timeout the caret is solid and no more frames are asked for.
        assert_eq!(after(&mut canvas, redraw(at(9))), (false, At(at(10))));
        assert_eq!(after(&mut canvas, redraw(at(10))), (true, Wait));

        // Losing the keyboard in the off half brings the caret back.
        assert!(!after(&mut canvas, redraw(at(1))).0);
        canvas.props.caret_activity = None;
        assert_eq!(after(&mut canvas, redraw(at(1))), (true, Wait));
        // Scrolled out of view, the caret needs no frames.
        canvas.props.caret_activity = Some(start);
        canvas.props.scroll = (0.0, 10_000.0);
        assert_eq!(after(&mut canvas, redraw(start)).1, Wait);
    }

    #[test]
    fn ime_is_requested_on_every_redraw_while_the_document_is_focused() {
        let (view, _rx) = DocView::open(libertum_layout::spike::generate_model_document(1, 1));
        let bounds = Rectangle::new(Point::new(0.0, 52.0), Size::new(900.0, 700.0));
        let redraw = Event::Window(window::Event::RedrawRequested(std::time::Instant::now()));
        let focused = DocCanvas {
            props: props(&view, true),
            on_event: Box::new(|e: CanvasEvent| e),
        };
        let Some(iced::advanced::InputMethod::Enabled { cursor, .. }) =
            focused.ime_request(&redraw, bounds)
        else {
            panic!("a focused document must keep the IME enabled on every redraw");
        };
        // The candidate window sits at the caret, inside the canvas.
        assert!(bounds.contains(cursor.position()));
        assert!(cursor.height > 4.0);
        // Not on other events, and not when the inspector has the keyboard.
        let other = Event::Keyboard(keyboard::Event::ModifiersChanged(
            keyboard::Modifiers::default(),
        ));
        assert!(focused.ime_request(&other, bounds).is_none());
        let blurred = DocCanvas {
            props: props(&view, false),
            on_event: Box::new(|e: CanvasEvent| e),
        };
        assert!(blurred.ime_request(&redraw, bounds).is_none());
    }

    #[test]
    fn only_presses_in_the_inspector_column_blur_the_document() {
        let canvas = Rectangle::new(Point::new(0.0, 52.0), Size::new(900.0, 700.0));
        assert!(press_is_in_inspector(canvas, Point::new(950.0, 300.0)));
        assert!(
            !press_is_in_inspector(canvas, Point::new(400.0, 300.0)),
            "the canvas"
        );
        assert!(
            !press_is_in_inspector(canvas, Point::new(950.0, 20.0)),
            "the toolbar"
        );
    }

    #[test]
    fn fit_width_fills_viewport() {
        let m = m(Zoom::FitWidth, 1.0, 1000.0, 3);
        assert!((m.page_w + 2.0 * m.pad - 1000.0).abs() < 8.0);
    }

    #[test]
    fn visible_range_covers_the_viewport() {
        let m = m(Zoom::Percent(100), 1.0, 1000.0, 100);
        assert_eq!(m.visible_pages(0.0, 600.0), 0..1);
        let range = m.visible_pages(m.page_top(10) - 10.0, 600.0);
        assert!(range.contains(&9) && range.contains(&10));
        let last = m.visible_pages(m.content_height(), 600.0);
        assert_eq!(last.end, 100);
    }

    #[test]
    fn anchor_round_trips_across_zoom() {
        let a = m(Zoom::Percent(100), 1.0, 1000.0, 100);
        let b = m(Zoom::Percent(200), 1.0, 1000.0, 100);
        let scroll = a.page_top(20) + 300.0;
        let anchor = a.anchor_of(scroll, 700.0);
        let back = a.scroll_for_anchor(anchor, 700.0);
        assert!((back - scroll).abs() < 0.01);
        // The same page stays at the viewport middle after zooming.
        let z = b.scroll_for_anchor(anchor, 700.0);
        assert_eq!(
            b.current_page(z, 700.0, 1000.0),
            a.current_page(scroll, 700.0, 1000.0)
        );
    }

    #[test]
    fn current_page_is_clamped() {
        let m = m(Zoom::Percent(100), 1.0, 1000.0, 5);
        assert_eq!(m.current_page(0.0, 600.0, 1000.0), 0);
        assert_eq!(m.current_page(1.0e9, 600.0, 1000.0), 4);
    }

    #[test]
    fn looking_up_a_page_deep_in_a_long_document_is_cheap_and_exact() {
        const PAGES: usize = 5_000;
        let m = m(Zoom::Percent(100), 1.0, 1000.0, PAGES);
        let page = PAGES - 10;
        // The running total gives the same top the old sum-over-every-page did.
        let expected = m.pad + page as f32 * (m.page_h + m.gap);
        assert!((m.page_top(page) - expected).abs() < 0.01);
        assert!(
            (m.page_top(PAGES) - (m.pad + PAGES as f32 * m.page_h + PAGES as f32 * m.gap)).abs()
                < 0.01
        );
        // Hit testing and the visible range both agree at that depth.
        assert_eq!(m.visible_pages(m.page_top(page), 700.0).start, page);
        assert_eq!(m.page_at(500.0, m.page_top(page) + 1.0, 1000.0), page);
        assert_eq!(m.page_at(500.0, m.page_top(page) - 1.0, 1000.0), page - 1);
        let height = m.content_height();
        assert!((height - (m.page_top(PAGES - 1) + m.page_h + m.pad)).abs() < 0.01);

        // Regression guard for the old O(page²) linear scan: 2,000 lookups anywhere in a
        // 5,000-page document must finish far inside this limit (it used to take seconds).
        let started = std::time::Instant::now();
        let mut found = 0usize;
        for step in 0..2_000 {
            let y = (step as f32 * 1_234.5) % height;
            found += m.visible_pages(y, 700.0).start;
            found += m.page_at(500.0, y, 1000.0);
        }
        assert!(found > 0, "every lookup found a page");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "2,000 deep page lookups took {:?}",
            started.elapsed()
        );
    }
}

#[cfg(test)]
mod variable_page_tests {
    use super::*;

    /// A pageless column is one endless column: a page is followed by the next at the point
    /// where its text ended, not at the paper edge, so a paragraph or table that continues
    /// across the page boundary leaves no blank stretch.
    #[test]
    fn a_continuous_column_stacks_pages_by_the_text_they_use() {
        let geometry = PageGeometry::a4();
        let m0 = Metrics::new_with_layout(
            &geometry,
            Zoom::Percent(100),
            1.0,
            1000.0,
            700.0,
            3,
            false,
            true,
            &[geometry; 3],
            &[300.0, 500.0, 120.0],
        );
        let scale = m0.scale;
        let full = (geometry.height_pt * scale).ceil();
        let expect = [
            (300.0 * scale).ceil(),
            (500.0 * scale).ceil(),
            (120.0 * scale).ceil(),
        ];
        let m = Metrics::new_with_layout(
            &geometry,
            Zoom::Percent(100),
            1.0,
            1000.0,
            700.0,
            3,
            false,
            true,
            &[geometry; 3],
            &[300.0, 500.0, 120.0],
        );
        assert!(
            (m.used[0] - expect[0]).abs() < 1.0,
            "used 0 = {}",
            m.used[0]
        );
        assert!(
            (m.used[1] - expect[1]).abs() < 1.0,
            "used 1 = {}",
            m.used[1]
        );
        assert!(
            (m.page_top(1) - (m.page_top(0) + m.used[0])).abs() < 0.01,
            "page 1 follows page 0's text, not its paper"
        );
        assert!(
            (m.page_top(2) - (m.page_top(0) + m.used[0] + m.used[1])).abs() < 0.01,
            "page 2 follows page 1's text"
        );
        // The scroll extent is the text's, not three whole sheets of paper.
        assert!(
            (m.content_height() - (2.0 * m.pad + expect.iter().sum::<f32>())).abs() < 2.0,
            "content height {}",
            m.content_height()
        );
        // Without a pageless view the same figures leave whole pages: a page has its full
        // height even when little is on it.
        let paged = Metrics::new_with_layout(
            &geometry,
            Zoom::Percent(100),
            1.0,
            1000.0,
            700.0,
            3,
            false,
            false,
            &[geometry; 3],
            &[300.0, 500.0, 120.0],
        );
        assert!(paged.used.is_empty(), "paged view keeps no used heights");
        assert!(
            (paged.page_top(1) - paged.page_top(0) - paged.gap - full).abs() < 1.01,
            "paged uses whole pages"
        );
        let _ = m0;
    }

    #[test]
    fn pages_can_have_different_sizes_in_one_column() {
        let portrait = PageGeometry::a4();
        let mut landscape = portrait;
        landscape.width_pt = portrait.height_pt;
        landscape.height_pt = portrait.width_pt;
        let m = Metrics::new_with_layout(
            &portrait,
            Zoom::Percent(100),
            1.0,
            1000.0,
            700.0,
            2,
            false,
            false,
            &[portrait, landscape],
            &[],
        );
        assert!(m.page_rect(1, 1000.0).width > m.page_rect(0, 1000.0).width);
        assert!((m.page_top(1) - (m.page_rect(0, 1000.0).height + m.gap + m.pad)).abs() < 0.01);
        assert_eq!(m.visible_pages(0.0, 2000.0), 0..2);
    }
}

#[cfg(test)]
mod wheel_tests {
    use super::*;

    #[test]
    fn whole_lines_are_wheel_notches_and_fine_deltas_are_a_trackpad() {
        let lines = |x, y| mouse::ScrollDelta::Lines { x, y };
        assert!(wheel_is_stepped(&lines(0.0, 1.0)));
        assert!(wheel_is_stepped(&lines(0.0, -3.0)));
        assert!(wheel_is_stepped(&lines(1.0, 0.0)));
        assert!(
            !wheel_is_stepped(&lines(0.0, 0.25)),
            "a precision trackpad on Windows"
        );
        assert!(!wheel_is_stepped(&lines(0.0, -1.5)));
        assert!(!wheel_is_stepped(&lines(0.0, 0.0)));
        assert!(!wheel_is_stepped(&mouse::ScrollDelta::Pixels {
            x: 0.0,
            y: 40.0
        }));
    }

    #[test]
    fn zero_wheel_events_are_not_movement() {
        assert!(wheel_is_empty(&mouse::ScrollDelta::Lines {
            x: 0.0,
            y: 0.0
        }));
        assert!(wheel_is_empty(&mouse::ScrollDelta::Pixels {
            x: 0.0,
            y: 0.0
        }));
        assert!(!wheel_is_empty(&mouse::ScrollDelta::Pixels {
            x: 0.0,
            y: 0.5
        }));
    }

    #[test]
    fn pinch_up_zooms_in_and_down_zooms_out() {
        assert!(pinch_zoom_factor(0.05) > 1.0);
        assert!(pinch_zoom_factor(-0.05) < 1.0);
        assert_eq!(pinch_zoom_factor(0.0), 1.0);
        // One update cannot jump the zoom; the same limits apply as for pixel wheel deltas.
        assert_eq!(pinch_zoom_factor(10.0), 1.25);
        assert_eq!(pinch_zoom_factor(-10.0), 0.8);
    }

    #[test]
    fn band_covered_detects_full_and_partial_over_coverage() {
        let band = |top, bottom| BandImage {
            handle: image::Handle::from_rgba(1, 1, vec![0, 0, 0, 255]),
            top,
            bottom,
            smooth: false,
        };
        let full = [band(0.0, 0.5), band(0.5, 1.0)];
        assert!(band_covered(0.0, 0.5, &full));
        assert!(band_covered(0.25, 0.75, &full));
        assert!(band_covered(0.0, 1.0, &full));

        let gap = [band(0.0, 0.3), band(0.6, 1.0)];
        assert!(band_covered(0.0, 0.3, &gap));
        assert!(!band_covered(0.2, 0.7, &gap));
        assert!(!band_covered(0.0, 1.0, &[]));
    }

    /// The area a set of caret quads covers (opacity times area), in physical pixels.
    fn covered(quads: &[(Rectangle, f32)], sf: f32) -> f32 {
        quads
            .iter()
            .map(|(r, alpha)| r.width * sf * r.height * sf * alpha)
            .sum()
    }

    #[test]
    fn a_leaning_caret_has_one_row_per_physical_pixel_and_keeps_its_weight() {
        let rect = Rectangle::new(Point::new(100.0, 50.0), Size::new(1.0, 20.0));
        for sf in [1.0_f32, 1.5, 2.0] {
            let style = CaretStyle {
                bold: false,
                slant_deg: 14.0,
            };
            let quads = caret_quads(rect, sf, style, false);
            let rows = (20.0 * sf).round();
            // Each row's coverage adds up to the bar's width however its edges fall.
            let expected = CARET_THICKNESS * sf * rows;
            assert!(
                (covered(&quads, sf) - expected).abs() < 0.01 * expected,
                "sf {sf}: {} against {expected}",
                covered(&quads, sf)
            );
            // The top of the bar leans right of its foot.
            let top = quads.first().expect("rows").0.x;
            let foot = quads.last().expect("rows").0.x;
            assert!(top > foot, "sf {sf}");
            // Rows are one physical pixel tall.
            assert!((quads[0].0.height * sf - 1.0).abs() < 1e-4);
        }
    }

    #[test]
    fn bold_widens_the_bar_and_both_widens_the_lean() {
        let rect = Rectangle::new(Point::new(10.0, 10.0), Size::new(1.0, 16.0));
        let plain = caret_quads(rect, 1.0, CaretStyle::default(), false);
        assert_eq!(plain.len(), 1);
        assert_eq!(plain[0].0.width, CARET_THICKNESS);
        let bold = CaretStyle {
            bold: true,
            slant_deg: 0.0,
        };
        assert_eq!(
            caret_quads(rect, 1.0, bold, false)[0].0.width,
            CARET_THICKNESS_BOLD
        );
        let both = CaretStyle {
            bold: true,
            slant_deg: 14.0,
        };
        let quads = caret_quads(rect, 1.0, both, false);
        assert!(
            (covered(&quads, 1.0) - CARET_THICKNESS_BOLD * 16.0).abs() < 0.2,
            "{}",
            covered(&quads, 1.0)
        );
    }

    #[test]
    fn in_vertical_text_the_caret_is_a_horizontal_bar_whatever_the_style() {
        // As the layout reports it there: wide across the column, thin along it.
        let rect = Rectangle::new(Point::new(40.0, 30.0), Size::new(18.0, 1.0));
        let style = CaretStyle {
            bold: true,
            slant_deg: 14.0,
        };
        let quads = caret_quads(rect, 2.0, style, true);
        assert_eq!(quads.len(), 1, "never slanted");
        assert_eq!(quads[0].0.width, 18.0);
        assert_eq!(quads[0].0.height, CARET_THICKNESS_BOLD);
    }
}
