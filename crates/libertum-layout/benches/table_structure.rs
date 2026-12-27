//! Cost of a structural table edit (insert a row), measured the way `DocView::sync` handles
//! it on the UI thread. `sync` below follows that branch and must be kept in step.
//! It compares the tables and the paragraph lists, swaps in what changed, then paginates
//! what is on screen. Not Criterion, because one edit
//! takes long enough at large sizes that a handful of timed repetitions say it all.
//!
//! `cargo bench -p libertum-layout --bench table_structure`

use std::collections::HashSet;
use std::time::Instant;

use libertum_layout::{
    LayoutOptions, LayoutState, PageGeometry, ParagraphSnapshot, table_snapshots,
};
use libertum_model::{
    Block, BlockId, Document, Operation, Paragraph, Table, TableBorders, TableCell, TableRow,
};

const COLUMNS: usize = 4;
const REPS: usize = 7;

fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

fn words(seed: usize) -> String {
    const W: [&str; 8] = [
        "quarterly",
        "figure",
        "for",
        "the",
        "northern",
        "region",
        "was",
        "revised",
    ];
    (0..8)
        .map(|i| W[(seed + i * 3) % W.len()])
        .collect::<Vec<_>>()
        .join(" ")
}

/// `tables` tables of `rows` rows each, a paragraph between them. Built with
/// `Document::from_blocks` (`append_blocks` leaves the table id lookup stale).
fn build(tables: usize, rows: usize) -> (Document, BlockId) {
    let mut next = 1u64;
    let mut id = || {
        next += 1;
        BlockId(next - 1)
    };
    let mut blocks = Vec::new();
    let mut target = BlockId(0);
    for t in 0..tables {
        blocks.push(Block::Paragraph(Paragraph::new(id(), "Heading")));
        let table_id = id();
        if t == tables / 2 {
            target = table_id;
        }
        let table_rows = (0..rows)
            .map(|row| TableRow {
                cells: (0..COLUMNS)
                    .map(|c| TableCell::new(Paragraph::new(id(), words(row + c))))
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
    }
    (Document::from_blocks(blocks), target)
}

/// The path of `DocView::sync` for an edit that changed a table, phase by phase. Returns the
/// milliseconds of (compare the tables and the paragraph lists, swap the changed part in).
fn sync(state: &mut LayoutState, doc: &Document) -> (f64, f64) {
    let started = Instant::now();
    let tables = table_snapshots(doc);
    let ids: Vec<u64> = doc.paragraph_ids().map(|id| id.0).collect();
    let changed = state.first_changed_table(&tables, |i| ids.get(i).copied());
    let old = state.paragraphs();
    let before = old.iter().zip(&ids).take_while(|(p, id)| p.id == **id);
    let before = before.count();
    let most = old.len().min(ids.len()) - before;
    let after = old.iter().rev().zip(ids.iter().rev()).take(most);
    let after = after.take_while(|(p, id)| p.id == **id).count();
    let replaced = before..old.len() - after;
    let compared = ms(started);
    let started = Instant::now();
    let new = ids[before..ids.len() - after].iter();
    let new = new.filter_map(|id| doc.paragraph(BlockId(*id)));
    let new = new.map(|p| ParagraphSnapshot::from_model(p, &doc.styles, None));
    state.splice_deferred(replaced, new.collect(), tables, changed.unwrap_or(before));
    (compared, ms(started))
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

fn run(label: &str, tables: usize, rows: usize) {
    let (mut doc, target) = build(tables, rows);
    let mut state = LayoutState::from_document(&doc, PageGeometry::a4(), LayoutOptions::default());
    let started = Instant::now();
    let pages = state.paginate_all().total_pages;
    let full = ms(started);
    let paragraphs = state.paragraph_count();
    let at = doc.table(target).map_or(0, |t| t.rows.len() / 2);

    let (mut model, mut reconcile, mut rebuild, mut screen, mut background) =
        (vec![], vec![], vec![], vec![], vec![]);
    for _ in 0..REPS {
        let Some(old) = doc.table(target).cloned() else {
            return;
        };
        let mut new = old.clone();
        let cells = (0..COLUMNS)
            .map(|_| TableCell::new(Paragraph::new(doc.alloc_id(), "")))
            .collect();
        new.rows.insert(
            at,
            TableRow {
                cells,
                min_height_pt: 0.0,
                keep_together: true,
            },
        );
        let dirty: HashSet<BlockId> = new.rows[at]
            .cells
            .iter()
            .flat_map(|c| c.paragraphs.iter().map(|p| p.id))
            .collect();

        let started = Instant::now();
        let _ = doc.apply(Operation::ReplaceTable { table: target, new });
        model.push(ms(started));

        let (a, b) = sync(&mut state, &doc);
        reconcile.push(a);
        rebuild.push(b);

        // The foreground pass after a structural edit: enough pages for what is on screen.
        let first = state.page_of_para(doc.index_of(*dirty.iter().next().unwrap()).unwrap_or(0));
        let started = Instant::now();
        state.paginate_until(first + 3);
        screen.push(ms(started));
        let started = Instant::now();
        state.paginate_all();
        background.push(ms(started));

        // Take the row out again, through the same path, so each repetition starts alike.
        let Some(now) = doc.table(target).cloned() else {
            return;
        };
        let mut back = now.clone();
        back.rows.remove(at);
        let _ = doc.apply(Operation::ReplaceTable {
            table: target,
            new: back,
        });
        sync(&mut state, &doc);
        state.paginate_all();
    }
    println!(
        "{label}: {pages} pages, {paragraphs} paragraphs, full pagination {full:.0} ms\n  insert row (median of {REPS}): model {:.2} ms | compare {:.2} ms | swap in {:.2} ms | paginate to screen {:.2} ms | rest in background {:.0} ms",
        median(model),
        median(reconcile),
        median(rebuild),
        median(screen),
        median(background),
    );
}

fn main() {
    run("s   (40 tables x 60 rows)", 40, 60);
    run("l   (250 tables x 60 rows)", 250, 60);
    run("xl  (1 table x 30,000 rows)", 1, 30_000);
    run("xl2 (10 tables x 3,000 rows)", 10, 3_000);
}
