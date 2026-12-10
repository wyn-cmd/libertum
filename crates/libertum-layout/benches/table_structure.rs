//! Cost of a structural table edit (insert a row), measured the way `DocView::sync` handles
//! it on the UI thread. `sync` below is a copy of that branch and must be kept in step.
//! It reconciles the layout's paragraph list with the model, rebuilds and compares the
//! table snapshots, then paginates what is on screen. Not Criterion, because one edit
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

/// The structural branch of `DocView::sync`, phase by phase. Returns the milliseconds of
/// (reconcile paragraphs, rebuild + compare + set tables).
fn sync(state: &mut LayoutState, doc: &Document, dirty: &HashSet<BlockId>) -> (f64, f64) {
    let started = Instant::now();
    let (mut t_remove, mut t_insert, mut t_replace) = (0.0, 0.0, 0.0);
    let tables = table_snapshots(doc);
    let tables_changed = tables != state.tables();
    let live: HashSet<u64> = doc.paragraph_ids().map(|id| id.0).collect();
    let mut i = state.paragraph_count();
    while i > 0 {
        i -= 1;
        let id = state.paragraphs()[i].id;
        if !live.contains(&id) {
            let t = Instant::now();
            if tables_changed {
                state.remove_paragraph_unpaginated(i);
            } else {
                state.remove_paragraph(i);
            }
            t_remove += ms(t);
        }
    }
    for (index, id) in doc.paragraph_ids().enumerate() {
        let same = state.paragraphs().get(index).map(|s| s.id) == Some(id.0);
        if same && !dirty.contains(&id) {
            continue;
        }
        let Some(p) = doc.paragraph(id) else {
            continue;
        };
        let mut snapshot = ParagraphSnapshot::from_model(p, &doc.styles, None);
        if let Some(old) = state.paragraphs().get(index)
            && old.id == snapshot.id
        {
            snapshot.list_label = old.list_label.clone();
        }
        let t = Instant::now();
        if same {
            state.replace_paragraph(index, snapshot);
            t_replace += ms(t);
        } else if tables_changed {
            state.insert_paragraph_unpaginated(index, snapshot);
            t_insert += ms(t);
        } else {
            state.insert_paragraph(index, snapshot);
            t_insert += ms(t);
        }
    }
    if std::env::var_os("DETAIL").is_some() && (t_insert + t_replace + t_remove) > 0.0 {
        eprintln!(
            "    reconcile detail: remove {t_remove:.2} insert {t_insert:.2} replace {t_replace:.2} ms"
        );
    }
    let reconcile = ms(started);
    let started = Instant::now();
    if tables_changed {
        state.set_tables(tables);
    }
    (reconcile, ms(started))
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

        let (a, b) = sync(&mut state, &doc, &dirty);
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
        sync(&mut state, &doc, &HashSet::new());
        state.paginate_all();
    }
    println!(
        "{label}: {pages} pages, {paragraphs} paragraphs, full pagination {full:.0} ms\n  insert row (median of {REPS}): model {:.2} ms | reconcile paragraphs {:.2} ms | rebuild+compare+set tables {:.2} ms | paginate to screen {:.2} ms | rest in background {:.0} ms",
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
