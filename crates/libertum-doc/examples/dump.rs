//! Prints what a Word 97-2003 file holds: `cargo run -p libertum-doc --example dump -- file.doc`.
use libertum_doc::{sprm, word};

fn main() {
    let path = std::env::args().nth(1).expect("a .doc path");
    let raw = word::read(&std::fs::read(path).expect("read")).expect("parse");
    println!(
        "counts {:?} pieces {} facing {}",
        raw.counts, raw.pieces, raw.facing_pages
    );
    println!("fonts {:?} default ftc {}", raw.fonts, raw.default_ftc);
    for (i, s) in raw
        .styles
        .iter()
        .enumerate()
        .filter(|(_, s)| !s.name.is_empty())
        .take(12)
    {
        let p: Vec<String> = sprm::sprms(&s.papx)
            .iter()
            .map(|m| format!("{}={:?}", sprm::name(m.op), m.operand))
            .collect();
        let c: Vec<String> = sprm::sprms(&s.chpx)
            .iter()
            .map(|m| format!("{}={:?}", sprm::name(m.op), m.operand))
            .collect();
        println!(
            "style {i} {:?} kind {} base {:?} P[{}] C[{}]",
            s.name,
            s.kind,
            s.base,
            p.join(" "),
            c.join(" ")
        );
    }
    for s in &raw.sections {
        let p: Vec<String> = sprm::sprms(&s.grpprl)
            .iter()
            .map(|m| format!("{}={:?}", sprm::name(m.op), m.operand))
            .collect();
        println!("section {}..{} [{}]", s.cp0, s.cp1, p.join(" "));
    }
    println!("hdd {:?}", raw.hdd);
    let total = raw.counts.text as usize;
    let mut start = 0usize;
    for (i, &u) in raw
        .text
        .iter()
        .enumerate()
        .take(total + raw.counts.footnotes as usize + raw.counts.headers as usize)
    {
        if u == 0x0D || u == 0x07 || u == 0x0C || i + 1 == total {
            let text: String = String::from_utf16_lossy(&raw.text[start..=i])
                .chars()
                .map(|c| if c.is_control() { '~' } else { c })
                .collect();
            let para = raw
                .papx
                .iter()
                .find(|r| r.cp0 <= i as u32 && (i as u32) < r.cp1);
            let p: Vec<String> = para
                .map(|r| {
                    sprm::sprms(&r.grpprl)
                        .iter()
                        .map(|m| format!("{}={:?}", sprm::name(m.op), m.operand))
                        .collect()
                })
                .unwrap_or_default();
            let runs: Vec<String> = raw
                .chpx
                .iter()
                .filter(|r| (r.cp0 as usize) <= i && (r.cp1 as usize) > start)
                .map(|r| {
                    format!(
                        "{}..{}:{}",
                        r.cp0,
                        r.cp1,
                        sprm::sprms(&r.grpprl)
                            .iter()
                            .map(|m| format!("{}={:?}", sprm::name(m.op), m.operand))
                            .collect::<Vec<_>>()
                            .join(",")
                    )
                })
                .collect();
            println!(
                "[{start}..{i}] istd {:?} {:?}\n    P[{}]\n    C[{}]",
                para.map(|r| r.istd),
                text,
                p.join(" "),
                runs.join(" | ")
            );
            start = i + 1;
        }
    }
}
