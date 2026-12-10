//! A deterministic manuscript-shaped document, for performance runs that should look like a
//! real novel and not like dense generated text: double line spacing, first-line indents,
//! chapters that each start on a new page below a large gap, empty spacer paragraphs and
//! centred scene breaks between groups of paragraphs, and an occasional part-title page.
//! A million words of this comes to roughly twice the pages of the dense generator.

use libertum_model::{
    Align, BOLD, BlockId, CharFormat, Document, LineSpacing, ParaFormat, ParaProps, Paragraph, Run,
    StyleId,
};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

const COMMON: [&str; 48] = [
    "the", "and", "she", "he", "was", "of", "to", "in", "her", "his", "that", "it", "had", "with",
    "as", "for", "on", "at", "but", "they", "not", "were", "from", "said", "them", "there",
    "would", "into", "could", "when", "then", "one", "all", "have", "out", "about", "door",
    "light", "night", "water", "hand", "eyes", "voice", "road", "stone", "silence", "morning",
    "window",
];
const SYLLABLES: [&str; 16] = [
    "ar", "en", "to", "la", "ri", "mo", "ven", "dar", "el", "sha", "or", "bri", "tha", "gan",
    "wyn", "ice",
];

fn word(rng: &mut Rng, out: &mut String) {
    if rng.below(100) < 55 {
        out.push_str(COMMON[rng.below(COMMON.len())]);
    } else {
        for _ in 0..1 + rng.below(3) {
            out.push_str(SYLLABLES[rng.below(SYLLABLES.len())]);
        }
    }
}

/// A sentence of 6 to 22 words, ending in a full stop, question mark or comma-led clause.
fn sentence(rng: &mut Rng, out: &mut String) -> usize {
    let n = 6 + rng.below(17);
    let start = out.len();
    for i in 0..n {
        if i > 0 {
            out.push(' ');
            if i == n / 2 && rng.below(3) == 0 {
                out.pop();
                out.push_str(", ");
            }
        }
        word(rng, out);
    }
    let mut chars = out[start..].chars();
    if let Some(first) = chars.next() {
        let upper: String = first.to_uppercase().collect();
        out.replace_range(start..start + first.len_utf8(), &upper);
    }
    out.push_str([".", ".", ".", "?", "!"][rng.below(5)]);
    n
}

fn body_format() -> ParaFormat {
    ParaFormat {
        align: Some(Align::Start),
        indent_first_pt: Some(36.0),
        space_before_pt: Some(0.0),
        space_after_pt: Some(0.0),
        line_spacing: Some(LineSpacing::Multiple(2.0)),
        ..ParaFormat::default()
    }
}

/// Builds about `target_words` words of manuscript.
pub fn manuscript(target_words: usize, seed: u64) -> Document {
    let mut rng = Rng(seed.max(1) ^ 0x9E37_79B9_7F4A_7C15);
    let mut next_id = 1u64;
    let mut id = move || {
        next_id += 1;
        BlockId(next_id - 1)
    };
    let mut paras: Vec<Paragraph> = Vec::new();
    let size = |s: f32| CharFormat {
        size_pt: Some(s),
        ..CharFormat::default()
    };
    let run = |text: &str, format: CharFormat| {
        vec![Run {
            range: 0..text.len(),
            format,
        }]
    };

    // Title page: a gap, the title, the author line, then the first chapter on a new page.
    for (text, pt, before) in [("The Long Road Home", 32.0, 220.0), ("A Novel", 16.0, 24.0)] {
        let mut p = Paragraph::with_runs(
            id(),
            text,
            run(
                text,
                CharFormat {
                    weight: Some(BOLD),
                    ..size(pt)
                },
            ),
        );
        p.props = ParaProps {
            style: StyleId::TITLE,
            format: ParaFormat {
                align: Some(Align::Centre),
                space_before_pt: Some(before),
                ..ParaFormat::default()
            },
            ..ParaProps::default()
        };
        paras.push(p);
    }

    let mut words = 0usize;
    let mut chapter = 0usize;
    while words < target_words {
        chapter += 1;
        // A part title every ten chapters: its own page, mostly empty.
        if chapter % 10 == 1 {
            let text = format!("Part {}", chapter / 10 + 1);
            let mut p = Paragraph::with_runs(
                id(),
                text.clone(),
                run(
                    &text,
                    CharFormat {
                        weight: Some(BOLD),
                        ..size(28.0)
                    },
                ),
            );
            p.props = ParaProps {
                style: StyleId::HEADING_1,
                page_break_before: true,
                format: ParaFormat {
                    align: Some(Align::Centre),
                    space_before_pt: Some(260.0),
                    ..ParaFormat::default()
                },
                ..ParaProps::default()
            };
            paras.push(p);
        }
        let text = format!("Chapter {chapter}");
        let mut p = Paragraph::with_runs(
            id(),
            text.clone(),
            run(
                &text,
                CharFormat {
                    weight: Some(BOLD),
                    ..size(20.0)
                },
            ),
        );
        p.props = ParaProps {
            style: StyleId::HEADING_2,
            page_break_before: true,
            format: ParaFormat {
                align: Some(Align::Centre),
                space_before_pt: Some(96.0),
                space_after_pt: Some(36.0),
                ..ParaFormat::default()
            },
            ..ParaProps::default()
        };
        paras.push(p);

        // 2,500 to 4,500 words per chapter, in scenes of 6 to 14 paragraphs.
        let chapter_words = 2_500 + rng.below(2_000);
        let mut done = 0usize;
        while done < chapter_words && words + done < target_words {
            for _ in 0..6 + rng.below(9) {
                let mut text = String::new();
                // Dialogue lines are short; narration runs on.
                let sentences = if rng.below(100) < 35 {
                    1 + rng.below(2)
                } else {
                    3 + rng.below(6)
                };
                let mut n = 0;
                for s in 0..sentences {
                    if s > 0 {
                        text.push(' ');
                    }
                    n += sentence(&mut rng, &mut text);
                }
                done += n;
                let mut runs = run(&text, size(12.0));
                // The odd italic phrase, as in real prose.
                if rng.below(100) < 12 && text.len() > 60 {
                    let a = text.floor_char_boundary(10 + rng.below(20));
                    let b = text.floor_char_boundary(a + 15 + rng.below(25));
                    runs = vec![
                        Run {
                            range: 0..a,
                            format: size(12.0),
                        },
                        Run {
                            range: a..b,
                            format: CharFormat {
                                italic: Some(true),
                                ..size(12.0)
                            },
                        },
                        Run {
                            range: b..text.len(),
                            format: size(12.0),
                        },
                    ];
                }
                let mut p = Paragraph::with_runs(id(), text, runs);
                p.props = ParaProps {
                    format: body_format(),
                    ..ParaProps::default()
                };
                paras.push(p);
            }
            // A scene break: a blank line, a centred ornament, a blank line.
            for text in ["", "* * *", ""] {
                let runs = if text.is_empty() {
                    Vec::new()
                } else {
                    run(text, size(12.0))
                };
                let mut p = Paragraph::with_runs(id(), text, runs);
                p.props = ParaProps {
                    format: ParaFormat {
                        align: Some(Align::Centre),
                        indent_first_pt: Some(0.0),
                        space_before_pt: Some(6.0),
                        space_after_pt: Some(6.0),
                        line_spacing: Some(LineSpacing::Multiple(2.0)),
                        ..ParaFormat::default()
                    },
                    ..ParaProps::default()
                };
                paras.push(p);
            }
        }
        words += done;
    }
    Document::from_paragraphs(paras)
}
