//! The UI-thread cost of one typed character on a large generated document, phase by phase,
//! mirroring the text-edit branch of `DocView::sync`: the editor, the layout snapshot and
//! incremental re-pagination, the page-hash refresh, and the word count. Typed at the start,
//! middle and end of the document.
//! `cargo run --release -p libertum-app --example typing_cost -- 1500`

#[path = "common/realistic.rs"]
mod realistic;

use std::time::Instant;

use libertum_editor::{DocPosition, Editor};
use libertum_layout::spike::ParagraphSnapshot;
use libertum_layout::{LayoutOptions, LayoutState, PageGeometry};

fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(f64::total_cmp);
    v[((v.len() as f64 - 1.0) * p) as usize]
}

fn main() {
    let pages: usize = std::env::args()
        .nth(1)
        .and_then(|arg| arg.parse().ok())
        .unwrap_or(1500);
    let started = Instant::now();
    let document = match std::env::var("REALISTIC_WORDS")
        .ok()
        .and_then(|w| w.parse().ok())
    {
        Some(words) => realistic::manuscript(words, 7),
        None => libertum_layout::spike::generate_model_document(pages, 11),
    };
    println!(
        "generated {} words in {:.0} ms",
        document.word_count(),
        ms(started)
    );
    let geometry = PageGeometry::from_setup(&document.page_setup());
    let started = Instant::now();
    let mut state = LayoutState::from_document(&document, geometry, LayoutOptions::default());
    println!("from_document {:.0} ms", ms(started));
    let started = Instant::now();
    state.paginate_until(8);
    println!("first screenful {:.1} ms", ms(started));
    let started = Instant::now();
    state.paginate_all();
    println!(
        "paginate_all {:.0} ms, {} pages",
        ms(started),
        state.page_count()
    );

    let started = Instant::now();
    let _clone = document.clone();
    println!("model clone (autosave, UI thread) {:.0} ms", ms(started));

    let count = state.paragraph_count();
    let mut editor = Editor::new(document);
    let only_bold = std::env::var_os("ONLY_BOLD").is_some();

    {
        // The pieces of a select-all format, on a copy of the model.
        let mut doc = editor.document().clone();
        let patch = libertum_model::CharFormat {
            weight: Some(libertum_model::BOLD),
            ..libertum_model::CharFormat::default()
        };
        let ids: Vec<_> = doc.paragraph_ids().collect();
        let started = Instant::now();
        let runs: Vec<_> = ids
            .iter()
            .filter_map(|id| doc.paragraph(*id))
            .map(|p| (p.id, p.runs_with(0..p.len(), &patch)))
            .collect();
        println!(
            "  runs_with for {} paragraphs {:.1} ms",
            runs.len(),
            ms(started)
        );
        let started = Instant::now();
        let ops: Vec<_> = runs
            .into_iter()
            .map(|(block, runs)| libertum_model::Operation::SetRuns { block, runs })
            .collect();
        println!("  build ops {:.1} ms", ms(started));
        let started = Instant::now();
        let cloned = ops.to_vec();
        println!("  clone ops {:.1} ms", ms(started));
        let started = Instant::now();
        let mut inverse = Vec::with_capacity(ops.len());
        for op in ops {
            inverse.push(doc.apply(op).expect("apply"));
        }
        println!("  Document::apply x{} {:.1} ms", inverse.len(), ms(started));
        drop(cloned);
    }
    // Select all, then bold: where the editor's time goes.
    editor.select_all();
    let started = Instant::now();
    let summary = editor.char_summary();
    println!(
        "select all: char_summary {:.1} ms ({:?})",
        ms(started),
        summary.is_bold()
    );
    let started = Instant::now();
    let change = editor.toggle_bold().expect("bold");
    println!(
        "select all + bold: editor {:.1} ms in total, {} dirty paragraphs",
        ms(started),
        change.dirty.len()
    );
    let started = Instant::now();
    let _ = editor.undo();
    println!("  undo {:.1} ms", ms(started));
    let started = Instant::now();
    let _ = editor.redo();
    println!("  redo {:.1} ms", ms(started));
    if only_bold {
        return;
    }
    editor.set_caret(
        DocPosition {
            block: editor.document().first_id().expect("a block"),
            offset: 0,
        },
        false,
    );
    for (label, fraction) in [("start", 0.0), ("middle", 0.5), ("end", 0.98)] {
        // A body paragraph near the chosen place.
        let doc = editor.document();
        let mut index = (count as f64 * fraction) as usize;
        while index < count
            && doc
                .paragraphs()
                .nth(index)
                .is_none_or(|p| p.text().len() < 200)
        {
            index += 1;
        }
        let Some(para) = doc.paragraphs().nth(index) else {
            continue;
        };
        let pos = DocPosition {
            block: para.id,
            offset: 100,
        };
        editor.set_caret(pos, false);

        let (mut t_editor, mut t_layout, mut t_hash, mut t_words, mut t_total) =
            (vec![], vec![], vec![], vec![], vec![]);
        for _ in 0..300 {
            let all = Instant::now();
            let started = Instant::now();
            let change = editor.insert_text("e").expect("type");
            t_editor.push(ms(started));

            let doc = editor.document();
            let started = Instant::now();
            let mut rebuilt_to = Some(0usize);
            let page_before = change
                .dirty
                .iter()
                .filter_map(|id| doc.index_of(*id))
                .min()
                .map(|i| state.page_of_para(i));
            for id in &change.dirty {
                if let (Some(i), Some(p)) = (doc.index_of(*id), doc.paragraph(*id)) {
                    let mut snapshot = ParagraphSnapshot::from_model(p, &doc.styles, None);
                    if let Some(old) = state.paragraphs().get(i) {
                        snapshot.list_label = old.list_label.clone();
                    }
                    let stats = state.replace_paragraph(i, snapshot);
                    rebuilt_to = match (rebuilt_to, stats) {
                        (Some(to), Some(s)) if s.converged => {
                            Some(to.max(s.first_page + s.pages_rebuilt))
                        }
                        _ => None,
                    };
                }
            }
            let page_after = change
                .dirty
                .iter()
                .filter_map(|id| doc.index_of(*id))
                .min()
                .map_or(0, |i| state.page_of_para(i));
            let first = page_before
                .map_or(page_after, |b| b.min(page_after))
                .saturating_sub(1);
            t_layout.push(ms(started));

            // `PageMap::refresh_range`: only the rebuilt pages are re-hashed when re-pagination
            // converged (the app falls back to every page up to the end otherwise).
            let started = Instant::now();
            let mut sink = 0u64;
            let end = rebuilt_to.map_or(state.page_count(), |t| (t + 1).min(state.page_count()));
            for page in first..end {
                sink ^= state.page_content_hash(page).unwrap_or_default();
            }
            std::hint::black_box(sink);
            t_hash.push(ms(started));

            let started = Instant::now();
            std::hint::black_box(doc.word_count());
            t_words.push(ms(started));
            t_total.push(ms(all));
        }
        // Return: a structural edit, reconciled the way the structural branch of `sync` does.
        let mut t_enter = vec![];
        for _ in 0..40 {
            let started = Instant::now();
            let change = editor.insert_text("\n").expect("return");
            let doc = editor.document();
            let live: std::collections::HashSet<u64> = doc.paragraph_ids().map(|id| id.0).collect();
            let mut i = state.paragraph_count();
            while i > 0 {
                i -= 1;
                if !live.contains(&state.paragraphs()[i].id) {
                    state.remove_paragraph(i);
                }
            }
            for (index, id) in doc.paragraph_ids().enumerate() {
                let same = state.paragraphs().get(index).map(|s| s.id) == Some(id.0);
                if same && !change.dirty.contains(&id) {
                    continue;
                }
                let Some(p) = doc.paragraph(id) else {
                    continue;
                };
                let snapshot = ParagraphSnapshot::from_model(p, &doc.styles, None);
                if same {
                    state.replace_paragraph(index, snapshot);
                } else {
                    state.insert_paragraph(index, snapshot);
                }
            }
            let tables = libertum_layout::table_snapshots(doc);
            if tables != state.tables() {
                state.set_tables(tables);
            }
            t_enter.push(ms(started));
        }
        println!(
            "Return at {label:6}: p50 {:.2} p95 {:.2} max {:.2} ms (structural: paragraph list, tables, re-pagination)",
            pct(&mut t_enter.clone(), 0.5),
            pct(&mut t_enter.clone(), 0.95),
            pct(&mut t_enter, 1.0),
        );
        println!(
            "typing at {label:6} (page {:>4}): editor {:.3} | layout {:.3} | page hashes {:.3} | words {:.4} | total p50 {:.3} p95 {:.3} max {:.3} ms",
            state.page_of_para(index) + 1,
            pct(&mut t_editor, 0.5),
            pct(&mut t_layout, 0.5),
            pct(&mut t_hash, 0.5),
            pct(&mut t_words, 0.5),
            pct(&mut t_total.clone(), 0.5),
            pct(&mut t_total.clone(), 0.95),
            pct(&mut t_total, 1.0),
        );
    }
}
