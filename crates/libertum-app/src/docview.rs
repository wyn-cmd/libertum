//! The document behind the canvas: layout state, background pagination, the page render
//! worker and the bitmap handle cache.
//!
//! Threading model (Phase 0):
//! - the UI thread never locks the layout state. It reads page hashes from [`PageMap`] and
//!   page bitmaps from the handle cache, both behind short-lived mutexes,
//! - a *paginator* thread paginates the rest of the document in small chunks, taking the
//!   layout write lock per chunk and publishing page hashes to the [`PageMap`],
//! - a *render worker* thread rasterises the pages the UI asked for (closest to the viewport
//!   first). A page bitmap is cut into horizontal **strips** (bands) of under 2 MiB each and
//!   every strip is cached under a hash of what it shows (see [`BandKey`]): after an edit only
//!   the strips whose lines changed or moved are rasterised again, and the rest are reused.
//!   The UI is told with [`DocEvent::PageReady`] and draws the cached handles, so a handle is
//!   created once per strip content and never per frame.
//! - strips stay **under iced_wgpu's 2 MiB synchronous-upload limit**. Larger images are
//!   uploaded on a background thread and draw *nothing* until the upload lands, which flashed
//!   the canvas background after every edit and delayed each keystroke by a frame or more,
//!   a small image is uploaded in the frame that first draws it. While a changed strip is
//!   rendering, the page's previous strips stay visible underneath, so nothing flashes.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, RwLock};
use std::time::{Duration, Instant};

use iced::advanced::image::Handle;
use iced::futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use libertum_editor::{DocPosition, Editor, EditorError};
use libertum_layout::spike::{CHARS_PER_PAGE, NoteSnapshot, generate_model_document};
use libertum_layout::{
    CaretRect, LayoutOptions, LayoutState, PageGeometry, ParagraphSnapshot, SelectionRect,
    table_snapshots,
};
use libertum_model::{BlockId, ChangeSet, Document, NoteKind};
use libertum_render::{PageRenderer, page_pixel_size};

use crate::perf;
use crate::power;

/// Pages the paginator thread adds per write-lock hold (about 12 ms of work on the dev box):
/// the longest another thread waits for the layout, under one frame.
const PAGINATE_CHUNK: usize = 4;
/// Larger chunk once a large document's opening pages are ready and scrolling is quiet.
const LARGE_DOC_PAGINATE_CHUNK: usize = 8;
/// How often the paginator tells the UI that more pages exist. A message per 4-page chunk
/// made the UI rebuild its page geometry thousands of times while a very long document
/// paginated. 10 updates a second keep the scroll extent current without the quadratic work.
const PAGINATION_NOTIFY: Duration = Duration::from_millis(100);
/// Pages paginated synchronously on open and after a page-setup change, so the first
/// screenful can be drawn before the background pass catches up.
const FIRST_SCREEN_PAGES: usize = 4;
/// A change to more paragraphs than this is not repaginated on the UI thread: the new
/// snapshots go in at once and the background pass rebuilds the pages (about 20 pages' worth).
const BULK_PARAGRAPHS: usize = 200;
/// The same for paragraphs added to or removed from a document with tables.
const BULK_ABOVE_TABLES: usize = 2;
/// Pending render requests from the previous frame are kept when they are this many pages
/// from the new visible range, so fast scrolling has a backlog the worker can chew through.
const PENDING_MARGIN: usize = 8;
/// Cap on the merged render queue (bounds how far ahead the worker can run).
const PENDING_MAX: usize = 32;
/// Pages on either side of the viewport whose strip plans are kept. A plan is small, and
/// keeping a margin means scrolling back finds its strips in the handle cache (the plan's
/// keys still match). Plans further away are forgotten so the map cannot grow with every
/// page ever visited. Looking up a page with no current plan has to scan the map.
const PLAN_MARGIN: usize = 128;
/// Pages either side of the ones the view asks for whose strips stay cached once it moves
/// on, so scrolling back a screenful or two is instant. Strips further away are released the
/// moment the visible pages change: they are re-rendered if the reader returns, which a
/// 200 MB cache of long-passed pages never made cheaper.
const KEEP_PAGES: usize = 15;
/// [`KEEP_PAGES`] in the lightweight (focus) view: a page that scrolls back in is drawn again in
/// a millisecond or two, so far fewer need to stay in memory.
const LITE_KEEP_PAGES: usize = 6;
/// The previous plan at the same scale (the page as it was before an edit) stands in for the
/// current one when at least this much of the page is cached. Below it, any other plan that
/// covers more is used instead.
const SAME_SCALE_COVERAGE: f32 = 0.5;
/// Pages at each end of the document kept rendered sharp, so dragging the scroll bar to the
/// top or bottom lands on finished pages.
const PIN_ENDS: usize = 2;
/// The chapter and table-of-contents pages kept as reduced pictures, nearest to the reader
/// first: a jump from the Headers pane or a contents entry lands on a page already there
/// while the sharp one renders. About 3 MB each at 2/3 scale on a 1,115 px wide page (6.7 MB
/// sharp). Fewer are kept when the cache has no room for this many.
pub const PIN_CHAPTERS: usize = 30;
/// Smaller background pin budget for large documents (>= 100 pages) on battery so distant
/// chapters are not pre-rasterised while writing.
pub const LARGE_DOC_PIN_CHAPTERS: usize = 8;
/// The scale of a pinned chapter page against the sharp one (four ninths of the pixels).
const PIN_FACTOR: f32 = 2.0 / 3.0;
/// Cache space left out of the plan in [`PageSource::request_tiered`]: the blank strips every
/// page shares, and rounding.
const SPARE_BYTES: usize = 2 * SYNC_UPLOAD_BYTES as usize;
/// Cap on cached strip bitmaps (bytes of RGBA). A 600 MB working-set ceiling
/// (2026-11-09). This leaves room for the layout caches and iced's GPU atlas.
const HANDLE_CACHE_BYTES: usize = 200 * 1024 * 1024;
/// The strip cache's cap in the lightweight (focus) view, for lower-end machines. Strips are
/// cheap to draw again, and focus mode has no thumbnails or chapter list to feed.
const LITE_HANDLE_CACHE_BYTES: usize = 48 * 1024 * 1024;
/// iced_wgpu uploads an image synchronously (in the frame that draws it) only when it is
/// smaller than this (`MAX_SYNC_SIZE` in `iced_wgpu::image::cache`, 0.14).
const SYNC_UPLOAD_BYTES: u32 = 2 * 1024 * 1024;
/// Upper bound on strip height, device pixels. Kept at 256 (still well under `SYNC_UPLOAD_BYTES`
/// so uploads stay synchronous) to cut per-page texture count, atlas churn, and per-frame
/// `draw_image` calls by 4x during scrolling while keeping dirty-strip re-renders small.
const MAX_BAND_ROWS: u32 = 256;
/// `BandKey::page` of strips with nothing on them: identical on every page, so shared.
const BLANK_BAND_PAGE: usize = usize::MAX;

// Vertical text is laid out on the page turned a quarter turn (`PageGeometry::transposed`), so
// every point and rectangle the layout deals in is on that turned page. The canvas and the app
// only know the sheet. These turn between the two: the layout point (x, y) is at
// (sheet width - y, x) on the sheet. Horizontal documents pass through unchanged.

/// The layout point for a point of the sheet.
fn sheet_to_layout(layout: &LayoutState, page: usize, x: f32, y: f32) -> (f32, f32) {
    if layout.is_vertical() {
        (y, layout.physical_page_geometry(page).width_pt - x)
    } else {
        (x, y)
    }
}

/// A layout rectangle (x, y, width, height) as it lies on the sheet.
fn rect_on_sheet(
    layout: &LayoutState,
    page: usize,
    (x, y, w, h): (f32, f32, f32, f32),
) -> (f32, f32, f32, f32) {
    if layout.is_vertical() {
        (
            layout.physical_page_geometry(page).width_pt - y - h,
            x,
            h,
            w,
        )
    } else {
        (x, y, w, h)
    }
}

fn selection_on_sheet(layout: &LayoutState, r: SelectionRect) -> SelectionRect {
    let (x, y, width, height) = rect_on_sheet(layout, r.page, (r.x, r.y, r.width, r.height));
    SelectionRect {
        page: r.page,
        x,
        y,
        width,
        height,
    }
}

fn caret_on_sheet(layout: &LayoutState, c: CaretRect) -> CaretRect {
    let (x, y, width, height) = rect_on_sheet(layout, c.page, (c.x, c.y, c.width, c.height));
    CaretRect {
        page: c.page,
        x,
        y,
        width,
        height,
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A page-count guess for the scroll extent before pagination completes. [`CHARS_PER_PAGE`]
/// is calibrated for A4 with 1-inch margins, so the guess scales with the content area.
fn estimated_pages_for(chars: usize, geometry: &PageGeometry) -> usize {
    let a4 = PageGeometry::a4();
    let reference_area = a4.content_width() * a4.content_height();
    let area = geometry.content_width() * geometry.content_height();
    let ratio = (reference_area / area).clamp(0.25, 4.0);
    ((chars as f32 * ratio / CHARS_PER_PAGE as f32).ceil() as usize).max(1)
}

/// The column a pageless view uses for `document`: its own paper width (A4 for an A4
/// document) and side margins, with no top or bottom margin, so consecutive pages meet
/// without a visible seam.
pub fn pageless_geometry(document: &Document) -> PageGeometry {
    let mut geometry = PageGeometry::from_setup(&document.page_setup());
    geometry.margins.top = 0.0;
    geometry.margins.bottom = 0.0;
    // Very wide side margins must still leave a usable column.
    let side = (geometry.width_pt - 72.0).max(0.0) / 2.0;
    geometry.margins.left = geometry.margins.left.min(side);
    geometry.margins.right = geometry.margins.right.min(side);
    geometry
}

/// How long after the visible pages last changed the background paginator holds back (when it
/// is already well ahead of the reader), so a scroll or fling gets the CPU for rastering.
const PACE_QUIET: Duration = Duration::from_millis(400);
/// How many pages beyond the furthest one the view has asked for the paginator keeps ready
/// before it will hold back for a scroll. Asking for a page beyond this runs it flat out.
const PACE_LOOKAHEAD: usize = 60;

/// Two changes of the visible pages this close together (milliseconds) are a fast scroll.
/// A page-key jump, typing onto the next page or a slow read crosses a page edge once in a
/// while, never twice this fast.
const FAST_GAP_MS: u64 = 500;
/// Changes of the visible pages in a row, each within [`FAST_GAP_MS`] of the last, that make
/// a scroll fast.
const FAST_STREAK: usize = 2;
/// How long after the last change the scroll still counts as fast. Sharp renders wait this
/// long, so a fling ends on sharp pages a moment after it stops.
const FAST_HOLD: Duration = Duration::from_millis(350);
/// Pages beyond the ring the view asks for that get a preview too, in the direction of travel,
/// while a scroll is fast. A preview costs a fraction of a sharp page.
const PREVIEW_AHEAD: usize = 4;
/// Previews are drawn at this fraction of the sharp scale (a ninth of the pixels) unless
/// `LIBERTUM_PREVIEW` says otherwise.
const PREVIEW_FACTOR: f32 = 1.0 / 3.0;

static PREVIEWS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Tests that switch previews on or off hold this, as the switch is shared by every test.
#[cfg(test)]
pub static PREVIEWS_TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
pub fn lock_previews_for_test() -> MutexGuard<'static, ()> {
    lock(&PREVIEWS_TEST_LOCK)
}

/// Whether pages are previewed while scrolling (the Settings choice, off by default). See
/// [`preview_factor`].
pub fn set_previews(on: bool) {
    PREVIEWS.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// What `LIBERTUM_PREVIEW` forces, for comparison runs: `<n>` previews at 1/n whatever the
/// setting says (`2` half, `3` a third), `off` or `0` turns them off.
fn preview_override() -> Option<f32> {
    use std::sync::OnceLock;
    static F: OnceLock<Option<f32>> = OnceLock::new();
    *F.get_or_init(|| {
        let v = std::env::var("LIBERTUM_PREVIEW").ok()?;
        match v.trim() {
            "off" | "0" => Some(0.0),
            n => n
                .parse::<u32>()
                .ok()
                .filter(|n| *n >= 2)
                .map(|n| 1.0 / n as f32),
        }
    })
}

/// The fraction of the sharp scale a page's preview is rendered at: the stand-in the canvas
/// draws (smoothed) for a page whose sharp strips are not ready, so a fling never shows blank
/// paper. Zero means off, and then nothing waits for previews: a fast scroll renders sharp
/// pages as before.
pub fn preview_factor() -> f32 {
    preview_override().unwrap_or_else(|| {
        if PREVIEWS.load(std::sync::atomic::Ordering::Relaxed) {
            PREVIEW_FACTOR
        } else {
            0.0
        }
    })
}

/// The scale previews are rendered at when sharp pages are at `scale`. `None` with previews off.
fn preview_scale(scale: f32) -> Option<f32> {
    let f = preview_factor();
    (f > 0.0 && f < 1.0 && scale.is_finite() && scale > 0.0).then_some(scale * f)
}

/// What the background paginator needs to know about the reader, shared with the view. See
/// [`PACE_QUIET`].
#[derive(Default)]
pub struct Pace {
    /// One past the highest page the view asked for last.
    demand: AtomicUsize,
    /// When the visible pages last changed, in milliseconds on [`pace_clock`] (0: never).
    moved: AtomicU64,
    /// How many changes in a row came within [`FAST_GAP_MS`] of the one before.
    streak: AtomicUsize,
}

/// Milliseconds since the first call, plus one so that 0 can mean "never".
fn pace_clock() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

impl Pace {
    fn want(&self, end: usize) {
        self.demand.store(end, Ordering::Relaxed);
    }

    fn moved(&self) {
        let now = pace_clock();
        let before = self.moved.swap(now, Ordering::Relaxed);
        let streak = if before != 0 && now.saturating_sub(before) < FAST_GAP_MS {
            self.streak.load(Ordering::Relaxed) + 1
        } else {
            1
        };
        self.streak.store(streak, Ordering::Relaxed);
    }

    /// How much longer a fast scroll still counts as one (zero when it is not fast).
    fn fast_for(&self) -> Duration {
        let moved = self.moved.load(Ordering::Relaxed);
        if moved == 0 || self.streak.load(Ordering::Relaxed) < FAST_STREAK {
            return Duration::ZERO;
        }
        FAST_HOLD.saturating_sub(Duration::from_millis(pace_clock().saturating_sub(moved)))
    }

    /// True while the view is being flung through the document.
    fn fast(&self) -> bool {
        !self.fast_for().is_zero()
    }

    /// How long the paginator, holding `have` pages, should wait: the reader is moving and
    /// nothing they asked for is anywhere near the end of what is paginated. Sleeping for the
    /// remaining quiet period avoids waking up on a fixed poll interval when nothing has changed.
    fn wait_for(&self, have: usize) -> Option<Duration> {
        let moved = self.moved.load(Ordering::Relaxed);
        if moved == 0 {
            return None;
        }
        let elapsed = pace_clock().saturating_sub(moved);
        let quiet_ms = PACE_QUIET.as_millis() as u64;
        if elapsed >= quiet_ms {
            return None;
        }
        if have
            < self
                .demand
                .load(Ordering::Relaxed)
                .saturating_add(PACE_LOOKAHEAD)
        {
            return None;
        }
        Some(Duration::from_millis((quiet_ms - elapsed).max(1)))
    }

    #[cfg(test)]
    fn should_wait(&self, have: usize) -> bool {
        self.wait_for(have).is_some()
    }

    fn recent(&self, ms: u64) -> bool {
        let moved = self.moved.load(Ordering::Relaxed);
        moved != 0 && pace_clock().saturating_sub(moved) < ms
    }
}

/// Pages at or above which large-document power and worker scaling activates.
pub const LARGE_DOC_PAGES: usize = 100;

fn env_layout_threads() -> Option<usize> {
    std::env::var("LIBERTUM_LAYOUT_THREADS")
        .ok()
        .and_then(|v| v.trim().parse().ok())
}

fn layout_threads_for_power(pages: usize, on_battery: bool) -> usize {
    if on_battery {
        if pages >= LARGE_DOC_PAGES { 3 } else { 2 }
    } else {
        0
    }
}

fn layout_threads_for(pages: usize) -> usize {
    env_layout_threads().unwrap_or_else(|| layout_threads_for_power(pages, power::on_battery()))
}

/// Layout options for a document opened in the app. `LIBERTUM_LAYOUT_THREADS=<n>` sets how
/// many threads shape paragraphs ahead of pagination (0 or unset: up to 4 on AC, 2 on
/// battery below 100 pages or 3 from 100 pages upward. 1: none), for measuring.
fn layout_options() -> LayoutOptions {
    LayoutOptions {
        threads: layout_threads_for(0),
        worker_init: Some(power::background),
        reuse_workers: true,
        ..LayoutOptions::default()
    }
}

fn resolve_layout_options(mut options: LayoutOptions, estimated_pages: usize) -> LayoutOptions {
    if options.worker_init.is_none() {
        options.worker_init = Some(power::background);
    }
    if options.threads == 0 {
        options.threads = layout_threads_for(estimated_pages);
    } else if let Some(forced) = env_layout_threads() {
        options.threads = forced;
    }
    options.reuse_workers = true;
    options
}

/// Events from the worker threads to the UI.
#[derive(Debug, Clone, Copy)]
pub enum DocEvent {
    /// The paginator finished a chunk.
    Pagination { pages: usize, complete: bool },
    /// A page bitmap was added to the cache.
    PageReady,
}

// ---------------------------------------------------------------- page map

/// Page content hashes published by the paginator.
#[derive(Default)]
struct PageMapInner {
    hashes: Vec<u64>,
    complete: bool,
    /// Bumped on every `refresh`/`refresh_from`. The canvas caches the per-page geometry
    /// vectors against it, so they are rebuilt only when the layout actually changes.
    generation: u64,
    /// First page whose geometry can have changed in the latest generation. A text edit deep
    /// in a document leaves every earlier page alone, so the canvas copies that prefix.
    changed_from: usize,
    /// Exclusive upper bound when re-pagination converged on an existing break (`None` means
    /// through the end of the document).
    changed_to: Option<usize>,
}

/// What the UI knows about pagination, without touching the layout lock.
#[derive(Clone, Default)]
pub struct PageMap(Arc<Mutex<PageMapInner>>);

impl PageMap {
    pub fn known_pages(&self) -> usize {
        lock(&self.0).hashes.len()
    }
    pub fn is_complete(&self) -> bool {
        lock(&self.0).complete
    }
    pub fn hash(&self, page: usize) -> Option<u64> {
        lock(&self.0).hashes.get(page).copied()
    }

    /// Changes whenever [`refresh`](Self::refresh) publishes a new layout state.
    pub fn generation(&self) -> u64 {
        lock(&self.0).generation
    }

    /// First page whose geometry can have changed in the current generation.
    pub fn changed_from(&self) -> usize {
        lock(&self.0).changed_from
    }

    /// Exclusive upper bound of pages that can have changed in the current generation, if
    /// re-pagination converged.
    pub fn changed_to(&self) -> Option<usize> {
        lock(&self.0).changed_to
    }

    /// Recomputes every known page hash from the layout and republishes completeness.
    pub fn refresh(&self, state: &LayoutState) {
        let mut m = lock(&self.0);
        m.hashes.clear();
        m.hashes
            .extend((0..state.page_count()).filter_map(|i| state.page_content_hash(i)));
        m.complete = state.is_complete();
        m.generation = m.generation.wrapping_add(1);
        m.changed_from = 0;
        m.changed_to = None;
    }

    /// Recomputes hashes from `from` onward after an edit that cannot change earlier pages.
    /// The caller must have checked that the document has no `{pages}` fields or TOC entries,
    /// whose hashes can depend on pages before the edit.
    ///
    /// With `to` given, only pages `from..to` are re-hashed. The caller guarantees that every
    /// later page is the very page the last publish saw (re-pagination converged on a break it
    /// already had). That only holds while the page count is unchanged and nothing was
    /// published in between, so when the stored hashes do not cover exactly the pages the
    /// layout has, this falls back to re-hashing up to the end.
    pub fn refresh_range(&self, state: &LayoutState, from: usize, to: Option<usize>) {
        let mut m = lock(&self.0);
        let count = state.page_count();
        let to = to.filter(|_| m.hashes.len() == count).map(|t| t.min(count));
        let from = from.min(count);
        if m.hashes.len() > count {
            m.hashes.truncate(count);
        }
        while m.hashes.len() < from {
            let page = m.hashes.len();
            m.hashes
                .push(state.page_content_hash(page).unwrap_or_default());
        }
        for page in from..to.unwrap_or(count) {
            let Some(hash) = state.page_content_hash(page) else {
                continue;
            };
            if page < m.hashes.len() {
                m.hashes[page] = hash;
            } else {
                m.hashes.push(hash);
            }
        }
        m.complete = state.is_complete();
        m.generation = m.generation.wrapping_add(1);
        m.changed_from = from;
        m.changed_to = to;
    }

    /// Publishes the end of pagination. Only pages whose content depends on the final page
    /// count or on a table of contents target can have changed, so the other hashes stay as
    /// they are instead of re-hashing the whole document on the UI thread.
    pub fn finish(&self, state: &LayoutState) {
        let mut m = lock(&self.0);
        let count = state.page_count();
        while m.hashes.len() < count {
            let page = m.hashes.len();
            m.hashes
                .push(state.page_content_hash(page).unwrap_or_default());
        }
        m.hashes.truncate(count);
        m.complete = state.is_complete();
        drop(m);
        self.refresh_final(state);
    }

    /// Re-hashes the pages that show the page count or a table of contents entry, which an edit
    /// anywhere can change.
    fn refresh_final(&self, state: &LayoutState) {
        for (page, slot) in lock(&self.0).hashes.iter_mut().enumerate() {
            if state.page_hash_needs_final(page)
                && let Some(hash) = state.page_content_hash(page)
            {
                *slot = hash;
            }
        }
    }
}

// ---------------------------------------------------------------- strips

static ANTIALIAS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Whether page text and shapes are drawn antialiased (the Settings choice). Every page
/// renderer follows it, and it is part of each strip's identity, so a change redraws the
/// pages without clearing anything.
pub fn antialias() -> bool {
    ANTIALIAS.load(std::sync::atomic::Ordering::Relaxed)
}

static PAGE_THEME: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// How pages are coloured on screen (the Settings choice). It is part of each strip's identity,
/// like antialiasing, so a change redraws the pages without clearing anything.
pub fn page_theme() -> crate::settings::PageTheme {
    use crate::settings::PageTheme;
    match PAGE_THEME.load(std::sync::atomic::Ordering::Relaxed) {
        1 => PageTheme::Sepia,
        2 => PageTheme::Dark,
        _ => PageTheme::Document,
    }
}

pub fn set_page_theme(theme: crate::settings::PageTheme) {
    use crate::settings::PageTheme;
    let code = match theme {
        PageTheme::Document => 0,
        PageTheme::Sepia => 1,
        PageTheme::Dark => 2,
    };
    PAGE_THEME.store(code, std::sync::atomic::Ordering::Relaxed);
}

pub fn set_antialias(on: bool) {
    ANTIALIAS.store(on, std::sync::atomic::Ordering::Relaxed);
}

static LITE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether pages are drawn the lightweight way (focus mode): plain tables, no watermark, large
/// pictures reduced and dithered, linked video and audio as placeholders. It is part of each
/// strip's identity, like antialiasing, so switching redraws the pages without clearing anything.
pub fn lite() -> bool {
    LITE.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_lite(on: bool) {
    LITE.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Rows per strip for a page bitmap `width` pixels wide: as tall as possible below the
/// synchronous-upload limit, capped at [`MAX_BAND_ROWS`].
pub fn band_rows(width: u32) -> u32 {
    let row_bytes = width.max(1).saturating_mul(4);
    ((SYNC_UPLOAD_BYTES - 1) / row_bytes).clamp(1, MAX_BAND_ROWS)
}

/// Identity of one cached strip bitmap.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BandKey {
    /// Page index, or [`BLANK_BAND_PAGE`] for an empty strip.
    pub page: usize,
    pub band: u32,
    /// Hash of every page item overlapping the strip, plus its size and scale.
    pub hash: u64,
    pub scale_bits: u32,
}

/// How one page is cut into strips at one scale, for one version of its content.
#[derive(Clone, Debug, PartialEq)]
pub struct BandPlan {
    /// The page content hash this plan was computed for.
    pub page_hash: u64,
    /// Bitmap height in pixels.
    pub height: u32,
    pub rows: u32,
    pub keys: Vec<BandKey>,
}

impl BandPlan {
    /// Strip `i`'s pixel rows.
    fn span(&self, i: usize) -> (u32, u32) {
        let y0 = i as u32 * self.rows;
        (y0, self.rows.min(self.height.saturating_sub(y0)))
    }

    /// Strip `i` as a fraction of the page height.
    fn fraction(&self, i: usize) -> (f32, f32) {
        let (y0, rows) = self.span(i);
        let h = self.height.max(1) as f32;
        (y0 as f32 / h, (y0 + rows) as f32 / h)
    }
}

/// Cuts page `page` into strips at `scale` and keys each strip by the items on it.
#[cfg(test)]
pub fn plan_bands(state: &LayoutState, page: usize, scale: f32) -> Option<BandPlan> {
    plan_bands_with(state, page, scale, page_theme())
}

/// [`plan_bands`] for a given page theme, so a worker keys the strips by the theme it colours
/// them with.
#[cfg(test)]
pub fn plan_bands_with(
    state: &LayoutState,
    page: usize,
    scale: f32,
    theme: crate::settings::PageTheme,
) -> Option<BandPlan> {
    plan_bands_for(state, page, scale, theme, lite())
}

/// [`plan_bands_with`] for a given rendering weight too, so a worker keys the strips by the
/// weight it draws them with even if focus mode is switched meanwhile.
pub fn plan_bands_for(
    state: &LayoutState,
    page: usize,
    scale: f32,
    theme: crate::settings::PageTheme,
    lite: bool,
) -> Option<BandPlan> {
    let page_hash = state.page_content_hash(page)?;
    let (width, height) = page_pixel_size(state, page, scale);
    let rows = band_rows(width);
    let items = state.page_items(page);
    let count = height.div_ceil(rows) as usize;
    let mut keys = Vec::with_capacity(count);
    for i in 0..count {
        let y0 = i as u32 * rows;
        let r = rows.min(height - y0);
        let (top, bottom) = (y0 as f32 / scale, (y0 + r) as f32 / scale);
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (width, r, scale.to_bits(), antialias(), theme, lite).hash(&mut h);
        let mut empty = true;
        // A vertical page's strips cut across its columns, so every strip shows part of every
        // item: the page's items are all in each strip's key, and no strip is blank.
        for item in items
            .iter()
            .filter(|it| state.is_vertical() || (it.bottom >= top && it.top <= bottom))
        {
            item.key.hash(&mut h);
            empty = false;
        }
        keys.push(BandKey {
            page: if empty { BLANK_BAND_PAGE } else { page },
            band: if empty { 0 } else { i as u32 },
            hash: h.finish(),
            scale_bits: scale.to_bits(),
        });
    }
    Some(BandPlan {
        page_hash,
        height,
        rows,
        keys,
    })
}

// ---------------------------------------------------------------- handle cache

/// A music player is drawn on a 440 by 40 design and fills the line, so it is always this many
/// times as wide as it is high, whatever the width of the line.
pub const PLAYER_ASPECT: f32 = 11.0;
/// The height of the player's design, points. Everything in it is placed on this scale.
pub const PLAYER_DESIGN_HEIGHT: f32 = 40.0;

/// A music player in the document: where it is on its page, and what it plays.
#[derive(Clone, Debug, PartialEq)]
pub struct PlayerSpot {
    pub page: usize,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub url: String,
    pub title: String,
}

const NONE_IDX: usize = usize::MAX;

struct CacheNode {
    key: BandKey,
    handle: Handle,
    bytes: usize,
    prev: usize,
    next: usize,
}

/// LRU cache of strip image handles (PLAN §4.4 bitmap cache, per strip).
/// Backed by a flat intrusive doubly-linked list so lookups, promotions and evictions are O(1)
/// with no heap allocations.
pub struct HandleCache {
    map: HashMap<BandKey, usize>,
    nodes: Vec<CacheNode>,
    free: Vec<usize>,
    /// Most-recently-used node.
    head: usize,
    /// Least-recently-used node.
    tail: usize,
    bytes: usize,
    /// What the cache may hold in this kind of view, and what it may hold now: more only when
    /// the pages in view need it.
    budget: usize,
    cap: usize,
    /// (page, scale bits) of strips that eviction and [`HandleCache::retain_pages`] leave
    /// alone. [`PageSource::queue_pins`] only pins what fits beside the pages near the view.
    pinned: std::collections::HashSet<(usize, u32)>,
}

impl HandleCache {
    fn new(cap: usize) -> Self {
        Self {
            map: HashMap::new(),
            nodes: Vec::new(),
            free: Vec::new(),
            head: NONE_IDX,
            tail: NONE_IDX,
            bytes: 0,
            budget: cap,
            cap,
            pinned: std::collections::HashSet::new(),
        }
    }

    #[inline]
    fn unlink(&mut self, idx: usize) {
        let (prev, next) = (self.nodes[idx].prev, self.nodes[idx].next);
        if prev != NONE_IDX {
            self.nodes[prev].next = next;
        } else {
            self.head = next;
        }
        if next != NONE_IDX {
            self.nodes[next].prev = prev;
        } else {
            self.tail = prev;
        }
        self.nodes[idx].prev = NONE_IDX;
        self.nodes[idx].next = NONE_IDX;
    }

    #[inline]
    fn push_front(&mut self, idx: usize) {
        self.nodes[idx].prev = NONE_IDX;
        self.nodes[idx].next = self.head;
        if self.head != NONE_IDX {
            self.nodes[self.head].prev = idx;
        } else {
            self.tail = idx;
        }
        self.head = idx;
    }

    #[inline]
    fn move_to_front(&mut self, idx: usize) {
        if self.head != idx {
            self.unlink(idx);
            self.push_front(idx);
        }
    }

    #[inline]
    fn remove_node(&mut self, idx: usize) {
        self.unlink(idx);
        let key = self.nodes[idx].key;
        let bytes = self.nodes[idx].bytes;
        self.map.remove(&key);
        self.bytes -= bytes;
        self.free.push(idx);
    }

    /// Sets the cap to the budget, or to `needed` where that is more, and returns it.
    fn make_room(&mut self, needed: usize) -> usize {
        self.cap = self.budget.max(needed);
        self.evict();
        self.cap
    }

    /// Drops the least recently used strips until the cap holds, but never the newest strip or
    /// a pinned one.
    fn evict(&mut self) {
        let mut idx = self.tail;
        while self.bytes > self.cap && idx != self.head {
            let prev = self.nodes[idx].prev;
            if !self.is_pinned(&self.nodes[idx].key) {
                self.remove_node(idx);
            }
            idx = prev;
        }
    }

    /// Drops every strip (they were drawn the other way and will not be asked for again).
    fn clear(&mut self) {
        self.map.clear();
        self.nodes.clear();
        self.free.clear();
        self.head = NONE_IDX;
        self.tail = NONE_IDX;
        self.bytes = 0;
    }

    #[inline]
    fn is_pinned(&self, key: &BandKey) -> bool {
        key.page != BLANK_BAND_PAGE && self.pinned.contains(&(key.page, key.scale_bits))
    }

    pub fn contains(&self, key: &BandKey) -> bool {
        self.map.contains_key(key)
    }

    /// Marks the entry as recently used.
    pub fn get(&mut self, key: &BandKey) -> Option<Handle> {
        let &idx = self.map.get(key)?;
        self.move_to_front(idx);
        Some(self.nodes[idx].handle.clone())
    }

    fn insert(&mut self, key: BandKey, handle: Handle, bytes: usize) {
        if let Some(&existing) = self.map.get(&key) {
            self.bytes = self.bytes - self.nodes[existing].bytes + bytes;
            self.nodes[existing].handle = handle;
            self.nodes[existing].bytes = bytes;
            self.move_to_front(existing);
        } else {
            let node = CacheNode {
                key,
                handle,
                bytes,
                prev: NONE_IDX,
                next: NONE_IDX,
            };
            let idx = if let Some(slot) = self.free.pop() {
                self.nodes[slot] = node;
                slot
            } else {
                let slot = self.nodes.len();
                self.nodes.push(node);
                slot
            };
            self.push_front(idx);
            self.map.insert(key, idx);
            self.bytes += bytes;
        }
        self.evict();
    }

    /// Adds the strips just drawn for `page` and drops those of its earlier versions at this
    /// scale. Nothing asks for them again, and being newer than the pages around the view they
    /// would push those out of a full cache first.
    fn store(
        &mut self,
        page: usize,
        scale: f32,
        plan: &BandPlan,
        strips: Vec<(BandKey, Handle, usize)>,
    ) {
        let bits = scale.to_bits();
        self.retain(|_, key| key.page != page || key.scale_bits != bits || plan.keys.contains(key));
        for (key, handle, bytes) in strips {
            self.insert(key, handle, bytes);
        }
    }

    /// Drops the strips `keep` refuses and returns the bytes freed.
    fn retain(&mut self, keep: impl Fn(&Self, &BandKey) -> bool) -> usize {
        let before = self.bytes;
        let mut idx = self.tail;
        while idx != NONE_IDX {
            let prev = self.nodes[idx].prev;
            if !keep(self, &self.nodes[idx].key) {
                self.remove_node(idx);
            }
            idx = prev;
        }
        before - self.bytes
    }

    /// Drops the strips of pages outside `lo..=hi` and returns the bytes freed. Strips shared
    /// by every page (blank ones) stay. Eviction by age alone keeps a full cache of pages
    /// the view left long ago for as long as the document is open.
    fn retain_pages(&mut self, lo: usize, hi: usize) -> usize {
        self.retain(|cache, key| {
            key.page == BLANK_BAND_PAGE || (lo..=hi).contains(&key.page) || cache.is_pinned(key)
        })
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }
    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

/// Strip plans grouped by page, with per-scale entries (usually 1–2 scales per page).
/// Each scale holds its current plan first, then the one it replaced (whose strips stand in
/// while the current one renders).
#[derive(Default)]
struct Plans(HashMap<usize, Vec<(u32, Vec<BandPlan>)>>);

impl Plans {
    fn get_scale(&self, page: usize, scale_bits: u32) -> Option<&[BandPlan]> {
        self.0
            .get(&page)?
            .iter()
            .find(|(s, _)| *s == scale_bits)
            .map(|(_, v)| v.as_slice())
    }

    fn current(&self, page: usize, scale: f32, page_hash: u64) -> Option<&BandPlan> {
        self.get_scale(page, scale.to_bits())?
            .first()
            .filter(|p| p.page_hash == page_hash)
    }

    fn set(&mut self, page: usize, scale: f32, plan: BandPlan) -> bool {
        let bits = scale.to_bits();
        let scales = self.0.entry(page).or_default();
        let slot = match scales.iter().position(|(s, _)| *s == bits) {
            Some(idx) => &mut scales[idx].1,
            None => {
                scales.push((bits, Vec::new()));
                &mut scales.last_mut().expect("just pushed").1
            }
        };
        if slot.first() == Some(&plan) {
            return false;
        }
        slot.insert(0, plan);
        slot.truncate(2);
        true
    }

    /// Forgets the plans of pages outside `lo..=hi`, at every scale. Their strips stay in
    /// the handle cache and are reused if the worker plans the same content again.
    fn retain_pages(&mut self, lo: usize, hi: usize) {
        self.0.retain(|page, _| (lo..=hi).contains(page));
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.0.values().map(Vec::len).sum()
    }
}

// ---------------------------------------------------------------- render queue

#[derive(Default)]
struct Queue {
    /// (page index, device pixels per point), most urgent first.
    wanted: Vec<(usize, f32)>,
    /// The first and last page of the previous request, to see which way the view is moving.
    span: Option<(usize, usize)>,
    /// Which way the view last moved: 1 towards later pages, -1 towards earlier, 0 not yet.
    dir: i8,
    /// Pages that want a preview, most urgent first, at [`Queue::preview_scale`]. They are
    /// rendered while a fast scroll holds the sharp pages back, and after them otherwise.
    preview: Vec<usize>,
    preview_scale: f32,
    /// The pages in view at the last request. Ring pages (the others in `wanted`), but for the
    /// next one, wait while a fast scroll runs.
    visible: std::ops::Range<usize>,
    /// Ring pages that were rastered small (a lower tier) and get their sharp render when
    /// nothing else is waiting: (page, sharp scale), most urgent first.
    idle: Vec<(usize, f32)>,
    /// Pinned pages still to render: the document's ends sharp, then chapter pages small.
    /// The last thing the worker does, and never during a fast scroll.
    pins: Vec<(usize, f32)>,
    /// What `pins` was built for, `None` before the first request.
    pin_basis: Option<PinBasis>,
    /// The chapter pages the reader might jump to, nearest first, as set by the app.
    chapters: Vec<usize>,
    shutdown: bool,
}

/// What the render worker takes next. Sharp pages come first, unless `hold_sharp` (a fast
/// scroll: they would be passed before they were looked at, so the CPU goes to previews).
///
/// While `fast` (a fling) only the pages in view are rastered, then the one about to scroll in:
/// started when it shows, it would miss that frame. The rest of the ring catches up a moment
/// after the scroll slows.
fn next_job(q: &mut Queue, hold_sharp: bool, fast: bool) -> Option<(usize, f32)> {
    if !hold_sharp && !q.wanted.is_empty() {
        let at = if fast {
            let next = match q.dir {
                1 => Some(q.visible.end),
                -1 => q.visible.start.checked_sub(1),
                _ => None,
            };
            let find = |wanted: &dyn Fn(usize) -> bool| q.wanted.iter().position(|j| wanted(j.0));
            find(&|page| q.visible.contains(&page)).or_else(|| find(&|page| Some(page) == next))
        } else {
            Some(0)
        };
        if let Some(at) = at {
            return Some(q.wanted.remove(at));
        }
    }
    if !q.preview.is_empty() {
        let page = q.preview.remove(0);
        return Some((page, q.preview_scale));
    }
    if !fast && !q.idle.is_empty() {
        return Some(q.idle.remove(0));
    }
    if !hold_sharp && !q.pins.is_empty() {
        return Some(q.pins.remove(0));
    }
    None
}

/// What decides which pages are pinned, beside the chapters.
#[derive(Clone, Copy, PartialEq)]
struct PinBasis {
    /// The sharp scale, and the bytes of a page at it.
    scale: f32,
    page_bytes: usize,
    /// Bytes of the cache the pins may fill.
    room: usize,
    /// Pagination is done, so the last page is known.
    complete: bool,
}

#[derive(Default)]
struct RenderQueue {
    inner: Mutex<Queue>,
    wake: Condvar,
    /// How many times the worker has announced finished strips ([`DocEvent::PageReady`]).
    ready: std::sync::atomic::AtomicU64,
    /// `ready` as it was when the last frame was drawn.
    drawn: std::sync::atomic::AtomicU64,
}

// ---------------------------------------------------------------- DocView

/// Everything the canvas needs to show a document. Cheap to clone (all `Arc`s).
#[derive(Clone)]
pub struct PageSource {
    pub pages: PageMap,
    cache: Arc<Mutex<HandleCache>>,
    plans: Arc<Mutex<Plans>>,
    queue: Arc<RenderQueue>,
    pace: Arc<Pace>,
}

/// One strip to draw: its image and its vertical extent as fractions of the page height.
pub struct BandImage {
    pub handle: Handle,
    pub top: f32,
    pub bottom: f32,
    /// Rendered at another scale than the one on screen (a preview, or the page before a
    /// zoom): draw it smoothed, not pixel for pixel.
    pub smooth: bool,
}

/// What the canvas draws for one page, bottom layer first.
#[derive(Default)]
pub struct PageBands {
    /// Older strips (previous content, or another scale) shown until the current ones exist.
    pub under: Vec<BandImage>,
    /// Current strips.
    pub over: Vec<BandImage>,
    /// Every current strip is present.
    pub complete: bool,
}

impl PageSource {
    /// Call before reading strips for a frame, and give the result to [`Self::frame_drawn`].
    pub fn frame_started(&self) -> u64 {
        self.queue.ready.load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn frame_drawn(&self, started: u64) {
        self.queue
            .drawn
            .store(started, std::sync::atomic::Ordering::Release);
    }

    /// Tells whether the last frame was drawn after every strip announced so far was in the cache.
    /// It can outlive the document without keeping its strips in memory.
    pub fn ready_strips_are_drawn(&self) -> impl Fn() -> bool + Send + 'static + use<> {
        use std::sync::atomic::Ordering::Acquire;
        let queue = self.queue.clone();
        move || queue.drawn.load(Acquire) >= queue.ready.load(Acquire)
    }

    /// Whether a laid-out page still has strips to render at `scale`.
    pub fn is_pending(&self, page: usize, scale: f32) -> bool {
        self.pages.hash(page).is_some() && !self.has_exact(page, scale)
    }

    /// The strips to draw for `page` at `scale`.
    pub fn bands(&self, page: usize, scale: f32) -> PageBands {
        let mut out = PageBands::default();
        let Some(hash) = self.pages.hash(page) else {
            return out;
        };
        let plans = lock(&self.plans);
        let mut cache = lock(&self.cache);
        let current = plans.current(page, scale, hash);
        if let Some(plan) = current {
            for (i, key) in plan.keys.iter().enumerate() {
                if let Some(handle) = cache.get(key) {
                    let (top, bottom) = plan.fraction(i);
                    out.over.push(BandImage {
                        handle,
                        top,
                        bottom,
                        smooth: false,
                    });
                }
            }
            out.complete = out.over.len() == plan.keys.len();
        }
        if out.complete {
            return out;
        }
        // Stand-ins: the previous plan at this scale, else whichever plan of this page at another
        // scale (a preview, a pinned chapter page, the page before a zoom) covers the most of it
        // right now, nearest scale first. Judged on what the cache holds, not on which plans
        // exist: the cache evicts its oldest strips first, which are exactly the stand-ins, so a
        // plan can outlive its strips, and picking one of those draws a blank page. Plans of other
        // scales are drawn smoothed.
        let covered = |cache: &HandleCache, plan: &BandPlan| -> f32 {
            (0..plan.keys.len())
                .filter(|&i| cache.contains(&plan.keys[i]))
                .map(|i| {
                    let (top, bottom) = plan.fraction(i);
                    bottom - top
                })
                .sum()
        };
        let same = plans
            .get_scale(page, scale.to_bits())
            .and_then(|v| v.iter().find(|p| Some(*p) != current))
            .filter(|p| covered(&cache, p) >= SAME_SCALE_COVERAGE);
        let fallback = same.map(|p| (p, false)).or_else(|| {
            let page_scales = plans.0.get(&page)?;
            // (coverage in percent, nearness, scale bits for a stable tie-break, plan)
            let mut best: Option<(i32, i32, u32, &BandPlan, bool)> = None;
            for (s, slot) in page_scales {
                let other = *s != scale.to_bits();
                let distance = if other {
                    let d = (f32::from_bits(*s) / scale).ln().abs();
                    if d.is_finite() {
                        (d * 1000.0) as i32
                    } else {
                        i32::MAX
                    }
                } else {
                    0
                };
                for plan in slot.iter().filter(|plan| Some(*plan) != current) {
                    let coverage = (covered(&cache, plan) * 100.0).round() as i32;
                    if coverage == 0 {
                        continue;
                    }
                    let better = best.as_ref().is_none_or(|b| {
                        (coverage, std::cmp::Reverse(distance), std::cmp::Reverse(*s))
                            > (b.0, std::cmp::Reverse(b.1), std::cmp::Reverse(b.2))
                    });
                    if better {
                        best = Some((coverage, distance, *s, plan, other));
                    }
                }
            }
            best.map(|(_, _, _, plan, smooth)| (plan, smooth))
        });
        if let Some((plan, smooth)) = fallback {
            for (i, key) in plan.keys.iter().enumerate() {
                if let Some(handle) = cache.get(key) {
                    let (top, bottom) = plan.fraction(i);
                    out.under.push(BandImage {
                        handle,
                        top,
                        bottom,
                        smooth,
                    });
                }
            }
        }
        out
    }

    /// Rebuilds the pinned pages for [`Queue::pin_basis`]: the first and last pages of the
    /// document sharp (the last only once pagination is done, or it is a guess), then the
    /// chapter pages at [`PIN_FACTOR`] of it, as far as there is room. Marks them in the cache
    /// and queues those not yet drawn.
    fn queue_pins(&self, q: &mut Queue) {
        let Some(basis) = q.pin_basis else {
            return;
        };
        let known = self.pages.known_pages();
        let mut ends: Vec<usize> = (0..PIN_ENDS.min(known)).collect();
        if basis.complete {
            let from = known.saturating_sub(PIN_ENDS).max(ends.len());
            ends.extend(from..known);
        }
        let small = (basis.page_bytes as f32 * PIN_FACTOR * PIN_FACTOR) as usize;
        let ends = ends.iter().map(|&p| (p, basis.scale, basis.page_bytes));
        let chapters = q.chapters.iter().filter(|&&p| p < known);
        let chapters = chapters.map(|&p| (p, basis.scale * PIN_FACTOR, small));
        let mut room = basis.room;
        let mut pinned = std::collections::HashSet::new();
        let mut jobs = Vec::new();
        for (page, scale, bytes) in ends.chain(chapters) {
            if bytes > room {
                continue;
            }
            room -= bytes;
            pinned.insert((page, scale.to_bits()));
            if !self.has_exact(page, scale) {
                jobs.push((page, scale));
            }
        }
        lock(&self.cache).pinned = pinned;
        q.pins = jobs;
    }

    /// Switches the strip memory between the normal and the lightweight (focus) budget. The
    /// strips held were drawn the other way, so they are let go rather than left to age out.
    pub fn set_lite_budget(&self, on: bool) {
        lock(&self.queue.inner).pin_basis = None;
        let mut cache = lock(&self.cache);
        cache.clear();
        cache.budget = if on {
            LITE_HANDLE_CACHE_BYTES
        } else {
            HANDLE_CACHE_BYTES
        };
        cache.cap = cache.budget;
    }

    /// Sets the chapter and table-of-contents pages to keep as small pictures, nearest the
    /// reader first (at most [`PIN_CHAPTERS`] are used, fewer if the cache is short of room).
    /// They are drawn when the worker has nothing else to do, and stay in the cache until the
    /// set changes.
    pub fn set_chapter_pins(&self, mut pages: Vec<usize>) {
        pages.truncate(PIN_CHAPTERS);
        let mut q = lock(&self.queue.inner);
        if q.chapters == pages {
            return;
        }
        tracing::info!(pages = pages.len(), "chapter pages pinned");
        q.chapters = pages;
        self.queue_pins(&mut q);
        self.queue.wake.notify_one();
    }

    /// True when every strip of the page's current content is cached at `scale`. Marks them as
    /// recently used, so the pages the view asks for are never the ones evicted.
    fn has_exact(&self, page: usize, scale: f32) -> bool {
        let Some(hash) = self.pages.hash(page) else {
            return false;
        };
        let plans = lock(&self.plans);
        let Some(plan) = plans.current(page, scale, hash) else {
            return false;
        };
        let mut cache = lock(&self.cache);
        plan.keys.iter().all(|k| cache.get(k).is_some())
    }

    /// Updates the render worker's to-do list. `pages` is most urgent first. Pages that are
    /// already cached at `scale` are dropped.
    ///
    /// Pages still pending from the previous request are *merged* (within
    /// [`PENDING_MARGIN`] pages of the new request) instead of being thrown away: while the
    /// user scrolls fast the visible range moves every frame, and restarting the queue each
    /// time meant the worker rendered roughly one page per frame and the pages entering the
    /// viewport stayed blank (the white "flicker" of fast scrolling).
    ///
    /// The queue also follows the direction of travel. Pending pages the view has already
    /// passed (on the side it came from) are dropped: rastering them would only delay the pages
    /// it is heading for, and it would be wasted work if the page is not looked at again.
    /// Pages in the new request are never dropped, and at equal distance the page ahead is
    /// rendered before the page behind.
    #[cfg(test)]
    pub fn request(&self, pages: &[usize], scale: f32) {
        self.request_tiered(pages, scale, 0..usize::MAX, scale, 0);
    }

    /// Like [`PageSource::request`], but pages outside `visible` (the ring rendered ahead and
    /// behind the view) are rastered at `ring_scale`, normally lower than `scale`: they are
    /// stretched until the page scrolls in and its sharp strips replace them. Pages in view are
    /// always requested at `scale`.
    ///
    /// The cache is planned here, before anything is drawn, at `page_bytes` for a sharp page:
    /// the pages in view always fit, then come the ring pages there is room for, nearest first,
    /// and pins fill at most half the cache from what is left. Drawing more than fits would
    /// evict pages that the next request, one keystroke later, draws again.
    pub fn request_tiered(
        &self,
        pages: &[usize],
        scale: f32,
        visible: std::ops::Range<usize>,
        ring_scale: f32,
        page_bytes: usize,
    ) {
        if pages.is_empty() {
            return;
        }
        let (lo, hi) = pages
            .iter()
            .copied()
            .fold((usize::MAX, 0), |(lo, hi), p| (lo.min(p), hi.max(p)));
        // The most urgent page (the current one) is first.
        let centre = pages[0];
        let mut q = lock(&self.queue.inner);
        let moved = q.span != Some((lo, hi));
        if moved {
            if let Some((old_lo, old_hi)) = q.span {
                match (lo + hi).cmp(&(old_lo + old_hi)) {
                    std::cmp::Ordering::Greater => q.dir = 1,
                    std::cmp::Ordering::Less => q.dir = -1,
                    std::cmp::Ordering::Equal => {}
                }
            }
            q.span = Some((lo, hi));
            self.pace.moved();
        }
        let dir = q.dir;
        let mut pages = pages.to_vec();
        if dir != 0 {
            // Pages in view from the current one outwards, then the ring outwards from the view.
            pages.sort_by_key(|&p| {
                let outside = visible.start.saturating_sub(p) + (p + 1).saturating_sub(visible.end);
                let behind = (dir > 0 && p < centre) || (dir < 0 && p > centre);
                (outside, outside > 0 && behind, p.abs_diff(centre), behind)
            });
        }
        let asked = pages.len();
        // With previews on, each page is held at the preview's scale too.
        let each = page_bytes + (page_bytes as f32 * preview_factor().powi(2)) as usize;
        let in_view = pages.iter().filter(|p| visible.contains(p)).count() * each;
        let cap = lock(&self.cache).make_room(in_view + SPARE_BYTES);
        let mut room = cap - SPARE_BYTES - in_view;
        pages.retain(|p| {
            let ring = !visible.contains(p);
            let fits = !ring || each <= room;
            if ring && fits {
                room -= each;
            }
            fits
        });
        let mut basis = PinBasis {
            scale,
            page_bytes,
            room: room.min(cap / 2),
            complete: self.pages.is_complete(),
        };
        // The number of pages in view changes at every page edge. Pins that gave way stay away
        // until the page size changes, or a scroll would drop and redraw them at each one.
        if let Some(old) = q.pin_basis
            && (old.scale, old.page_bytes) == (scale, page_bytes)
        {
            basis.room = basis.room.min(old.room);
        }
        let pins_changed = q.pin_basis != Some(basis);
        if pins_changed {
            q.pin_basis = Some(basis);
            self.queue_pins(&mut q);
        }
        if moved {
            // After the pins are marked, so they survive it.
            let keep = if lite() { LITE_KEEP_PAGES } else { KEEP_PAGES };
            lock(&self.cache).retain_pages(lo.saturating_sub(keep), hi.saturating_add(keep));
        }
        self.pace.want(hi + 1);
        let behind = |p: usize| (dir > 0 && p < lo) || (dir < 0 && p > hi);
        let wanted: Vec<(usize, f32)> = pages
            .iter()
            .copied()
            .filter_map(|p| {
                let wanted_scale = if visible.contains(&p) {
                    scale
                } else {
                    ring_scale
                };
                // A ring page already sharp (scrolled past, say) needs no reduced copy.
                let done = self.has_exact(p, scale)
                    || (wanted_scale != scale && self.has_exact(p, wanted_scale));
                // With previews on, a ring page's reduced copy is its preview: rastering both
                // would do the same job twice. Its sharp render comes at idle (`idle` below).
                let preview_covers = wanted_scale != scale && preview_scale(scale).is_some();
                (self.pages.hash(p).is_some() && !done && !preview_covers)
                    .then_some((p, wanted_scale))
            })
            .collect();
        // Previews: the same pages at a fraction of the scale, which cost little, so a page
        // that scrolls in before its sharp strips are ready has something to show. While a
        // fast scroll runs, the pages beyond the ring in the direction of travel get one too.
        let preview_at = preview_scale(scale);
        let mut previews: Vec<usize> = Vec::new();
        if let Some(at) = preview_at {
            previews.extend_from_slice(&pages);
            if self.pace.fast() {
                if dir > 0 {
                    previews.extend(hi + 1..=hi + PREVIEW_AHEAD);
                } else if dir < 0 {
                    previews.extend((lo.saturating_sub(PREVIEW_AHEAD)..lo).rev());
                }
            }
            previews.retain(|&p| self.pages.hash(p).is_some() && !self.has_exact(p, at));
        }
        // Ring pages rastered small get their sharp render once the worker is free.
        let mut idle: Vec<(usize, f32)> = Vec::new();
        if ring_scale != scale {
            idle = pages
                .iter()
                .copied()
                .filter(|p| {
                    !visible.contains(p)
                        && self.pages.hash(*p).is_some()
                        && !self.has_exact(*p, scale)
                })
                .map(|p| (p, scale))
                .collect();
        }
        let idle_changed = q.idle != idle;
        q.idle = idle;
        q.visible = visible.clone();
        let previews_changed = q.preview != previews;
        q.preview = previews;
        q.preview_scale = preview_at.unwrap_or(0.0);
        if q.wanted == wanted {
            if previews_changed || pins_changed || idle_changed {
                self.queue.wake.notify_one();
            }
            return;
        }
        let lo = lo.saturating_sub(PENDING_MARGIN);
        let hi = hi.saturating_add(PENDING_MARGIN);
        // Drop plans for pages far from the viewport. Done before the queue is updated, so
        // the map never holds every page ever visited.
        lock(&self.plans).retain_pages(
            lo.saturating_sub(PLAN_MARGIN),
            hi.saturating_add(PLAN_MARGIN),
        );
        let mut merged = wanted;
        for &(page, s) in &q.wanted {
            // With no room for the whole ring there is none for older requests either.
            if merged.len() >= PENDING_MAX || pages.len() < asked {
                break;
            }
            if (s == scale || s == ring_scale)
                && (lo..=hi).contains(&page)
                && !behind(page)
                && !merged.iter().any(|&(p, _)| p == page)
            {
                merged.push((page, s));
            }
        }
        q.wanted = merged;
        self.queue.wake.notify_one();
    }

    /// How many cached strips are pinned (see [`PIN_ENDS`], [`PIN_CHAPTERS`]), for logging.
    pub fn pinned_strips(&self) -> usize {
        let c = lock(&self.cache);
        c.map.keys().filter(|k| c.is_pinned(k)).count()
    }

    /// (cached strips, cached bytes), for logging.
    pub fn cache_stats(&self) -> (usize, usize) {
        let c = lock(&self.cache);
        (c.len(), c.bytes())
    }
}

/// Hands out [`DocView::id`]s: never reused within a run.
static NEXT_DOC_ID: AtomicU64 = AtomicU64::new(1);

/// The open document: the model, the editor, paginated layout and the render pipeline.
pub struct DocView {
    /// Identifies this open document to MCP clients. A different document gets a different id.
    id: u64,
    pub source: PageSource,
    /// The page geometry currently laid out, derived from the document's page setup.
    pub geometry: PageGeometry,
    /// Pageless view: one endless column, drawn without page gaps or shadows.
    pub pageless: bool,
    /// Compare mode: edits through [`edit`](Self::edit) and [`cut`](Self::cut) do nothing.
    pub read_only: bool,
    /// Overrides the document's page setup while `continuous` is on.
    fixed_geometry: Option<PageGeometry>,
    word_count: usize,
    /// Characters in the body, for the page count estimate when the geometry changes.
    chars: usize,
    /// Page count guess used for the scroll extent until pagination completes.
    pub estimated_pages: usize,
    /// Any page shows a `{pages}` field or a TOC entry, so an edit can change pages before
    /// the one edited. Kept up to date cheaply. False on most documents.
    final_page_fields: bool,
    queue: Arc<RenderQueue>,
    /// The model document and editor state. Owned by the UI thread.
    editor: Editor,
    /// Shared with the paginator and render worker.
    layout: Arc<SharedLayout>,
    /// Where worker threads report. Kept so a page-setup change can restart the paginator.
    events: UnboundedSender<DocEvent>,
    /// Bumped to retire a running paginator before a new one starts.
    paginate_epoch: Arc<AtomicU64>,
    /// Bumped whenever a paragraph style changes. Folded into snapshot versions, so layouts
    /// cached under a paragraph's old formatting are never reused (PLAN §4.2 `style_epoch`).
    style_epoch: u64,
    /// Renders page thumbnails on the UI thread (a few at a time, only those in view).
    thumbs: libertum_render::PageRenderer,
    /// Per-page geometry and used heights, shared with the canvas and rebuilt only when the
    /// page map publishes a new layout state (see [`PageMap::generation`]). Without this the
    /// whole document's geometry was rebuilt several times per scroll event.
    page_views: Mutex<Option<PageViews>>,
    /// Cached music player overlays so scrolling within the same pages or blinking the caret
    /// never locks the layout or scans decorations.
    players_cache: Mutex<Option<PlayersCache>>,
    /// Whether a music player has been in the document since it was opened. While it is false
    /// nothing looks for players. It is kept up by [`Self::sync`] as paragraphs change, and stays
    /// true once set because finding out that the last player went would mean reading every paragraph.
    has_players: bool,
}

/// Whether `paragraph` holds a music player.
fn holds_player(paragraph: &libertum_model::Paragraph) -> bool {
    paragraph.images().iter().any(|image| {
        image
            .link()
            .is_some_and(|link| link.kind == libertum_model::MediaKind::Audio)
    })
}

struct PlayersCache {
    generation: u64,
    revision: u64,
    pages: std::ops::Range<usize>,
    spots: Vec<PlayerSpot>,
}

struct PageViews {
    /// Bumped only when the layout can have changed pages already laid out (an edit, a
    /// page-setup change or the end of pagination). Pagination merely appends pages, which
    /// extends the cached vectors instead of rebuilding them.
    generation: u64,
    /// Number of pages actually laid out when the vectors were built. Pages not laid out
    /// yet use section 0's setup and the canvas falls back to it.
    known: usize,
    geometries: Arc<[PageGeometry]>,
    used: Arc<[f32]>,
}

/// Bits of a snapshot version above the paragraph's own edit count that hold the style
/// epoch (a paragraph would need 2^40 edits to reach them).
const STYLE_EPOCH_SHIFT: u32 = 40;

impl Drop for DocView {
    fn drop(&mut self) {
        lock(&self.queue.inner).shutdown = true;
        self.queue.wake.notify_all();
        // The page count of a document nobody has open is not worth finishing.
        self.paginate_epoch.fetch_add(1, Ordering::AcqRel);
    }
}

impl DocView {
    /// Builds the 500-page demo document, paginates the first screenful synchronously and
    /// starts the background threads. Returns the receiver for [`DocEvent`]s.
    /// The generated demo document: 500 pages, or `LIBERTUM_DEMO_PAGES` (1 to 5,000, the
    /// Phase 1 acceptance run uses 1,000). `LIBERTUM_HEADERS=1` gives it a running header and
    /// footer, for screenshots of the header and footer feature.
    pub fn open_demo() -> (Self, UnboundedReceiver<DocEvent>) {
        let pages = std::env::var("LIBERTUM_DEMO_PAGES")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|p| (1..=5_000).contains(p))
            .unwrap_or(500);
        let mut document = generate_model_document(pages, 42);
        if std::env::var("LIBERTUM_HEADERS").is_ok_and(|v| v == "1")
            && let Some(section) = document.sections.first_mut()
        {
            use libertum_model::{HeaderFooter, HeadersFooters};
            section.headers = HeadersFooters {
                default: Some(HeaderFooter::new("The Libertum Demo \u{2014} {page}")),
                first: Some(HeaderFooter::new("The Libertum Demo \u{2014} first page")),
                even: Some(HeaderFooter::new("The Libertum Demo \u{2014} even page")),
                different_first: true,
                different_even_odd: true,
            };
            section.footers = HeadersFooters::with_default("{page} of {pages}");
        }
        Self::open(document)
    }

    /// Opens `document` on the page setup its sections carry, with the default layout options.
    pub fn open(document: Document) -> (Self, UnboundedReceiver<DocEvent>) {
        Self::open_with(document, layout_options())
    }

    /// Opens `document` with layout options (from a template). The page geometry comes from
    /// the document's page setup (section 0, every section shares it for now).
    pub fn open_with(
        document: Document,
        options: LayoutOptions,
    ) -> (Self, UnboundedReceiver<DocEvent>) {
        Self::open_with_mode(document, options, None)
    }

    /// Opens a Markdown document in the pageless view: a reading-width column, drawn without
    /// page gaps or shadows by the canvas.
    pub fn open_markdown(document: Document) -> (Self, UnboundedReceiver<DocEvent>) {
        let geometry = PageGeometry {
            width_pt: 612.0,
            height_pt: 792.0,
            margins: libertum_layout::Margins {
                top: 0.0,
                right: 120.0,
                bottom: 0.0,
                left: 120.0,
            },
        };
        Self::open_with_mode(document, layout_options(), Some(geometry))
    }

    /// Opens the AO3 beta reader's view: a read-only endless column `width_pt` wide (plus a
    /// little padding at each side, as AO3's work skin has).
    pub fn open_reader(document: Document, width_pt: f32) -> (Self, UnboundedReceiver<DocEvent>) {
        const PAD: f32 = 2.8;
        let geometry = PageGeometry {
            width_pt: width_pt + 2.0 * PAD,
            height_pt: 792.0,
            margins: libertum_layout::Margins {
                top: 0.0,
                right: PAD,
                bottom: 0.0,
                left: PAD,
            },
        };
        let (mut view, events) = Self::open_with_mode(document, layout_options(), Some(geometry));
        view.read_only = true;
        (view, events)
    }

    /// Opens a document in the pageless view: one endless column as wide as its own paper
    /// (A4 for an A4 document), with its side margins and no top or bottom margin, so the
    /// pages read as one long sheet.
    pub fn open_pageless(document: Document) -> (Self, UnboundedReceiver<DocEvent>) {
        let geometry = pageless_geometry(&document);
        Self::open_with_mode(document, layout_options(), Some(geometry))
    }

    fn open_with_mode(
        document: Document,
        options: LayoutOptions,
        fixed_geometry: Option<PageGeometry>,
    ) -> (Self, UnboundedReceiver<DocEvent>) {
        let started = Instant::now();
        let geometry =
            fixed_geometry.unwrap_or_else(|| PageGeometry::from_setup(&document.page_setup()));
        let chars: usize = document
            .paragraphs()
            .map(|p| p.text().chars().count())
            .sum();
        let word_count = document.word_count();
        let has_players = document.paragraphs().any(holds_player);
        let estimated_pages = estimated_pages_for(chars, &geometry);
        let options = resolve_layout_options(options, estimated_pages);

        let mut state = LayoutState::from_document(&document, geometry, options);
        if fixed_geometry.is_some() {
            // A reading view owns its geometry; the sections' page margins must not push the
            // body back in (their page setup is still the document's own for export).
            state.set_ignore_section_margins(true);
            // One endless column: no page numbers, headers or footers between the pages.
            state.set_pageless(true);
        }
        // First screenful: enough pages to fill a tall window at 50% zoom.
        state.paginate_until(FIRST_SCREEN_PAGES);
        tracing::info!(
            first_pages = state.page_count(),
            elapsed_ms = started.elapsed().as_millis() as u64,
            words = word_count,
            "document opened; first screenful paginated"
        );

        let page_map = PageMap::default();
        {
            let mut m = lock(&page_map.0);
            m.hashes = (0..state.page_count())
                .filter_map(|i| state.page_content_hash(i))
                .collect();
            m.complete = state.is_complete();
        }
        let final_page_fields = state.has_final_page_fields();
        let layout = Arc::new(SharedLayout::new(state));
        let cache = Arc::new(Mutex::new(HandleCache::new(HANDLE_CACHE_BYTES)));
        let plans = Arc::new(Mutex::new(Plans::default()));
        let queue = Arc::new(RenderQueue::default());
        let pace = Arc::new(Pace::default());
        let paginate_epoch = Arc::new(AtomicU64::new(0));
        let (tx, rx) = unbounded();

        spawn_paginator(
            layout.clone(),
            page_map.clone(),
            tx.clone(),
            paginate_epoch.clone(),
            pace.clone(),
            estimated_pages,
        );
        spawn_render_worker(
            layout.clone(),
            page_map.clone(),
            cache.clone(),
            plans.clone(),
            queue.clone(),
            pace.clone(),
            tx.clone(),
        );

        let source = PageSource {
            pages: page_map,
            cache,
            plans: plans.clone(),
            queue: queue.clone(),
            pace,
        };
        (
            Self {
                id: NEXT_DOC_ID.fetch_add(1, Ordering::Relaxed),
                source,
                geometry,
                pageless: fixed_geometry.is_some(),
                read_only: false,
                fixed_geometry,
                word_count,
                chars,
                estimated_pages,
                final_page_fields,
                queue,
                editor: Editor::new(document),
                layout,
                events: tx,
                paginate_epoch,
                style_epoch: 0,
                thumbs: libertum_render::PageRenderer::new(),
                page_views: Mutex::new(None),
                players_cache: Mutex::new(None),
                has_players,
            },
            rx,
        )
    }

    /// Pages to lay the scroll area out for: the real count once pagination is complete,
    /// otherwise the larger of the pages found so far and the estimate.
    pub fn page_total(&self) -> usize {
        let known = self.source.pages.known_pages();
        if self.source.pages.is_complete() {
            known.max(1)
        } else {
            known.max(self.estimated_pages)
        }
    }

    /// Whether the text runs vertically, in columns from the right. The canvas, caret and
    /// selection rectangles and pointer positions this view deals in are on the sheet either
    /// way. The layout underneath is turned a quarter turn.
    pub fn is_vertical(&self) -> bool {
        self.layout
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .is_vertical()
    }

    /// One geometry per laid-out page for the canvas. Pages not laid out yet use section 0's
    /// setup and the canvas falls back to it, so the vector can be shorter than the page
    /// count while the background pass runs.
    #[cfg(test)]
    pub fn page_geometries(&self) -> Arc<[PageGeometry]> {
        self.page_views().0
    }

    /// How much of each laid-out page is used, in points (the canvas stacks pageless pages
    /// by this so no blank page tail opens between the lines of a split paragraph or table).
    #[cfg(test)]
    pub fn page_used_heights(&self) -> Arc<[f32]> {
        self.page_views().1
    }

    /// Both per-page vectors, shared between calls and extended when pagination appends
    /// pages. A new generation (an edit, a page-setup change or the end of pagination) forces
    /// a rebuild because pages already laid out can have changed.
    ///
    /// This is the expensive path during the background pass: rebuilding the whole vector
    /// after every four-page chunk made a very long document quadratic.
    pub(crate) fn page_views(&self) -> (Arc<[PageGeometry]>, Arc<[f32]>) {
        let generation = self.source.pages.generation();
        let known = self.source.pages.known_pages();
        let changed_from = self.source.pages.changed_from();
        let changed_to = self.source.pages.changed_to();
        let mut slot = self
            .page_views
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(views) = slot.as_mut() {
            if views.generation == generation && known == views.known {
                return (views.geometries.clone(), views.used.clone());
            }
            // Stationary typing bumps `generation` without changing page count, page geometry
            // or used heights. Reuse the exact same `Arc`s so `MetricsCache`'s `Arc::ptr_eq`
            // stays hot and skips rebuilding `Metrics` in O(pages) on every keystroke.
            if known == views.known {
                let (start, end) =
                    if views.generation.wrapping_add(1) == generation && changed_from <= known {
                        (changed_from, changed_to.unwrap_or(known).min(known))
                    } else {
                        (0, known)
                    };
                let layout = self
                    .layout
                    .read()
                    .unwrap_or_else(|error| error.into_inner());
                let unchanged = (start..end).all(|page| {
                    layout.physical_page_geometry(page) == views.geometries[page]
                        && layout.page_used_height(page).to_bits() == views.used[page].to_bits()
                });
                drop(layout);
                if unchanged {
                    views.generation = generation;
                    return (views.geometries.clone(), views.used.clone());
                }
            }
        }
        // A prefix that the latest generation did not touch can be copied. The first case is
        // pagination appending pages; the second is an edit deep in the document.
        let reuse_from = slot.as_ref().and_then(|views| {
            if views.generation == generation {
                Some(views.known.min(known))
            } else if views.generation.wrapping_add(1) == generation
                && changed_from > 0
                && changed_from <= known
            {
                // Only the immediately preceding publish is safe: if several edits happened
                // since these vectors were built, `changed_from` describes just the latest one.
                Some(changed_from.min(views.known))
            } else {
                None
            }
        });
        if let Some(reuse_from) = reuse_from
            && let Some(views) = slot.as_ref()
            && reuse_from > 0
        {
            let layout = self
                .layout
                .read()
                .unwrap_or_else(|error| error.into_inner());
            let mut geometries = Vec::with_capacity(known);
            let mut used = Vec::with_capacity(known);
            geometries.extend_from_slice(&views.geometries[..reuse_from]);
            used.extend_from_slice(&views.used[..reuse_from]);
            for page in reuse_from..known {
                geometries.push(layout.physical_page_geometry(page));
                used.push(layout.page_used_height(page));
            }
            drop(layout);
            let geometries: Arc<[PageGeometry]> = geometries.into();
            let used: Arc<[f32]> = used.into();
            *slot = Some(PageViews {
                generation,
                known,
                geometries: geometries.clone(),
                used: used.clone(),
            });
            return (geometries, used);
        }
        let layout = self
            .layout
            .read()
            .unwrap_or_else(|error| error.into_inner());
        let geometries: Arc<[PageGeometry]> = (0..known)
            .map(|page| layout.physical_page_geometry(page))
            .collect::<Vec<_>>()
            .into();
        let used: Arc<[f32]> = (0..known)
            .map(|page| layout.page_used_height(page))
            .collect::<Vec<_>>()
            .into();
        drop(layout);
        *slot = Some(PageViews {
            generation,
            known,
            geometries: geometries.clone(),
            used: used.clone(),
        });
        (geometries, used)
    }

    /// Hash of what page `page` shows, once it is paginated (thumbnail cache key).
    pub fn page_content_hash(&self, page: usize) -> Option<u64> {
        let layout = self.layout.read().unwrap_or_else(|e| e.into_inner());
        layout.page_content_hash(page)
    }

    /// Page `page` rendered `width_px` device pixels wide, as straight RGBA (the page is
    /// opaque, so premultiplied and straight are the same). `None` until it is paginated.
    pub fn render_thumbnail(&mut self, page: usize, width_px: u32) -> Option<(u32, u32, Vec<u8>)> {
        let layout = self.layout.read().unwrap_or_else(|e| e.into_inner());
        if page >= layout.page_count() {
            return None;
        }
        let geometry = layout.physical_page_geometry(page);
        let scale = width_px.max(8) as f32 / geometry.width_pt.max(1.0);
        self.thumbs.set_antialias(antialias());
        let pixmap = self.thumbs.render_page(&layout, page, scale)?;
        let (width, height) = (pixmap.width(), pixmap.height());
        let mut pixels = pixmap.take();
        crate::pagetheme::apply(page_theme(), &mut pixels);
        Some((width, height, pixels))
    }

    /// The displayed page number of a block, once pagination has reached it.
    /// 0-based index of the physical page the caret is on, once that page is paginated.
    /// "Use Current Page" for page numbering starts from this, not from the viewport middle.
    pub fn caret_page_index(&self) -> Option<usize> {
        let block = self.editor.caret().block;
        let index = self.document().index_of(block)?;
        let layout = self.layout.read().unwrap_or_else(|e| e.into_inner());
        (index < layout.paragraph_count()).then(|| layout.page_of_para(index))
    }

    /// The page index each of the paragraphs with these ids begins on, in one pass (see
    /// [`LayoutState::page_indices_of_blocks`]).
    pub fn page_indices_of_blocks(&self, ids: &std::collections::HashSet<u64>) -> Vec<usize> {
        let layout = self.layout.read().unwrap_or_else(|e| e.into_inner());
        layout.page_indices_of_blocks(ids)
    }

    pub fn page_number_of_block(&self, block: libertum_model::BlockId) -> Option<u32> {
        let layout = self.layout.read().unwrap_or_else(|e| e.into_inner());
        layout.page_number_of_block(block.0)
    }

    /// Calls back into the page map once the background pass has finished: `{pages}` fields
    /// (and the total in the page-number pill) are only final then, so pages whose furniture
    /// shows them are repainted with the exact count.
    pub fn pagination_finished(&mut self) {
        let layout = self.layout.read().unwrap_or_else(|e| e.into_inner());
        self.source.pages.finish(&layout);
    }

    /// Read access to the editor (selection, formatting summary). Changes go through
    /// [`edit`](Self::edit) so layout stays in sync.
    /// This open document's id for MCP clients.
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn style_epoch(&self) -> u64 {
        self.style_epoch
    }

    pub fn editor(&self) -> &Editor {
        &self.editor
    }

    /// The model document, for saving.
    pub fn document(&self) -> &Document {
        self.editor.document()
    }

    /// Turns the pageless view on or off. In the pageless view the document is one endless
    /// column as wide as its own paper. Off, it is pages as the document's page setup says.
    ///
    /// The column width changes, so this is a whole-document action like a page-setup change:
    /// the first screenful is laid out here and the rest in the background.
    pub fn set_pageless(&mut self, on: bool) {
        if on == self.pageless {
            return;
        }
        self.pageless = on;
        self.fixed_geometry = if on {
            Some(pageless_geometry(self.document()))
        } else {
            None
        };
        let geometry = self
            .fixed_geometry
            .unwrap_or_else(|| PageGeometry::from_setup(&self.document().page_setup()));
        {
            let mut layout = self.layout.write().unwrap_or_else(|e| e.into_inner());
            // Order matters: dropping the section margins first, then the furniture, then the
            // geometry, so nothing re-reserves room for a header the view no longer draws.
            layout.set_ignore_section_margins(on);
            layout.set_pageless(on);
            layout.set_geometry(geometry);
            layout.paginate_until(FIRST_SCREEN_PAGES);
            self.source.pages.refresh(&layout);
        }
        self.geometry = geometry;
        self.estimated_pages = estimated_pages_for(self.chars, &geometry);
        self.restart_paginator();
    }

    /// Paginates the whole document now (tests: the app does it on a worker).
    #[cfg(test)]
    pub fn paginate_everything(&mut self) {
        let mut layout = self.layout.write().unwrap_or_else(|e| e.into_inner());
        layout.paginate_all();
        // Publish the result to the page map, as the background paginator does, so that
        // `page_total()` is exact and cannot race that thread (it was an intermittent failure).
        self.source.pages.refresh(&layout);
    }

    /// List markers drawn on page `page` (tests).
    #[cfg(test)]
    pub fn markers_on(&self, page: usize) -> Vec<String> {
        let layout = self.layout.read().unwrap_or_else(|e| e.into_inner());
        layout
            .page_decorations(page)
            .into_iter()
            .filter_map(|d| match d {
                libertum_layout::Decoration::Text { text, .. } => Some(text),
                libertum_layout::Decoration::Leader { .. }
                | libertum_layout::Decoration::Rect { .. }
                | libertum_layout::Decoration::Image { .. } => None,
            })
            .collect()
    }

    /// The font families installed on this machine, from the layout engine's collection.
    pub fn font_families(&self) -> Vec<std::sync::Arc<str>> {
        self.layout
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .font_families()
    }

    pub fn word_count(&self) -> usize {
        self.word_count
    }

    /// The 1-based footnote number of paragraph `block`'s first footnote, using the
    /// layout state's O(1) index cache when available.
    pub fn footnote_number(&self, block: BlockId) -> Option<u32> {
        let p = self.editor.document().paragraph(block)?;
        if !p
            .notes()
            .iter()
            .any(|n| n.kind == libertum_model::NoteKind::Footnote)
        {
            return None;
        }
        self.layout
            .read()
            .ok()
            .and_then(|st| st.footnote_number_of_block(block.0))
            .or_else(|| self.editor.footnote_number(block))
    }

    /// Runs an editor command and synchronises layout, page hashes and word count.
    pub fn edit(
        &mut self,
        command: impl FnOnce(&mut Editor) -> Result<ChangeSet, EditorError>,
    ) -> Result<(), EditorError> {
        // Compare mode reads the document; its own reverts use `edit_unlocked`.
        if self.read_only {
            return Ok(());
        }
        self.edit_unlocked(command)
    }

    /// Applies an edit even while the view is read-only (compare mode's "Revert to posted").
    pub fn edit_unlocked(
        &mut self,
        command: impl FnOnce(&mut Editor) -> Result<ChangeSet, EditorError>,
    ) -> Result<(), EditorError> {
        let started = Instant::now();
        let change = command(&mut self.editor)?;
        self.sync(change);
        perf::edit_synced(started);
        Ok(())
    }

    /// Applies a change set to the layout incrementally. Text-only edits replace the dirty
    /// paragraphs. Structural edits reconcile the paragraph list with the model in order.
    fn sync(&mut self, change: ChangeSet) {
        if change.is_empty() {
            return;
        }
        if !change.styles.is_empty() || change.all_styles {
            self.style_epoch += 1;
        }
        let epoch = self.style_epoch;
        let doc = self.editor.document();
        let language = doc.sections.first().and_then(|s| s.language.as_deref());
        let language2 = doc.sections.first().and_then(|s| s.language2.as_deref());
        let vertical = !self.pageless && doc.sections.first().is_some_and(|s| s.vertical);
        // Every new or changed paragraph gets a snapshot, so a player that is inserted, pasted or
        // brought back by an undo is seen here.
        let has_players = std::cell::Cell::new(self.has_players);
        let snap = |p: &libertum_model::Paragraph| {
            if !has_players.get() && holds_player(p) {
                has_players.set(true);
            }
            let mut s = ParagraphSnapshot::from_model(p, &doc.styles, language);
            s.add_language(language2);
            s.set_vertical(vertical);
            s.version = s.version.wrapping_add(epoch << STYLE_EPOCH_SHIFT);
            s
        };
        let mut relayout = false;
        {
            let mut layout = perf::timed("sync.lock", || {
                self.layout.write().unwrap_or_else(|e| e.into_inner())
            });
            let pages_before = layout.page_count();
            if layout.is_complete() {
                // Should this edit drop pages, the scroll area keeps its length meanwhile.
                self.estimated_pages = pages_before;
            }
            // Where the first edited paragraph is before the edit lands: a paragraph that grows
            // can be pushed to the next page (widow/orphan or keep-together rules), and the page
            // it leaves has changed even though the paragraph is no longer on it.
            let page_before = change
                .dirty
                .iter()
                .filter_map(|id| doc.index_of(*id))
                .min()
                .map(|index| layout.page_of_para(index));
            // Structural edits can renumber lists after them.
            let mut relabel = change.structural;
            let mut lists_changed = false;
            // Set by an edit that re-paginated only up to a page it already had.
            let mut converged_to: Option<usize> = None;
            let mut min_stats_first: Option<usize> = None;
            let mut track_rebuilt = |rebuilt_to: &mut Option<usize>,
                                     stats: Option<libertum_layout::PaginationStats>,
                                     has_notes: bool| {
                if let Some(s) = stats {
                    let first = min_stats_first.map_or(s.first_page, |m| m.min(s.first_page));
                    min_stats_first = Some(first);
                }
                *rebuilt_to = match (*rebuilt_to, stats) {
                    (Some(to), Some(s)) if s.converged && !has_notes => {
                        Some(to.max(s.first_page + s.pages_rebuilt))
                    }
                    _ => None,
                };
            };
            // Whether pages past the edited one show other notes: later numbers move when a note
            // comes, goes or changes kind, and endnotes are at the end of the document.
            let renumbers = |old: &[NoteSnapshot], new: &[NoteSnapshot]| {
                old.len() != new.len()
                    || old.iter().zip(new).any(|(old, new)| {
                        old.kind != new.kind
                            || (old.kind == NoteKind::Endnote
                                && (old.text != new.text || old.spans != new.spans))
                    })
            };
            if change.structural {
                // Drop blocks the document no longer has, from the back.
                let tables = if doc.has_tables() || !layout.tables().is_empty() {
                    table_snapshots(doc)
                } else {
                    Vec::new()
                };
                let id_at = |index: usize| Some(doc.paragraph_at(index)?.id.0);
                let changed_table = layout.first_changed_table(&tables, id_at);
                // Paragraphs come and go only between the start and the end that both lists
                // share, so only that part is compared by id.
                let (count, new_count) = (layout.paragraph_count(), doc.paragraph_count());
                let same = |(old, id): &(&ParagraphSnapshot, BlockId)| old.id == id.0;
                let before = layout.paragraphs().iter().zip(doc.paragraph_ids());
                let before = before.take_while(same).count();
                let after = layout.paragraphs().iter().rev();
                let after = after.zip(doc.paragraph_ids().rev());
                let after = after.take(count.min(new_count) - before);
                let after = after.take_while(same).count();
                let between = before..new_count - after;
                // Each paragraph that comes or goes above a table moves all of its cells.
                let few = if layout.tables().is_empty() {
                    BULK_PARAGRAPHS
                } else {
                    BULK_ABOVE_TABLES
                };
                let bulk = changed_table.is_some()
                    || change.dirty.len() > BULK_PARAGRAPHS
                    || count.abs_diff(new_count) > few;
                let mut rebuilt_to = (!bulk).then_some(0usize);
                // The changed paragraphs on either side of it.
                let mut beside: Vec<_> = change
                    .dirty
                    .iter()
                    .filter_map(|id| Some((doc.index_of(*id)?, *id)))
                    .filter(|(index, _)| !between.contains(index))
                    .collect();
                beside.sort_unstable();
                if bulk {
                    // A long paste, a deletion of many paragraphs, a change to a table, and
                    // their undo: the list is rebuilt once and the background pass lays the pages
                    // out, instead of re-paginating after each paragraph on this thread.
                    let same_list = before == count && before == new_count;
                    let (mut from, mut to) = (between.start, between.end);
                    if let (Some((first, _)), Some((last, _))) = (beside.first(), beside.last()) {
                        from = if same_list { *first } else { from.min(*first) };
                        to = if same_list {
                            last + 1
                        } else {
                            to.max(last + 1)
                        };
                    }
                    let replaced = from..count + to - new_count;
                    let old: std::collections::HashMap<_, _> = layout.paragraphs()
                        [replaced.clone()]
                    .iter()
                    .map(|p| (p.id, (p.list_label.clone(), p.upright)))
                    .collect();
                    let ids = doc.paragraph_ids().skip(from).take(to - from);
                    let new = ids.filter_map(|id| doc.paragraph(id)).map(|p| {
                        let mut snapshot = snap(p);
                        if let Some((label, upright)) = old.get(&snapshot.id) {
                            snapshot.list_label = label.clone();
                            snapshot.upright = *upright;
                        }
                        snapshot
                    });
                    let first = changed_table.map_or(from, |table| table.min(from));
                    layout.splice_deferred(replaced, new.collect(), tables, first);
                    relayout = true;
                } else {
                    for i in (before..count - after).rev() {
                        let id = layout.paragraphs()[i].id;
                        if doc.paragraph(BlockId(id)).is_none() {
                            let had_notes = !layout.paragraphs()[i].notes.is_empty();
                            let stats = layout.remove_paragraph(i);
                            track_rebuilt(&mut rebuilt_to, stats, had_notes);
                        }
                    }
                    // Insert the new paragraphs in order (those in table cells included), then
                    // replace the changed ones. The rest need no snapshot. `relabel` is already
                    // set for a structural edit.
                    let inside = doc.paragraph_ids().enumerate();
                    let inside = inside.skip(between.start).take(between.len());
                    for (index, id) in inside.chain(beside) {
                        let same = layout.paragraphs().get(index).map(|s| s.id) == Some(id.0);
                        if same && !change.dirty.contains(&id) {
                            continue;
                        }
                        let Some(p) = doc.paragraph(id) else {
                            continue;
                        };
                        let mut snapshot = snap(p);
                        let mut notes = !snapshot.notes.is_empty();
                        if let Some(old) = layout.paragraphs().get(index)
                            && old.id == snapshot.id
                        {
                            snapshot.list_label = old.list_label.clone();
                            notes = renumbers(&old.notes, &snapshot.notes);
                        }
                        if same {
                            let stats = layout.replace_paragraph(index, snapshot);
                            track_rebuilt(&mut rebuilt_to, stats, notes);
                        } else {
                            let s = layout.insert_paragraph(index, snapshot);
                            track_rebuilt(&mut rebuilt_to, Some(s), notes);
                        }
                    }
                }
                converged_to = rebuilt_to;
            } else if change.dirty.len() > BULK_PARAGRAPHS {
                // Select All then Bold, and the like: swap every snapshot in and leave the
                // pagination to the background pass instead of repaginating once per paragraph
                // on this thread (1.6 s at 500 pages, measured).
                let mut items = Vec::with_capacity(change.dirty.len());
                for id in &change.dirty {
                    if let (Some(index), Some(p)) = (doc.index_of(*id), doc.paragraph(*id)) {
                        let mut snapshot = snap(p);
                        if let Some(old) = layout.paragraphs().get(index) {
                            relabel |= old.list != snapshot.list;
                            snapshot.list_label = old.list_label.clone();
                        }
                        items.push((index, snapshot));
                    }
                }
                relayout |= layout.replace_paragraphs_deferred(items);
            } else {
                // Where re-pagination stopped, when every edit converged on a break the layout
                // already had: the pages after it are untouched, so they are not re-hashed.
                let mut rebuilt_to = Some(0usize);
                for id in &change.dirty {
                    if let (Some(index), Some(p)) = (doc.index_of(*id), doc.paragraph(*id)) {
                        let mut snapshot = snap(p);
                        // Footnote numbers can change on pages far after the edit.
                        let mut notes = !snapshot.notes.is_empty();
                        if let Some(old) = layout.paragraphs().get(index) {
                            // Typing in a list item keeps its number; a list change renumbers.
                            relabel |= old.list != snapshot.list;
                            snapshot.list_label = old.list_label.clone();
                            notes = renumbers(&old.notes, &snapshot.notes);
                        }
                        let stats = perf::timed("sync.replace", || {
                            layout.replace_paragraph(index, snapshot)
                        });
                        track_rebuilt(&mut rebuilt_to, stats, notes);
                    }
                }
                converged_to = rebuilt_to;
            }
            if change.all_styles {
                // The document defaults changed: every paragraph re-resolves.
                let all: Vec<(usize, ParagraphSnapshot)> = doc
                    .paragraphs()
                    .enumerate()
                    .map(|(i, p)| {
                        let mut s = snap(p);
                        s.list_label = layout
                            .paragraphs()
                            .get(i)
                            .and_then(|old| old.list_label.clone());
                        (i, s)
                    })
                    .collect();
                relayout |= layout.replace_paragraphs_deferred(all);
            } else if !change.styles.is_empty() {
                // Every paragraph using a changed style (or one based on it) re-resolves.
                // O(paragraphs), but only for an explicit style change, never for typing.
                let styles = &doc.styles;
                let restyled: Vec<(usize, ParagraphSnapshot)> = doc
                    .paragraphs()
                    .enumerate()
                    .filter(|(_, p)| {
                        change
                            .styles
                            .iter()
                            .any(|s| styles.inherits_from(p.props.style, *s))
                    })
                    .map(|(i, p)| (i, snap(p)))
                    .collect();
                if restyled.len() > BULK_PARAGRAPHS {
                    relayout |= layout.replace_paragraphs_deferred(restyled);
                } else {
                    layout.replace_paragraphs(restyled);
                    converged_to = None;
                }
            }
            if relabel {
                // One O(paragraphs) numbering pass, only after a structural or list change.
                let labels = doc.list_labels();
                let changed: Vec<(usize, ParagraphSnapshot)> = layout
                    .paragraphs()
                    .iter()
                    .zip(labels)
                    .enumerate()
                    .filter(|(_, (s, label))| s.list_label != *label)
                    .map(|(i, (s, label))| {
                        let mut s = s.clone();
                        s.list_label = label;
                        (i, s)
                    })
                    .collect();
                if !changed.is_empty() {
                    lists_changed = true;
                    layout.replace_paragraphs(changed);
                }
            }
            if change.all_styles {
                // The document defaults changed: header and footer text follows them.
                let style = doc.styles.defaults.clone();
                relayout |= layout.set_furniture_style(&style);
            }
            if change.sections {
                // The model owns page setup now; a change rebuilds pagination from scratch
                // (explicit action, so O(document) is allowed) and the first screenful is
                // laid out here so the canvas has something to draw straight away.
                let geometry = self
                    .fixed_geometry
                    .unwrap_or_else(|| PageGeometry::from_setup(&doc.page_setup()));
                if geometry != self.geometry {
                    layout.set_geometry(geometry);
                    self.geometry = geometry;
                    self.estimated_pages = estimated_pages_for(self.chars, &geometry);
                    relayout = true;
                }
                // A header or footer taller than the margins re-paginates too.
                relayout |= layout.set_sections(doc.sections.clone());
                // Whole-document page numbering: only numbers and decorations change.
                layout.set_numbering(doc.page_numbering());
            }
            if change.sections {
                // Header/footer edits can add or remove a `{pages}` field.
                self.final_page_fields = layout.has_final_page_fields();
            }
            if change.dirty.iter().any(|id| {
                doc.paragraph(*id)
                    .is_some_and(|p| p.props.toc_target.is_some())
            }) {
                // A generated contents entry was edited or inserted.
                self.final_page_fields = true;
            }
            if relayout {
                // The first screenful is laid out here so the canvas has something to draw
                // straight away; the background pass catches up.
                // It starts where the edit is: the pages before it still stand.
                let kept = layout.page_count();
                min_stats_first = Some(min_stats_first.map_or(kept, |first| first.min(kept)));
                layout.paginate_until(kept + FIRST_SCREEN_PAGES);
            }
            let pages_after = layout.page_count();
            let page_after = change
                .dirty
                .iter()
                .filter_map(|id| doc.index_of(*id))
                .min()
                .map_or(0, |index| layout.page_of_para(index));
            // The earlier of where the paragraph was and where it is, less one page for a
            // paragraph kept with the one before it.
            let mut first_page = page_before
                .map_or(page_after, |before| before.min(page_after))
                .saturating_sub(1);
            if let Some(stats_first) = min_stats_first {
                first_page = first_page.min(stats_first);
            }
            let to = converged_to.filter(|_| !relayout).map(|t| t + 1);
            let toc_stale = self.final_page_fields
                && doc.has_toc()
                && range_has_heading(&layout, doc, first_page..to.unwrap_or(pages_after));
            // Pages before the edit cannot change unless `{pages}` count changed, a TOC target
            // could have moved, or layout-wide structure/styles changed. When `to` is `None`
            // (for example, typing on the document's last page), `refresh_range` still starts
            // at `first_page` and only hashes through the end.
            let whole_document =
                change.sections || change.all_styles || !change.styles.is_empty() || lists_changed;
            perf::timed("sync.hashes", || {
                if whole_document {
                    self.source.pages.refresh(&layout);
                } else {
                    // One page of slack past where re-pagination stopped. An edit on the first
                    // page starts at page 0 too, and still stops where re-pagination did.
                    self.source.pages.refresh_range(&layout, first_page, to);
                    if self.final_page_fields && (pages_after != pages_before || toc_stale) {
                        self.source.pages.refresh_final(&layout);
                    }
                }
            });
        }
        self.has_players = has_players.get();
        if relayout {
            self.restart_paginator();
        }
        self.word_count = doc.word_count();
    }

    /// Retires the running paginator and starts a fresh one on the current layout state. A
    /// page-setup change drops every page, so the background pass must run again from page 0.
    fn restart_paginator(&self) {
        self.paginate_epoch.fetch_add(1, Ordering::AcqRel);
        spawn_paginator(
            self.layout.clone(),
            self.source.pages.clone(),
            self.events.clone(),
            self.paginate_epoch.clone(),
            self.source.pace.clone(),
            self.estimated_pages,
        );
    }

    pub fn undo(&mut self) -> Result<bool, EditorError> {
        match self.editor.undo()? {
            Some(change) => {
                self.sync(change);
                Ok(true)
            }
            None => Ok(false),
        }
    }

    pub fn redo(&mut self) -> Result<bool, EditorError> {
        match self.editor.redo()? {
            Some(change) => {
                self.sync(change);
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// Plain-text copy of the selection.
    pub fn copy(&self) -> Option<String> {
        self.editor.copy()
    }

    /// The selection with its formatting, links, notes and pictures, for pasting back inside
    /// Libertum.
    pub fn copy_clip(&self) -> Option<libertum_editor::Clip> {
        self.editor.copy_clip()
    }

    /// Plain-text cut of the selection.
    pub fn cut(&mut self) -> Result<Option<String>, EditorError> {
        if self.read_only {
            return Ok(None);
        }
        let Some(text) = self.editor.copy() else {
            return Ok(None);
        };
        let change = self.editor.delete_forward()?;
        self.sync(change);
        Ok(Some(text))
    }

    /// Maps a page point to the model block under it.
    pub fn hit_test(&self, page: usize, x_pt: f32, y_pt: f32) -> Option<(BlockId, usize)> {
        let (x_pt, y_pt) = {
            let layout = self.layout.read().unwrap_or_else(|e| e.into_inner());
            sheet_to_layout(&layout, page, x_pt, y_pt)
        };
        self.hit_test_layout(page, x_pt, y_pt)
    }

    /// [`hit_test`](Self::hit_test) for a point already in the layout page's own coordinates
    /// (the turned page, for vertical text): what the caret movement works in.
    fn hit_test_layout(&self, page: usize, x_pt: f32, y_pt: f32) -> Option<(BlockId, usize)> {
        let layout = self.layout.read().unwrap_or_else(|e| e.into_inner());
        let hit = layout.hit_test(page, x_pt, y_pt)?;
        let id = layout.paragraphs().get(hit.para)?.id;
        Some((BlockId(id), hit.byte_offset))
    }

    /// The rectangles of the pictures drawn on `page`, in page points, in drawing order
    /// (tests aim the pointer with these).
    #[cfg(test)]
    pub fn image_rects(&self, page: usize) -> Vec<(f32, f32, f32, f32)> {
        let layout = self.layout.read().unwrap_or_else(|e| e.into_inner());
        layout
            .image_decorations(page)
            .into_iter()
            .filter_map(|decoration| match decoration {
                libertum_layout::Decoration::Image {
                    x,
                    y,
                    width,
                    height,
                    ..
                } => Some(rect_on_sheet(&layout, page, (x, y, width, height))),
                _ => None,
            })
            .collect()
    }

    /// The paragraphs that have a line on `pages`, plus the caret's paragraph. Spelling
    /// checks these only, so a 500-page document never pays for the whole text on a keystroke.
    pub fn visible_paragraphs(&self, pages: std::ops::Range<usize>) -> Vec<(BlockId, String)> {
        let layout = self.layout.read().unwrap_or_else(|e| e.into_inner());
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        let mut push = |index: usize, seen: &mut std::collections::HashSet<usize>| {
            if seen.insert(index)
                && let Some(snapshot) = layout.paragraphs().get(index)
            {
                out.push((BlockId(snapshot.id), snapshot.text.clone()));
            }
        };
        for page in pages {
            let Some(page) = layout.pages().get(page) else {
                continue;
            };
            push(page.start.para, &mut seen);
            for slice in &page.slices {
                push(slice.para, &mut seen);
            }
        }
        let caret = self.editor.caret().block;
        if let Some(index) = self.editor.document().index_of(caret) {
            push(index, &mut seen);
        }
        out
    }

    /// The line rectangles covered by a byte range in one paragraph, for overlays such as
    /// spelling underlines.
    pub fn range_rects(&self, block: BlockId, start: usize, end: usize) -> Vec<SelectionRect> {
        let Some(index) = self.editor.document().index_of(block) else {
            return Vec::new();
        };
        let layout = self.layout.read().unwrap_or_else(|e| e.into_inner());
        layout
            .selection_rects(index, start..end)
            .into_iter()
            .map(|rect| selection_on_sheet(&layout, rect))
            .collect()
    }

    /// The image under a page point, with the paragraph that holds it and its index there:
    /// for the context menu, so rights-clicking a picture acts on that picture rather than
    /// on the first one in the paragraph.
    pub fn image_at(&self, page: usize, x_pt: f32, y_pt: f32) -> Option<(BlockId, usize)> {
        let (block, _) = self.hit_test(page, x_pt, y_pt)?;
        let paragraph = self.editor.document().paragraph(block)?;
        if paragraph.images().is_empty() {
            return None;
        }
        let hash = {
            let layout = self.layout.read().unwrap_or_else(|e| e.into_inner());
            let (x_pt, y_pt) = sheet_to_layout(&layout, page, x_pt, y_pt);
            layout
                .image_decorations(page)
                .into_iter()
                .find_map(|decoration| match decoration {
                    libertum_layout::Decoration::Image {
                        media,
                        x,
                        y,
                        width,
                        height,
                        ..
                    } if x_pt >= x && x_pt <= x + width && y_pt >= y && y_pt <= y + height => {
                        Some(media.hash())
                    }
                    _ => None,
                })
        };
        // Match the decoration back to the paragraph's images by image bytes. Two uses of the
        // same image in one paragraph pick the first, which is the best the model can say.
        let index = hash.and_then(|hash| {
            paragraph
                .images()
                .iter()
                .position(|image| image.media.hash() == hash)
        })?;
        Some((block, index))
    }

    /// The music players on `pages`, in page points on the sheet. A player is a picture one
    /// text line wide and [`PLAYER_ASPECT`] times as wide as high whose paragraph holds an audio link.
    pub fn players_on(&self, pages: std::ops::Range<usize>) -> Vec<PlayerSpot> {
        if !self.has_players {
            return Vec::new();
        }
        let generation = self.source.pages.generation();
        let revision = self.editor.document().revision();
        if let Some(cached) = lock(&self.players_cache).as_ref()
            && cached.generation == generation
            && cached.revision == revision
            && cached.pages == pages
        {
            return cached.spots.clone();
        }
        /// A picture that is shaped like a player: its page, rectangle and image hash.
        type Candidate = (usize, (f32, f32, f32, f32), u64);
        let candidates: Vec<Candidate> = {
            let layout = self.layout.read().unwrap_or_else(|e| e.into_inner());
            pages
                .clone()
                .flat_map(|page| {
                    layout
                        .image_decorations(page)
                        .into_iter()
                        .filter_map(|decoration| match decoration {
                            libertum_layout::Decoration::Image {
                                media,
                                x,
                                y,
                                width,
                                height,
                                ..
                            } if height > 1.0 && (width / height - PLAYER_ASPECT).abs() < 0.25 => {
                                Some((
                                    page,
                                    rect_on_sheet(&layout, page, (x, y, width, height)),
                                    media.hash(),
                                ))
                            }
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                })
                .collect()
        };
        let spots: Vec<PlayerSpot> = candidates
            .into_iter()
            .filter_map(|(page, (x, y, width, height), hash)| {
                let (block, _) = self.hit_test(page, x + width / 2.0, y + height / 2.0)?;
                let paragraph = self.editor.document().paragraph(block)?;
                let image = paragraph.images().iter().find(|image| {
                    image.media.hash() == hash
                        && image
                            .link()
                            .is_some_and(|link| link.kind == libertum_model::MediaKind::Audio)
                })?;
                let link = image.link()?;
                Some(PlayerSpot {
                    page,
                    x,
                    y,
                    width,
                    height,
                    url: link.url,
                    title: image.alt.clone(),
                })
            })
            .collect();
        *lock(&self.players_cache) = Some(PlayersCache {
            generation,
            revision,
            pages,
            spots: spots.clone(),
        });
        spots
    }

    /// The player under a page point, if any.
    pub fn player_at(&self, page: usize, x_pt: f32, y_pt: f32) -> Option<PlayerSpot> {
        self.players_on(page..page + 1).into_iter().find(|spot| {
            x_pt >= spot.x
                && x_pt <= spot.x + spot.width
                && y_pt >= spot.y
                && y_pt <= spot.y + spot.height
        })
    }

    /// Caret rectangle in page coordinates, for the canvas overlay.
    pub fn caret_rect(&self) -> Option<CaretRect> {
        let caret = self.editor.caret();
        let index = self.editor.document().index_of(caret.block)?;
        let layout = self.layout.read().unwrap_or_else(|e| e.into_inner());
        layout
            .caret_rect(index, caret.offset, 1.0)
            .map(|rect| caret_on_sheet(&layout, rect))
    }

    /// How the caret should look: leaning like italic text and heavier like bold text, as the
    /// text typed at the caret will be (the toolbar's bold and italic state, pending toggles
    /// included).
    pub fn caret_style(&self) -> crate::canvas::CaretStyle {
        let summary = self.editor.char_summary();
        let bold = summary.is_bold() == Some(true);
        let slant_deg = if summary.italic == Some(true) {
            let caret = self.editor.caret();
            let layout = self.layout.read().unwrap_or_else(|e| e.into_inner());
            self.editor
                .document()
                .index_of(caret.block)
                .and_then(|index| layout.caret_slant(index, caret.offset))
                // Italic is chosen but the text before the caret is upright: the new text will
                // be slanted at the synthetic angle, unless its font has an italic face.
                .unwrap_or(crate::canvas::FALLBACK_SLANT_DEG)
        } else {
            0.0
        };
        crate::canvas::CaretStyle { bold, slant_deg }
    }

    /// A thin bar at a text position, in page coordinates: where compare mode marks removed
    /// text.
    pub fn position_rect(&self, block: BlockId, offset: usize) -> Option<CaretRect> {
        let index = self.editor.document().index_of(block)?;
        let layout = self.layout.read().unwrap_or_else(|e| e.into_inner());
        layout
            .caret_rect(index, offset, 2.0)
            .map(|rect| caret_on_sheet(&layout, rect))
    }

    /// The line box the caret is on, in page coordinates (see `LayoutState::line_rect`).
    /// The caret is in a table cell that stays upright on a vertical page: its text is
    /// horizontal, so Up and Down step between lines as on any page.
    pub fn caret_in_upright_cell(&self) -> bool {
        let caret = self.editor.caret();
        let Some(index) = self.editor.document().index_of(caret.block) else {
            return false;
        };
        self.layout
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .paragraph_is_upright(index)
    }

    /// Up or Down inside an upright table, worked out on the sheet.
    fn move_vertical_upright(&mut self, direction: i32, extend: bool) -> bool {
        let Some(line) = self.caret_line_rect() else {
            return false;
        };
        let (line, page) = {
            let layout = self.layout.read().unwrap_or_else(|e| e.into_inner());
            let page = line.page;
            let on_sheet = rect_on_sheet(&layout, page, (line.x, line.y, line.width, line.height));
            (on_sheet, page)
        };
        let x = self.editor.preferred_x().unwrap_or(line.0);
        let neighbour = {
            let layout = self.layout.read().unwrap_or_else(|e| e.into_inner());
            layout.neighbour_line_y(page, x, line.1, line.1 + line.3, direction, true)
        };
        let Some(y) = neighbour else {
            return false;
        };
        let (lx, ly) = {
            let layout = self.layout.read().unwrap_or_else(|e| e.into_inner());
            sheet_to_layout(&layout, page, x, y)
        };
        let Some((block, offset)) = self.hit_test_layout(page, lx, ly) else {
            return false;
        };
        self.editor
            .set_caret_vertical(DocPosition { block, offset }, extend, x);
        true
    }

    fn caret_line_rect(&self) -> Option<CaretRect> {
        let caret = self.editor.caret();
        let index = self.editor.document().index_of(caret.block)?;
        let layout = self.layout.read().unwrap_or_else(|e| e.into_inner());
        layout.line_rect(index, caret.offset)
    }

    /// Selection highlight rectangles in page coordinates, one entry per visual line.
    pub fn selection_rects(&self) -> Vec<SelectionRect> {
        self.selection_rects_within(None)
    }

    /// The highlight rectangles of the part of the selection on `pages` only. The canvas
    /// asks for this every frame. With the whole of a long document selected, walking every
    /// selected paragraph took a layout per paragraph each time (and starved the paginator).
    pub fn selection_rects_on(&self, pages: std::ops::Range<usize>) -> Vec<SelectionRect> {
        self.selection_rects_within(Some(pages))
    }

    fn selection_rects_within(&self, pages: Option<std::ops::Range<usize>>) -> Vec<SelectionRect> {
        let Some((start, end)) = self.editor.ordered_selection() else {
            return Vec::new();
        };
        if start == end {
            return Vec::new();
        }
        let doc = self.editor.document();
        let (Some(si), Some(ei)) = (doc.index_of(start.block), doc.index_of(end.block)) else {
            return Vec::new();
        };
        let layout = self.layout.read().unwrap_or_else(|e| e.into_inner());
        let (mut first, mut last) = (si, ei);
        if let Some(pages) = pages {
            // Only the paragraphs that have a line on these pages (paginated so far).
            let laid_out = layout.pages();
            let (from, to) = (
                pages.start.min(laid_out.len()),
                pages.end.min(laid_out.len()),
            );
            if from >= to {
                return Vec::new();
            }
            let lowest = laid_out[from]
                .slices
                .iter()
                .map(|slice| slice.para)
                .chain(std::iter::once(laid_out[from].start.para))
                .min()
                .unwrap_or(0);
            let highest = laid_out[to - 1]
                .slices
                .iter()
                .map(|slice| slice.para)
                .chain(std::iter::once(laid_out[to - 1].start.para))
                .max()
                .unwrap_or(0);
            first = first.max(lowest);
            last = last.min(highest);
        }
        let mut out = Vec::new();
        for i in first..=last {
            let Some(snapshot) = layout.paragraphs().get(i) else {
                break;
            };
            let from = if i == si { start.offset } else { 0 };
            let to = if i == ei {
                end.offset
            } else {
                snapshot.text.len()
            };
            out.extend(
                layout
                    .selection_rects(i, from..to)
                    .into_iter()
                    .map(|rect| selection_on_sheet(&layout, rect)),
            );
        }
        out
    }

    /// Places the caret (or extends the selection) from a click in page coordinates.
    pub fn set_caret_from_pointer(
        &mut self,
        page: usize,
        x_pt: f32,
        y_pt: f32,
        extend: bool,
    ) -> bool {
        let Some((block, offset)) = self.hit_test(page, x_pt, y_pt) else {
            return false;
        };
        self.editor.set_caret(DocPosition { block, offset }, extend);
        true
    }

    /// Whether a page point lies on the selected text. A right-click there keeps the selection
    /// for the menu (as in a word processor). One anywhere else moves the caret first.
    pub fn pointer_in_selection(&self, page: usize, x_pt: f32, y_pt: f32) -> bool {
        self.selection_rects_on(page..page + 1).iter().any(|r| {
            r.page == page
                && x_pt >= r.x
                && x_pt <= r.x + r.width
                && y_pt >= r.y
                && y_pt <= r.y + r.height
        })
    }

    /// The link under a page point, if the point is on linked text.
    pub fn link_at_pointer(
        &self,
        page: usize,
        x_pt: f32,
        y_pt: f32,
    ) -> Option<libertum_model::Link> {
        let (block, offset) = self.hit_test(page, x_pt, y_pt)?;
        self.editor
            .document()
            .paragraph(block)?
            .link_at(offset)
            .cloned()
    }

    /// Selects the word under a page point (double-click) and places the caret at its end.
    pub fn select_word_from_pointer(&mut self, page: usize, x_pt: f32, y_pt: f32) -> bool {
        let Some((block, offset)) = self.hit_test(page, x_pt, y_pt) else {
            return false;
        };
        let Some(text) = self.editor.document().paragraph(block).map(|p| p.text()) else {
            return false;
        };
        // A click just past the end of a word must still select that word.
        let start = libertum_editor::prev_word_boundary(text, offset);
        let end = libertum_editor::next_word_boundary(text, start);
        if start == end {
            self.editor.set_caret(DocPosition { block, offset }, false);
            return true;
        }
        self.editor.set_selection(
            DocPosition {
                block,
                offset: start,
            },
            DocPosition { block, offset: end },
        );
        true
    }

    /// Selects the paragraph under a page point (triple-click).
    pub fn select_paragraph_from_pointer(&mut self, page: usize, x_pt: f32, y_pt: f32) -> bool {
        let Some((block, _)) = self.hit_test(page, x_pt, y_pt) else {
            return false;
        };
        let Some(len) = self.editor.document().paragraph(block).map(|p| p.len()) else {
            return false;
        };
        self.editor.set_selection(
            DocPosition { block, offset: 0 },
            DocPosition { block, offset: len },
        );
        true
    }

    /// Runs a movement command (no layout change, so no re-pagination).
    pub fn move_caret(&mut self, command: impl FnOnce(&mut Editor)) {
        command(&mut self.editor);
    }

    pub fn select_all(&mut self) {
        self.editor.select_all();
    }

    /// Moves the caret one visual line up (`direction < 0`) or down, using the layout to
    /// decide where the previous/next line starts. Crosses page boundaries.
    pub fn move_vertical(&mut self, direction: i32, extend: bool) -> bool {
        if self.caret_in_upright_cell() {
            return self.move_vertical_upright(direction, extend);
        }
        // The whole line box, not the caret: the caret is only as tall as the text, and a
        // step that short can stop in the space between paragraphs and stay on the line.
        let Some(caret) = self.caret_line_rect() else {
            return false;
        };
        // The laid-out text area: header and footer insets may shrink it from the page setup.
        let (top, bottom) = {
            let layout = self.layout.read().unwrap_or_else(|e| e.into_inner());
            let geo = layout.geometry();
            (geo.margins.top, geo.height_pt - geo.margins.bottom)
        };
        let line = caret.height.max(1.0);
        let last_page = self.page_total().saturating_sub(1);
        let mut page = caret.page;
        // Keep the column across short lines: aim for the remembered x, not the caret's.
        let x = self.editor.preferred_x().unwrap_or(caret.x);
        // Aim for the middle of the neighbouring line on this page, wherever it is (the
        // space between paragraphs can be wider than a line); off the page, the next one.
        let neighbour = {
            let layout = self.layout.read().unwrap_or_else(|e| e.into_inner());
            layout.neighbour_line_y(page, x, caret.y, caret.y + line, direction, false)
        };
        if let Some(y) = neighbour {
            let Some((block, offset)) = self.hit_test_layout(page, x, y) else {
                return false;
            };
            self.editor
                .set_caret_vertical(DocPosition { block, offset }, extend, x);
            return true;
        }
        let mut y = if direction > 0 { bottom } else { top - 1.0 };
        if y < top {
            if page > 0 {
                page -= 1;
                y = bottom - line * 0.5;
            } else {
                y = top + line * 0.5;
            }
        } else if y + line > bottom {
            if page < last_page {
                page += 1;
                y = top + line * 0.5;
            } else {
                y = bottom - line;
            }
        }
        let Some((block, offset)) = self.hit_test_layout(page, x, y) else {
            return false;
        };
        self.editor
            .set_caret_vertical(DocPosition { block, offset }, extend, x);
        true
    }
}

/// The layout behind its lock, with a count of the threads waiting for it.
///
/// The background paginator takes the write lock for one chunk of pages after another. The
/// system lock is not fair: a thread that releases it and asks again straight away usually
/// gets it back, so the UI thread and the page renderer could wait for the whole document
/// to paginate (over a second on a few hundred pages) before reading a caret position or
/// drawing a page. Everyone but the paginator announces that it is waiting, and the
/// paginator does not start its next chunk while anyone is: the longest wait is one chunk.
pub(crate) struct SharedLayout {
    lock: RwLock<LayoutState>,
    waiting: std::sync::atomic::AtomicUsize,
    wait_mu: Mutex<()>,
    wait_cv: Condvar,
}

impl SharedLayout {
    fn new(state: LayoutState) -> Self {
        Self {
            lock: RwLock::new(state),
            waiting: std::sync::atomic::AtomicUsize::new(0),
            wait_mu: Mutex::new(()),
            wait_cv: Condvar::new(),
        }
    }

    fn release_waiter(&self) {
        if self.waiting.fetch_sub(1, Ordering::AcqRel) == 1 {
            let _g = self.wait_mu.lock().unwrap_or_else(|e| e.into_inner());
            self.wait_cv.notify_all();
        }
    }

    fn read(&self) -> std::sync::LockResult<std::sync::RwLockReadGuard<'_, LayoutState>> {
        self.waiting.fetch_add(1, Ordering::AcqRel);
        let guard = self.lock.read();
        self.release_waiter();
        guard
    }

    fn write(&self) -> std::sync::LockResult<std::sync::RwLockWriteGuard<'_, LayoutState>> {
        self.waiting.fetch_add(1, Ordering::AcqRel);
        let guard = self.lock.write();
        self.release_waiter();
        guard
    }

    /// The write lock for the background paginator: taken only once nobody else is
    /// waiting for the layout.
    fn write_in_background(
        &self,
    ) -> std::sync::LockResult<std::sync::RwLockWriteGuard<'_, LayoutState>> {
        if self.waiting.load(Ordering::Acquire) > 0 {
            let mut g = self.wait_mu.lock().unwrap_or_else(|e| e.into_inner());
            while self.waiting.load(Ordering::Acquire) > 0 {
                g = self.wait_cv.wait(g).unwrap_or_else(|e| e.into_inner());
            }
        }
        self.lock.write()
    }
}

fn range_has_heading(layout: &LayoutState, doc: &Document, pages: std::ops::Range<usize>) -> bool {
    pages.into_iter().any(|page| {
        layout.pages().get(page).is_some_and(|pg| {
            pg.slices.iter().any(|s| {
                layout.paragraphs().get(s.para).is_some_and(|snap| {
                    doc.paragraph(BlockId(snap.id))
                        .is_some_and(|p| p.props.outline_level.is_some())
                })
            })
        })
    })
}

fn spawn_paginator(
    layout: Arc<SharedLayout>,
    map: PageMap,
    tx: UnboundedSender<DocEvent>,
    epoch: Arc<AtomicU64>,
    pace: Arc<Pace>,
    estimated_pages: usize,
) {
    let mine = epoch.load(Ordering::Acquire);
    let spawned = std::thread::Builder::new()
        .name("libertum-paginate".into())
        .spawn(move || {
            // Finishing the page count is work nobody is waiting for.
            power::lower_current_thread(power::Level::Background);
            let started = Instant::now();
            // Time spent waiting for readers (the UI, the page renderer) and doing the work,
            // for the completion log: the gap between them and `elapsed_ms` is the rest.
            let mut waited = Duration::ZERO;
            let mut worked = Duration::ZERO;
            let mut last_notified: Option<Instant> = None;
            let mut last_pages = 0usize;
            loop {
                // A page-setup change bumped the epoch: this thread's document is gone.
                if epoch.load(Ordering::Acquire) != mine {
                    return;
                }
                // While the reader scrolls and the pages they can reach are already built,
                // leave the cores to the rastering; carry on once they stop.
                if let Some(wait) = pace.wait_for(lock(&map.0).hashes.len()) {
                    std::thread::sleep(wait);
                    continue;
                }
                let (pages, complete, built) = {
                    let asked = Instant::now();
                    let mut st = layout
                        .write_in_background()
                        .unwrap_or_else(|e| e.into_inner());
                    waited += asked.elapsed();
                    let begun = Instant::now();
                    let have = st.page_count();
                    if !st.is_complete() {
                        st.set_threads(layout_threads_for(have.max(estimated_pages)));
                        let chunk = if have >= 20
                            && have.max(estimated_pages) >= LARGE_DOC_PAGES
                            && !pace.recent(2_000)
                        {
                            LARGE_DOC_PAGINATE_CHUNK
                        } else {
                            PAGINATE_CHUNK
                        };
                        st.paginate_until(have + chunk);
                    }
                    worked += begun.elapsed();
                    let mut m = lock(&map.0);
                    for i in m.hashes.len()..st.page_count() {
                        if let Some(h) = st.page_content_hash(i) {
                            m.hashes.push(h);
                        }
                    }
                    m.complete = st.is_complete();
                    (m.hashes.len(), m.complete, st.engine_stats().layouts_built)
                };
                let notify = complete
                    || (pages != last_pages
                        && last_notified.is_none_or(|last| last.elapsed() >= PAGINATION_NOTIFY));
                if notify
                    && tx
                        .unbounded_send(DocEvent::Pagination { pages, complete })
                        .is_err()
                {
                    return; // UI gone
                }
                if notify {
                    last_notified = Some(Instant::now());
                    last_pages = pages;
                }
                if complete {
                    tracing::info!(
                        pages,
                        elapsed_ms = started.elapsed().as_millis() as u64,
                        waited_ms = waited.as_millis() as u64,
                        worked_ms = worked.as_millis() as u64,
                        layouts_built = built,
                        "background pagination complete"
                    );
                    return;
                }
                // The next chunk waits in `write_in_background` for anyone who wants the
                // layout first.
            }
        });
    if let Err(error) = spawned {
        tracing::error!(%error, "could not start the pagination thread");
    }
}

fn spawn_render_worker(
    layout: Arc<SharedLayout>,
    map: PageMap,
    cache: Arc<Mutex<HandleCache>>,
    plans: Arc<Mutex<Plans>>,
    queue: Arc<RenderQueue>,
    pace: Arc<Pace>,
    tx: UnboundedSender<DocEvent>,
) {
    let spawned = std::thread::Builder::new()
        .name("libertum-render".into())
        .spawn(move || {
            power::lower_current_thread(power::Level::Utility);
            let mut renderer = PageRenderer::default();
            loop {
                let (page, scale) = {
                    let mut q = lock(&queue.inner);
                    loop {
                        if q.shutdown {
                            return;
                        }
                        // During a fast scroll the sharp pages wait: the view passes most of
                        // them before they are seen, and the previews cover the gap. They
                        // are taken a moment after the scroll slows, so no wake is needed.
                        let fast = pace.fast_for();
                        let hold = if q.preview_scale > 0.0 {
                            fast
                        } else {
                            Duration::ZERO
                        };
                        if let Some(job) = next_job(&mut q, !hold.is_zero(), !fast.is_zero()) {
                            break job;
                        }
                        q = if !fast.is_zero()
                            && !(q.wanted.is_empty() && q.pins.is_empty() && q.idle.is_empty())
                        {
                            queue
                                .wake
                                .wait_timeout(q, fast)
                                .unwrap_or_else(|e| e.into_inner())
                                .0
                        } else {
                            queue.wake.wait(q).unwrap_or_else(|e| e.into_inner())
                        };
                    }
                };
                if map.hash(page).is_none() {
                    continue;
                }
                let started = Instant::now();
                let mut rendered = 0usize;
                renderer.set_antialias(antialias());
                // Read once, before the plan, so the strips match the keys they are cached under
                // even if the setting changes meanwhile (the next request replans).
                let theme = page_theme();
                let lite = lite();
                renderer.set_lite(lite);
                let plan_changed;
                let plan;
                let mut raw: Vec<(BandKey, u32, u32, Vec<u8>)> = Vec::new();
                {
                    let st = layout.read().unwrap_or_else(|e| e.into_inner());
                    let Some(new) = plan_bands_for(&st, page, scale, theme, lite) else {
                        continue;
                    };
                    plan = new;
                    plan_changed = lock(&plans).set(page, scale, plan.clone());
                    let missing: Vec<(usize, BandKey)> = {
                        let c = lock(&cache);
                        plan.keys
                            .iter()
                            .enumerate()
                            .filter(|(_, key)| !c.contains(key))
                            .map(|(i, key)| (i, *key))
                            .collect()
                    };
                    if !missing.is_empty() {
                        let spans: Vec<(u32, u32)> =
                            missing.iter().map(|&(i, _)| plan.span(i)).collect();
                        let rendered_bands = renderer.render_bands(&st, page, scale, &spans);
                        for (idx, pixmap) in rendered_bands {
                            let (_, key) = missing[idx];
                            let (w, h) = (pixmap.width(), pixmap.height());
                            // Pages are opaque white with glyphs blended in, so tiny-skia's
                            // premultiplied RGBA equals straight RGBA (alpha is 255 everywhere).
                            raw.push((key, w, h, pixmap.take()));
                        }
                    }
                }
                if plan_changed || !raw.is_empty() {
                    let prepared: Vec<(BandKey, Handle, usize)> = raw
                        .into_iter()
                        .map(|(key, w, h, mut pixels)| {
                            // The writer's page theme: a view-only recolouring, part of the key.
                            crate::pagetheme::apply(theme, &mut pixels);
                            let bytes = pixels.len();
                            (key, Handle::from_rgba(w, h, pixels), bytes)
                        })
                        .collect();
                    rendered = prepared.len();
                    lock(&cache).store(page, scale, &plan, prepared);
                }
                if rendered > 0 {
                    tracing::debug!(
                        page,
                        scale,
                        strips = rendered,
                        ms = started.elapsed().as_secs_f64() * 1000.0,
                        "raster"
                    );
                    perf::render_done(started.elapsed());
                    perf::event("raster", started.elapsed().as_secs_f64() * 1000.0, || {
                        format!("{rendered} page(s)")
                    });
                }
                if rendered > 0 || plan_changed {
                    let is_visible = {
                        let q = lock(&queue.inner);
                        q.visible.is_empty() || q.visible.contains(&page)
                    };
                    if is_visible {
                        // After the strips are in the cache: a frame that reads this count shows
                        // them.
                        queue
                            .ready
                            .fetch_add(1, std::sync::atomic::Ordering::Release);
                        if tx.unbounded_send(DocEvent::PageReady).is_err() {
                            return;
                        }
                    }
                }
            }
        });
    if let Err(error) = spawned {
        tracing::error!(%error, "could not start the render thread");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A paragraph that is one line at the foot of a page grows to two: widow/orphan control
    /// moves all of it to the next page, so the first page loses a line and must be redrawn.
    #[test]
    fn a_paragraph_pushed_to_the_next_page_by_typing_refreshes_the_page_it_left() {
        let new = crate::templates::TemplateId::Manuscript.build(crate::state::Units::Centimetres);
        let (mut view, _rx) = DocView::open_with(new.document, new.options);
        view.move_caret(|ed| ed.move_doc_end(false));
        // Fill page 1 one short paragraph at a time until a second page appears.
        let mut count = 0;
        loop {
            view.edit(|ed| ed.insert_text("Short line number.\n"))
                .expect("type");
            view.paginate_everything();
            count += 1;
            if view.page_total() > 1 || count > 200 {
                break;
            }
        }
        // The last paragraph is now alone on page 2. Delete it so the one before is last on page 1.
        view.edit(|ed| ed.delete_backward()).expect("back");
        view.edit(|ed| ed.delete_backward()).expect("back");
        view.paginate_everything();
        assert_eq!(
            view.page_total(),
            1,
            "the setup leaves the last paragraph on page 1"
        );
        let long = "and this line keeps growing until it needs a second line for sure, yes it does, truly so. ";
        let mut bad: Vec<(usize, char, Vec<usize>, usize)> = Vec::new();
        for (step, ch) in long.chars().enumerate() {
            view.edit(|ed| ed.insert_text(&ch.to_string()))
                .expect("type");
            let live: Vec<Option<u64>> = (0..view.page_total())
                .map(|p| view.source.pages.hash(p))
                .collect();
            let doc = view.document();
            let geometry = PageGeometry::from_setup(&doc.page_setup());
            let mut fresh = LayoutState::from_document(doc, geometry, LayoutOptions::default());
            fresh.paginate_all();
            let truth: Vec<Option<u64>> = (0..fresh.page_count())
                .map(|p| fresh.page_content_hash(p))
                .collect();
            let n = live.len().min(truth.len());
            if live[..n] != truth[..n] {
                let pages: Vec<usize> = (0..n).filter(|&i| live[i] != truth[i]).collect();
                bad.push((step, ch, pages, view.page_total()));
            }
            view.paginate_everything();
        }
        assert!(
            view.page_total() > 1,
            "the paragraph has to reach the second page for this to test anything"
        );
        assert!(bad.is_empty(), "published page hashes were stale: {bad:?}");
    }

    /// Typing in a long document re-hashes only the pages the edit rebuilt, and the published
    /// hashes still match a layout built from scratch after every keystroke: at the start (where
    /// the first changed page is 0), in the middle and at the end.
    #[test]
    fn typing_publishes_the_same_hashes_as_a_fresh_layout() {
        for place in [0, 2, 4] {
            typing_matches_a_fresh_layout_at(place);
        }
    }

    /// `place` of 4 is the start of the document, 2 the middle, 0 the end (in quarters of it
    /// counting back from the end).
    fn typing_matches_a_fresh_layout_at(place: usize) {
        use libertum_editor::DocPosition;

        let (mut view, _rx) = DocView::open(generate_model_document(40, 11));
        view.paginate_everything();
        let doc = view.document();
        let count = doc.paragraph_count();
        let from = count.saturating_sub(1) * (4 - place) / 4;
        let target = (from..count)
            .filter_map(|i| doc.paragraph_at(i))
            .find(|p| p.text().len() > 300)
            .expect("a long paragraph")
            .id;
        let mut bad = Vec::new();
        for step in 0..120 {
            view.edit(|ed| {
                if step == 0 {
                    ed.set_caret(
                        DocPosition {
                            block: target,
                            offset: 40,
                        },
                        false,
                    );
                }
                ed.insert_text(if step % 7 == 0 { " " } else { "ab" })
            })
            .expect("type");
            let live: Vec<Option<u64>> = (0..view.page_total())
                .map(|p| view.source.pages.hash(p))
                .collect();
            let doc = view.document();
            let geometry = PageGeometry::from_setup(&doc.page_setup());
            let mut fresh = LayoutState::from_document(doc, geometry, LayoutOptions::default());
            fresh.paginate_all();
            let truth: Vec<Option<u64>> = (0..fresh.page_count())
                .map(|p| fresh.page_content_hash(p))
                .collect();
            if live != truth {
                bad.push(step);
            }
            view.paginate_everything();
        }
        assert!(
            bad.is_empty(),
            "stale published hashes at steps {bad:?} (place {place})"
        );
    }

    fn vertical_view() -> (DocView, BlockId) {
        let text = "縦書きの日本語の文章です。".repeat(40);
        let document = Document::from_paragraphs(vec![libertum_model::Paragraph::new(
            libertum_model::BlockId(1),
            text,
        )]);
        let (mut view, _rx) = DocView::open(document);
        view.edit(|editor| editor.set_vertical_text(true))
            .expect("turn the text");
        view.paginate_everything();
        (view, libertum_model::BlockId(1))
    }

    #[test]
    fn vertical_text_shows_the_sheet_not_the_turned_layout_page() {
        let (view, _) = vertical_view();
        let sheet = PageGeometry::from_setup(&view.document().page_setup());
        // The canvas sees the real page (portrait stays portrait) and the layout is turned.
        assert_eq!(view.geometry, sheet);
        assert_eq!(view.page_geometries()[0], sheet);
        let layout = view.layout.read().unwrap_or_else(|e| e.into_inner());
        assert!(layout.is_vertical());
        assert_eq!(layout.page_geometry(0).width_pt, sheet.height_pt);
        assert_eq!(
            libertum_render::page_pixel_size(&layout, 0, 1.0),
            (sheet.width_pt.ceil() as u32, sheet.height_pt.ceil() as u32)
        );
    }

    #[test]
    fn in_vertical_text_a_click_lands_on_the_character_under_it_and_the_caret_lies_across_the_column()
     {
        let (mut view, block) = vertical_view();
        // The fifth character's cell, on the sheet: a tall thin box, as a column's cell is.
        let cell = view.range_rects(block, 15, 18)[0];
        assert!(
            cell.height > cell.width * 0.5 && cell.height < cell.width * 2.0,
            "an ideograph's cell is about square: {cell:?}"
        );
        let sheet = PageGeometry::from_setup(&view.document().page_setup());
        assert!(cell.x >= 0.0 && cell.x + cell.width <= sheet.width_pt + 0.5);
        assert!(cell.y >= 0.0 && cell.y + cell.height <= sheet.height_pt + 0.5);
        // The first line is the right-most column; clicks inside the cell pick its character
        // by how far down the column they are.
        let (x, mid) = (cell.x + cell.width / 2.0, cell.y + cell.height / 2.0);
        let near_start = view.hit_test(cell.page, x, cell.y + cell.height * 0.2);
        let near_end = view.hit_test(cell.page, x, cell.y + cell.height * 0.8);
        assert_eq!(near_start, Some((block, 15)), "{mid}");
        assert_eq!(near_end, Some((block, 18)));
        // The caret there is a bar across the column, not a bar along it.
        view.move_caret(|editor| {
            editor.set_caret(libertum_editor::DocPosition { block, offset: 15 }, false)
        });
        let caret = view.caret_rect().expect("a caret");
        assert!(caret.width > caret.height * 4.0, "{caret:?}");
        // Moving along the column moves it down the sheet.
        view.move_caret(|editor| editor.move_right(false));
        let next = view.caret_rect().expect("a caret");
        assert!(next.y > caret.y, "{caret:?} then {next:?}");
        assert!((next.x - caret.x).abs() < 1.0);
    }

    #[test]
    fn a_selection_in_vertical_text_is_highlighted_down_the_columns_on_the_sheet() {
        let (mut view, block) = vertical_view();
        view.select_all();
        let rects = view.selection_rects();
        assert!(rects.len() > 2, "{} columns", rects.len());
        let sheet = PageGeometry::from_setup(&view.document().page_setup());
        for rect in &rects {
            assert!(rect.width > 0.0 && rect.height > 0.0);
            assert!(
                rect.x >= -0.5 && rect.x + rect.width <= sheet.width_pt + 0.5,
                "{rect:?}"
            );
            assert!(
                rect.y >= -0.5 && rect.y + rect.height <= sheet.height_pt + 0.5,
                "{rect:?}"
            );
        }
        // Columns run from the right: the first line's box is right of the second's.
        assert!(rects[0].x > rects[1].x, "{:?} {:?}", rects[0], rects[1]);
        let _ = block;
    }

    #[test]
    fn turning_vertical_text_off_again_restores_horizontal_pages() {
        let (mut view, block) = vertical_view();
        view.edit(|editor| editor.set_vertical_text(false))
            .expect("turn back");
        view.paginate_everything();
        assert!(!view.layout.read().unwrap().is_vertical());
        // Ten characters (three bytes each) on one line: wide, not tall.
        let run = view.range_rects(block, 0, 30)[0];
        assert!(run.width > run.height * 2.0, "a line is wide: {run:?}");
    }

    #[test]
    fn changing_the_document_language_lays_every_paragraph_out_in_it() {
        let mut document = Document::from_paragraphs(vec![
            libertum_model::Paragraph::new(libertum_model::BlockId(1), "直骨海角"),
            libertum_model::Paragraph::new(libertum_model::BlockId(2), "second 直骨"),
        ]);
        document.sections[0].language = Some("zh-CN".into());
        let (mut view, _rx) = DocView::open(document);
        view.paginate_everything();
        let locales = |view: &DocView| -> Vec<Option<&'static str>> {
            let layout = view.layout.read().unwrap_or_else(|e| e.into_inner());
            layout.paragraphs().iter().map(|p| p.locale).collect()
        };
        assert_eq!(locales(&view), [Some("zh-CN"), Some("zh-CN")]);
        view.edit(|editor| editor.set_language(Some("ja-JP")))
            .expect("set the language");
        assert_eq!(locales(&view), [Some("ja"), Some("ja")]);
        // English carries no East Asian locale.
        view.edit(|editor| editor.set_language(Some("en-GB")))
            .expect("set the language");
        assert_eq!(locales(&view), [None, None]);
    }

    #[test]
    fn an_edit_rehashes_only_pages_from_the_edit_onward() {
        use libertum_editor::DocPosition;

        let doc = generate_model_document(20, 11);
        let (mut view, _rx) = DocView::open(doc);
        view.paginate_everything();
        let pages = view.page_total();
        assert!(pages >= 3, "the fixture has several pages: {pages}");
        let before: Vec<Option<u64>> = (0..pages)
            .map(|page| view.source.pages.hash(page))
            .collect();
        let last = view
            .document()
            .paragraph_at(view.document().paragraph_count() - 1)
            .expect("the last paragraph");
        let id = last.id;
        let page = {
            let layout = view.layout.read().unwrap_or_else(|e| e.into_inner());
            layout.page_of_para(view.document().index_of(id).expect("an index"))
        };
        view.edit(|editor| {
            editor.set_caret(
                DocPosition {
                    block: id,
                    offset: 0,
                },
                false,
            );
            editor.insert_text("x")
        })
        .expect("edit");
        for (previous, old) in before.iter().enumerate().take(page) {
            assert_eq!(
                view.source.pages.hash(previous),
                *old,
                "page {previous} is before the edit"
            );
        }
        assert_ne!(
            view.source.pages.hash(page),
            before[page],
            "the edited page gets a new hash"
        );
    }

    #[test]
    fn completion_rehashes_only_pages_that_need_the_final_count() {
        let mut doc = generate_model_document(20, 3);
        let section = doc.sections.first_mut().expect("a section");
        // Only the first page carries a {pages} field, so page 0 must be repainted when
        // pagination finishes and page 1 must keep its hash.
        section.headers.first = Some(libertum_model::HeaderFooter::new("of {pages}"));
        section.headers.different_first = true;
        // A section needs a default header for `for_page` to consider the first-page one.
        section.headers.default = Some(libertum_model::HeaderFooter::new(""));

        let mut state =
            LayoutState::from_document(&doc, PageGeometry::a4(), LayoutOptions::default());
        state.paginate_until(5);
        let map = PageMap::default();
        map.refresh(&state);
        let before: Vec<u64> = (0..state.page_count())
            .map(|page| map.hash(page).expect("a hash"))
            .collect();
        assert!(state.page_hash_needs_final(0));
        assert!(!state.page_hash_needs_final(1));

        state.paginate_all();
        map.finish(&state);
        assert_eq!(map.hash(0), Some(state.page_content_hash(0).unwrap()));
        assert_ne!(before[0], map.hash(0).unwrap(), "the first page changed");
        if before.len() > 1 {
            assert_eq!(
                before[1],
                map.hash(1).unwrap(),
                "a page without a final-count field keeps its hash"
            );
        }
    }

    #[test]
    fn page_estimate_scales_with_the_paper_size() {
        let chars = 40_000;
        let a4 = estimated_pages_for(chars, &PageGeometry::a4());
        let letter = estimated_pages_for(chars, &PageGeometry::letter());
        let a5 = estimated_pages_for(
            chars,
            &PageGeometry::from_setup(&libertum_model::PageSetup::a5()),
        );
        assert!(
            a5 > a4 * 2,
            "A5 holds about 2.5 times less text: {a5} vs {a4}"
        );
        assert!(
            (letter as i64 - a4 as i64).abs() <= a4 as i64 / 10,
            "Letter is close to A4: {letter} vs {a4}"
        );
        assert_eq!(estimated_pages_for(0, &PageGeometry::a4()), 1, "never zero");
    }

    #[test]
    fn rendered_pages_are_opaque_so_premultiplied_equals_straight() {
        let doc = generate_model_document(2, 7);
        let mut st = LayoutState::from_document(&doc, PageGeometry::a4(), LayoutOptions::default());
        st.paginate_until(1);
        let pm = PageRenderer::default()
            .render_page(&st, 0, 1.25)
            .expect("page 0");
        assert!(pm.data().as_chunks::<4>().0.iter().all(|p| p[3] == 255));
        // Some pixels are not white, so text really was drawn.
        assert!(pm.data().as_chunks::<4>().0.iter().any(|p| p[0] < 200));
    }

    #[test]
    fn handle_cache_evicts_oldest_over_cap() {
        let mut c = HandleCache::new(2000);
        let key = |page| BandKey {
            page,
            band: 0,
            hash: 0,
            scale_bits: 1,
        };
        let h = || Handle::from_rgba(1, 1, vec![0u8; 4]);
        c.insert(key(0), h(), 1000);
        c.insert(key(1), h(), 1000);
        assert!(c.get(&key(0)).is_some(), "touch page 0");
        c.insert(key(2), h(), 1000);
        assert!(!c.contains(&key(1)), "least recently used goes first");
        assert!(c.contains(&key(0)) && c.contains(&key(2)));
    }

    #[test]
    fn strips_stay_under_the_synchronous_upload_limit() {
        for width in [1, 600, 800, 1190, 1984, 2380, 4000, 8000] {
            let rows = band_rows(width);
            assert!(rows >= 1);
            assert!(rows <= MAX_BAND_ROWS);
            assert!(
                rows * width * 4 < SYNC_UPLOAD_BYTES,
                "{width} px wide: {rows} rows is too large"
            );
        }
    }

    fn laid_out(texts: &[&str]) -> LayoutState {
        let doc = Document::from_paragraphs(
            texts
                .iter()
                .enumerate()
                .map(|(i, t)| libertum_model::Paragraph::new(BlockId(i as u64 + 1), *t))
                .collect(),
        );
        let mut st = LayoutState::from_document(&doc, PageGeometry::a4(), LayoutOptions::default());
        st.paginate_all();
        st
    }

    #[test]
    fn an_edit_changes_only_the_strips_it_touches() {
        let body = "The quick brown fox jumps over the lazy dog. ".repeat(4);
        let texts: Vec<&str> = std::iter::repeat_n(body.as_str(), 12).collect();
        let mut st = laid_out(&texts);
        let scale = 2.0;
        let before = plan_bands(&st, 0, scale).expect("plan");
        assert!(before.keys.len() > 4, "a page has several strips");
        // Margins and the empty bottom of the page share the blank strip.
        assert!(before.keys.iter().any(|k| k.page == BLANK_BAND_PAGE));

        // Change one word in the second paragraph without changing its line count.
        st.edit_paragraph(1, |p| p.text = p.text.replacen("quick", "quack", 1));
        let after = plan_bands(&st, 0, scale).expect("plan");
        assert_eq!(after.keys.len(), before.keys.len());
        let changed = before
            .keys
            .iter()
            .zip(&after.keys)
            .filter(|(a, b)| a != b)
            .count();
        assert!(changed >= 1, "the edited lines' strip changes");
        assert!(
            changed <= 2,
            "only the strips around the edited paragraph change, not {changed} of {}",
            after.keys.len()
        );
    }

    #[test]
    fn strips_assemble_into_the_whole_page() {
        let mut st = laid_out(&["Hello strips. ".repeat(40).as_str(), "Second paragraph."]);
        if st.font_report().family_count == 0 {
            return;
        }
        st.paginate_all();
        let scale = 1.5;
        let plan = plan_bands(&st, 0, scale).expect("plan");
        let mut renderer = PageRenderer::default();
        let whole = renderer.render_page(&st, 0, scale).expect("page");
        for i in 0..plan.keys.len() {
            let (y0, rows) = plan.span(i);
            let band = renderer.render_band(&st, 0, scale, y0, rows).expect("band");
            let row_bytes = (whole.width() * 4) as usize;
            let start = y0 as usize * row_bytes;
            let end = start + rows as usize * row_bytes;
            assert_eq!(
                band.data(),
                &whole.data()[start..end],
                "strip {i} differs from the same rows of the whole page"
            );
        }
    }

    #[test]
    fn bands_show_the_previous_strips_until_the_new_ones_render() {
        let (view, _rx) = DocView::open(libertum_layout::spike::generate_model_document(2, 3));
        let source = view.source.clone();
        let scale = 1.0;
        let hash = source.pages.hash(0).expect("page 0");
        // Nothing rendered yet: nothing to draw.
        assert!(!source.bands(0, scale).complete);

        let st = view.layout.read().unwrap();
        let plan = plan_bands(&st, 0, scale).expect("plan");
        drop(st);
        assert_eq!(plan.page_hash, hash);
        let h = || Handle::from_rgba(1, 1, vec![255u8; 4]);
        {
            let mut cache = lock(&source.cache);
            for k in &plan.keys {
                cache.insert(*k, h(), 4);
            }
        }
        lock(&source.plans).set(0, scale, plan.clone());
        let bands = source.bands(0, scale);
        assert!(bands.complete);
        assert_eq!(bands.over.len(), plan.keys.len());
        assert!(bands.under.is_empty());
        let last = bands.over.last().expect("strip");
        assert!((last.bottom - 1.0).abs() < 1e-6, "strips reach the bottom");

        // A newer plan with one changed strip: the old strips stay as the under layer.
        let mut newer = plan.clone();
        newer.page_hash = hash;
        newer.keys[0].hash ^= 1;
        lock(&source.plans).set(0, scale, newer);
        let bands = source.bands(0, scale);
        assert!(!bands.complete);
        assert_eq!(bands.over.len(), plan.keys.len() - 1);
        assert_eq!(bands.under.len(), plan.keys.len());
    }

    #[test]
    fn a_zoom_stand_in_is_one_whose_strips_are_still_cached() {
        let (view, _rx) = DocView::open(libertum_layout::spike::generate_model_document(2, 3));
        let source = view.source.clone();
        let hash = source.pages.hash(0).expect("page 0");
        let h = || Handle::from_rgba(1, 1, vec![255u8; 4]);
        let plan_at = |scale: f32| {
            let st = view.layout.read().unwrap();
            let mut plan = plan_bands(&st, 0, scale).expect("plan");
            plan.page_hash = hash;
            plan
        };
        let (small, middle) = (plan_at(0.5), plan_at(0.75));
        {
            let mut cache = lock(&source.cache);
            for k in &small.keys {
                cache.insert(*k, h(), 4);
            }
            // The middle scale's plan exists but its strips were evicted.
        }
        {
            let mut plans = lock(&source.plans);
            plans.set(0, 0.5, small.clone());
            plans.set(0, 0.75, middle);
        }
        // Zooming to a scale with no render yet: the stand-in is the cached one, every time.
        for _ in 0..50 {
            let bands = source.bands(0, 1.0);
            assert!(!bands.complete);
            assert!(bands.over.is_empty());
            assert_eq!(bands.under.len(), small.keys.len(), "no blank page");
            assert!(bands.under.iter().all(|b| b.smooth));
        }
    }

    #[test]
    fn down_and_up_cross_wide_space_between_paragraphs() {
        use libertum_model::{ParaFormat, ParaProps, Paragraph};
        // Space after each paragraph wider than a line: a step the height of the text alone
        // would stop in the gap and leave the caret where it was.
        let spaced = |id: u64, text: &str| {
            Paragraph::new(BlockId(id), text).with_props(ParaProps {
                format: ParaFormat {
                    space_after_pt: Some(30.0),
                    ..ParaFormat::default()
                },
                ..ParaProps::default()
            })
        };
        let doc = Document::from_paragraphs(vec![
            spaced(1, "First paragraph"),
            spaced(2, "Second paragraph"),
            spaced(3, "Third paragraph"),
        ]);
        let (mut view, _rx) = DocView::open(doc);
        view.move_caret(|ed| {
            ed.set_caret(
                DocPosition {
                    block: BlockId(1),
                    offset: 3,
                },
                false,
            )
        });
        assert!(view.move_vertical(1, false));
        assert_eq!(view.editor().caret().block, BlockId(2));
        assert!(view.move_vertical(1, false));
        assert_eq!(view.editor().caret().block, BlockId(3));
        assert!(view.move_vertical(-1, false));
        assert_eq!(view.editor().caret().block, BlockId(2));
        // The caret itself stays as tall as the text, inside its line box.
        let caret = view.caret_rect().expect("caret");
        let line = view.caret_line_rect().expect("line");
        assert!(caret.height <= line.height + 0.01);
        assert!(caret.y >= line.y - 0.01 && caret.y + caret.height <= line.y + line.height + 0.01);
    }

    #[test]
    fn up_and_down_keep_the_column_across_a_short_line() {
        use libertum_model::Paragraph;
        let doc = Document::from_paragraphs(vec![
            Paragraph::new(BlockId(1), "A fairly long first line of text."),
            Paragraph::new(BlockId(2), "ab"),
            Paragraph::new(BlockId(3), "A fairly long third line of text."),
        ]);
        let (mut view, _rx) = DocView::open(doc);
        view.move_caret(|ed| {
            ed.set_caret(
                DocPosition {
                    block: BlockId(1),
                    offset: 20,
                },
                false,
            )
        });
        assert!(view.move_vertical(1, false));
        assert_eq!(view.editor().caret().block, BlockId(2));
        assert_eq!(
            view.editor().caret().offset,
            2,
            "the short line clamps to its end"
        );
        assert!(view.move_vertical(1, false));
        let caret = view.editor().caret();
        assert_eq!(caret.block, BlockId(3));
        assert!(
            (18..=22).contains(&caret.offset),
            "the column is restored, got offset {}",
            caret.offset
        );
        // Back up through the short line to the first one, same column.
        assert!(view.move_vertical(-1, false));
        assert!(view.move_vertical(-1, false));
        let caret = view.editor().caret();
        assert_eq!(caret.block, BlockId(1));
        assert!((18..=22).contains(&caret.offset), "got {}", caret.offset);
        // Any other movement forgets the column.
        view.move_caret(|ed| ed.move_left(false));
        assert_eq!(view.editor().preferred_x(), None);
    }

    #[test]
    fn selection_rects_after_pointer_drag() {
        use libertum_model::{BlockId, Document, Paragraph};

        let doc = Document::from_paragraphs(vec![Paragraph::new(
            BlockId(1),
            "The quick brown fox jumps over the lazy dog and keeps running for a while.",
        )]);
        let (mut view, _rx) = DocView::open(doc);
        assert!(view.set_caret_from_pointer(0, 80.0, 100.0, false));
        assert!(view.set_caret_from_pointer(0, 300.0, 100.0, true));
        let (start, end) = view.editor().ordered_selection().expect("selection");
        let layout = view.layout.read().unwrap();
        let direct = layout.selection_rects(0, start.offset..end.offset);
        eprintln!(
            "start={start:?} end={end:?} text={:?} direct={direct:?}",
            layout.paragraphs()[0].text
        );
        drop(layout);
        let rects = view.selection_rects();
        eprintln!("view={rects:?}");
        assert!(!rects.is_empty());
    }

    #[test]
    fn editing_syncs_layout_hashes_and_word_count() {
        use libertum_editor::DocPosition;
        use libertum_model::{BlockId, Document, Paragraph};

        let doc = Document::from_paragraphs(vec![
            Paragraph::new(BlockId(1), "hello world"),
            Paragraph::new(BlockId(2), "second paragraph"),
        ]);
        let (mut view, _rx) = DocView::open(doc);
        assert!(
            view.source.pages.is_complete(),
            "small document completes on open"
        );
        let first = view.editor().document().first_id().expect("block");
        let before_hash = view.source.pages.hash(0).expect("page 0");
        let before_words = view.word_count();

        view.edit(|ed| {
            ed.set_caret(
                DocPosition {
                    block: first,
                    offset: 0,
                },
                false,
            );
            ed.insert_text(" new ")
        })
        .expect("edit applies");

        assert_eq!(
            view.editor().document().paragraph(first).unwrap().text(),
            " new hello world"
        );
        assert_eq!(view.word_count(), before_words + 1);
        assert_ne!(
            view.source.pages.hash(0),
            Some(before_hash),
            "the edited page gets a new content hash"
        );
        assert!(view.caret_rect().is_some());
        let hit = view.hit_test(0, 80.0, 80.0);
        assert!(hit.is_some(), "hit-testing works after a sync");
    }

    #[test]
    fn structural_edit_reconciles_paragraph_list() {
        use libertum_editor::DocPosition;
        use libertum_model::{BlockId, Document, Paragraph};

        let doc = Document::from_paragraphs(vec![
            Paragraph::new(BlockId(1), "alpha"),
            Paragraph::new(BlockId(2), "beta"),
        ]);
        let (mut view, _rx) = DocView::open(doc);
        let first = view.editor().document().first_id().expect("block");
        view.edit(|ed| {
            ed.set_caret(
                DocPosition {
                    block: first,
                    offset: 2,
                },
                false,
            );
            ed.insert_text("\n")
        })
        .expect("split applies");

        assert_eq!(view.editor().document().len(), 3);
        let layout = view.layout.read().unwrap();
        assert_eq!(layout.paragraph_count(), 3);
        assert_eq!(layout.paragraphs()[0].text, "al");
        assert_eq!(layout.paragraphs()[1].text, "pha");
    }

    #[test]
    fn a_pageless_document_uses_its_own_paper_width_without_page_margins() {
        let document =
            libertum_model::Document::from_paragraphs(vec![libertum_model::Paragraph::new(
                libertum_model::BlockId(1),
                "Text",
            )]);
        let geometry = pageless_geometry(&document);
        let a4 = PageGeometry::a4();
        assert!((geometry.width_pt - a4.width_pt).abs() < 0.01, "A4 wide");
        assert_eq!(geometry.margins.top, 0.0, "no top margin");
        assert_eq!(geometry.margins.bottom, 0.0, "no bottom margin");
        assert!(
            (geometry.margins.left - a4.margins.left).abs() < 0.01,
            "the document's own side margins"
        );

        let (view, _events) = DocView::open_pageless(document);
        assert!(view.pageless, "opened pageless");
        assert_eq!(view.geometry.margins.top, 0.0);
    }

    #[test]
    fn a_pageless_document_reports_how_much_of_each_page_its_text_uses() {
        let text = "The quick brown fox jumps over the lazy dog. ".repeat(4_000);
        let document =
            libertum_model::Document::from_paragraphs(vec![libertum_model::Paragraph::new(
                libertum_model::BlockId(1),
                text,
            )]);
        let (mut view, _events) = DocView::open_pageless(document);
        view.paginate_everything();
        let used = view.page_used_heights();
        assert!(used.len() > 2, "the paragraph spans pages: {}", used.len());
        assert_eq!(used.len(), view.page_total());
        let content_h = view.geometry.content_height();
        // Every page reports the text it actually holds, never the whole sheet: the canvas
        // stacks the next page at that point, so the blank tail of a split paragraph or
        // table never shows as a gap.
        for (page, height) in used.iter().enumerate() {
            assert!(*height > 0.0, "page {page} has text");
            assert!(
                *height <= content_h + 0.01,
                "page {page} claims {height} pt on a {content_h} pt page"
            );
        }
        assert!(
            used.iter().any(|height| content_h - height > 1.0),
            "at least one page is not completely full"
        );
        // The last page is no taller than a page either.
        assert!(*used.last().expect("pages") <= content_h + 0.01);
    }

    #[test]
    fn turning_pageless_off_restores_the_page_geometry() {
        let document =
            libertum_model::Document::from_paragraphs(vec![libertum_model::Paragraph::new(
                libertum_model::BlockId(1),
                "Text",
            )]);
        let (mut view, _events) = DocView::open_pageless(document);
        assert!(view.pageless);

        view.set_pageless(false);
        assert!(!view.pageless);
        let paged = PageGeometry::from_setup(&view.document().page_setup());
        assert_eq!(view.geometry, paged, "pages as the page setup says");
        assert!(paged.margins.top > 0.0, "a top margin again");

        view.set_pageless(true);
        assert_eq!(view.geometry.margins.top, 0.0, "pageless again");
    }

    #[test]
    fn a_page_point_maps_to_the_image_under_it() {
        use libertum_model::{BlockId, Document, InlineImage, Media, Paragraph};
        let mut paragraph = Paragraph::new(BlockId(1), "Two pictures: ");
        let small =
            std::sync::Arc::new(Media::new(libertum_model::test_png_header(8, 8)).expect("png"));
        let large =
            std::sync::Arc::new(Media::new(libertum_model::test_png_header(16, 16)).expect("png"));
        paragraph.set_images(vec![
            InlineImage::fitted(14, small, 200.0),
            InlineImage::fitted(14, large, 200.0),
        ]);
        let document = Document::from_paragraphs(vec![paragraph]);
        let (view, _events) = DocView::open(document);
        std::thread::sleep(std::time::Duration::from_millis(50));

        // Each picture's own rectangle on page 0 resolves to its own index.
        let rects = view.image_rects(0);
        assert_eq!(rects.len(), 2, "both pictures are drawn");
        for (index, (x, y, width, height)) in rects.iter().enumerate() {
            let found = view.image_at(0, x + width / 2.0, y + height / 2.0);
            assert_eq!(found.map(|(_, index)| index), Some(index), "rect {index}");
        }
        // A point on the text, away from both, is not a picture.
        assert!(view.image_at(0, 5.0, 5.0).is_none());
    }

    #[test]
    fn a_player_line_is_found_with_its_link_and_title_and_a_picture_is_not() {
        use libertum_model::{
            BlockId, Document, InlineImage, Media, MediaKind, MediaLink, Paragraph,
        };
        let media =
            std::sync::Arc::new(Media::new(libertum_model::test_png_header(88, 8)).expect("png"));
        let mut player = Paragraph::new(BlockId(1), "");
        let mut image = InlineImage::fitted(0, media.clone(), 400.0);
        image.width_pt = 440.0;
        image.height_pt = 40.0;
        image.alt = "Theme".into();
        image.name = MediaLink {
            url: "https://a.example/t.mp3".into(),
            kind: MediaKind::Audio,
        }
        .name();
        player.set_images(vec![image]);
        // An ordinary picture the same height is not a player.
        let mut picture = Paragraph::new(BlockId(2), "");
        let mut plain = InlineImage::fitted(0, media, 400.0);
        plain.width_pt = 400.0;
        plain.height_pt = 40.0;
        picture.set_images(vec![plain]);
        let (view, _events) = DocView::open(Document::from_paragraphs(vec![player, picture]));
        std::thread::sleep(std::time::Duration::from_millis(50));

        let spots = view.players_on(0..1);
        assert_eq!(spots.len(), 1, "{spots:?}");
        assert_eq!(spots[0].url, "https://a.example/t.mp3");
        assert_eq!(spots[0].title, "Theme");
        assert!((spots[0].width - 440.0).abs() < 0.5);
        let (cx, cy) = (
            spots[0].x + spots[0].width / 2.0,
            spots[0].y + spots[0].height / 2.0,
        );
        assert_eq!(
            view.player_at(0, cx, cy).map(|s| s.url),
            Some("https://a.example/t.mp3".into())
        );
        assert!(view.player_at(0, 1.0, 1.0).is_none());
    }

    #[test]
    fn a_document_without_music_is_never_searched_for_players() {
        use libertum_model::{BlockId, Document, Media, MediaKind, MediaLink, Paragraph};
        let (mut view, _events) = DocView::open(Document::from_paragraphs(vec![Paragraph::new(
            BlockId(1),
            "Only words",
        )]));
        let _ = view.edit(|ed| ed.insert_text(" and more"));
        assert!(view.players_on(0..1).is_empty());
        assert!(!view.has_players);
        assert!(lock(&view.players_cache).is_none(), "nothing was looked up");

        // Inserting a player turns the search on; undo and redo keep it right.
        let media =
            std::sync::Arc::new(Media::new(libertum_model::test_png_header(88, 8)).expect("png"));
        let link = MediaLink {
            url: "https://a.example/t.mp3".into(),
            kind: MediaKind::Audio,
        };
        let _ = view.edit(|ed| ed.insert_player(media, 440.0, 440.0 / PLAYER_ASPECT, &link, "T"));
        assert!(view.has_players);
        assert_eq!(view.players_on(0..1).len(), 1);
        assert!(view.undo().expect("undo"));
        assert!(view.players_on(0..1).is_empty());
        assert!(view.redo().expect("redo"));
        assert_eq!(view.players_on(0..1).len(), 1);
    }

    #[test]
    #[ignore = "a timing, run by hand"]
    fn time_player_search() {
        let (mut view, _events) = DocView::open_demo();
        std::thread::sleep(std::time::Duration::from_millis(500));
        for on in [true, false] {
            view.has_players = on;
            let start = std::time::Instant::now();
            for _ in 0..2000 {
                *lock(&view.players_cache) = None;
                std::hint::black_box(view.players_on(0..3));
            }
            println!("has_players={on}: {:?} each", start.elapsed() / 2000);
        }
    }

    /// Select All then Bold touches every paragraph: the layout is swapped in at once, the
    /// pages are rebuilt afterwards, and the result matches a layout built from scratch.
    #[test]
    fn a_document_wide_edit_defers_pagination_and_still_matches_a_fresh_layout() {
        let (mut view, _rx) = DocView::open(libertum_layout::spike::generate_model_document(40, 5));
        view.paginate_everything();
        let before = view.page_total();
        view.select_all();
        view.edit(|editor| editor.toggle_bold()).expect("bold");
        // Whatever the background pass has done so far, finishing it gives the final layout.
        view.paginate_everything();
        let doc = view.document();
        let geometry = PageGeometry::from_setup(&doc.page_setup());
        let mut fresh = LayoutState::from_document(doc, geometry, LayoutOptions::default());
        fresh.paginate_all();
        assert_eq!(view.page_total(), fresh.page_count());
        assert!(
            view.page_total() >= before,
            "bold text cannot shrink the document"
        );
        for page in 0..fresh.page_count() {
            assert!(
                view.page_content_hash(page).is_some(),
                "page {page} has no hash"
            );
        }
    }

    /// The pages are those of a layout built from scratch.
    fn check_pages(view: &mut DocView, what: &str) {
        view.paginate_everything();
        let doc = view.document();
        let geometry = PageGeometry::from_setup(&doc.page_setup());
        let mut fresh = LayoutState::from_document(doc, geometry, LayoutOptions::default());
        fresh.paginate_all();
        assert_eq!(view.page_total(), fresh.page_count(), "{what}: page count");
        let layout = view.layout.read().unwrap();
        assert_eq!(layout.paragraph_count(), fresh.paragraph_count(), "{what}");
        for page in 0..fresh.page_count() {
            assert_eq!(
                layout.page_content_hash(page),
                fresh.page_content_hash(page),
                "{what}: page {page}"
            );
        }
    }

    /// Edits that add or remove many paragraphs at once, and their undo and redo, end in the
    /// same pages as a layout built from scratch.
    #[test]
    fn a_bulk_structural_edit_matches_a_fresh_layout() {
        use libertum_editor::DocPosition;
        let (mut view, _rx) = DocView::open(generate_model_document(60, 5));
        view.paginate_everything();
        let count = view.document().paragraph_count();
        assert!(count > 2 * BULK_PARAGRAPHS);
        let at = |view: &DocView, i: usize| DocPosition {
            block: view.document().paragraph_at(i).unwrap().id,
            offset: 0,
        };
        let text = "A pasted line.\n".repeat(BULK_PARAGRAPHS + 50);
        for place in [0, count / 2, count - 1] {
            let caret = at(&view, place);
            view.edit(|e| {
                e.set_caret(caret, false);
                e.paste(&text)
            })
            .unwrap();
            check_pages(&mut view, "paste");
            view.undo().unwrap();
            check_pages(&mut view, "undo paste");
            view.redo().unwrap();
            check_pages(&mut view, "redo paste");
            view.undo().unwrap();
        }
        let (from, to) = (
            at(&view, count / 4),
            at(&view, count / 4 + BULK_PARAGRAPHS + 30),
        );
        view.edit(|e| {
            e.set_caret(from, false);
            e.set_caret(to, true);
            e.delete_forward()
        })
        .unwrap();
        check_pages(&mut view, "delete a range");
        view.undo().unwrap();
        check_pages(&mut view, "undo delete");
        view.select_all();
        view.edit(|e| e.delete_forward()).unwrap();
        check_pages(&mut view, "delete all");
        view.undo().unwrap();
        check_pages(&mut view, "undo delete all");
        // Without waiting for the background pass in between.
        view.redo().unwrap();
        view.undo().unwrap();
        check_pages(&mut view, "redo and undo at once");
    }

    /// Text that comes or goes above a table moves the table and leaves the pages after the edit
    /// standing. A change to a table keeps the pages before it.
    #[test]
    fn an_edit_near_a_table_keeps_the_pages_it_does_not_touch() {
        use libertum_editor::DocPosition;
        let (mut view, _rx) = DocView::open(generate_model_document(40, 5));
        let count = view.document().paragraph_count();
        let at = |view: &DocView, i: usize| DocPosition {
            block: view.document().paragraph_at(i).unwrap().id,
            offset: 0,
        };
        let place = at(&view, count * 3 / 4);
        view.edit(|e| {
            e.set_caret(place, false);
            e.insert_table(3, 3, 400.0)
        })
        .unwrap();
        let cell = view.editor().caret();
        check_pages(&mut view, "table");
        let pages = view.page_total();

        let above = at(&view, count / 2);
        view.edit(|e| {
            e.set_caret(above, false);
            e.insert_text("\n")
        })
        .unwrap();
        assert!(view.source.pages.is_complete(), "no page was dropped");
        check_pages(&mut view, "Return above the table");
        view.undo().unwrap();
        assert!(view.source.pages.is_complete());
        check_pages(&mut view, "undo");

        view.edit(|e| {
            e.set_caret(cell, false);
            e.insert_text("\n")
        })
        .unwrap();
        let page = view.caret_rect().expect("the caret's page is there").page;
        assert!(page > pages / 2);
        assert!(
            view.page_total() + 1 >= pages,
            "the scroll area keeps its length"
        );
        check_pages(&mut view, "Return in the table");
    }

    /// On a vertical page a list item in a cell turns its table. A later edit further down
    /// must not leave the table's pages as they were.
    #[test]
    fn a_turned_table_is_laid_out_again_with_a_later_edit() {
        use libertum_editor::DocPosition;
        let mut document = generate_model_document(20, 5);
        for section in &mut document.sections {
            section.vertical = true;
        }
        let (mut view, _rx) = DocView::open(document);
        view.paginate_everything();
        let count = view.document().paragraph_count();
        let at = |view: &DocView, i: usize| DocPosition {
            block: view.document().paragraph_at(i).unwrap().id,
            offset: 0,
        };
        let mut cells = Vec::new();
        for place in [at(&view, count / 4), at(&view, count * 3 / 4)] {
            view.edit(|e| {
                e.set_caret(place, false);
                e.insert_table(2, 2, 200.0)
            })
            .unwrap();
            cells.push(view.editor().caret());
        }
        view.paginate_everything();
        view.edit(|e| {
            e.set_caret(cells[0], false);
            e.set_list(Some(libertum_model::ListStyle::Numbered))
        })
        .unwrap();
        view.edit(|e| {
            e.set_caret(cells[1], false);
            e.insert_row_below()
        })
        .unwrap();
        // A paragraph that turned counts as changed, so what is on the pages is compared and
        // not their hashes.
        view.paginate_everything();
        let geometry = PageGeometry::from_setup(&view.document().page_setup());
        let mut fresh =
            LayoutState::from_document(view.document(), geometry, LayoutOptions::default());
        fresh.paginate_all();
        let layout = view.layout.read().unwrap();
        assert_eq!(layout.page_count(), fresh.page_count());
        for (page, fresh) in layout.pages().iter().zip(fresh.pages()) {
            assert_eq!(page.slices, fresh.slices);
            assert_eq!(page.tables, fresh.tables);
        }
    }

    /// Select All on a long document: the canvas asks for the highlight of the pages near the
    /// view only, and what it gets is the same as the matching part of the full highlight.
    #[test]
    fn selection_rects_on_pages_match_the_full_selection_there() {
        let (mut view, _rx) = DocView::open(libertum_layout::spike::generate_model_document(40, 5));
        view.paginate_everything();
        view.select_all();
        let full = view.selection_rects();
        let near = view.selection_rects_on(10..13);
        assert!(!near.is_empty());
        assert!(near.len() < full.len() / 4, "only a few pages' worth");
        for page in 11..12 {
            let expected: Vec<_> = full.iter().filter(|r| r.page == page).collect();
            let got: Vec<_> = near.iter().filter(|r| r.page == page).collect();
            assert_eq!(expected, got, "page {page}");
        }
        assert!(
            view.selection_rects_on(500..510).is_empty(),
            "beyond the pages"
        );
    }

    #[test]
    fn plans_for_pages_far_from_the_viewport_are_forgotten() {
        // A source with 400 pages, so `request` can run without a live worker.
        let pages = PageMap::default();
        {
            let mut map = lock(&pages.0);
            map.hashes = vec![1; 400];
            map.complete = true;
        }
        let source = PageSource {
            pages,
            cache: Arc::new(Mutex::new(HandleCache::new(1024))),
            plans: Arc::new(Mutex::new(Plans::default())),
            queue: Arc::new(RenderQueue::default()),
            pace: Arc::new(Pace::default()),
        };
        let plan = || BandPlan {
            page_hash: 1,
            height: 100,
            rows: 100,
            keys: Vec::new(),
        };
        for page in 0..400 {
            if page != 300 {
                lock(&source.plans).set(page, 1.0, plan());
            }
        }
        assert_eq!(lock(&source.plans).len(), 399);

        // Scrolling to page 300 keeps a margin either side and forgets the rest. (Page 300
        // itself has no plan yet, so the request is not a no-op that skips pruning.)
        source.request(&[300], 1.0);
        let plans = lock(&source.plans);
        assert_eq!(plans.len(), 400 - (300 - PENDING_MARGIN - PLAN_MARGIN) - 1);
        assert!(plans.current(163, 1.0, 1).is_none(), "far behind");
        assert!(plans.current(164, 1.0, 1).is_some(), "margin kept");
        assert!(plans.current(399, 1.0, 1).is_some());
    }

    /// A source with `count` pages and nothing cached, for queue tests.
    fn queue_source(count: usize) -> PageSource {
        let pages = PageMap::default();
        {
            let mut map = lock(&pages.0);
            map.hashes = vec![1; count];
            map.complete = true;
        }
        PageSource {
            pages,
            cache: Arc::new(Mutex::new(HandleCache::new(1024))),
            plans: Arc::new(Mutex::new(Plans::default())),
            queue: Arc::new(RenderQueue::default()),
            pace: Arc::new(Pace::default()),
        }
    }

    /// Does the render worker's work for `width` px wide pages until the queue is empty, and
    /// returns the page of every strip drawn. A page's hash changes only its fourth strip.
    fn draw_queued(source: &PageSource, width: u32) -> Vec<usize> {
        let mut drawn = Vec::new();
        loop {
            let job = next_job(&mut lock(&source.queue.inner), false, false);
            let Some((page, scale)) = job else {
                return drawn;
            };
            let version = source.pages.hash(page).expect("a page");
            let width = (width as f32 * scale) as u32;
            let (height, rows) = (width * 99 / 70, band_rows(width));
            let keys = (0..height.div_ceil(rows)).map(|band| BandKey {
                page,
                band,
                hash: if band == 3 { version } else { 0 },
                scale_bits: scale.to_bits(),
            });
            let plan = BandPlan {
                page_hash: version,
                height,
                rows,
                keys: keys.collect(),
            };
            lock(&source.plans).set(page, scale, plan.clone());
            let mut cache = lock(&source.cache);
            let strips: Vec<_> = (0..plan.keys.len())
                .filter(|&i| !cache.contains(&plan.keys[i]))
                .map(|i| {
                    let handle = Handle::from_rgba(1, 1, vec![255u8; 4]);
                    (plan.keys[i], handle, (plan.span(i).1 * width * 4) as usize)
                })
                .collect();
            drawn.extend(strips.iter().map(|_| page));
            cache.store(page, scale, &plan, strips);
        }
    }

    /// What the app asks for with `visible` in view on `width` px wide pages.
    fn ask(source: &PageSource, width: u32, visible: std::ops::Range<usize>) {
        let mut pages: Vec<usize> = (visible.start - 2..visible.end + 2).collect();
        pages.sort_by_key(|p| p.abs_diff(visible.start));
        let bytes = (width * (width * 99 / 70) * 4) as usize;
        source.request_tiered(&pages, 1.0, visible, 1.0, bytes);
    }

    /// The cache used to fill up with pins and with strips of earlier versions, which pushed
    /// out the pages around the view (or in it), and each keystroke drew those again.
    #[test]
    fn typing_draws_only_the_strip_it_changed_at_every_page_size() {
        let _lite = lock_previews_for_test();
        set_previews(false);
        for (lite, width, visible) in [
            (true, 794, 50..51),
            (true, 1115, 50..51),
            (true, 1115, 50..52),
            (true, 1588, 50..52),
            (true, 3176, 50..52),
            (false, 1115, 50..52),
            (false, 1588, 50..52),
            (false, 2230, 50..52),
            (false, 3176, 50..52),
        ] {
            let case = format!("lite {lite}, {width} px, {visible:?} in view");
            let source = queue_source(400);
            source.set_lite_budget(lite);
            if !lite {
                source.set_chapter_pins((0..30).map(|c| 60 + c * 10).collect());
            }
            ask(&source, width, visible.clone());
            draw_queued(&source, width);
            let held = source.cache_stats();
            for key in 0..200 {
                lock(&source.pages.0).hashes[50] += 1;
                ask(&source, width, visible.clone());
                assert_eq!(draw_queued(&source, width), [50], "{case}, key {key}");
                assert!(
                    visible.clone().all(|p| source.has_exact(p, 1.0)),
                    "{case}, key {key}: every page in view is complete"
                );
            }
            assert_eq!(source.cache_stats(), held, "{case}: nothing piles up");
        }
    }

    #[test]
    fn a_ring_that_does_not_fit_keeps_the_page_ahead() {
        let _lite = lock_previews_for_test();
        set_previews(false);
        let source = queue_source(400);
        source.set_lite_budget(true);
        // Three pages of this size fit the lightweight cache.
        ask(&source, 1588, 50..52);
        ask(&source, 1588, 60..62);
        assert_eq!(queued(&source), [60, 61, 62]);
        ask(&source, 1588, 55..57);
        assert_eq!(queued(&source), [55, 56, 54]);
    }

    #[test]
    fn a_pin_that_gave_way_is_not_drawn_again_at_every_page_edge() {
        let _lite = lock_previews_for_test();
        set_previews(false);
        let source = queue_source(400);
        source.set_lite_budget(true);
        // One end fits beside one page in view and its ring, none beside two.
        let mut drawn = Vec::new();
        for page in 50..60 {
            ask(&source, 1115, page..page + 1);
            drawn.extend(draw_queued(&source, 1115));
            ask(&source, 1115, page..page + 2);
            drawn.extend(draw_queued(&source, 1115));
        }
        let strips = drawn.iter().filter(|p| **p == 50).count();
        let pins: Vec<usize> = drawn.into_iter().filter(|p| *p < 40).collect();
        assert_eq!(pins, vec![0; strips], "the first page, once");
    }

    fn queued(source: &PageSource) -> Vec<usize> {
        lock(&source.queue.inner)
            .wanted
            .iter()
            .map(|&(p, _)| p)
            .collect()
    }

    #[test]
    fn a_fast_scroll_drops_pending_pages_it_has_passed_but_keeps_the_ones_ahead() {
        let source = queue_source(400);
        source.request(&[50, 49, 51, 48, 52], 1.0);
        source.request(&[60, 59, 61, 58, 62], 1.0);
        let q = queued(&source);
        for page in [60, 59, 61, 58, 62] {
            assert!(q.contains(&page), "the new range is queued: {q:?}");
        }
        assert!(
            q.iter().all(|&p| p >= 58),
            "pages the view left behind are not rendered: {q:?}"
        );
        // Scrolling back reverses the rule: what is now behind (the higher pages) is dropped.
        source.request(&[55, 54, 56, 53, 57], 1.0);
        let q = queued(&source);
        assert!(q.iter().all(|&p| p <= 57), "{q:?}");
        assert!(q.contains(&55) && q.contains(&57));
    }

    #[test]
    fn when_moving_the_page_ahead_is_rendered_before_the_page_behind_at_equal_distance() {
        let source = queue_source(400);
        source.request(&[10, 9, 11], 1.0);
        source.request(&[20, 19, 21, 18, 22], 1.0);
        let q = queued(&source);
        assert_eq!(&q[..5], &[20, 21, 19, 22, 18], "{q:?}");
    }

    #[test]
    fn the_first_request_keeps_the_callers_order_and_drops_nothing() {
        let source = queue_source(400);
        source.request(&[5, 4, 6, 3, 7], 1.0);
        assert_eq!(queued(&source), vec![5, 4, 6, 3, 7]);
    }

    #[test]
    fn strips_of_pages_the_view_has_left_are_released_but_blank_ones_and_near_ones_stay() {
        let mut cache = HandleCache::new(1 << 20);
        let h = || Handle::from_rgba(1, 1, vec![255u8; 4]);
        let key = |page, band| BandKey {
            page,
            band,
            hash: page as u64,
            scale_bits: 1.0f32.to_bits(),
        };
        for page in 0..20 {
            cache.insert(key(page, 0), h(), 100);
            cache.insert(key(page, 1), h(), 100);
        }
        cache.insert(key(BLANK_BAND_PAGE, 0), h(), 100);
        assert_eq!(cache.bytes(), 4100);
        let freed = cache.retain_pages(5, 8);
        assert_eq!(freed, 3200, "16 strips of pages outside 5..=8");
        assert_eq!(cache.bytes(), 900, "8 strips and the blank one");
        assert!(cache.contains(&key(6, 1)));
        assert!(cache.contains(&key(BLANK_BAND_PAGE, 0)));
        assert!(!cache.contains(&key(4, 0)));
        assert!(!cache.contains(&key(9, 0)));
    }

    #[test]
    fn pinned_strips_cannot_fill_a_small_cache_and_push_out_the_pages_in_view() {
        // The lightweight cache is 48 MB, and pinned ends alone can exceed that at a large scale.
        let _lite = lock_previews_for_test();
        set_previews(false);
        let source = queue_source(100);
        source.set_lite_budget(true);
        let h = || Handle::from_rgba(1, 1, vec![255u8; 4]);
        let key = |page| BandKey {
            page,
            band: 0,
            hash: 1,
            scale_bits: 1.0f32.to_bits(),
        };
        let bytes = 16 * 1024 * 1024;
        for page in [0, 1, 98, 99] {
            lock(&source.cache).insert(key(page), h(), bytes);
        }
        // Three pages in view at 16 MB each leave no room for pins, or for the ring.
        source.request_tiered(&[51, 50, 52, 49, 53], 1.0, 50..53, 1.0, bytes);
        assert_eq!(queued(&source), [51, 50, 52]);
        assert!(lock(&source.queue.inner).pins.is_empty());
        for page in 50..53 {
            lock(&source.cache).insert(key(page), h(), bytes);
        }
        let cache = lock(&source.cache);
        assert!(
            (50..53).all(|page| cache.contains(&key(page))),
            "every page in view is held"
        );
    }

    #[test]
    fn the_lightweight_budget_holds_less_and_lets_go_of_the_strips_of_the_other_view() {
        let _lite = lock_previews_for_test();
        let source = queue_source(400);
        let key = |page| BandKey {
            page,
            band: 0,
            hash: 1,
            scale_bits: 1.0f32.to_bits(),
        };
        let h = || Handle::from_rgba(1, 1, vec![255u8; 4]);
        source.set_lite_budget(false);
        {
            let mut cache = lock(&source.cache);
            for page in 0..50 {
                cache.insert(key(page), h(), 1024 * 1024);
            }
            assert_eq!(cache.len(), 50, "the normal cap holds fifty megabytes");
        }
        source.set_lite_budget(true);
        assert_eq!(lock(&source.cache).len(), 0, "the other view's strips go");
        {
            let mut cache = lock(&source.cache);
            for page in 0..100 {
                cache.insert(key(page), h(), 1024 * 1024);
            }
            assert_eq!(cache.len(), 48, "the lightweight cap is 48 MB");
            assert!(cache.contains(&key(99)), "the newest stay");
            assert!(!cache.contains(&key(0)), "the oldest go");
        }
        source.set_lite_budget(false);
        assert_eq!(lock(&source.cache).len(), 0);
        let mut cache = lock(&source.cache);
        for page in 0..100 {
            cache.insert(key(page), h(), 1024 * 1024);
        }
        assert_eq!(cache.len(), 100, "back to the normal cap");
    }

    #[test]
    fn a_long_scroll_keeps_only_the_strips_near_where_the_view_is() {
        let _lite = lock_previews_for_test();
        let source = queue_source(400);
        let h = || Handle::from_rgba(1, 1, vec![255u8; 4]);
        let key = |page| BandKey {
            page,
            band: 0,
            hash: 1,
            scale_bits: 1.0f32.to_bits(),
        };
        {
            let mut cache = lock(&source.cache);
            for page in 0..400 {
                cache.insert(key(page), h(), 1);
            }
        }
        source.request(&[200, 199, 201], 1.0);
        let cache = lock(&source.cache);
        assert!(cache.contains(&key(200)));
        assert!(cache.contains(&key(201 + KEEP_PAGES)));
        assert!(cache.contains(&key(199 - KEEP_PAGES)));
        assert!(!cache.contains(&key(202 + KEEP_PAGES)));
        assert!(!cache.contains(&key(100)));
        // The first and last two pages are pinned, so they stay though they are far off.
        for page in [0, 1, 398, 399] {
            assert!(cache.contains(&key(page)), "page {page} is pinned");
        }
        assert_eq!(cache.len(), 3 + 2 * KEEP_PAGES + 4);
    }

    #[test]
    fn pinned_strips_survive_the_distance_release_and_the_age_limit() {
        let mut cache = HandleCache::new(1000);
        let h = || Handle::from_rgba(1, 1, vec![255u8; 4]);
        let scale = 1.0f32.to_bits();
        let key = |page| BandKey {
            page,
            band: 0,
            hash: 1,
            scale_bits: scale,
        };
        cache.insert(key(3), h(), 400);
        cache.pinned = [(3, scale)].into();
        // Newer strips push the cache over its cap: the oldest unpinned go, the pinned stays.
        for page in 10..14 {
            cache.insert(key(page), h(), 400);
        }
        assert!(cache.contains(&key(3)), "pinned, though the oldest");
        assert!(!cache.contains(&key(10)), "unpinned old strips go instead");
        // And the distance release leaves it alone.
        cache.retain_pages(12, 13);
        assert!(cache.contains(&key(3)));
        assert!(!cache.contains(&key(11)));
        // A pin at another scale is not this strip.
        cache.pinned = [(3, 2.0f32.to_bits())].into();
        cache.retain_pages(12, 13);
        assert!(!cache.contains(&key(3)), "unpinned once the scale moved on");
    }

    #[test]
    fn the_ends_and_the_chapter_pages_are_pinned_and_drawn_last() {
        let source = queue_source(400);
        source.request(&[200, 199, 201], 1.0);
        let low = 1.0 * PIN_FACTOR;
        {
            let q = lock(&source.queue.inner);
            let sharp: Vec<usize> = q.pins.iter().filter(|j| j.1 == 1.0).map(|j| j.0).collect();
            assert_eq!(sharp, vec![0, 1, 398, 399], "both ends, sharp");
            assert!(q.pins.iter().all(|j| j.1 == 1.0), "no chapters yet");
        }
        source.set_chapter_pins(vec![50, 51, 300]);
        let mut q = lock(&source.queue.inner);
        let small: Vec<usize> = q.pins.iter().filter(|j| j.1 == low).map(|j| j.0).collect();
        assert_eq!(
            small,
            vec![50, 51, 300],
            "chapter pages, small, nearest first as given"
        );
        // Pins come after the sharp pages and previews, and wait out a fast scroll.
        q.wanted = vec![(200, 1.0)];
        // Previews depend on a setting shared by all tests: leave them out of this one.
        q.preview.clear();
        assert_eq!(next_job(&mut q, false, false), Some((200, 1.0)));
        assert_eq!(next_job(&mut q, true, true), None, "held back by a fling");
        assert_eq!(next_job(&mut q, false, false), Some((0, 1.0)));
        drop(q);
        let cache = lock(&source.cache);
        assert!(cache.pinned.contains(&(50, low.to_bits())));
        assert!(cache.pinned.contains(&(399, 1.0f32.to_bits())));
    }

    #[test]
    fn the_render_worker_draws_the_pinned_pages_when_it_has_nothing_else_to_do() {
        let (view, _rx) = DocView::open(libertum_layout::spike::generate_model_document(12, 3));
        let source = view.source.clone();
        let (scale, low) = (1.0f32, 1.0 * PIN_FACTOR);
        // Wait for pagination, as the app does, then ask for the first page and pin two chapters.
        let started = Instant::now();
        while !source.pages.is_complete() && started.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(source.pages.is_complete());
        let last = source.pages.known_pages() - 1;
        source.request(&[0], scale);
        source.set_chapter_pins(vec![5, 7]);
        let done = |source: &PageSource| {
            source.has_exact(0, scale)
                && source.has_exact(1, scale)
                && source.has_exact(last, scale)
                && source.has_exact(last - 1, scale)
                && source.has_exact(5, low)
                && source.has_exact(7, low)
        };
        let started = Instant::now();
        while !done(&source) && started.elapsed() < Duration::from_secs(20) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(done(&source), "ends sharp and chapters small were drawn");
        assert!(
            !source.has_exact(3, scale),
            "pages nobody asked for were not"
        );
        // They are pinned, so a distance release from far away leaves them.
        source.request(&[last], scale);
        assert!(
            source.has_exact(5, low),
            "kept after the view moved to the end"
        );
        assert!(source.has_exact(0, scale), "the first page too");
        // And a page asked for is drawn small if not sharp yet: the bands show the pinned one.
        let bands = source.bands(5, scale);
        assert!(!bands.complete);
        assert!(!bands.under.is_empty() && bands.under.iter().all(|b| b.smooth));
    }

    #[test]
    fn pages_of_a_set_of_paragraphs_come_back_in_one_pass_in_document_order() {
        let (mut view, _rx) = DocView::open(libertum_layout::spike::generate_model_document(6, 3));
        view.paginate_everything();
        let ids: std::collections::HashSet<u64> =
            view.document().paragraphs().map(|p| p.id.0).collect();
        let pages = view.page_indices_of_blocks(&ids);
        assert!(!pages.is_empty());
        assert_eq!(pages[0], 0, "the first paragraph is on the first page");
        assert!(pages.windows(2).all(|w| w[0] <= w[1]), "document order");
        assert!(*pages.last().unwrap() < view.page_total());
        let none = std::collections::HashSet::from([u64::MAX]);
        assert!(view.page_indices_of_blocks(&none).is_empty());
    }

    #[test]
    fn a_fast_scroll_is_two_changes_close_together_and_a_single_jump_is_not() {
        let pace = Pace::default();
        assert!(!pace.fast(), "never moved");
        pace.moved();
        assert!(
            !pace.fast(),
            "one page-edge crossing (a jump, typing) is not a fling"
        );
        pace.moved();
        assert!(pace.fast(), "a second one straight after is");
        assert!(pace.fast_for() <= FAST_HOLD);
    }

    #[test]
    fn previews_are_queued_after_the_sharp_pages_and_run_ahead_while_flinging() {
        let _lock = lock(&PREVIEWS_TEST_LOCK);
        set_previews(true);
        let source = queue_source(400);
        let at = preview_scale(1.0).expect("previews are on");
        source.request(&[10, 9, 11], 1.0);
        source.request(&[20, 19, 21], 1.0);
        source.request(&[30, 29, 31], 1.0);
        let q = lock(&source.queue.inner);
        // The sharp queue is what it was without previews.
        assert!(q.wanted.iter().all(|&(_, s)| s == 1.0));
        // Previews at the smaller scale: the ring, and the pages ahead of the travel.
        assert_eq!(q.preview_scale, at);
        for page in [30, 29, 31, 32, 33, 34, 35] {
            assert!(q.preview.contains(&page), "{page} in {:?}", q.preview);
        }
        assert!(
            !q.preview.contains(&36),
            "no further ahead than PREVIEW_AHEAD"
        );
        assert!(!q.preview.contains(&20), "nothing behind the ring");
        assert_eq!(q.preview[0], 30, "the current page first");
    }

    #[test]
    fn the_worker_takes_previews_before_sharp_pages_only_while_they_are_held_back() {
        let mut q = Queue {
            wanted: vec![(5, 1.0), (6, 1.0)],
            preview: vec![5, 6],
            preview_scale: 0.5,
            ..Queue::default()
        };
        // Held back (a fling): previews, then nothing, with the sharp pages left in place.
        assert_eq!(next_job(&mut q, true, true), Some((5, 0.5)));
        assert_eq!(next_job(&mut q, true, true), Some((6, 0.5)));
        assert_eq!(next_job(&mut q, true, true), None);
        assert_eq!(q.wanted.len(), 2);
        // Not held: sharp first, previews with the idle time after.
        q.preview = vec![7];
        assert_eq!(next_job(&mut q, false, false), Some((5, 1.0)));
        assert_eq!(next_job(&mut q, false, false), Some((6, 1.0)));
        assert_eq!(next_job(&mut q, false, false), Some((7, 0.5)));
        assert_eq!(next_job(&mut q, false, false), None);
    }

    #[test]
    fn a_page_with_no_sharp_strips_shows_its_preview_smoothed() {
        let (view, _rx) = DocView::open(libertum_layout::spike::generate_model_document(2, 3));
        let _lock = lock(&PREVIEWS_TEST_LOCK);
        set_previews(true);
        let source = view.source.clone();
        let scale = 1.0;
        let at = preview_scale(scale).expect("previews are on");
        let st = view.layout.read().unwrap();
        let plan = plan_bands(&st, 0, at).expect("plan");
        drop(st);
        let h = || Handle::from_rgba(1, 1, vec![255u8; 4]);
        {
            let mut cache = lock(&source.cache);
            for k in &plan.keys {
                cache.insert(*k, h(), 4);
            }
        }
        lock(&source.plans).set(0, at, plan.clone());
        let bands = source.bands(0, scale);
        assert!(!bands.complete, "the sharp page is not there");
        assert!(bands.over.is_empty());
        assert_eq!(bands.under.len(), plan.keys.len(), "the preview stands in");
        assert!(
            bands.under.iter().all(|b| b.smooth),
            "and is drawn smoothed"
        );
        let last = bands.under.last().expect("strip");
        assert!((last.bottom - 1.0).abs() < 1e-6, "it covers the whole page");
        // The previous strips at the sharp scale are preferred, and are pixel for pixel.
        let st = view.layout.read().unwrap();
        let sharp = plan_bands(&st, 0, scale).expect("plan");
        drop(st);
        let mut older = sharp.clone();
        older.keys[0].hash ^= 1;
        {
            let mut cache = lock(&source.cache);
            for k in &older.keys {
                cache.insert(*k, h(), 4);
            }
        }
        lock(&source.plans).set(0, scale, older);
        lock(&source.plans).set(0, scale, sharp);
        let bands = source.bands(0, scale);
        assert!(bands.under.iter().all(|b| !b.smooth));
    }

    #[test]
    fn the_paginator_holds_back_only_while_the_reader_moves_and_is_well_covered() {
        let pace = Pace::default();
        assert!(!pace.should_wait(500), "never moved: run");
        pace.want(10);
        pace.moved();
        assert!(
            pace.should_wait(10 + PACE_LOOKAHEAD),
            "moving, well ahead: wait"
        );
        assert!(
            !pace.should_wait(10 + PACE_LOOKAHEAD - 1),
            "moving but near the end of what is built: run"
        );
        pace.want(1_000);
        assert!(
            !pace.should_wait(500),
            "a jump past what is built: run flat out"
        );
        pace.want(10);
        // The clock counts from the first call in the process, so a test that runs first has
        // to let it pass the quiet period before it can be set back by that much.
        let quiet = PACE_QUIET.as_millis() as u64;
        while pace_clock() <= quiet + 1 {
            std::thread::sleep(Duration::from_millis(10));
        }
        pace.moved
            .store(pace_clock() - quiet - 1, Ordering::Relaxed);
        assert!(!pace.should_wait(10_000), "quiet again: run");
    }

    #[test]
    fn page_views_are_shared_between_calls_and_rebuilt_after_an_edit() {
        use libertum_editor::DocPosition;
        use libertum_model::{BlockId, Document, Paragraph};

        let doc = Document::from_paragraphs(vec![
            Paragraph::new(BlockId(1), "one"),
            Paragraph::new(BlockId(2), "two"),
        ]);
        let (mut view, _rx) = DocView::open(doc);
        let first = view.editor().document().first_id().expect("block");

        let geometries = view.page_geometries();
        let again = view.page_geometries();
        assert!(
            Arc::ptr_eq(&geometries, &again),
            "a draw or a scroll event reuses the vectors"
        );
        let used = view.page_used_heights();
        let used_again = view.page_used_heights();
        assert!(Arc::ptr_eq(&used, &used_again));

        view.edit(|ed| {
            ed.set_caret(
                DocPosition {
                    block: first,
                    offset: 0,
                },
                false,
            );
            ed.insert_text("more ")
        })
        .expect("edit");
        let after_same_height = view.page_geometries();
        assert!(
            Arc::ptr_eq(&geometries, &after_same_height),
            "a stationary edit that keeps geometries and used heights unchanged reuses the Arcs"
        );
        view.edit(|ed| ed.insert_page_break()).expect("page break");
        let after = view.page_geometries();
        assert!(
            !Arc::ptr_eq(&geometries, &after),
            "page count changed, so the next call rebuilds"
        );
        assert_eq!(after.len(), view.page_total());
    }
}

/// Timing probe for typing into a long document (`LIBERTUM_TYPING_PROBE=<file.lbtd>`, release
/// build): opens it, waits for pagination, then times single-character edits at the start, in
/// the middle and near the end, and how long the page map takes to be complete again.
#[cfg(test)]
mod typing_probe {
    use super::*;

    #[test]
    #[ignore = "measures a real document; run with LIBERTUM_TYPING_PROBE=<file> --ignored"]
    fn typing_into_a_long_document() {
        let Some(path) = std::env::var_os("LIBERTUM_TYPING_PROBE") else {
            return;
        };
        let native = libertum_native::Native::open(std::path::Path::new(&path)).expect("open");
        let (mut view, _events) = DocView::open(native.document().clone());
        let wait = |view: &DocView| {
            let started = Instant::now();
            while !view.source.pages.is_complete() {
                std::thread::sleep(Duration::from_millis(5));
                if started.elapsed() > Duration::from_secs(120) {
                    break;
                }
            }
            started.elapsed()
        };
        println!(
            "initial pagination: {:?}, pages {}",
            wait(&view),
            view.page_total()
        );
        let ids: Vec<BlockId> = view.document().paragraph_ids().collect();
        for (label, at) in [
            ("start", 0),
            ("middle", ids.len() / 2),
            ("end", ids.len().saturating_sub(3)),
        ] {
            let block = ids[at];
            view.move_caret(|ed| {
                ed.set_caret(libertum_editor::DocPosition { block, offset: 0 }, false)
            });
            let mut sync = Vec::new();
            let mut settle = Vec::new();
            for c in "Teh quikc borwn fox jumpd ovr the dgo and kept running far past the end of the line so it wraps\n\n".chars() {
                let t = Instant::now();
                view.edit(|ed| ed.insert_text(&c.to_string())).expect("edit");
                if c == '\n' {
                    let synced = t.elapsed();
                    let settled = wait(&view);
                    println!("  Enter: edit sync {synced:?}, page map complete again {settled:?}");
                }
                sync.push(t.elapsed());
                settle.push(wait(&view));
            }
            let ms = |d: &[Duration]| {
                let mut v: Vec<f64> = d.iter().map(|d| d.as_secs_f64() * 1000.0).collect();
                v.sort_by(f64::total_cmp);
                (v[v.len() / 2], v[v.len() - 1])
            };
            let (sync_p50, sync_max) = ms(&sync);
            let (settle_p50, settle_max) = ms(&settle);
            println!(
                "{label}: edit sync p50 {sync_p50:.1} ms max {sync_max:.1} ms; \
                 page map complete again p50 {settle_p50:.1} ms max {settle_max:.1} ms"
            );
        }
    }

    #[test]
    fn a_fling_holds_the_ring_but_not_the_pages_in_view() {
        let mut q = Queue {
            wanted: vec![(11, 1.0), (10, 1.0), (12, 1.0), (9, 0.5)],
            visible: 11..12,
            ..Queue::default()
        };
        // Fast: the one page in view first, then nothing until the fling slows.
        assert_eq!(next_job(&mut q, false, true), Some((11, 1.0)));
        assert_eq!(next_job(&mut q, false, true), None);
        // Once it is known which way the view moves, the page about to scroll in is not held.
        q.dir = 1;
        assert_eq!(next_job(&mut q, false, true), Some((12, 1.0)));
        assert_eq!(next_job(&mut q, false, true), None);
        q.dir = -1;
        assert_eq!(next_job(&mut q, false, true), Some((10, 1.0)));
        assert_eq!(next_job(&mut q, false, true), None);
        // Slow again: the ring follows, in order.
        assert_eq!(next_job(&mut q, false, false), Some((9, 0.5)));
    }

    #[test]
    fn small_ring_pages_are_sharpened_last_and_never_during_a_fling() {
        let mut q = Queue {
            wanted: vec![(5, 1.0)],
            idle: vec![(4, 1.0)],
            pins: vec![(0, 1.0)],
            visible: 5..6,
            ..Queue::default()
        };
        assert_eq!(next_job(&mut q, false, false), Some((5, 1.0)));
        assert_eq!(
            next_job(&mut q, false, true),
            Some((0, 1.0)),
            "pins are not held here"
        );
        let mut q = Queue {
            idle: vec![(4, 1.0)],
            ..Queue::default()
        };
        assert_eq!(next_job(&mut q, false, true), None);
        assert_eq!(next_job(&mut q, false, false), Some((4, 1.0)));
    }

    #[test]
    fn the_caret_follows_bold_and_italic_typing() {
        let document = Document::from_paragraphs(vec![libertum_model::Paragraph::new(
            libertum_model::BlockId(1),
            "Some words to type after.",
        )]);
        let (mut view, _rx) = DocView::open(document);
        view.paginate_everything();
        view.move_caret(|ed| ed.move_doc_end(false));
        let plain = view.caret_style();
        assert!(
            !plain.bold && plain.slant_deg == 0.0,
            "plain text: {plain:?}"
        );
        view.edit(|ed| ed.toggle_bold()).expect("bold");
        assert!(view.caret_style().bold);
        view.edit(|ed| ed.toggle_bold()).expect("bold off");
        view.edit(|ed| ed.toggle_italic()).expect("italic");
        let italic = view.caret_style();
        assert!(!italic.bold);
        assert!(
            (5.0..=30.0).contains(&italic.slant_deg),
            "a lean in a sensible range: {italic:?}"
        );
        view.edit(|ed| ed.toggle_bold()).expect("bold on");
        let both = view.caret_style();
        assert!(both.bold && both.slant_deg > 0.0, "both: {both:?}");
    }

    #[test]
    fn battery_worker_count_scales_from_two_to_three_at_large_doc_threshold() {
        assert_eq!(layout_threads_for_power(0, true), 2);
        assert_eq!(layout_threads_for_power(99, true), 2);
        assert_eq!(layout_threads_for_power(100, true), 3);
        assert_eq!(layout_threads_for_power(770, true), 3);
        assert_eq!(layout_threads_for_power(770, false), 0);
    }

    #[test]
    fn sync_keeps_earlier_pages_when_final_page_fields_total_is_unchanged() {
        let mut paras: Vec<libertum_model::Paragraph> = (1..=80)
            .map(|i| {
                libertum_model::Paragraph::new(
                    libertum_model::BlockId(i),
                    format!("Paragraph {i}: {}", "word ".repeat(30)),
                )
            })
            .collect();
        let mut document = Document::from_paragraphs(std::mem::take(&mut paras));
        document.sections[0].footers =
            libertum_model::HeadersFooters::with_default("{page} of {pages}");
        let (mut view, _rx) = DocView::open(document);
        view.paginate_everything();
        let pages_before = view.page_total();
        assert!(
            pages_before >= 3,
            "expected multi-page doc, got {pages_before}"
        );
        let gen_before = view.source.pages.generation();
        let views_before = view.page_views();
        view.move_caret(|ed| ed.move_doc_end(false));
        view.edit(|ed| ed.insert_text(" a"))
            .expect("edit on last page");
        assert_eq!(view.page_total(), pages_before);
        assert!(view.source.pages.generation() > gen_before);
        assert!(
            view.source.pages.changed_from() > 0,
            "expected changed_from > 0 when {{pages}} total is unchanged"
        );
        let views_after = view.page_views();
        assert!(
            Arc::ptr_eq(&views_before.0, &views_after.0),
            "page views should remain shared when total pages and heights match"
        );
    }
}
