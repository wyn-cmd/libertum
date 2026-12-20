//! Decoding and scaling of inline images for the page renderers.
//!
//! An image is decoded the first time a page that shows it is rendered (never on open or
//! while typing) and kept as straight RGBA, downsampled so its longer side is at most
//! [`MAX_DECODED_SIDE`] pixels: a 24-megapixel photograph then costs about 12 MB instead of
//! 96 MB. A second cache holds the image scaled to the exact device size it is drawn at, so
//! shrinking uses a proper filter once instead of point-sampling every strip.
//!
//! Both caches are bounded by bytes and simply cleared when full: decoding again is cheap
//! next to the cost of holding hundreds of megabytes on a 4 GB machine.

use std::collections::HashMap;
use std::sync::Arc;

use libertum_model::{ImageFormat, Media};
use tiny_skia::{FilterQuality, IntSize, Pixmap, PixmapPaint, Transform};

/// Longest side kept after decoding, pixels.
pub const MAX_DECODED_SIDE: u32 = 2048;
/// Bound on decoded images held, bytes.
const MAX_DECODED_BYTES: usize = 96 * 1024 * 1024;
/// Bound on device-size copies held, bytes.
const MAX_SCALED_BYTES: usize = 48 * 1024 * 1024;

/// Longest side, pixels, a picture keeps in the lightweight view. The picture is drawn at its
/// page size from this many pixels, so it is deliberately coarse.
pub const LITE_MAX_SIDE: u32 = 160;
/// Pictures whose longer side is at most this many points are drawn as they are in the
/// lightweight view: small pictures are cheap, and a QR code has to stay scannable.
pub const LITE_SMALL_PT: f32 = 120.0;
/// Reduced pictures held at once; the cache is cleared when it is full.
const MAX_LITE_ENTRIES: usize = 256;
/// Brightness levels per colour channel after dithering.
const LITE_LEVELS: f32 = 4.0;

/// Straight (non-premultiplied) RGBA pixels.
pub struct Decoded {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Decodes `media` to straight RGBA, downsampled to at most [`MAX_DECODED_SIDE`] on its
/// longer side. `None` when the bytes do not decode (a damaged file): the caller draws a
/// placeholder instead.
pub fn decode(media: &Media) -> Option<Decoded> {
    let format = match media.format() {
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
    };
    let decoded = image::load_from_memory_with_format(media.bytes(), format).ok()?;
    let longest = decoded.width().max(decoded.height());
    let decoded = if longest > MAX_DECODED_SIDE {
        decoded.thumbnail(MAX_DECODED_SIDE, MAX_DECODED_SIDE)
    } else {
        decoded
    };
    let rgba = decoded.into_rgba8();
    let (width, height) = (rgba.width(), rgba.height());
    if width == 0 || height == 0 {
        return None;
    }
    Some(Decoded {
        width,
        height,
        rgba: rgba.into_raw(),
    })
}

/// Decodes `media` straight to a coarse, dithered pixmap (see [`LITE_MAX_SIDE`]).
fn reduce(media: &Media) -> Option<Pixmap> {
    let format = match media.format() {
        ImageFormat::Png => image::ImageFormat::Png,
        ImageFormat::Jpeg => image::ImageFormat::Jpeg,
    };
    let decoded = image::load_from_memory_with_format(media.bytes(), format).ok()?;
    let small = decoded.thumbnail(LITE_MAX_SIDE, LITE_MAX_SIDE).into_rgba8();
    let (width, height) = (small.width(), small.height());
    if width == 0 || height == 0 {
        return None;
    }
    let mut rgba = small.into_raw();
    dither(&mut rgba, width);
    to_pixmap(width, height, rgba)
}

/// Ordered (Bayer) dither of straight RGBA to [`LITE_LEVELS`] levels per channel: a fixed
/// pattern, so the same picture always reduces to the same pixels and a redraw never shimmers.
fn dither(rgba: &mut [u8], width: u32) {
    const BAYER: [[f32; 4]; 4] = [
        [0.0, 8.0, 2.0, 10.0],
        [12.0, 4.0, 14.0, 6.0],
        [3.0, 11.0, 1.0, 9.0],
        [15.0, 7.0, 13.0, 5.0],
    ];
    let step = 255.0 / (LITE_LEVELS - 1.0);
    let width = width.max(1) as usize;
    for (i, px) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let threshold = (BAYER[(i / width) % 4][(i % width) % 4] + 0.5) / 16.0;
        for c in &mut px[..3] {
            let level = (f32::from(*c) / step + threshold)
                .floor()
                .min(LITE_LEVELS - 1.0);
            *c = (level * step).round() as u8;
        }
    }
}

/// Straight RGBA to the premultiplied pixmap tiny-skia draws.
fn to_pixmap(width: u32, height: u32, mut rgba: Vec<u8>) -> Option<Pixmap> {
    for px in rgba.as_chunks_mut::<4>().0 {
        let a = u32::from(px[3]);
        if a < 255 {
            for c in &mut px[..3] {
                *c = ((u32::from(*c) * a + 127) / 255) as u8;
            }
        }
    }
    Pixmap::from_vec(rgba, IntSize::from_wh(width, height)?)
}

/// Decode and device-size caches for the CPU renderer.
#[derive(Default)]
pub struct ImageCache {
    /// By `Media::hash`; `None` records a failed decode so it is not retried every frame.
    decoded: HashMap<u64, Option<Arc<Decoded>>>,
    decoded_bytes: usize,
    scaled: HashMap<(u64, u32, u32), Arc<Pixmap>>,
    scaled_bytes: usize,
    /// Reduced, dithered copies for the lightweight view, by `Media::hash`.
    lite: HashMap<u64, Option<Arc<Pixmap>>>,
    /// Decodes done since creation (tests and benchmarks).
    pub decodes: u64,
}

impl ImageCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Bytes held by both caches.
    pub fn bytes(&self) -> usize {
        self.decoded_bytes + self.scaled_bytes
    }

    pub fn clear(&mut self) {
        self.decoded.clear();
        self.scaled.clear();
        self.lite.clear();
        self.decoded_bytes = 0;
        self.scaled_bytes = 0;
    }

    /// The picture reduced to at most [`LITE_MAX_SIDE`] pixels and dithered, or `None` when it
    /// does not decode. It is decoded straight to that size and never enters the full-size
    /// caches, so a photograph costs a few tens of kilobytes here.
    fn reduced(&mut self, media: &Media) -> Option<Arc<Pixmap>> {
        if let Some(entry) = self.lite.get(&media.hash()) {
            return entry.clone();
        }
        self.decodes += 1;
        let entry = reduce(media).map(Arc::new);
        if self.lite.len() >= MAX_LITE_ENTRIES {
            self.lite.clear();
        }
        self.lite.insert(media.hash(), entry.clone());
        entry
    }

    /// Draws `media` coarsely over the device rectangle: reduced, dithered and enlarged with
    /// hard pixel edges. Returns false when the image could not be decoded.
    pub fn draw_reduced(
        &mut self,
        target: &mut Pixmap,
        media: &Media,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    ) -> bool {
        if width == 0 || height == 0 {
            return true;
        }
        let Some(small) = self.reduced(media) else {
            return false;
        };
        let paint = PixmapPaint {
            quality: FilterQuality::Nearest,
            ..PixmapPaint::default()
        };
        let transform = Transform::from_row(
            width as f32 / small.width() as f32,
            0.0,
            0.0,
            height as f32 / small.height() as f32,
            x as f32,
            y as f32,
        );
        target.draw_pixmap(0, 0, small.as_ref().as_ref(), &paint, transform, None);
        true
    }

    fn decoded(&mut self, media: &Media) -> Option<Arc<Decoded>> {
        if let Some(entry) = self.decoded.get(&media.hash()) {
            return entry.clone();
        }
        self.decodes += 1;
        let entry = decode(media).map(Arc::new);
        let bytes = entry.as_ref().map_or(0, |d| d.rgba.len());
        if self.decoded_bytes + bytes > MAX_DECODED_BYTES {
            self.decoded.clear();
            self.decoded_bytes = 0;
        }
        self.decoded_bytes += bytes;
        self.decoded.insert(media.hash(), entry.clone());
        entry
    }

    /// The image as a pixmap `width` x `height` device pixels, when that is no larger than
    /// the decoded image (shrinking, the common case). `None` asks the caller to scale the
    /// decoded pixels up while drawing instead.
    fn scaled(&mut self, media: &Media, width: u32, height: u32) -> Option<Arc<Pixmap>> {
        let key = (media.hash(), width, height);
        if let Some(pm) = self.scaled.get(&key) {
            return Some(pm.clone());
        }
        let decoded = self.decoded(media)?;
        if width > decoded.width || height > decoded.height {
            return None;
        }
        let rgba = if (width, height) == (decoded.width, decoded.height) {
            decoded.rgba.clone()
        } else {
            let source = image::ImageBuffer::<image::Rgba<u8>, &[u8]>::from_raw(
                decoded.width,
                decoded.height,
                decoded.rgba.as_slice(),
            )?;
            image::imageops::resize(
                &source,
                width,
                height,
                image::imageops::FilterType::Triangle,
            )
            .into_raw()
        };
        let pm = Arc::new(to_pixmap(width, height, rgba)?);
        let bytes = pm.data().len();
        if self.scaled_bytes + bytes > MAX_SCALED_BYTES {
            self.scaled.clear();
            self.scaled_bytes = 0;
        }
        self.scaled_bytes += bytes;
        self.scaled.insert(key, pm.clone());
        Some(pm)
    }

    /// Draws `media` into `target` over the device rectangle (`x`, `y`, `width`, `height`),
    /// in pixels. Returns false when the image could not be decoded (the caller draws a
    /// placeholder).
    pub fn draw(
        &mut self,
        target: &mut Pixmap,
        media: &Media,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    ) -> bool {
        if width == 0 || height == 0 {
            return true;
        }
        if let Some(pm) = self.scaled(media, width, height) {
            target.draw_pixmap(
                x,
                y,
                pm.as_ref().as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
            return true;
        }
        // Enlarging: reuse the cached 1:1 premultiplied pixmap and scale while drawing.
        let Some(decoded) = self.decoded(media) else {
            return false;
        };
        let (src_w, src_h) = (decoded.width, decoded.height);
        let Some(source) = self.scaled(media, src_w, src_h) else {
            return false;
        };
        let paint = PixmapPaint {
            quality: FilterQuality::Bilinear,
            ..PixmapPaint::default()
        };
        let transform = Transform::from_row(
            width as f32 / src_w as f32,
            0.0,
            0.0,
            height as f32 / src_h as f32,
            x as f32,
            y as f32,
        );
        target.draw_pixmap(0, 0, source.as_ref().as_ref(), &paint, transform, None);
        true
    }
}
