//! Times page rasterisation in the normal and the lightweight (focus) renderer on one document.
//!
//! `cargo run --release -p libertum-app --example focus_cost -- doc.lbtd [pages]`
//!
//! Pass `pictures` instead of a file to time a generated document with a large photograph-like
//! picture on every few paragraphs, which is where the lightweight renderer saves the most.

use std::time::Instant;

#[path = "common/realistic.rs"]
mod realistic;

use std::sync::Arc;

use libertum_layout::{LayoutOptions, LayoutState, PageGeometry};
use libertum_native::Native;
use libertum_render::PageRenderer;

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(path) = args.next() else {
        eprintln!("usage: focus_cost <document.lbtd> [pages]");
        std::process::exit(2);
    };
    let sample: usize = args.next().and_then(|n| n.parse().ok()).unwrap_or(200);
    let opened = Instant::now();
    let document = if path == "pictures" {
        pictures_document()
    } else {
        Native::open(&path).expect("open").document().clone()
    };
    println!(
        "opened in {:.0} ms",
        opened.elapsed().as_secs_f64() * 1000.0
    );
    let geometry = PageGeometry::from_setup(&document.page_setup());
    let layout_started = Instant::now();
    let mut state = LayoutState::from_document(&document, geometry, LayoutOptions::default());
    println!(
        "layout state built in {:.0} ms",
        layout_started.elapsed().as_secs_f64() * 1000.0
    );
    let started = Instant::now();
    state.paginate_all();
    let count = state.page_count();
    println!(
        "paginated {count} pages in {:.0} ms",
        started.elapsed().as_secs_f64() * 1000.0
    );
    let step = (count / sample.max(1)).max(1);
    let pages: Vec<usize> = (0..count).step_by(step).take(sample).collect();
    for scale in [1.0_f32, 2.0] {
        for lite in [false, true] {
            let mut renderer = PageRenderer::new(0);
            renderer.set_lite(lite);
            let mut cold = 0.0;
            let mut warm = 0.0;
            for pass in 0..2 {
                let t = Instant::now();
                for &p in &pages {
                    let _ = renderer.render_band(&state, p, scale, 0, 4000);
                }
                let ms = t.elapsed().as_secs_f64() * 1000.0;
                if pass == 0 { cold = ms } else { warm = ms }
            }
            let n = pages.len() as f64;
            println!(
                "scale {scale} lite {lite:5}: cold {:.2} ms/page, warm {:.2} ms/page",
                cold / n,
                warm / n
            );
        }
    }
}

/// A manuscript with a 1600 by 1200 pixel noisy picture, shown 400 by 300 pt, on every 12th
/// paragraph.
fn pictures_document() -> libertum_model::Document {
    let base = realistic::manuscript(40_000, 3);
    // Twelve different pictures, so the cost of decoding each is counted, not shared.
    let medias: Vec<_> = (0..12_u32)
        .map(|k| {
            let mut seed = 0x1234_5678_u32 ^ k.wrapping_mul(0x9E37_79B9);
            let pixels: Vec<u8> = (0..1600 * 1200)
                .flat_map(|i| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let n = (seed >> 24) as u8 / 8;
                    let (x, y) = ((i % 1600) as u32, (i / 1600) as u32);
                    [
                        ((x / 7) as u8).wrapping_add(n).wrapping_add(k as u8 * 9),
                        ((y / 5) as u8).wrapping_add(n),
                        ((x + y) / 11) as u8,
                        255,
                    ]
                })
                .collect();
            libertum_formats_common::media::png_from_rgba(1600, 1200, pixels).expect("png")
        })
        .collect();
    let paragraphs = base
        .paragraphs()
        .enumerate()
        .map(|(i, p)| {
            let mut p = p.clone();
            if i % 12 == 5 {
                p.set_images(vec![libertum_model::InlineImage {
                    offset: 0,
                    media: Arc::clone(&medias[(i / 12) % medias.len()]),
                    width_pt: 400.0,
                    height_pt: 300.0,
                    alt: String::new(),
                    name: "photo.png".to_owned(),
                }]);
            }
            p
        })
        .collect();
    libertum_model::Document::from_paragraphs(paragraphs)
}
