//! QR codes.
//!
//! Three outputs come from one matrix:
//!
//! - a PNG for a document (black on white, the quiet zone included, whole pixels per module so
//!   the edges are sharp), which DOCX, ODT, RTF and PDF carry like any picture;
//! - the dark and light modules themselves, for the app to draw;
//! - an address on a web service that draws the picture, for an AO3 chapter, where pictures
//!   cannot be hosted: see [`Service`].
//!
//! The text of a code is kept in the picture's name behind [`PREFIX`] by the model, so a
//! Libertum file knows the picture is a QR code and can edit or re-render it. This crate only
//! encodes.

use qrcodegen::{QrCode, QrCodeEcc, QrSegment};

/// Quiet zone, in modules, the QR standard asks for. The PNG carries it.
pub const QUIET_ZONE: usize = 4;

/// Quiet zone, in modules, of a service picture on AO3. Narrower than the standard asks for,
/// to keep it small on a phone; the picture is on white, so scanners cope.
pub const AO3_QUIET_ZONE: usize = 2;

/// The most text a code holds (the standard's limit for one byte-mode code at the lowest
/// level of error correction).
pub const MAX_BYTES: usize = 2953;

/// How much damage a code can take and still read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Level {
    /// About 7 %.
    Low,
    /// About 15 %.
    #[default]
    Medium,
    /// About 25 %.
    Quartile,
    /// About 30 %.
    High,
}

impl Level {
    fn ecc(self) -> QrCodeEcc {
        match self {
            Level::Low => QrCodeEcc::Low,
            Level::Medium => QrCodeEcc::Medium,
            Level::Quartile => QrCodeEcc::Quartile,
            Level::High => QrCodeEcc::High,
        }
    }
}

#[derive(Clone, Copy, Debug, thiserror::Error, PartialEq, Eq)]
pub enum QrError {
    #[error("there is nothing to encode")]
    Empty,
    #[error("the text is too long for a QR code")]
    TooLong,
}

/// A QR code: a square of dark and light modules, with no quiet zone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Qr {
    size: usize,
    version: u8,
    modules: Vec<bool>,
}

impl Qr {
    /// Encodes `text` at `level`. The version is the smallest that holds it, and the code may
    /// be raised to a higher level when that costs nothing in size.
    pub fn new(text: &str, level: Level) -> Result<Self, QrError> {
        Self::make(text, level, true)
    }

    /// Encodes `text` as small as it goes: the lowest level of error correction, never raised.
    /// The AO3 picture uses this: the smallest picture that scans.
    pub fn smallest(text: &str) -> Result<Self, QrError> {
        Self::make(text, Level::Low, false)
    }

    fn make(text: &str, level: Level, boost: bool) -> Result<Self, QrError> {
        if text.is_empty() {
            return Err(QrError::Empty);
        }
        // Numeric, alphanumeric or byte mode, whichever is shortest for this text.
        let segments = QrSegment::make_segments(text);
        let code = QrCode::encode_segments_advanced(
            &segments,
            level.ecc(),
            qrcodegen::Version::MIN,
            qrcodegen::Version::MAX,
            None,
            boost,
        )
        .map_err(|_| QrError::TooLong)?;
        let size = code.size() as usize;
        let modules = (0..size * size)
            .map(|at| code.get_module((at % size) as i32, (at / size) as i32))
            .collect();
        Ok(Self {
            size,
            version: code.version().value(),
            modules,
        })
    }

    /// Modules along one side, without the quiet zone.
    pub fn size(&self) -> usize {
        self.size
    }

    /// The QR version, 1 to 40.
    pub fn version(&self) -> u8 {
        self.version
    }

    /// Whether the module at column `x`, row `y` is dark. Outside the code is light, so a quiet
    /// zone needs no special case.
    pub fn dark(&self, x: isize, y: isize) -> bool {
        let inside = |v: isize| (0..self.size as isize).contains(&v);
        inside(x) && inside(y) && self.modules[y as usize * self.size + x as usize]
    }

    /// The code with `border` light modules around it, as rows of dark flags.
    pub fn rows(&self, border: usize) -> Vec<Vec<bool>> {
        let border = border as isize;
        (-border..self.size as isize + border)
            .map(|y| {
                (-border..self.size as isize + border)
                    .map(|x| self.dark(x, y))
                    .collect()
            })
            .collect()
    }

    /// A grey PNG of the code with the standard quiet zone, `scale` pixels to a module.
    pub fn png(&self, scale: usize) -> Vec<u8> {
        let scale = scale.max(1);
        let side = (self.size + 2 * QUIET_ZONE) * scale;
        let mut pixels = vec![255u8; side * side];
        for y in 0..self.size {
            for x in 0..self.size {
                if self.dark(x as isize, y as isize) {
                    for row in 0..scale {
                        let start =
                            ((y + QUIET_ZONE) * scale + row) * side + (x + QUIET_ZONE) * scale;
                        pixels[start..start + scale].fill(0);
                    }
                }
            }
        }
        let mut out = Vec::new();
        let image = image::GrayImage::from_raw(side as u32, side as u32, pixels)
            .expect("the buffer is side by side");
        image
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .expect("writing a PNG to memory does not fail");
        out
    }

    /// The pixels per module that make the PNG about `target_px` wide, at least 1.
    pub fn scale_for(&self, target_px: usize) -> usize {
        (target_px / (self.size + 2 * QUIET_ZONE)).max(1)
    }

    /// RGBA pixels (black on white, quiet zone included) for drawing, and the side in pixels.
    pub fn rgba(&self, scale: usize) -> (Vec<u8>, u32) {
        let scale = scale.max(1);
        let side = (self.size + 2 * QUIET_ZONE) * scale;
        let mut out = Vec::with_capacity(side * side * 4);
        for py in 0..side {
            for px in 0..side {
                let x = (px / scale) as isize - QUIET_ZONE as isize;
                let y = (py / scale) as isize - QUIET_ZONE as isize;
                let v = if self.dark(x, y) { 0 } else { 255 };
                out.extend_from_slice(&[v, v, v, 255]);
            }
        }
        (out, side as u32)
    }
}

mod service;
pub use service::{SERVICE_MAX_BYTES, SERVICE_SCALE, Service};

#[cfg(test)]
mod tests;
