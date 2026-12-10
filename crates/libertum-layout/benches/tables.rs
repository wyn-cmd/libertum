//! Criterion benchmarks for tables and text boxes (a text box is a one-column table).
//!
//! Each document is `repeats` copies of: a long paragraph, a `rows` by 4-column table, a text
//! box with a body paragraph, and an empty paragraph. Three sizes are run (see `SCALES`); the
//! largest is one table of 30,000 rows.
//!
//! - `tables/full_paginate`: `LayoutState::from_document` + `paginate_all`.
//! - `tables/edit_cell`, `tables/edit_box`, `tables/edit_body`: one character typed in the
//!   middle of a cell, a text box body and a plain paragraph of the middle repeat, in a fully
//!   paginated document. Only the edit is timed; it is reverted outside the timed region.

use std::hint::black_box;
use std::time::{Duration, Instant};

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use libertum_layout::{LayoutOptions, LayoutState, PageGeometry, ParagraphSnapshot};
use libertum_model::{
    Block, BlockId, BoxKind, Document, Paragraph, Table, TableBorders, TableCell, TableRow,
};

/// (label, repeats, rows per table)
const SCALES: [(&str, usize, usize); 3] =
    [("s", 40, 60), ("l", 250, 60), ("xl_one_table", 1, 30_000)];
const COLUMNS: usize = 4;
const TYPED: char = 'e';

fn sentence(seed: usize, words: usize) -> String {
    const WORDS: [&str; 8] = [
        "quarterly",
        "figure",
        "for",
        "the",
        "northern",
        "region",
        "was",
        "revised",
    ];
    (0..words)
        .map(|i| WORDS[(seed + i * 3) % WORDS.len()])
        .collect::<Vec<_>>()
        .join(" ")
}

struct Built {
    document: Document,
    body: BlockId,
    cell: BlockId,
    boxed: BlockId,
}

fn build(repeats: usize, rows: usize) -> Built {
    let mut document = Document::new();
    let mut blocks = Vec::new();
    let (mut body, mut cell, mut boxed) = (BlockId(0), BlockId(0), BlockId(0));
    for repeat in 0..repeats {
        let id = document.alloc_id();
        if repeat == repeats / 2 {
            body = id;
        }
        blocks.push(Block::Paragraph(Paragraph::new(id, sentence(repeat, 90))));

        let table_id = document.alloc_id();
        let table_rows = (0..rows)
            .map(|row| TableRow {
                cells: (0..COLUMNS)
                    .map(|column| {
                        let id = document.alloc_id();
                        if repeat == repeats / 2 && row == rows / 2 && column == 1 {
                            cell = id;
                        }
                        TableCell::new(Paragraph::new(id, sentence(row + column, 8)))
                    })
                    .collect(),
                min_height_pt: 0.0,
                keep_together: false,
            })
            .collect();
        blocks.push(Block::Table(Table {
            id: table_id,
            widths_pt: vec![110.0; COLUMNS],
            rows: table_rows,
            header_rows: 1,
            borders: TableBorders::default(),
            style: None,
        }));

        let mut text_box = document.new_box(BoxKind::Plain, 400.0);
        let id = document.alloc_id();
        if repeat == repeats / 2 {
            boxed = id;
        }
        if let Some(cell) = text_box.rows.last_mut().and_then(|r| r.cells.first_mut()) {
            cell.paragraphs = vec![Paragraph::new(id, sentence(repeat, 60))];
        }
        blocks.push(Block::Table(text_box));
        blocks.push(Block::Paragraph(Paragraph::new(document.alloc_id(), "")));
    }
    document.append_blocks(blocks);
    Built {
        document,
        body,
        cell,
        boxed,
    }
}

fn mid_offset(text: &str) -> usize {
    let mut at = text.len() / 2;
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

fn restore(state: &mut LayoutState, index: usize, original: &ParagraphSnapshot) {
    state.edit_paragraph(index, |p| {
        p.text.clone_from(&original.text);
        p.spans.clone_from(&original.spans);
    });
}

fn bench_edit(c: &mut Criterion, label: &str, state: &mut LayoutState, name: &str, index: usize) {
    let Some(original) = state.paragraphs().get(index).cloned() else {
        eprintln!("tables_{label}/{name}: paragraph {index} missing; skipped");
        return;
    };
    let at = mid_offset(&original.text);
    if let Some(stats) = state.edit_paragraph(index, |p| p.insert_char(at, TYPED)) {
        eprintln!(
            "tables_{label}/{name}: paragraph {index}, pages rebuilt {}, reused {}, converged {}, \
             total pages {}",
            stats.pages_rebuilt, stats.pages_reused, stats.converged, stats.total_pages,
        );
    }
    restore(state, index, &original);

    let mut group = c.benchmark_group(format!("tables_{label}"));
    group.sample_size(50);
    group.warm_up_time(Duration::from_secs(1));
    group.measurement_time(Duration::from_secs(5));
    group.bench_function(name, |b| {
        b.iter_custom(|iters| {
            let mut total = Duration::ZERO;
            for _ in 0..iters {
                let start = Instant::now();
                let stats = state.edit_paragraph(index, |p| p.insert_char(at, TYPED));
                total += start.elapsed();
                black_box(stats);
                restore(state, index, &original);
            }
            total
        });
    });
    group.finish();
}

fn benches(c: &mut Criterion) {
    for (label, repeats, rows) in SCALES {
        let built = build(repeats, rows);
        let document = &built.document;

        let mut group = c.benchmark_group(format!("tables_{label}"));
        group.sample_size(10);
        group.warm_up_time(Duration::from_secs(1));
        group.measurement_time(Duration::from_secs(10));
        group.bench_function("full_paginate", |b| {
            b.iter_batched(
                || (),
                |()| {
                    let mut state = LayoutState::from_document(
                        document,
                        PageGeometry::a4(),
                        LayoutOptions::default(),
                    );
                    black_box(state.paginate_all());
                    state
                },
                BatchSize::PerIteration,
            );
        });
        group.finish();

        let mut state =
            LayoutState::from_document(document, PageGeometry::a4(), LayoutOptions::default());
        let stats = state.paginate_all();
        eprintln!("tables_{label}: {} pages", stats.total_pages);
        let index = |id| document.index_of(id).unwrap_or(0);
        bench_edit(c, label, &mut state, "edit_cell", index(built.cell));
        bench_edit(c, label, &mut state, "edit_box", index(built.boxed));
        bench_edit(c, label, &mut state, "edit_body", index(built.body));
    }
}

criterion_group! {
    name = tables;
    config = Criterion::default().without_plots();
    targets = benches
}
criterion_main!(tables);
