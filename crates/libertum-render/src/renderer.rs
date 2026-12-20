//! Page rasterisation.

use std::sync::Arc;

use libertum_layout::parley::PositionedLayoutItem;
use libertum_layout::{
    Decoration, INK_OVERHANG, ImageRole, LEADER_PITCH_PT, LayoutState, ParagraphLayout,
};
use tiny_skia::{Color, Paint, Pixmap, Rect, Transform};

use crate::glyphs::{GlyphCache, GlyphRequest};
use crate::images::ImageCache;
use crate::page_cache::{DEFAULT_PAGE_CACHE_BYTES, PageCache, PageKey};

/// Counters for benchmarks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderStats {
    pub glyph_cache_entries: usize,
    pub glyph_cache_bytes: usize,
    pub glyph_hits: u64,
    pub glyph_misses: u64,
    pub page_cache_pages: usize,
    pub page_cache_bytes: usize,
    /// Bytes of decoded and scaled inline images held.
    pub image_cache_bytes: usize,
    /// Image decodes since creation.
    pub image_decodes: u64,
}

/// Stateful page renderer: owns the swash scale context, the glyph bitmap cache and the page
/// bitmap cache. Keep one per document view.
pub struct PageRenderer {
    glyphs: GlyphCache,
    pages: PageCache,
    images: ImageCache,
    /// The watermark text rasterised last, by a hash of what it shows and at what size.
    watermark: Option<(u64, Arc<Pixmap>, f32)>,
    /// Smooth (antialiased) text, dots and turned images; false gives hard pixel edges.
    antialias: bool,
    /// The lightweight (focus) view: no watermark, plain tables, large pictures reduced and
    /// dithered, linked video and audio as placeholders.
    lite: bool,
}

impl Default for PageRenderer {
    fn default() -> Self {
        Self::new(DEFAULT_PAGE_CACHE_BYTES)
    }
}

impl PageRenderer {
    /// `page_cache_bytes` caps the page bitmap cache (default 64 MB).
    pub fn new(page_cache_bytes: usize) -> Self {
        Self {
            glyphs: GlyphCache::new(32 * 1024 * 1024),
            pages: PageCache::new(page_cache_bytes),
            images: ImageCache::new(),
            watermark: None,
            antialias: true,
            lite: false,
        }
    }

    /// Turns the lightweight rendering of the focus view on or off (off by default). It is part
    /// of the page cache key, so cached pages are never served stale.
    pub fn set_lite(&mut self, on: bool) {
        self.lite = on;
    }

    pub fn lite(&self) -> bool {
        self.lite
    }

    /// Turns antialiasing of text, leader dots and turned images on or off (on by default).
    /// The setting is part of the page cache key, so cached pages are never served stale.
    pub fn set_antialias(&mut self, on: bool) {
        self.antialias = on;
    }

    pub fn antialias(&self) -> bool {
        self.antialias
    }

    pub fn stats(&self) -> RenderStats {
        RenderStats {
            glyph_cache_entries: self.glyphs.len(),
            glyph_cache_bytes: self.glyphs.bytes(),
            glyph_hits: self.glyphs.hits,
            glyph_misses: self.glyphs.misses,
            page_cache_pages: self.pages.len(),
            page_cache_bytes: self.pages.bytes(),
            image_cache_bytes: self.images.bytes(),
            image_decodes: self.images.decodes,
        }
    }

    pub fn page_cache(&mut self) -> &mut PageCache {
        &mut self.pages
    }

    /// Returns the page bitmap, from the page cache when the page content, index and scale
    /// match, otherwise rendering and caching it.
    pub fn cached_page(
        &mut self,
        state: &LayoutState,
        page_index: usize,
        scale: f32,
    ) -> Option<Arc<Pixmap>> {
        let key = PageKey {
            page: page_index,
            content_hash: state.page_content_hash(page_index)?
                ^ if self.antialias { 0 } else { HARD_EDGE_SALT }
                ^ if self.lite { LITE_SALT } else { 0 },
            scale_bits: scale.to_bits(),
        };
        if let Some(p) = self.pages.get(&key) {
            return Some(p);
        }
        let pm = Arc::new(self.render_page(state, page_index, scale)?);
        self.pages.insert(key, pm.clone());
        Some(pm)
    }

    /// Rasterises one page at `scale` (device pixels per point: 1.0 = 72 dpi, 2.0 = HiDPI or
    /// 200% zoom). Returns `None` if `page_index` is out of range.
    pub fn render_page(
        &mut self,
        state: &LayoutState,
        page_index: usize,
        scale: f32,
    ) -> Option<Pixmap> {
        let (_, h) = page_pixel_size(state, page_index, scale);
        self.render_band(state, page_index, scale, 0, h)
    }

    /// Rasterises rows `y0..y0 + rows` of a page's bitmap at `scale`, full width. The result
    /// matches the same rows of [`render_page`](Self::render_page); lines entirely outside the
    /// band are skipped. Returns `None` if the page does not exist or the band is empty.
    pub fn render_band(
        &mut self,
        state: &LayoutState,
        page_index: usize,
        scale: f32,
        y0: u32,
        rows: u32,
    ) -> Option<Pixmap> {
        if state.is_vertical() {
            return self.render_band_vertical(state, page_index, scale, y0, rows);
        }
        self.render_bands(state, page_index, scale, &[(y0, rows)])
            .into_iter()
            .next()
            .map(|(_, pm)| pm)
    }

    /// Rasterises multiple horizontal bands of a page in one pass over its slices, tables,
    /// and decorations, returning `(index_in_spans, pixmap)` for each non-empty band.
    /// Produces the same pixels as calling [`render_band`](Self::render_band) for each span.
    pub fn render_bands(
        &mut self,
        state: &LayoutState,
        page_index: usize,
        scale: f32,
        spans: &[(u32, u32)],
    ) -> Vec<(usize, Pixmap)> {
        if spans.is_empty() {
            return Vec::new();
        }
        if state.is_vertical() {
            return spans
                .iter()
                .enumerate()
                .filter_map(|(idx, &(y0, rows))| {
                    self.render_band_vertical(state, page_index, scale, y0, rows)
                        .map(|pm| (idx, pm))
                })
                .collect();
        }
        let Some(page) = state.pages().get(page_index) else {
            return Vec::new();
        };
        let geo = state.page_geometry(page_index);
        let (w, h) = page_pixel_size(state, page_index, scale);
        let fill = page_fill(state.page_colour(page_index));

        struct BandTarget {
            idx: usize,
            pm: Pixmap,
            shift: f32,
            band_end: f32,
        }

        let mut targets: Vec<BandTarget> = spans
            .iter()
            .enumerate()
            .filter_map(|(idx, &(y0, rows))| {
                let rows = rows.min(h.saturating_sub(y0));
                let mut pm = Pixmap::new(w, rows)?;
                pm.fill(fill);
                Some(BandTarget {
                    idx,
                    pm,
                    shift: y0 as f32 / scale,
                    band_end: (y0 + rows) as f32 / scale,
                })
            })
            .collect();
        if targets.is_empty() {
            return Vec::new();
        }

        if !self.lite
            && let Some(watermark) = state.page_watermark(page_index)
        {
            for target in &mut targets {
                self.draw_watermark(&mut target.pm, &watermark, target.shift, scale, None);
            }
        }

        for target in &mut targets {
            draw_tables(
                page,
                &geo,
                target.shift,
                Some(target.band_end),
                false,
                self.lite,
                &mut |x, y, rw, rh, colour| {
                    fill_rect(&mut target.pm, x, y, rw, rh, colour, scale);
                },
            );
        }

        for slice in &page.slices {
            let Some(pl) = state.paragraph_layout(slice.para) else {
                continue;
            };
            let Some(first) = pl.lines.get(slice.line_start) else {
                continue;
            };
            let dy = geo.margins.top + slice.y - first.top;
            let dx = geo.margins.left + slice.x + pl.x_offset;
            for li in slice.line_start..slice.line_end {
                let Some(line) = pl.lines.get(li) else {
                    continue;
                };
                let pad = line.height * INK_OVERHANG;
                let line_top = dy + line.top - pad;
                let line_bottom = dy + line.top + line.height + pad;
                for target in &mut targets {
                    if line_bottom >= target.shift && line_top <= target.band_end {
                        self.draw_lines(
                            &mut target.pm,
                            &pl,
                            li..li + 1,
                            dx,
                            dy - target.shift,
                            scale,
                        );
                    }
                }
            }
        }

        for decoration in state.page_decorations(page_index) {
            match decoration {
                Decoration::Text { layout, x, y, .. } => {
                    let lines = 0..layout.lines.len();
                    for target in &mut targets {
                        let inside = layout.lines.iter().any(|l| {
                            let pad = l.height * INK_OVERHANG;
                            y + l.top + l.height + pad >= target.shift
                                && y + l.top - pad <= target.band_end
                        });
                        if inside {
                            self.draw_lines(
                                &mut target.pm,
                                &layout,
                                lines.clone(),
                                x,
                                y - target.shift,
                                scale,
                            );
                        }
                    }
                }
                Decoration::Leader { x0, x1, baseline } => {
                    for target in &mut targets {
                        if baseline + 4.0 >= target.shift && baseline - 4.0 <= target.band_end {
                            draw_leader(
                                &mut target.pm,
                                x0,
                                x1,
                                baseline - target.shift,
                                scale,
                                self.antialias,
                            );
                        }
                    }
                }
                Decoration::Rect {
                    x,
                    y,
                    width,
                    height,
                    colour,
                } => {
                    for target in &mut targets {
                        if y + height >= target.shift && y <= target.band_end {
                            fill_rect(
                                &mut target.pm,
                                x,
                                y - target.shift,
                                width,
                                height,
                                colour,
                                scale,
                            );
                        }
                    }
                }
                Decoration::Image {
                    media,
                    x,
                    y,
                    width,
                    height,
                    role,
                } => {
                    let left = (x * scale).round() as i32;
                    let w = (width * scale).round().max(1.0) as u32;
                    let h = (height * scale).round().max(1.0) as u32;
                    for target in &mut targets {
                        if y + height < target.shift || y > target.band_end {
                            continue;
                        }
                        let top = ((y - target.shift) * scale).round() as i32;
                        if !self.draw_picture(
                            &mut target.pm,
                            &media,
                            role,
                            (left, top, w, h),
                            scale,
                        ) {
                            fill_rect(
                                &mut target.pm,
                                x,
                                y - target.shift,
                                width,
                                height,
                                IMAGE_PLACEHOLDER,
                                scale,
                            );
                        }
                    }
                }
            }
        }

        targets.into_iter().map(|t| (t.idx, t.pm)).collect()
    }

    /// Draws one picture into the device rectangle `(left, top, width, height)`. Returns false
    /// for a picture that does not decode (the caller draws its own placeholder).
    ///
    /// The lightweight view draws a linked video or audio player as a placeholder box, keeps a
    /// QR code and any small picture as they are, and reduces and dithers the rest.
    fn draw_picture(
        &mut self,
        pm: &mut Pixmap,
        media: &libertum_model::Media,
        role: ImageRole,
        (left, top, width, height): (i32, i32, u32, u32),
        scale: f32,
    ) -> bool {
        if !self.lite {
            return self.images.draw(pm, media, left, top, width, height);
        }
        match role {
            ImageRole::Video | ImageRole::Audio => {
                draw_media_placeholder(pm, role, (left, top, width, height));
                true
            }
            ImageRole::QrCode => self.images.draw(pm, media, left, top, width, height),
            ImageRole::Picture => {
                let longest = width.max(height) as f32 / scale.max(0.01);
                if longest <= crate::images::LITE_SMALL_PT {
                    self.images.draw(pm, media, left, top, width, height)
                } else {
                    self.images
                        .draw_reduced(pm, media, left, top, width, height)
                }
            }
        }
    }

    /// Draws a watermark into a band whose top is `shift` page points down the page.
    ///
    /// The text is rasterised once, upright, into a translucent bitmap (kept until the text,
    /// its size or the scale changes) and then drawn turned about the page's centre, so
    /// every strip of every page reuses the same bitmap.
    fn draw_watermark(
        &mut self,
        pm: &mut Pixmap,
        watermark: &libertum_layout::WatermarkDraw,
        shift: f32,
        scale: f32,
        turn: Option<Turn>,
    ) {
        use std::hash::{Hash, Hasher};
        use tiny_skia::{FilterQuality, PixmapPaint};
        // Rasterise at no more than 2 px per point: beyond that the turn-and-scale below
        // enlarges it, which keeps the bitmap a few megabytes at any zoom.
        let raster_scale = scale.clamp(0.05, WATERMARK_MAX_RASTER_SCALE);
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        watermark.text.hash(&mut hasher);
        watermark.layout.height.to_bits().hash(&mut hasher);
        watermark.colour.hash(&mut hasher);
        raster_scale.to_bits().hash(&mut hasher);
        self.antialias.hash(&mut hasher);
        let key = hasher.finish();
        let cached = self
            .watermark
            .as_ref()
            .filter(|(k, _, _)| *k == key)
            .map(|(_, bitmap, s)| (bitmap.clone(), *s));
        let (bitmap, bitmap_scale) = match cached {
            Some(found) => found,
            None => {
                let layout = &watermark.layout;
                // Room around the text for ink that reaches past the line box.
                let pad = layout.height * INK_OVERHANG;
                let w = ((layout.layout.width() + 2.0 * pad) * raster_scale)
                    .ceil()
                    .max(1.0) as u32;
                let h = ((layout.height + 2.0 * pad) * raster_scale).ceil().max(1.0) as u32;
                let Some(mut text) = Pixmap::new(w, h) else {
                    return;
                };
                // Black text on white, then turned into coverage: the text renderer blends
                // onto an opaque page, so the alpha is recovered from how dark each pixel is.
                text.fill(Color::WHITE);
                let lines = 0..layout.lines.len();
                self.draw_lines(&mut text, layout, lines, pad, pad, raster_scale);
                let [r, g, b, a] = watermark.colour.map(u32::from);
                for px in text.data_mut().as_chunks_mut::<4>().0 {
                    let coverage = 255 - u32::from(px[0]);
                    let alpha = (coverage * a + 127) / 255;
                    px[0] = ((r * alpha + 127) / 255) as u8;
                    px[1] = ((g * alpha + 127) / 255) as u8;
                    px[2] = ((b * alpha + 127) / 255) as u8;
                    px[3] = alpha as u8;
                }
                let bitmap = Arc::new(text);
                self.watermark = Some((key, bitmap.clone(), raster_scale));
                (bitmap, raster_scale)
            }
        };
        // Bitmap pixels to band pixels: centre on the origin, enlarge to the page scale,
        // turn, then move to the page's centre in this band. On a vertical page the whole
        // watermark is turned a further quarter turn, with the page.
        let centre = match turn {
            Some(turn) => (
                turn.wp - watermark.centre_y,
                watermark.centre_x - turn.shift,
            ),
            None => (watermark.centre_x, watermark.centre_y - shift),
        };
        let enlarge = scale / bitmap_scale;
        let transform = Transform::from_translate(
            -(bitmap.width() as f32) * 0.5,
            -(bitmap.height() as f32) * 0.5,
        )
        .post_scale(enlarge, enlarge)
        .post_rotate(watermark.angle_deg + if turn.is_some() { 90.0 } else { 0.0 })
        .post_translate(centre.0 * scale, centre.1 * scale);
        let paint = PixmapPaint {
            quality: if self.antialias {
                FilterQuality::Bilinear
            } else {
                FilterQuality::Nearest
            },
            ..PixmapPaint::default()
        };
        pm.draw_pixmap(0, 0, bitmap.as_ref().as_ref(), &paint, transform, None);
    }

    /// Rasterises rows `y0..y0 + rows` of a vertical page's sheet at `scale`.
    ///
    /// The text was laid out on the page turned a quarter turn (`PageGeometry::transposed`):
    /// a point (x, y) of that layout page is the point (width - y, x) of the sheet. Lines are
    /// therefore columns running down and stacking from the right. Latin, Cyrillic and digits
    /// turn with the page, a quarter turn clockwise; ideographs, kana, Hangul and East Asian
    /// punctuation are drawn upright in their cells.
    fn render_band_vertical(
        &mut self,
        state: &LayoutState,
        page_index: usize,
        scale: f32,
        y0: u32,
        rows: u32,
    ) -> Option<Pixmap> {
        let page = state.pages().get(page_index)?;
        let geo = state.page_geometry(page_index);
        let sheet = state.physical_page_geometry(page_index);
        let (w, h) = page_pixel_size(state, page_index, scale);
        let rows = rows.min(h.saturating_sub(y0));
        let mut pm = Pixmap::new(w, rows)?;
        let paper = page_fill(state.page_colour(page_index));
        pm.fill(paper);
        let turn = Turn {
            wp: sheet.width_pt,
            shift: y0 as f32 / scale,
            y0: y0 as i32,
        };
        if !self.lite
            && let Some(watermark) = state.page_watermark(page_index)
        {
            self.draw_watermark(&mut pm, &watermark, turn.shift, scale, Some(turn));
        }
        let lite = self.lite;
        draw_tables(
            page,
            &geo,
            0.0,
            None,
            false,
            lite,
            &mut |x, y, w, h, colour| {
                fill_turned(&mut pm, turn, x, y, w, h, colour, scale);
            },
        );
        // Upright tables are on the sheet itself, drawn as on any horizontal page.
        let band_end = turn.shift + rows as f32 / scale;
        draw_tables(
            page,
            &sheet,
            turn.shift,
            Some(band_end),
            true,
            lite,
            &mut |x, y, w, h, colour| {
                fill_rect(&mut pm, x, y, w, h, colour, scale);
            },
        );
        for slice in &page.slices {
            let Some(pl) = state.paragraph_layout(slice.para) else {
                continue;
            };
            let Some(first) = pl.lines.get(slice.line_start) else {
                continue;
            };
            if slice.upright {
                let dy = sheet.margins.top + slice.y - first.top - turn.shift;
                let dx = sheet.margins.left + slice.x + pl.x_offset;
                self.draw_lines(
                    &mut pm,
                    &pl,
                    slice.line_start..slice.line_end,
                    dx,
                    dy,
                    scale,
                );
                continue;
            }
            let dy = geo.margins.top + slice.y - first.top;
            let dx = geo.margins.left + slice.x + pl.x_offset;
            self.draw_lines_vertical(
                &mut pm,
                &pl,
                slice.line_start..slice.line_end,
                dx,
                dy,
                turn,
                scale,
            );
        }
        for decoration in state.page_decorations(page_index) {
            match decoration {
                // Headers, footers and page numbers: on the sheet itself, upright and
                // horizontal at its top or bottom, not turned with the columns.
                Decoration::Text {
                    layout,
                    x,
                    y,
                    sheet: true,
                    ..
                } => {
                    let lines = 0..layout.lines.len();
                    self.draw_lines(&mut pm, &layout, lines, x, y - turn.shift, scale);
                }
                Decoration::Text { layout, x, y, .. } => {
                    let lines = 0..layout.lines.len();
                    self.draw_lines_vertical(&mut pm, &layout, lines, x, y, turn, scale);
                }
                Decoration::Leader { x0, x1, baseline } => {
                    let mut x = x1 - LEADER_DOT_PT;
                    while x >= x0 {
                        fill_turned(
                            &mut pm,
                            turn,
                            x,
                            baseline - LEADER_DOT_PT,
                            LEADER_DOT_PT,
                            LEADER_DOT_PT,
                            [0, 0, 0, 255],
                            scale,
                        );
                        x -= LEADER_PITCH_PT;
                    }
                }
                Decoration::Rect {
                    x,
                    y,
                    width,
                    height,
                    colour,
                } => fill_turned(&mut pm, turn, x, y, width, height, colour, scale),
                Decoration::Image {
                    media,
                    x,
                    y,
                    width,
                    height,
                    role,
                } => {
                    // The layout box of a picture on a vertical page has its width and height
                    // swapped (`ParagraphSnapshot::set_vertical`), so turned back onto the sheet
                    // it is the picture's own shape and the picture is drawn upright in it.
                    let (bx, by, bw, bh) = turn.rect(x, y, width, height);
                    if by + bh < turn.shift || by > turn.shift + rows as f32 / scale {
                        continue;
                    }
                    let left = (bx * scale).round() as i32;
                    let top = (by * scale).round() as i32 - turn.y0;
                    let w_px = (bw * scale).round().max(1.0) as u32;
                    let h_px = (bh * scale).round().max(1.0) as u32;
                    if !self.draw_picture(&mut pm, &media, role, (left, top, w_px, h_px), scale) {
                        fill_turned(&mut pm, turn, x, y, width, height, IMAGE_PLACEHOLDER, scale);
                    }
                }
            }
        }
        Some(pm)
    }

    /// Draws lines `lines` of `pl` on a vertical page's sheet, the layout's origin at
    /// (`dx`, `dy`) layout-page points. See [`render_band_vertical`](Self::render_band_vertical).
    #[allow(clippy::too_many_arguments)]
    fn draw_lines_vertical(
        &mut self,
        pm: &mut Pixmap,
        pl: &ParagraphLayout,
        lines: std::ops::Range<usize>,
        dx: f32,
        dy: f32,
        turn: Turn,
        scale: f32,
    ) {
        // The band's extent down the sheet, points: glyphs outside it are not drawn.
        let band_end = turn.shift + pm.height() as f32 / scale;
        let mut coords: Vec<i16> = Vec::new();
        let mut positions = Vec::new();
        for li in lines {
            let Some(line) = pl.layout.get(li) else {
                continue;
            };
            if let Some(lb) = pl.lines.get(li) {
                for item in line.items() {
                    if let PositionedLayoutItem::GlyphRun(run) = item
                        && let Some(hl) = run.style().brush.highlight
                    {
                        fill_turned(
                            pm,
                            turn,
                            dx + run.offset(),
                            dy + lb.top,
                            run.advance(),
                            lb.height,
                            hl,
                            scale,
                        );
                    }
                }
            }
            for item in line.items() {
                let PositionedLayoutItem::GlyphRun(run) = item else {
                    continue;
                };
                let brush = run.style().brush;
                let color = brush.color;
                let rise = brush.rise_pt();
                let r = run.run();
                let font = r.font();
                let size_pt = r.font_size();
                let size_px = size_pt * scale;
                let synth = r.synthesis();
                coords.clear();
                coords.extend(r.normalized_coords().iter().map(|c| c.to_bits()));
                let metrics = r.font_metrics();
                // Which glyphs stand upright, in the order the glyphs come in.
                let upright = crate::vertical::upright_glyphs(&pl.text, r);
                positions.clear();
                positions.extend(run.positioned_glyphs());
                for (index, g) in positions.iter().enumerate() {
                    let stand = upright
                        .get(index)
                        .copied()
                        .unwrap_or(crate::vertical::Stand::Sideways);
                    let standing = stand.upright();
                    let (x_layout, y_layout) = (dx + g.x, dy + g.y - rise);
                    // The glyph's origin on the sheet, and the box it is drawn in.
                    let (origin_x, origin_y) = if standing {
                        let cell = crate::vertical::upright_cell(stand, &positions, index, size_pt);
                        let (along, across) = crate::vertical::upright_origin(
                            dx + cell.start,
                            y_layout,
                            &cell,
                            metrics.ascent,
                            metrics.descent,
                            turn.wp,
                        );
                        (across, along)
                    } else {
                        (turn.wp - y_layout, x_layout)
                    };
                    // Skip a glyph that cannot reach the band. `origin_y` is down the sheet.
                    let reach = size_pt * 2.0;
                    if origin_y + reach < turn.shift || origin_y - reach > band_end {
                        continue;
                    }
                    let req = GlyphRequest {
                        font_data: font.data.data(),
                        font_id: font.data.id(),
                        font_index: font.index,
                        glyph: g.id,
                        size_px,
                        subpx: 0,
                        coords: &coords,
                        embolden: synth.embolden(),
                        skew_degrees: if standing { synth.skew() } else { None },
                        rotated: !standing,
                        smooth: self.antialias,
                    };
                    if let Some(bm) = self.glyphs.get(&req) {
                        blit_alpha(
                            pm,
                            (origin_x * scale).round() as i32 + bm.left,
                            (origin_y * scale).round() as i32 - turn.y0 - bm.top,
                            bm.width,
                            bm.height,
                            &bm.alpha,
                            color,
                        );
                    }
                }
                // Underline and strikethrough, along the column.
                let style = run.style();
                for (decoration, offset, size) in [
                    (
                        &style.underline,
                        metrics.underline_offset,
                        metrics.underline_size,
                    ),
                    (
                        &style.strikethrough,
                        metrics.strikethrough_offset,
                        metrics.strikethrough_size,
                    ),
                ] {
                    if let Some(d) = decoration {
                        let offset = d.offset.unwrap_or(offset);
                        let size = d.size.unwrap_or(size).max(0.5);
                        let top = dy + run.baseline() - rise - offset - size * 0.5;
                        fill_turned(
                            pm,
                            turn,
                            dx + run.offset(),
                            top,
                            run.advance(),
                            size,
                            d.brush.color,
                            scale,
                        );
                    }
                }
            }
        }
    }

    /// Draws lines `lines` of `pl` with the layout's origin at (`dx`, `dy`) page points.
    fn draw_lines(
        &mut self,
        pm: &mut Pixmap,
        pl: &ParagraphLayout,
        lines: std::ops::Range<usize>,
        dx: f32,
        dy: f32,
        scale: f32,
    ) {
        for li in lines {
            let Some(line) = pl.layout.get(li) else {
                continue;
            };
            // Highlights first, under the glyphs: the run's advance across the line box.
            if let Some(lb) = pl.lines.get(li) {
                for item in line.items() {
                    if let PositionedLayoutItem::GlyphRun(run) = item
                        && let Some(hl) = run.style().brush.highlight
                    {
                        fill_rect(
                            pm,
                            dx + run.offset(),
                            dy + lb.top,
                            run.advance(),
                            lb.height,
                            hl,
                            scale,
                        );
                    }
                }
            }
            let mut coords: Vec<i16> = Vec::new();
            for item in line.items() {
                let PositionedLayoutItem::GlyphRun(run) = item else {
                    continue; // inline boxes (tabs, images): images are page decorations
                };
                let brush = run.style().brush;
                let color = brush.color;
                // Superscript and subscript glyphs sit above or below the line's baseline.
                let rise = brush.rise_pt();
                let r = run.run();
                let font = r.font();
                let size_px = r.font_size() * scale;
                let synth = r.synthesis();
                // parley 0.12 wraps coordinates in `NormalizedCoord(i16)`; swash wants i16.
                coords.clear();
                let raw_coords = r.normalized_coords();
                if !raw_coords.is_empty() {
                    coords.extend(raw_coords.iter().map(|c| c.to_bits()));
                }
                for g in run.positioned_glyphs() {
                    let x = (dx + g.x) * scale;
                    // Hard edges also snap each glyph to a whole pixel.
                    let x = if self.antialias { x } else { x.round() };
                    let y = ((dy + g.y - rise) * scale).round();
                    let xf = x.floor();
                    let subpx = (((x - xf) * 4.0) as u8).min(3);
                    let req = GlyphRequest {
                        font_data: font.data.data(),
                        font_id: font.data.id(),
                        font_index: font.index,
                        glyph: g.id,
                        size_px,
                        subpx,
                        coords: &coords,
                        embolden: synth.embolden(),
                        skew_degrees: synth.skew(),
                        rotated: false,
                        smooth: self.antialias,
                    };
                    if let Some(bm) = self.glyphs.get(&req) {
                        blit_alpha(
                            pm,
                            xf as i32 + bm.left,
                            y as i32 - bm.top,
                            bm.width,
                            bm.height,
                            &bm.alpha,
                            color,
                        );
                    }
                }
                // Underline and strikethrough over the glyphs, at the font's own offsets.
                let style = run.style();
                let metrics = r.font_metrics();
                let lines = [
                    (
                        &style.underline,
                        metrics.underline_offset,
                        metrics.underline_size,
                    ),
                    (
                        &style.strikethrough,
                        metrics.strikethrough_offset,
                        metrics.strikethrough_size,
                    ),
                ];
                for (decoration, offset, size) in lines {
                    if let Some(d) = decoration {
                        let offset = d.offset.unwrap_or(offset);
                        let size = d.size.unwrap_or(size).max(0.5);
                        let top = dy + run.baseline() - rise - offset - size * 0.5;
                        fill_rect(
                            pm,
                            dx + run.offset(),
                            top,
                            run.advance(),
                            size,
                            d.brush.color,
                            scale,
                        );
                    }
                }
            }
        }
    }
}

/// The quarter turn between a vertical page's layout and its sheet: the layout point (x, y)
/// is at (`wp` - y, x) on the sheet, `shift` points further up the band than the sheet's top.
#[derive(Clone, Copy)]
struct Turn {
    /// The sheet's width in points (the layout page's height).
    wp: f32,
    /// How far down the sheet the band starts, points.
    shift: f32,
    /// The same in device pixels. Positions are rounded on the whole sheet and this whole
    /// number of pixels is taken off afterwards, so a band is exactly the same rows of the
    /// page as the whole page would have: rounding after subtracting could tip a tie the other
    /// way.
    y0: i32,
}

impl Turn {
    /// The layout rectangle on the sheet in points: x, y, width, height.
    fn rect(self, x: f32, y: f32, w: f32, h: f32) -> (f32, f32, f32, f32) {
        (self.wp - y - h, x, h, w)
    }
}

/// Fills a layout-page rectangle on a vertical page's sheet. At least a device pixel each
/// way, so a thin line along a column never vanishes.
#[allow(clippy::too_many_arguments)]
fn fill_turned(
    pm: &mut Pixmap,
    turn: Turn,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: [u8; 4],
    scale: f32,
) {
    let (x, y, w, h) = turn.rect(x, y, w, h);
    let mut paint = Paint::default();
    paint.set_color_rgba8(color[0], color[1], color[2], color[3]);
    paint.anti_alias = false;
    if let Some(rect) = Rect::from_xywh(
        x * scale,
        y * scale,
        (w * scale).max(1.0),
        (h * scale).max(1.0),
    ) {
        // Up the band by a whole number of pixels, which cannot change how the edges round.
        let into_band = Transform::from_translate(0.0, -(turn.y0 as f32));
        pm.fill_rect(rect, &paint, into_band, None);
    }
}

/// Emits table cell fills and borders as calls to `fill(x, y, width, height, colour)` in
/// layout-page points with `y` already less `shift`. Tables wholly outside the band, which
/// ends `band_end` points down, are skipped when it is given.
pub(crate) fn emit_table_rects<'a>(
    tables: impl Iterator<Item = &'a libertum_layout::TableDraw>,
    geo: &libertum_layout::PageGeometry,
    shift: f32,
    band_end: Option<f32>,
    lite: bool,
    fill: &mut dyn FnMut(f32, f32, f32, f32, [u8; 4]),
) {
    for table in tables {
        let top = geo.margins.top + table.y - shift;
        if band_end.is_some_and(|end| top + table.height < 0.0 || top + shift > end) {
            continue;
        }
        // The lightweight view draws no cell shading, and keeps every border to a hairline.
        for cell in table.cells.iter().filter(|_| !lite) {
            if let Some(colour) = cell.fill {
                fill(
                    geo.margins.left + cell.x,
                    top,
                    cell.width,
                    table.height,
                    colour,
                );
            }
        }
        if table.borders.is_visible() {
            let colour = table.borders.colour;
            let line = if lite {
                LITE_BORDER_PT
            } else {
                table.borders.width_pt.max(0.5)
            };
            let x = geo.margins.left + table.x;
            // The top line, cell by cell: a cell that continues the one above has none.
            for cell in table.cells.iter().filter(|cell| cell.top) {
                fill(geo.margins.left + cell.x, top, cell.width, line, colour);
            }
            if table.bottom {
                fill(x, top + table.height - line, table.width, line, colour);
            }
            if table.sides {
                fill(x, top, line, table.height, colour);
                fill(x + table.width - line, top, line, table.height, colour);
            }
            for cell in table.cells.iter().filter(|cell| cell.left) {
                fill(geo.margins.left + cell.x, top, line, table.height, colour);
            }
        }
    }
}

/// Table cell fills and borders of a page, filtered by `upright`.
fn draw_tables(
    page: &libertum_layout::PageLayout,
    geo: &libertum_layout::PageGeometry,
    shift: f32,
    band_end: Option<f32>,
    upright: bool,
    lite: bool,
    fill: &mut dyn FnMut(f32, f32, f32, f32, [u8; 4]),
) {
    emit_table_rects(
        page.tables.iter().filter(|t| t.upright == upright),
        geo,
        shift,
        band_end,
        lite,
        fill,
    );
}

/// Fills a rectangle given in points (opaque or translucent colour, straight alpha).
fn fill_rect(pm: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, color: [u8; 4], scale: f32) {
    let mut paint = Paint::default();
    paint.set_color_rgba8(color[0], color[1], color[2], color[3]);
    paint.anti_alias = false;
    // At least one device pixel tall, so a thin underline never vanishes.
    let height = (h * scale).max(1.0);
    if let Some(rect) = Rect::from_xywh(x * scale, y * scale, w * scale, height) {
        pm.fill_rect(rect, &paint, Transform::identity(), None);
    }
}

/// Mixed into a page's cache key in the lightweight view.
const LITE_SALT: u64 = 0xC2B2_AE3D_27D4_EB4F;

/// Width of every table border in the lightweight view, points.
const LITE_BORDER_PT: f32 = 0.75;

/// Mixed into a page's cache key when antialiasing is off.
const HARD_EDGE_SALT: u64 = 0x9E37_79B9_7F4A_7C15;

/// Most device pixels per point a watermark is rasterised at; larger scales enlarge it.
const WATERMARK_MAX_RASTER_SCALE: f32 = 2.0;

/// Fill of the box drawn in place of an image that does not decode.
pub const IMAGE_PLACEHOLDER: [u8; 4] = [214, 214, 214, 255];

/// The box the lightweight view draws for a linked video or audio player: a flat grey panel with
/// a frame, and a play triangle (video) or level bars (audio) in the middle. Device pixels.
fn draw_media_placeholder(pm: &mut Pixmap, role: ImageRole, (x, y, w, h): (i32, i32, u32, u32)) {
    let (x, y, w, h) = (x as f32, y as f32, w as f32, h as f32);
    let mut paint = Paint {
        anti_alias: false,
        ..Paint::default()
    };
    let mut rect = |rx: f32, ry: f32, rw: f32, rh: f32, colour: [u8; 4]| {
        paint.set_color_rgba8(colour[0], colour[1], colour[2], colour[3]);
        if let Some(r) = Rect::from_xywh(rx, ry, rw.max(1.0), rh.max(1.0)) {
            pm.fill_rect(r, &paint, Transform::identity(), None);
        }
    };
    const FRAME: [u8; 4] = [150, 150, 150, 255];
    const MARK: [u8; 4] = [96, 96, 96, 255];
    rect(x, y, w, h, IMAGE_PLACEHOLDER);
    rect(x, y, w, 1.0, FRAME);
    rect(x, y + h - 1.0, w, 1.0, FRAME);
    rect(x, y, 1.0, h, FRAME);
    rect(x + w - 1.0, y, 1.0, h, FRAME);
    let (cx, cy) = (x + w / 2.0, y + h / 2.0);
    let unit = (h.min(w) * 0.5).max(4.0);
    match role {
        ImageRole::Video => {
            // A right-pointing triangle, one scanline at a time.
            let half = unit / 2.0;
            let rows = unit.round() as i32;
            for i in 0..rows {
                let t = (i as f32 + 0.5) / rows as f32;
                let across = (1.0 - (2.0 * t - 1.0).abs()) * unit * 0.8;
                rect(cx - half * 0.6, cy - half + i as f32, across, 1.0, MARK);
            }
        }
        _ => {
            // Four level bars, like an equaliser.
            let bar = (unit / 6.0).max(1.0).round();
            for (i, share) in [0.4_f32, 0.8, 0.55, 0.3].into_iter().enumerate() {
                let bh = (unit * share).max(2.0).round();
                rect(
                    cx - bar * 4.0 + i as f32 * bar * 2.0,
                    cy + unit / 2.0 - bh,
                    bar,
                    bh,
                    MARK,
                );
            }
        }
    }
}

/// Size of a leader dot, points.
pub(crate) const LEADER_DOT_PT: f32 = 0.9;

/// A dot leader: small squares every [`LEADER_PITCH_PT`], right-aligned to `x1` so the dots
/// line up from entry to entry, sitting on the baseline.
fn draw_leader(pm: &mut Pixmap, x0: f32, x1: f32, baseline: f32, scale: f32, smooth: bool) {
    let mut paint = Paint::default();
    paint.set_color_rgba8(0, 0, 0, 255);
    paint.anti_alias = smooth;
    let size = (LEADER_DOT_PT * scale).max(1.0);
    let mut x = x1 - LEADER_DOT_PT;
    while x >= x0 {
        if let Some(rect) =
            Rect::from_xywh(x * scale, (baseline - LEADER_DOT_PT) * scale, size, size)
        {
            pm.fill_rect(rect, &paint, Transform::identity(), None);
        }
        x -= LEADER_PITCH_PT;
    }
}

/// Pixel size of a page bitmap at `scale` (what [`PageRenderer::render_page`] returns).
pub fn page_pixel_size(state: &LayoutState, page: usize, scale: f32) -> (u32, u32) {
    // The sheet, which for vertical text is the layout page turned back.
    let geo = state.physical_page_geometry(page);
    (
        (geo.width_pt * scale).ceil().max(1.0) as u32,
        (geo.height_pt * scale).ceil().max(1.0) as u32,
    )
}

/// One-shot convenience wrapper: renders without reusing any caches. Prefer
/// [`PageRenderer`] in anything performance sensitive.
pub fn render_page(state: &LayoutState, page_index: usize, scale: f32) -> Option<Pixmap> {
    PageRenderer::default().render_page(state, page_index, scale)
}

/// Source-over blend of an 8-bit coverage mask tinted with `color` onto an opaque pixmap.
#[allow(unknown_lints, clippy::chunks_exact_to_as_chunks)]
fn blit_alpha(
    pm: &mut Pixmap,
    left: i32,
    top: i32,
    width: u32,
    height: u32,
    alpha: &[u8],
    color: [u8; 4],
) {
    let pw = pm.width() as i32;
    let ph = pm.height() as i32;
    let x0 = left.max(0);
    let y0 = top.max(0);
    let x1 = (left + width as i32).min(pw);
    let y1 = (top + height as i32).min(ph);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let data = pm.data_mut();
    let ca = u32::from(color[3]);
    if ca == 0 {
        return;
    }
    let [sr, sg, sb] = [color[0], color[1], color[2]];
    let [sr_u, sg_u, sb_u] = [u32::from(sr), u32::from(sg), u32::from(sb)];
    let row_len = (x1 - x0) as usize;
    let src_x0 = (x0 - left) as usize;
    if ca == 255 {
        for y in y0..y1 {
            let src_start = ((y - top) as usize) * width as usize + src_x0;
            let dst_start = ((y as usize) * pw as usize + x0 as usize) * 4;
            let src_row = &alpha[src_start..src_start + row_len];
            let dst_row = &mut data[dst_start..dst_start + row_len * 4];
            for (cov, px) in src_row.iter().zip(dst_row.chunks_exact_mut(4)) {
                let a = *cov;
                if a == 0 {
                    continue;
                }
                if a == 255 {
                    px[0] = sr;
                    px[1] = sg;
                    px[2] = sb;
                } else {
                    let a = u32::from(a);
                    let inv = 255 - a;
                    let r = u32::from(px[0]) * inv + sr_u * a + 128;
                    let g = u32::from(px[1]) * inv + sg_u * a + 128;
                    let b = u32::from(px[2]) * inv + sb_u * a + 128;
                    px[0] = ((r + (r >> 8)) >> 8) as u8;
                    px[1] = ((g + (g >> 8)) >> 8) as u8;
                    px[2] = ((b + (b >> 8)) >> 8) as u8;
                }
            }
        }
    } else {
        for y in y0..y1 {
            let src_start = ((y - top) as usize) * width as usize + src_x0;
            let dst_start = ((y as usize) * pw as usize + x0 as usize) * 4;
            let src_row = &alpha[src_start..src_start + row_len];
            let dst_row = &mut data[dst_start..dst_start + row_len * 4];
            for (cov, px) in src_row.iter().zip(dst_row.chunks_exact_mut(4)) {
                let raw = u32::from(*cov);
                if raw == 0 {
                    continue;
                }
                let t = raw * ca + 128;
                let a = (t + (t >> 8)) >> 8;
                let inv = 255 - a;
                let r = u32::from(px[0]) * inv + sr_u * a + 128;
                let g = u32::from(px[1]) * inv + sg_u * a + 128;
                let b = u32::from(px[2]) * inv + sb_u * a + 128;
                px[0] = ((r + (r >> 8)) >> 8) as u8;
                px[1] = ((g + (g >> 8)) >> 8) as u8;
                px[2] = ((b + (b >> 8)) >> 8) as u8;
            }
        }
    }
}

/// The paper colour of a page: its own colour when it has one, otherwise white.
fn page_fill(colour: Option<[u8; 4]>) -> Color {
    match colour {
        Some([r, g, b, _]) => Color::from_rgba8(r, g, b, 255),
        None => Color::WHITE,
    }
}
