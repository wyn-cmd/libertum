//! Writes a manuscript-shaped native file (see `common/realistic.rs`) to open with
//! `LIBERTUM_OPEN=<file>` in a performance run.
//! `cargo run --release -p libertum-app --example make_manuscript -- 1000000 out.lbtd`

#[path = "common/realistic.rs"]
mod realistic;

use libertum_layout::{LayoutOptions, LayoutState, PageGeometry};
use libertum_native::Native;

fn main() {
    let mut args = std::env::args().skip(1);
    let words: usize = args
        .next()
        .and_then(|a| a.parse().ok())
        .unwrap_or(1_000_000);
    let path = args.next().unwrap_or_else(|| "manuscript.lbtd".into());
    let document = realistic::manuscript(words, 7);
    let geometry = PageGeometry::from_setup(&document.page_setup());
    let mut state = LayoutState::from_document(&document, geometry, LayoutOptions::default());
    let pages = state.paginate_all().total_pages;
    println!(
        "{} words, {} paragraphs, {pages} pages ({:.0} words per page)",
        document.word_count(),
        document.paragraph_count(),
        document.word_count() as f64 / pages as f64
    );
    Native::new(document).save(&path).expect("save");
    println!("wrote {path}");
}
