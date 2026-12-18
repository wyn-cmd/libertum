//! View-only page themes.
//!
//! A page theme changes the colours the writer sees on the page and nothing else: it is applied
//! to the rendered strips on their way to the screen (and to thumbnails), never to the document,
//! so saving and every export (PDF, DOCX, ODT, EPUB and the rest) keep the real colours. It is
//! separate from the light and dark appearance of the window around the page.

use crate::settings::PageTheme;

/// Sepia paper: the page colour is multiplied by this, so white becomes cream and black stays
/// black.
const SEPIA: [u8; 3] = [0xF4, 0xEC, 0xD8];
/// Dark page: lightness is turned upside down inside this range, so white paper becomes a soft
/// charcoal and black text a soft off-white (pure white on black glares and blooms).
const DARK_LOW: f32 = 0.11;
const DARK_HIGH: f32 = 0.88;
/// Colours are a little less strong on a dark page, where they look brighter.
const DARK_CHROMA: f32 = 0.85;

/// The colour `rgb` shows as under `theme`.
pub fn map_rgb(theme: PageTheme, rgb: [u8; 3]) -> [u8; 3] {
    match theme {
        PageTheme::Document => rgb,
        PageTheme::Sepia => {
            let m = |c: u8, t: u8| ((u16::from(c) * u16::from(t) + 127) / 255) as u8;
            [
                m(rgb[0], SEPIA[0]),
                m(rgb[1], SEPIA[1]),
                m(rgb[2], SEPIA[2]),
            ]
        }
        PageTheme::Dark => dark(rgb),
    }
}

/// Lightness inverted, hue kept and strength about kept, so a red heading stays red on a dark page.
fn dark(rgb: [u8; 3]) -> [u8; 3] {
    let [r, g, b] = rgb.map(|c| f32::from(c) / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let lightness = (max + min) / 2.0;
    let delta = max - min;
    let hue = if delta < 1e-6 {
        0.0
    } else if max == r {
        ((g - b) / delta).rem_euclid(6.0)
    } else if max == g {
        (b - r) / delta + 2.0
    } else {
        (r - g) / delta + 4.0
    };
    let new_lightness = DARK_LOW + (1.0 - lightness) * (DARK_HIGH - DARK_LOW);
    // The colour keeps its strength (chroma) rather than its HSL saturation: a pale tint has a
    // high saturation, and keeping that on a dark page turns it into a muddy, strong brown.
    let chroma = delta.min(1.0 - (2.0 * new_lightness - 1.0).abs()) * DARK_CHROMA;
    let x = chroma * (1.0 - ((hue % 2.0) - 1.0).abs());
    let (r1, g1, b1) = match hue as u32 {
        0 => (chroma, x, 0.0),
        1 => (x, chroma, 0.0),
        2 => (0.0, chroma, x),
        3 => (0.0, x, chroma),
        4 => (x, 0.0, chroma),
        _ => (chroma, 0.0, x),
    };
    let m = new_lightness - chroma / 2.0;
    [r1 + m, g1 + m, b1 + m].map(|c| (c * 255.0).round().clamp(0.0, 255.0) as u8)
}

/// The page colour to draw under the strips: the document's (or white), as the theme shows it.
pub fn paper(theme: PageTheme, colour: Option<[u8; 4]>) -> Option<[u8; 4]> {
    if theme == PageTheme::Document {
        return colour;
    }
    let [r, g, b, a] = colour.unwrap_or([255, 255, 255, 255]);
    let [r, g, b] = map_rgb(theme, [r, g, b]);
    Some([r, g, b, a])
}

/// Precomputed channel lookup tables for [`PageTheme::Sepia`].
const fn sepia_lut(factor: u8) -> [u8; 256] {
    let mut table = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        table[i] = ((i as u16 * factor as u16 + 127) / 255) as u8;
        i += 1;
    }
    table
}

const SEPIA_R: [u8; 256] = sepia_lut(SEPIA[0]);
const SEPIA_G: [u8; 256] = sepia_lut(SEPIA[1]);
const SEPIA_B: [u8; 256] = sepia_lut(SEPIA[2]);

/// Precomputed grayscale lookup table for [`PageTheme::Dark`].
///
/// Matches [`dark`] bit-for-bit for every neutral pixel (`r == g == b`), which covers almost
/// all document paper, black/grey text and anti-aliased glyph edges.
fn dark_gray_lut() -> &'static [u8; 256] {
    static LUT: std::sync::OnceLock<[u8; 256]> = std::sync::OnceLock::new();
    LUT.get_or_init(|| std::array::from_fn(|i| dark([i as u8; 3])[0]))
}

/// Applies `theme` to opaque straight-RGBA pixels (a rendered page is opaque).
pub fn apply(theme: PageTheme, rgba: &mut [u8]) {
    match theme {
        PageTheme::Document => {}
        PageTheme::Sepia => {
            for pixel in rgba.as_chunks_mut::<4>().0 {
                pixel[0] = SEPIA_R[usize::from(pixel[0])];
                pixel[1] = SEPIA_G[usize::from(pixel[1])];
                pixel[2] = SEPIA_B[usize::from(pixel[2])];
            }
        }
        PageTheme::Dark => {
            let gray = dark_gray_lut();
            // Coloured runs repeat too; keep a 1-entry cache for non-greyscale pixels.
            let mut last_in = [0u8; 3];
            let mut last_out = [gray[0]; 3];
            for pixel in rgba.as_chunks_mut::<4>().0 {
                let r = pixel[0];
                let g = pixel[1];
                let b = pixel[2];
                if r == g && g == b {
                    let v = gray[usize::from(r)];
                    pixel[0] = v;
                    pixel[1] = v;
                    pixel[2] = v;
                } else {
                    let rgb = [r, g, b];
                    if rgb != last_in {
                        last_in = rgb;
                        last_out = dark(rgb);
                    }
                    pixel[..3].copy_from_slice(&last_out);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE: [u8; 3] = [255, 255, 255];
    const BLACK: [u8; 3] = [0, 0, 0];

    #[test]
    fn the_document_theme_changes_nothing() {
        assert_eq!(map_rgb(PageTheme::Document, [12, 99, 200]), [12, 99, 200]);
        let mut pixels = vec![10, 20, 30, 255, 200, 100, 50, 255];
        let before = pixels.clone();
        apply(PageTheme::Document, &mut pixels);
        assert_eq!(pixels, before);
        assert_eq!(paper(PageTheme::Document, None), None);
    }

    #[test]
    fn sepia_turns_white_cream_and_keeps_black() {
        assert_eq!(map_rgb(PageTheme::Sepia, WHITE), SEPIA);
        assert_eq!(map_rgb(PageTheme::Sepia, BLACK), BLACK);
    }

    #[test]
    fn dark_swaps_paper_and_ink_inside_a_soft_range() {
        let paper = map_rgb(PageTheme::Dark, WHITE);
        let ink = map_rgb(PageTheme::Dark, BLACK);
        assert!(
            paper.iter().all(|&c| (20..=40).contains(&c)),
            "paper {paper:?}"
        );
        assert!(ink.iter().all(|&c| (210..=235).contains(&c)), "ink {ink:?}");
        assert!(
            paper.iter().zip(ink).all(|(p, i)| *p < i),
            "text is lighter than paper"
        );
    }

    #[test]
    fn dark_keeps_the_hue_of_a_colour() {
        let [r, g, b] = map_rgb(PageTheme::Dark, [200, 30, 30]);
        assert!(r > g && r > b, "a red stays red: {r} {g} {b}");
        let [r, g, b] = map_rgb(PageTheme::Dark, [30, 30, 200]);
        assert!(b > r && b > g, "a blue stays blue: {r} {g} {b}");
    }

    #[test]
    fn a_grey_stays_grey_and_the_map_is_monotonic_in_lightness() {
        let mut previous = 256i32;
        for level in (0..=255u8).step_by(15) {
            let [r, g, b] = map_rgb(PageTheme::Dark, [level; 3]);
            assert!(r == g && g == b, "grey stays grey at {level}");
            assert!(
                i32::from(r) < previous,
                "darker input is lighter output at {level}"
            );
            previous = i32::from(r);
        }
    }

    #[test]
    fn apply_maps_each_pixel_and_leaves_alpha_alone() {
        let mut pixels = vec![255, 255, 255, 255, 0, 0, 0, 255, 255, 255, 255, 255];
        apply(PageTheme::Sepia, &mut pixels);
        assert_eq!(pixels[..4], [SEPIA[0], SEPIA[1], SEPIA[2], 255]);
        assert_eq!(pixels[4..8], [0, 0, 0, 255]);
        assert_eq!(
            pixels[8..],
            [SEPIA[0], SEPIA[1], SEPIA[2], 255],
            "a repeat reuses the answer"
        );
    }

    #[test]
    fn the_paper_under_a_page_follows_the_theme() {
        assert_eq!(
            paper(PageTheme::Sepia, None),
            Some([SEPIA[0], SEPIA[1], SEPIA[2], 255])
        );
        let tinted = paper(PageTheme::Dark, Some([250, 240, 200, 255])).expect("paper");
        assert!(tinted[0] < 80, "a pale page colour turns dark: {tinted:?}");
    }
}
