//! Maps a parsed Word 97-2003 document onto the model.

use std::sync::Arc;

use libertum_model::{
    Align, Block, BlockId, CharFormat, Document, HeaderFooter, HeadersFooters, LineSpacing,
    Margins, Orientation, PageSetup, PaperSize, ParaFormat, ParaProps, Paragraph, Run, Section,
    StyleId, StyleSheet, VerticalAlign,
};

use crate::sprm::{Sprm, sprms};
use crate::word::{CpRun, DocError, Raw, Std};

/// What came in, and what could not.
pub struct Imported {
    pub document: Document,
    pub warnings: Vec<String>,
}

pub fn import(bytes: &[u8]) -> Result<Imported, DocError> {
    let raw = crate::word::read(bytes)?;
    Ok(Converter::new(&raw).run())
}

/// Character properties as Word states them, before they are compared with the base style.
#[derive(Clone, Debug, Default, PartialEq)]
struct CharP {
    family: Option<String>,
    size_half: Option<u16>,
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
    strike: Option<bool>,
    colour: Option<[u8; 4]>,
    highlight: Option<[u8; 4]>,
    vertical: Option<VerticalAlign>,
    spacing_twips: Option<i16>,
    caps: Option<bool>,
    hidden: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct ParaP {
    align: Option<Align>,
    left: Option<i16>,
    right: Option<i16>,
    first: Option<i16>,
    before: Option<u16>,
    after: Option<u16>,
    line: Option<LineSpacing>,
    keep_together: Option<bool>,
    keep_next: Option<bool>,
    widow: Option<bool>,
    page_break_before: Option<bool>,
}

const PALETTE: [[u8; 3]; 16] = [
    [0, 0, 0],
    [0, 0, 255],
    [0, 255, 255],
    [0, 255, 0],
    [255, 0, 255],
    [255, 0, 0],
    [255, 255, 0],
    [255, 255, 255],
    [0, 0, 128],
    [0, 128, 128],
    [0, 128, 0],
    [128, 0, 128],
    [128, 0, 0],
    [128, 128, 0],
    [128, 128, 128],
    [192, 192, 192],
];

fn ico(index: u8) -> Option<[u8; 4]> {
    match index {
        1..=16 => {
            let [r, g, b] = PALETTE[usize::from(index) - 1];
            Some([r, g, b, 255])
        }
        _ => None,
    }
}

/// A Word toggle: 0 off, 1 on, 0x80 as the style has it, 0x81 the opposite.
fn toggle(operand: u8, current: Option<bool>) -> Option<bool> {
    match operand {
        0 => Some(false),
        1 => Some(true),
        0x80 => current,
        0x81 => Some(!current.unwrap_or(false)),
        _ => current,
    }
}

fn apply_char(p: &mut CharP, list: &[Sprm<'_>], fonts: &[String]) {
    for m in list {
        match m.op {
            0x0835 => p.bold = toggle(m.u8_(), p.bold),
            0x0836 => p.italic = toggle(m.u8_(), p.italic),
            0x0837 => p.strike = toggle(m.u8_(), p.strike),
            0x083B => p.caps = toggle(m.u8_(), p.caps),
            0x083C => p.hidden = toggle(m.u8_(), p.hidden),
            0x2A3E => p.underline = Some(m.u8_() != 0),
            0x4A43 => p.size_half = Some(m.u16_()),
            0x4A4F => {
                if let Some(name) = fonts.get(usize::from(m.u16_())).filter(|n| !n.is_empty()) {
                    p.family = Some(name.clone());
                }
            }
            0x2A42 => p.colour = ico(m.u8_()),
            0x6870 => {
                p.colour = match m.operand {
                    [r, g, b, 0] => Some([*r, *g, *b, 255]),
                    _ => None,
                }
            }
            0x2A0C => p.highlight = ico(m.u8_()),
            0x2A48 => {
                p.vertical = match m.u8_() {
                    1 => Some(VerticalAlign::Superscript),
                    2 => Some(VerticalAlign::Subscript),
                    _ => None,
                }
            }
            0x8840 => p.spacing_twips = Some(m.i16_()),
            _ => {}
        }
    }
}

fn apply_para(p: &mut ParaP, list: &[Sprm<'_>]) {
    for m in list {
        match m.op {
            0x2461 | 0x2403 => {
                p.align = Some(match m.u8_() {
                    1 => Align::Centre,
                    2 => Align::End,
                    3 | 4 => Align::Justify,
                    _ => Align::Start,
                })
            }
            0x845E | 0x840F => p.left = Some(m.i16_()),
            0x845D | 0x840E => p.right = Some(m.i16_()),
            0x8460 | 0x8411 => p.first = Some(m.i16_()),
            0xA413 => p.before = Some(m.u16_()),
            0xA414 => p.after = Some(m.u16_()),
            0x6412 => {
                let dya = i16::from_le_bytes([
                    m.operand.first().copied().unwrap_or(0),
                    m.operand.get(1).copied().unwrap_or(0),
                ]);
                let multiple = m.operand.get(2).copied().unwrap_or(0) != 0;
                p.line = match (multiple, dya) {
                    (true, d) if d > 0 => Some(LineSpacing::Multiple(f32::from(d) / 240.0)),
                    (false, d) if d > 0 => Some(LineSpacing::AtLeast(f32::from(d) / 20.0)),
                    (false, d) if d < 0 => Some(LineSpacing::Exactly(f32::from(-d) / 20.0)),
                    _ => None,
                };
            }
            0x2405 => p.keep_together = Some(m.u8_() != 0),
            0x2406 => p.keep_next = Some(m.u8_() != 0),
            0x2431 => p.widow = Some(m.u8_() != 0),
            0x2407 => p.page_break_before = Some(m.u8_() != 0),
            _ => {}
        }
    }
}

/// The style a paragraph takes in the model, by its Word name.
fn model_style(name: &str) -> Option<StyleId> {
    match name.to_ascii_lowercase().as_str() {
        "title" => Some(StyleId::TITLE),
        "heading 1" => Some(StyleId::HEADING_1),
        "heading 2" => Some(StyleId::HEADING_2),
        "heading 3" => Some(StyleId::HEADING_3),
        "heading 4" => Some(StyleId::HEADING_4),
        "quote" => Some(StyleId::QUOTE),
        _ => None,
    }
}

struct Converter<'a> {
    raw: &'a Raw,
    warnings: Vec<String>,
    base_char: CharP,
    base_para: ParaP,
    pictures: u32,
    drawings: u32,
    tables: bool,
    breaks: bool,
}

/// Where a paragraph ends and what ended it.
struct Piece {
    text: String,
    /// Byte ranges with the character properties that apply.
    spans: Vec<(std::ops::Range<usize>, CharP)>,
    /// The character position of the paragraph mark (for the paragraph properties).
    mark: u32,
    row_end: bool,
    page_break_before: bool,
    /// Ended by a line break, not a paragraph mark: the next piece continues the paragraph.
    soft: bool,
    /// The positions of the drawing anchors in it.
    anchors: Vec<usize>,
    /// The position of its first character.
    first: u32,
}

impl<'a> Converter<'a> {
    fn new(raw: &'a Raw) -> Self {
        let mut c = Converter {
            raw,
            warnings: Vec::new(),
            base_char: CharP::default(),
            base_para: ParaP::default(),
            pictures: 0,
            drawings: 0,
            tables: false,
            breaks: false,
        };
        let chain = c.style_chain(0);
        let mut base = CharP::default();
        let mut para = ParaP::default();
        for std in &chain {
            apply_char(&mut base, &sprms(&std.chpx), &raw.fonts);
            apply_para(&mut para, &sprms(&std.papx));
        }
        if base.family.is_none() {
            base.family = raw.fonts.get(usize::from(raw.default_ftc)).cloned();
        }
        c.base_char = base;
        c.base_para = para;
        c
    }

    /// The style and its ancestors, the oldest first.
    fn style_chain(&self, istd: u16) -> Vec<&Std> {
        let mut chain = Vec::new();
        let mut at = Some(istd);
        while let Some(i) = at {
            if chain.len() > 20 {
                break;
            }
            match self.raw.styles.get(usize::from(i)) {
                Some(s) if !s.name.is_empty() => {
                    chain.push(s);
                    at = s.base;
                }
                _ => break,
            }
        }
        chain.reverse();
        chain
    }

    fn run(mut self) -> Imported {
        let raw = self.raw;
        let text_end = raw.counts.text as usize;
        let sections = self.section_list(text_end);
        let mut blocks: Vec<Block> = Vec::new();
        let mut next_id = 1u64;
        let mut pieces = Vec::new();
        self.split(0, text_end, &mut pieces, false);
        let mut section_index = 0usize;
        let mut page_break_next = false;
        let mut after_soft = false;
        for piece in pieces {
            if piece.row_end {
                continue;
            }
            let continued = std::mem::replace(&mut after_soft, piece.soft);
            let mut props = ParaProps::default();
            let istd = self.istd_at(piece.mark);
            let style_name = raw
                .styles
                .get(usize::from(istd))
                .map(|s| s.name.as_str())
                .unwrap_or("");
            let mapped = model_style(style_name);
            let mut para = ParaP::default();
            let (mut base_p, direct_only) = match mapped {
                Some(id) => {
                    props.style = id;
                    (ParaP::default(), true)
                }
                None => (self.base_para.clone(), false),
            };
            if !direct_only {
                for std in self.style_chain(istd) {
                    apply_para(&mut para, &sprms(&std.papx));
                }
            }
            if let Some(run) = raw
                .papx
                .iter()
                .find(|r| r.cp0 <= piece.mark && piece.mark < r.cp1)
            {
                apply_para(&mut para, &sprms(&run.grpprl));
            }
            props.format = para_format(&para, &mut base_p);
            if continued {
                props.format.space_before_pt = Some(0.0);
            }
            if piece.soft {
                props.format.space_after_pt = Some(0.0);
            }
            props.page_break_before =
                piece.page_break_before || page_break_next || para.page_break_before == Some(true);
            page_break_next = false;
            // The first paragraph whose mark lies beyond the current section opens the next.
            while sections
                .get(section_index + 1)
                .is_some_and(|s| s.0 <= piece.mark)
            {
                section_index += 1;
                props.section_start = true;
            }
            for &anchor in &piece.anchors {
                let grpprl = sections.get(section_index).map_or(&[][..], |s| &s.2[..]);
                let mark = self.char_props_at(piece.mark, &mut 0, istd);
                let size =
                    f32::from(mark.size_half.or(self.base_char.size_half).unwrap_or(20)) / 2.0;
                self.apply_shape(anchor as u32, grpprl, &mut props.format, &para, size);
            }
            let id = BlockId(next_id);
            next_id += 1;
            let runs: Vec<Run> = piece
                .spans
                .iter()
                .filter_map(|(range, p)| {
                    let format = self.char_format(p, mapped.is_some());
                    (format != CharFormat::default()).then(|| Run {
                        range: range.clone(),
                        format,
                    })
                })
                .collect();
            blocks.push(Block::Paragraph(
                Paragraph::with_runs(id, piece.text, runs).with_props(props),
            ));
        }
        let styles = StyleSheet::with_defaults(
            self.base_char
                .family
                .as_deref()
                .unwrap_or("Times New Roman"),
            f32::from(self.base_char.size_half.unwrap_or(20)) / 2.0,
        );
        let mut document = Document::from_blocks(blocks);
        document.styles = styles;
        document.sections = self.build_sections(&sections);
        self.notes();
        Imported {
            document,
            warnings: self.warnings,
        }
    }

    /// A drawn shape anchored in a paragraph. A straight horizontal line becomes a bottom
    /// border on the paragraph, sized and placed to match; a shape with neither fill nor
    /// outline draws nothing and is ignored; anything else is counted as not imported.
    fn apply_shape(
        &mut self,
        cp: u32,
        section: &[u8],
        format: &mut ParaFormat,
        para: &ParaP,
        size: f32,
    ) {
        let raw = self.raw;
        let Some(spa) = raw.spa_main.iter().find(|s| s.cp == cp) else {
            self.drawings += 1;
            return;
        };
        let Some(shape) = raw.shapes.iter().find(|s| s.spid == spa.spid) else {
            self.drawings += 1;
            return;
        };
        let line_on = shape.flag(0x01FF, 3).unwrap_or(shape.kind == 20);
        let filled = shape.flag(0x01BF, 4).unwrap_or(false);
        if !line_on && !filled {
            return;
        }
        let horizontal = (spa.bottom - spa.top).abs() <= 40 && spa.right > spa.left;
        if shape.kind != 20 || !line_on || !horizontal {
            self.drawings += 1;
            return;
        }
        // Metrics of the page the line sits on, in twips.
        let (mut page_w, mut left_m, mut right_m) = (11906i32, 1800i32, 1800i32);
        for m in sprms(section) {
            match m.op {
                0xB01F => page_w = i32::from(m.u16_()),
                0xB021 => left_m = i32::from(m.i16_()),
                0xB022 => right_m = i32::from(m.i16_()),
                _ => {}
            }
        }
        let text_w = page_w - left_m - right_m;
        // Horizontal base: bits 1-2 of the flags; 1 is the page, the rest start at the margin.
        let origin = if (spa.flags >> 1) & 3 == 1 {
            -left_m
        } else {
            0
        };
        let (x0, x1) = (spa.left + origin, spa.right + origin);
        let width_pt = shape.prop(0x01CB).map_or(0.75, |emu| emu as f32 / 12700.0);
        let colour = shape.prop(0x01C0).map_or([0, 0, 0, 255], |c| {
            [
                (c & 0xFF) as u8,
                ((c >> 8) & 0xFF) as u8,
                ((c >> 16) & 0xFF) as u8,
                255,
            ]
        });
        format.borders = Some(libertum_model::Borders {
            sides: libertum_model::BorderSides {
                bottom: true,
                ..libertum_model::BorderSides::NONE
            },
            width_pt,
            colour,
            space_pt: 0.0,
        });
        format.indent_left_pt = Some(x0 as f32 / 20.0);
        format.indent_right_pt = Some((text_w - x1) as f32 / 20.0);
        // The line sits `top` below the paragraph's top: make the paragraph that tall, and
        // give back the rest of its natural height (about 1.15 lines of its font) afterwards.
        if (para.line.is_none()) && spa.top > 0 {
            let above = spa.top as f32 / 20.0;
            let natural = 1.15 * size;
            format.line_spacing = Some(LineSpacing::Exactly(above));
            let after = (natural - above - width_pt).max(0.0);
            format.space_after_pt = Some(format.space_after_pt.unwrap_or(0.0) + after);
        }
    }

    fn notes(&mut self) {
        if self.pictures > 0 {
            self.warnings
                .push(format!("{} picture(s) were not imported", self.pictures));
        }
        if self.drawings > 0 {
            self.warnings.push(format!(
                "{} drawn object(s) (shapes or text boxes) were not imported",
                self.drawings
            ));
        }
        if self.tables {
            self.warnings
                .push("tables were imported as paragraphs, one per cell".to_owned());
        }
        if self.breaks {
            self.warnings.push(
                "a line break inside a paragraph became a paragraph break with no spacing"
                    .to_owned(),
            );
        }
        if self.raw.counts.footnotes > 0 || self.raw.counts.endnotes > 0 {
            self.warnings
                .push("footnotes and endnotes were not imported".to_owned());
        }
    }

    fn istd_at(&self, cp: u32) -> u16 {
        self.raw
            .papx
            .iter()
            .find(|r| r.cp0 <= cp && cp < r.cp1)
            .map_or(0, |r| r.istd)
    }

    /// Section spans as (start, end, grpprl), covering the main text.
    fn section_list(&self, text_end: usize) -> Vec<(u32, u32, Vec<u8>)> {
        let mut out: Vec<(u32, u32, Vec<u8>)> = self
            .raw
            .sections
            .iter()
            .filter(|s| (s.cp0 as usize) < text_end)
            .map(|s| (s.cp0, s.cp1.min(text_end as u32), s.grpprl.clone()))
            .collect();
        if out.is_empty() {
            out.push((0, text_end as u32, Vec::new()));
        }
        out
    }

    fn build_sections(&mut self, sections: &[(u32, u32, Vec<u8>)]) -> Vec<Section> {
        sections
            .iter()
            .enumerate()
            .map(|(k, (_, _, grpprl))| self.section(k, grpprl))
            .collect()
    }

    fn section(&mut self, index: usize, grpprl: &[u8]) -> Section {
        let mut section = Section::default();
        let mut width = 11906i32;
        let mut height = 16838i32;
        let mut landscape = false;
        let mut title_page = false;
        let mut margins = Margins::uniform(72.0);
        for m in sprms(grpprl) {
            let pt = |v: i16| f32::from(v.unsigned_abs()) / 20.0;
            match m.op {
                0x301D => landscape = m.u8_() == 2 || m.u8_() == 1 && width > height,
                0xB01F => width = i32::from(m.u16_()),
                0xB020 => height = i32::from(m.u16_()),
                0xB021 => margins.left = pt(m.i16_()),
                0xB022 => margins.right = pt(m.i16_()),
                0x9023 => margins.top = pt(m.i16_()),
                0x9024 => margins.bottom = pt(m.i16_()),
                0xB017 => section.header_distance_pt = f32::from(m.u16_()) / 20.0,
                0xB018 => section.footer_distance_pt = f32::from(m.u16_()) / 20.0,
                0x300A => title_page = m.u8_() != 0,
                0x500B => section.columns = (m.u16_() as u8).saturating_add(1).max(1),
                0x900C => section.column_gutter_pt = f32::from(m.u16_()) / 20.0,
                0x7030 | 0x703A => section.first_page_number = Some(m.u16_().into()),
                _ => {}
            }
        }
        let (short, long) = (width.min(height), width.max(height));
        let near = |a: i32, b: i32| (a - b).abs() <= 60;
        let paper = [
            (PaperSize::A4, 11906, 16838),
            (PaperSize::Letter, 12240, 15840),
            (PaperSize::A5, 8391, 11906),
            (PaperSize::Legal, 12240, 20160),
        ]
        .into_iter()
        .find(|(_, w, h)| near(short, *w) && near(long, *h))
        .map(|(p, _, _)| p);
        let paper = paper.unwrap_or_else(|| {
            self.warnings
                .push("the paper size is not one Libertum has; A4 was used".to_owned());
            PaperSize::A4
        });
        section.page = PageSetup {
            paper,
            orientation: if landscape || width > height {
                Orientation::Landscape
            } else {
                Orientation::Portrait
            },
            margins,
        };
        let (headers, footers, distance) = self.headers_footers(index, title_page, margins.left);
        section.headers = headers;
        section.footers = footers;
        // A header that is only a text box starts where the box does.
        if let Some(d) = distance.filter(|d| *d < section.header_distance_pt) {
            section.header_distance_pt = d;
        }
        section
    }

    fn headers_footers(
        &mut self,
        index: usize,
        title_page: bool,
        left_margin_pt: f32,
    ) -> (HeadersFooters, HeadersFooters, Option<f32>) {
        let raw = self.raw;
        let base = (raw.counts.text + raw.counts.footnotes) as usize;
        let tb_base = base
            + (raw.counts.headers
                + raw.counts.comments
                + raw.counts.endnotes
                + raw.counts.textboxes) as usize;
        let story = |slot: usize| -> Option<(usize, usize)> {
            let at = 6 + index * 6 + slot;
            let (a, b) = (*raw.hdd.get(at)? as usize, *raw.hdd.get(at + 1)? as usize);
            (b > a && base + b <= raw.text.len()).then_some((base + a, base + b))
        };
        let mut distance: Option<f32> = None;
        // Header stories come first in character order: even, odd, first.
        let mut headers = [None, None, None];
        for (n, slot) in [0usize, 1, 4].into_iter().enumerate() {
            if let Some((a, b)) = story(slot) {
                let boxed = self.text_box_in(a, b, base, tb_base, left_margin_pt);
                if let Some(top) = boxed.as_ref().map(|x| x.top_twips).filter(|t| *t > 0) {
                    let pt = top as f32 / 20.0;
                    distance = Some(distance.map_or(pt, |d| d.min(pt)));
                }
                headers[n] = self.story_text(a, b, boxed, left_margin_pt);
            }
        }
        let mut footers = [None, None, None];
        for (n, slot) in [2usize, 3, 5].into_iter().enumerate() {
            if let Some((a, b)) = story(slot) {
                footers[n] = self.story_text(a, b, None, left_margin_pt);
            }
        }
        let build = |list: [Option<HeaderFooter>; 3]| {
            let [even, odd, first] = list;
            HeadersFooters {
                default: odd,
                first,
                even,
                different_first: title_page,
                different_even_odd: raw.facing_pages,
            }
        };
        (build(headers), build(footers), distance)
    }

    /// The text box a header story anchors, found through its shape's text-box number.
    fn text_box_in(
        &self,
        a: usize,
        b: usize,
        base: usize,
        tb_base: usize,
        left_margin_pt: f32,
    ) -> Option<Boxed> {
        let raw = self.raw;
        let anchor = (a..b).find(|cp| raw.text[*cp] == 0x08)?;
        let spa = raw
            .spa_hdr
            .iter()
            .find(|s| s.cp as usize == anchor - base)?;
        let shape = raw.shapes.iter().find(|s| s.spid == spa.spid)?;
        let id = (shape.prop(0x0080)? >> 16) as usize;
        let from = *raw.hdr_textbox_cps.get(id.checked_sub(1)?)? as usize;
        let to = *raw.hdr_textbox_cps.get(id)? as usize;
        let range = raw
            .text
            .get(tb_base + from..(tb_base + to).min(raw.text.len()))?;
        let lead = range
            .iter()
            .position(|u| !matches!(u, 0x20 | 0x0D | 0x07 | 0x0A))?;
        let text: String = String::from_utf16_lossy(range)
            .chars()
            .filter(|c| !c.is_control())
            .collect();
        let text = text.trim().to_owned();
        // Padding spaces before the text push it right: about a quarter em each, in the size
        // of the text they are set in.
        let size = {
            let p = self.char_props_at(
                (tb_base + from) as u32,
                &mut 0,
                self.istd_at((tb_base + from) as u32),
            );
            f32::from(p.size_half.or(self.base_char.size_half).unwrap_or(20)) / 2.0
        };
        let inset = shape.prop(0x0081).map_or(7.2, |emu| emu as f32 / 12700.0);
        let origin = match (spa.flags >> 1) & 3 {
            1 => 0.0,
            _ => left_margin_pt,
        };
        Some(Boxed {
            text,
            cp: tb_base + from + lead,
            top_twips: spa.top,
            x_pt: origin + spa.left as f32 / 20.0 + inset + lead as f32 * 0.226 * size,
        })
        .filter(|b| !b.text.is_empty())
    }

    /// The text of a header or footer story, with fields as placeholders, and its font.
    fn story_text(
        &mut self,
        a: usize,
        b: usize,
        boxed: Option<Boxed>,
        left_margin_pt: f32,
    ) -> Option<HeaderFooter> {
        let mut pieces = Vec::new();
        self.split(a, b, &mut pieces, true);
        let mut lines: Vec<String> = Vec::new();
        let mut align = None;
        let mut font_at: Option<u32> = None;
        let mut indent = 0.0;
        if let Some(boxed) = &boxed {
            indent = boxed.x_pt - left_margin_pt;
            lines.push(boxed.text.clone());
            font_at = Some(boxed.cp as u32);
            align = Some(self.align_at(boxed.cp as u32).unwrap_or(Align::Start));
        }
        for piece in &pieces {
            let text = piece.text.trim_end().to_owned();
            if text.is_empty() {
                continue;
            }
            if align.is_none() {
                align = self.align_at(piece.mark);
            }
            if font_at.is_none() {
                font_at = Some(piece.first);
            }
            lines.push(text);
        }
        if lines.is_empty() {
            return None;
        }
        let format = font_at.map_or_else(CharFormat::default, |cp| {
            let p = self.char_props_at(cp, &mut 0, self.istd_at(cp));
            self.char_format(&p, false)
        });
        Some(HeaderFooter {
            text: lines.join("\n"),
            align: align.unwrap_or(Align::Start),
            char: format,
            indent_left_pt: indent,
        })
    }

    fn align_at(&self, cp: u32) -> Option<Align> {
        let run = self.para_run(cp)?;
        let mut para = ParaP::default();
        apply_para(&mut para, &sprms(&run.grpprl));
        para.align
    }

    #[allow(clippy::needless_range_loop)]
    /// Splits the characters from `a` to `b` into paragraphs.
    fn split(&mut self, a: usize, b: usize, out: &mut Vec<Piece>, story: bool) {
        let raw = self.raw;
        let mut text = String::new();
        let mut spans: Vec<(std::ops::Range<usize>, CharP)> = Vec::new();
        let mut fields: Vec<(String, bool)> = Vec::new();
        let mut page_break = false;
        let mut anchors: Vec<usize> = Vec::new();
        let mut first_cp: Option<usize> = None;
        let mut chp_at = 0usize;
        let section_ends: Vec<usize> = raw.sections.iter().map(|s| s.cp1 as usize).collect();
        for cp in a..b.min(raw.text.len()) {
            let unit = raw.text[cp];
            let ch = char::from_u32(u32::from(unit)).unwrap_or('\u{FFFD}');
            // Field machinery.
            if unit == 0x13 {
                fields.push((String::new(), false));
                continue;
            }
            if unit == 0x14 {
                if let Some(top) = fields.last_mut() {
                    top.1 = true;
                    let instruction = top.0.trim().to_ascii_uppercase();
                    let placeholder = if instruction.starts_with("PAGE") && story {
                        Some("{page}")
                    } else if instruction.starts_with("NUMPAGES") && story {
                        Some("{pages}")
                    } else {
                        None
                    };
                    if let Some(p) = placeholder {
                        text.push_str(p);
                        top.0 = String::from("\u{0}skip");
                    }
                }
                continue;
            }
            if unit == 0x15 {
                fields.pop();
                continue;
            }
            if let Some(top) = fields.last_mut() {
                if !top.1 {
                    top.0.push(ch);
                    continue;
                }
                if top.0.starts_with('\u{0}') {
                    continue;
                }
            }
            let special = self.is_special(cp);
            let start = text.len();
            match unit {
                0x0D | 0x07 => {
                    let in_table = unit == 0x07 || self.in_table(cp as u32);
                    let row_end = in_table && self.row_end(cp as u32);
                    if in_table && !self.tables {
                        self.tables = true;
                    }
                    out.push(Piece {
                        text: std::mem::take(&mut text),
                        spans: std::mem::take(&mut spans),
                        mark: cp as u32,
                        row_end,
                        page_break_before: std::mem::take(&mut page_break),
                        soft: false,
                        anchors: std::mem::take(&mut anchors),
                        first: first_cp.take().unwrap_or(cp) as u32,
                    });
                    continue;
                }
                0x0C => {
                    // A section break ends the paragraph like a paragraph mark does; any other
                    // is a page break, which starts the next paragraph on a new page.
                    if section_ends.contains(&(cp + 1)) && !story {
                        out.push(Piece {
                            text: std::mem::take(&mut text),
                            spans: std::mem::take(&mut spans),
                            mark: cp as u32,
                            row_end: false,
                            page_break_before: std::mem::take(&mut page_break),
                            soft: false,
                            anchors: std::mem::take(&mut anchors),
                            first: first_cp.take().unwrap_or(cp) as u32,
                        });
                    } else {
                        if !text.is_empty() {
                            out.push(Piece {
                                text: std::mem::take(&mut text),
                                spans: std::mem::take(&mut spans),
                                mark: cp as u32,
                                row_end: false,
                                page_break_before: std::mem::take(&mut page_break),
                                soft: false,
                                anchors: std::mem::take(&mut anchors),
                                first: first_cp.take().unwrap_or(cp) as u32,
                            });
                        }
                        page_break = true;
                    }
                    continue;
                }
                0x01 if special => {
                    self.pictures += 1;
                    continue;
                }
                0x08 if special => {
                    if !story {
                        anchors.push(cp);
                    }
                    continue;
                }
                0x02 | 0x03 | 0x04 | 0x05 | 0x06 | 0x08 | 0x0E..=0x12 | 0x16..=0x1D | 0x1F => {
                    continue;
                }
                0x0B => {
                    // The model has no line break: the paragraph is cut here and the parts sit
                    // together with no space between them.
                    if !story {
                        self.breaks = true;
                    }
                    out.push(Piece {
                        text: std::mem::take(&mut text),
                        spans: std::mem::take(&mut spans),
                        mark: cp as u32,
                        row_end: false,
                        page_break_before: std::mem::take(&mut page_break),
                        soft: true,
                        anchors: std::mem::take(&mut anchors),
                        first: first_cp.take().unwrap_or(cp) as u32,
                    });
                    continue;
                }
                0x09 => text.push('\t'),
                0x1E => text.push('\u{2011}'),
                _ => text.push(ch),
            }
            if text.len() > start {
                first_cp.get_or_insert(cp);
                let props = self.char_props_at(cp as u32, &mut chp_at, self.istd_at(cp as u32));
                match spans.last_mut() {
                    Some((range, last)) if *last == props && range.end == start => {
                        range.end = text.len();
                    }
                    _ => spans.push((start..text.len(), props)),
                }
            }
        }
        if !text.is_empty() {
            out.push(Piece {
                text,
                spans,
                mark: b.saturating_sub(1) as u32,
                row_end: false,
                page_break_before: page_break,
                soft: false,
                anchors,
                first: first_cp.unwrap_or(a) as u32,
            });
        }
    }

    fn is_special(&self, cp: usize) -> bool {
        self.raw
            .chpx
            .iter()
            .filter(|r| (r.cp0 as usize) <= cp && cp < r.cp1 as usize)
            .any(|r| {
                sprms(&r.grpprl)
                    .iter()
                    .any(|m| m.op == 0x0855 && m.u8_() == 1)
            })
    }

    fn para_run(&self, cp: u32) -> Option<&CpRun> {
        self.raw.papx.iter().find(|r| r.cp0 <= cp && cp < r.cp1)
    }

    fn in_table(&self, cp: u32) -> bool {
        self.para_run(cp).is_some_and(|r| {
            sprms(&r.grpprl)
                .iter()
                .any(|m| m.op == 0x2416 && m.u8_() != 0)
        })
    }

    fn row_end(&self, cp: u32) -> bool {
        self.para_run(cp).is_some_and(|r| {
            sprms(&r.grpprl)
                .iter()
                .any(|m| m.op == 0x2417 && m.u8_() != 0)
        })
    }

    /// The effective character properties at `cp`: the paragraph style, then direct formatting.
    fn char_props_at(&self, cp: u32, _hint: &mut usize, istd: u16) -> CharP {
        let mut props = CharP::default();
        let mapped = self
            .raw
            .styles
            .get(usize::from(istd))
            .is_some_and(|s| model_style(&s.name).is_some());
        if !mapped {
            for std in self.style_chain(istd) {
                apply_char(&mut props, &sprms(&std.chpx), &self.raw.fonts);
            }
        }
        for run in self.raw.chpx.iter().filter(|r| r.cp0 <= cp && cp < r.cp1) {
            let list = sprms(&run.grpprl);
            // A character style, if any, applies before the direct modifiers.
            if let Some(std) = list
                .iter()
                .find(|m| m.op == 0x4A30)
                .and_then(|m| self.raw.styles.get(usize::from(m.u16_())))
            {
                apply_char(&mut props, &sprms(&std.chpx), &self.raw.fonts);
            }
            apply_char(&mut props, &list, &self.raw.fonts);
        }
        props
    }

    /// The model's character format: only what differs from the base style (or, under a
    /// heading, from nothing).
    fn char_format(&self, p: &CharP, heading: bool) -> CharFormat {
        let base = if heading {
            CharP::default()
        } else {
            self.base_char.clone()
        };
        let mut f = CharFormat::default();
        if p.family.is_some() && p.family != base.family {
            f.family = p.family.as_deref().map(Arc::from);
        }
        if p.size_half.is_some() && p.size_half != base.size_half {
            f.size_pt = p.size_half.map(|h| f32::from(h) / 2.0);
        }
        let differs = |a: Option<bool>, b: Option<bool>| {
            a.is_some() && a.unwrap_or(false) != b.unwrap_or(false)
        };
        if differs(p.bold, base.bold) {
            f.weight = Some(if p.bold == Some(true) { 700 } else { 400 });
        }
        if differs(p.italic, base.italic) {
            f.italic = p.italic;
        }
        if differs(p.underline, base.underline) {
            f.underline = p.underline;
        }
        if differs(p.strike, base.strike) {
            f.strikethrough = p.strike;
        }
        if p.colour != base.colour {
            f.colour = p.colour;
        }
        if p.highlight.is_some() {
            f.highlight = Some(p.highlight);
        }
        if p.vertical != base.vertical {
            f.vertical = p.vertical;
        }
        if let Some(t) = p.spacing_twips.filter(|t| *t != 0) {
            f.letter_spacing_pt = Some(f32::from(t) / 20.0);
        }
        f
    }
}

fn para_format(p: &ParaP, base: &mut ParaP) -> ParaFormat {
    let pt = |v: i16| f32::from(v) / 20.0;
    let mut f = ParaFormat::default();
    if p.align != base.align && p.align != Some(Align::Start)
        || p.align == Some(Align::Start) && base.align.is_some()
    {
        f.align = p.align;
    }
    if p.left.is_some_and(|v| v != 0) {
        f.indent_left_pt = p.left.map(pt);
    }
    if p.right.is_some_and(|v| v != 0) {
        f.indent_right_pt = p.right.map(pt);
    }
    if p.first.is_some_and(|v| v != 0) {
        f.indent_first_pt = p.first.map(pt);
    }
    if p.before.is_some_and(|v| v != 0) {
        f.space_before_pt = p.before.map(|v| f32::from(v) / 20.0);
    }
    if p.after.is_some_and(|v| v != 0) {
        f.space_after_pt = p.after.map(|v| f32::from(v) / 20.0);
    }
    if p.line.is_some() {
        f.line_spacing = p.line;
    }
    f.keep_together = p.keep_together.filter(|v| *v);
    f.keep_with_next = p.keep_next.filter(|v| *v);
    f.widow_control = p.widow.filter(|v| !*v).map(|_| false);
    f
}

/// A text box found in a header, its first letter's position and its top edge.
struct Boxed {
    text: String,
    cp: usize,
    top_twips: i32,
    /// Where its text starts from the page's left edge, points (box, inset and padding).
    x_pt: f32,
}

#[allow(dead_code)]
fn text_boxes(raw: &Raw, from: usize) -> Vec<String> {
    let to = (from + raw.counts.header_textboxes as usize).min(raw.text.len());
    if from >= to {
        return Vec::new();
    }
    String::from_utf16_lossy(&raw.text[from..to])
        .split('\r')
        .map(|s| s.chars().filter(|c| !c.is_control()).collect::<String>())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cfb::tests::build;

    fn put(buf: &mut [u8], at: usize, bytes: &[u8]) {
        buf[at..at + bytes.len()].copy_from_slice(bytes);
    }

    fn put_pair(word: &mut [u8], index: usize, fc: u32, lcb: u32) {
        let at = 126 + index * 8;
        put(word, at, &fc.to_le_bytes());
        put(word, at + 4, &lcb.to_le_bytes());
    }

    /// A one-section document: a centred "Hello" and a "World" whose letters are bold, with
    /// Arial 12 pt as the Normal style.
    fn sample() -> Vec<u8> {
        let mut word = vec![0u8; 4096];
        put(&mut word, 0, &0xA5ECu16.to_le_bytes());
        put(&mut word, 2, &0x00C1u16.to_le_bytes());
        put(&mut word, 0x0A, &0x0200u16.to_le_bytes());
        put(&mut word, 34, &22u16.to_le_bytes());
        put(&mut word, 36 + 12, &12u32.to_le_bytes());
        put(&mut word, 124, &93u16.to_le_bytes());
        put(&mut word, 1024, b"Hello\rWorld\r");
        // Character formatting: "World" is bold.
        let chpx = 1536;
        for (i, fc) in [1024u32, 1030, 1035, 1036].iter().enumerate() {
            put(&mut word, chpx + i * 4, &fc.to_le_bytes());
        }
        word[chpx + 511] = 3;
        put(&mut word, chpx + 16, &[0, 50, 0]);
        put(&mut word, chpx + 100, &[3, 0x35, 0x08, 0x01]);
        // Paragraph formatting: the first is centred.
        let papx = 2048;
        for (i, fc) in [1024u32, 1030, 1036].iter().enumerate() {
            put(&mut word, papx + i * 4, &fc.to_le_bytes());
        }
        word[papx + 511] = 2;
        word[papx + 12] = 100;
        put(&mut word, papx + 200, &[3, 0, 0, 0x61, 0x24, 0x01]);

        let mut table = vec![0u8; 512];
        // Piece table: one compressed piece.
        put(&mut table, 0, &[2]);
        put(&mut table, 1, &16u32.to_le_bytes());
        put(&mut table, 5, &0u32.to_le_bytes());
        put(&mut table, 9, &12u32.to_le_bytes());
        put(&mut table, 15, &((1024u32 * 2) | 0x4000_0000).to_le_bytes());
        // Bin tables.
        for (at, page) in [(32usize, 3u32), (48, 4)] {
            put(&mut table, at, &1024u32.to_le_bytes());
            put(&mut table, at + 4, &1036u32.to_le_bytes());
            put(&mut table, at + 8, &page.to_le_bytes());
        }
        // Style sheet: Normal, Arial (font 0), 12 pt.
        let name: Vec<u8> = "Normal".encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut std = vec![0u8; 10];
        put(&mut std, 2, &0xFFF1u16.to_le_bytes());
        put(&mut std, 4, &2u16.to_le_bytes());
        std.extend(6u16.to_le_bytes());
        std.extend(&name);
        std.extend([0, 0]);
        std.extend(2u16.to_le_bytes());
        std.extend([0, 0]);
        std.extend(4u16.to_le_bytes());
        std.extend([0x43, 0x4A, 24, 0]);
        let mut stsh = Vec::new();
        stsh.extend(18u16.to_le_bytes());
        let mut stshi = vec![0u8; 18];
        put(&mut stshi, 0, &1u16.to_le_bytes());
        put(&mut stshi, 2, &10u16.to_le_bytes());
        stsh.extend(stshi);
        stsh.extend((std.len() as u16).to_le_bytes());
        stsh.extend(&std);
        put(&mut table, 64, &stsh);
        // Font table: Arial.
        let mut ffn = vec![0u8; 40];
        ffn.extend("Arial\0".encode_utf16().flat_map(u16::to_le_bytes));
        ffn[0] = (ffn.len() - 1) as u8;
        let mut fonts = vec![1, 0, 0, 0];
        fonts.extend(ffn);
        put(&mut table, 160, &fonts);
        // Section table: one section, no properties of its own.
        put(&mut table, 256, &0u32.to_le_bytes());
        put(&mut table, 260, &12u32.to_le_bytes());
        put(&mut table, 268, &0xFFFF_FFFFu32.to_le_bytes());
        put_pair(&mut word, 33, 0, 21);
        put_pair(&mut word, 12, 32, 12);
        put_pair(&mut word, 13, 48, 12);
        put_pair(&mut word, 1, 64, stsh.len() as u32);
        put_pair(&mut word, 15, 160, fonts.len() as u32);
        put_pair(&mut word, 6, 256, 20);
        build(&[("WordDocument", &word), ("1Table", &table)])
    }

    #[test]
    fn text_and_formatting_come_across() {
        let imported = import(&sample()).expect("import");
        let doc = &imported.document;
        assert_eq!(doc.paragraph_count(), 2);
        let first = doc.paragraph_at(0).expect("first");
        assert_eq!(first.text(), "Hello");
        assert_eq!(first.props.format.align, Some(Align::Centre));
        assert!(first.runs().is_empty());
        let second = doc.paragraph_at(1).expect("second");
        assert_eq!(second.text(), "World");
        assert_eq!(second.runs().len(), 1);
        assert_eq!(second.runs()[0].range, 0..5);
        assert_eq!(second.runs()[0].format.weight, Some(700));
        assert_eq!(doc.sections.len(), 1);
        assert_eq!(doc.sections[0].page.paper, PaperSize::A4);
        assert!(imported.warnings.is_empty(), "{:?}", imported.warnings);
    }

    #[test]
    fn a_file_that_is_not_word_is_refused() {
        let other = build(&[("Other", b"x")]);
        assert!(import(&other).is_err());
        assert!(import(b"plain text").is_err());
    }

    #[test]
    fn shape_flags_need_their_use_bit() {
        let shape = crate::word::Shape {
            spid: 1,
            kind: 20,
            props: vec![(0x01FF, 0x0008_0000), (0x01BF, 0x0010_0010)],
        };
        assert_eq!(shape.flag(0x01FF, 3), Some(false));
        assert_eq!(shape.flag(0x01BF, 4), Some(true));
        assert_eq!(shape.flag(0x0200, 1), None);
    }

    #[test]
    fn toggles_follow_the_style() {
        assert_eq!(toggle(1, None), Some(true));
        assert_eq!(toggle(0x80, Some(true)), Some(true));
        assert_eq!(toggle(0x81, Some(true)), Some(false));
        assert_eq!(toggle(0x81, None), Some(true));
    }

    /// Reads a real document when LIBERTUM_DOC_SAMPLE names one (not run by default).
    #[test]
    #[ignore = "needs LIBERTUM_DOC_SAMPLE"]
    fn a_real_document_opens() {
        let path = std::env::var("LIBERTUM_DOC_SAMPLE").expect("LIBERTUM_DOC_SAMPLE");
        let imported = import(&std::fs::read(path).expect("read")).expect("import");
        assert!(imported.document.paragraph_count() > 1);
    }
}
