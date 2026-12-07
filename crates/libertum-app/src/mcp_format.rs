//! The formatting side of the MCP tools: reports of how paragraphs and the page are formatted,
//! and the conversions from a client's formatting request to the model's own types.
//!
//! Like `mcp`, this runs on the UI thread and only when a client asks.

use std::sync::Arc;

use libertum_mcp::{
    FormatPatch, HeaderFooterPatch, HfPart, HfWhich, ListKind, Orient, PagePatch, Paper, ParaAlign,
    ParaPatch, Reply, Vertical,
};
use libertum_model::{
    Align, CharFormat, Document, HeaderFooter, HeadersFooters, HfKind, HfVariant, LineSpacing,
    ListStyle, Orientation, PageSetup, PaperSize, ParaFormat, VerticalAlign,
};
use serde_json::{Value, json};

/// Most runs reported for one paragraph.
const MAX_RUNS: usize = 200;

fn hex(colour: [u8; 4]) -> String {
    format!("#{:02X}{:02X}{:02X}", colour[0], colour[1], colour[2])
}

fn rgba(colour: [u8; 3]) -> [u8; 4] {
    [colour[0], colour[1], colour[2], 255]
}

pub fn align_name(align: Align) -> &'static str {
    match align {
        Align::Start => "left",
        Align::Centre => "centre",
        Align::End => "right",
        Align::Justify => "justify",
    }
}

pub fn model_align(align: ParaAlign) -> Align {
    match align {
        ParaAlign::Left => Align::Start,
        ParaAlign::Centre => Align::Centre,
        ParaAlign::Right => Align::End,
        ParaAlign::Justify => Align::Justify,
    }
}

fn list_name(style: ListStyle) -> &'static str {
    match style {
        ListStyle::Bullet => "bullet",
        ListStyle::Numbered => "numbered",
        ListStyle::Lettered => "lettered",
        ListStyle::Harvard => "outline",
    }
}

pub fn model_list(kind: ListKind) -> Option<ListStyle> {
    match kind {
        ListKind::None => None,
        ListKind::Bullet => Some(ListStyle::Bullet),
        ListKind::Numbered => Some(ListStyle::Numbered),
        ListKind::Lettered => Some(ListStyle::Lettered),
        ListKind::Outline => Some(ListStyle::Harvard),
    }
}

fn spacing(line: LineSpacing) -> Value {
    match line {
        LineSpacing::Multiple(m) => json!({ "multiple": m }),
        LineSpacing::AtLeast(pt) => json!({ "at_least_pt": pt }),
        LineSpacing::Exactly(pt) => json!({ "exactly_pt": pt }),
        LineSpacing::Leading(pt) => json!({ "extra_pt": pt }),
    }
}

/// The character formatting a client's patch asks for.
pub fn char_format(patch: &FormatPatch) -> CharFormat {
    CharFormat {
        family: patch.font_family.as_deref().map(Arc::from),
        size_pt: patch.font_size_pt,
        weight: patch.bold.map(|bold| {
            if bold {
                libertum_model::BOLD
            } else {
                libertum_model::REGULAR
            }
        }),
        italic: patch.italic,
        underline: patch.underline,
        strikethrough: patch.strikethrough,
        colour: patch.colour.map(rgba),
        highlight: patch.highlight.map(|h| h.map(rgba)),
        vertical: patch.vertical.map(|v| match v {
            Vertical::Normal => VerticalAlign::Baseline,
            Vertical::Superscript => VerticalAlign::Superscript,
            Vertical::Subscript => VerticalAlign::Subscript,
        }),
        letter_spacing_pt: patch.letter_spacing_pt,
        ..CharFormat::default()
    }
}

/// The paragraph formatting a client's patch asks for (its page break is separate).
pub fn para_format(patch: &ParaPatch) -> ParaFormat {
    ParaFormat {
        align: patch.align.map(model_align),
        indent_left_pt: patch.indent_left_pt,
        indent_right_pt: patch.indent_right_pt,
        indent_first_pt: patch.first_line_indent_pt,
        space_before_pt: patch.space_before_pt,
        space_after_pt: patch.space_after_pt,
        line_spacing: patch.line_spacing.map(LineSpacing::Multiple),
        keep_with_next: patch.keep_with_next,
        keep_together: patch.keep_together,
        ..ParaFormat::default()
    }
}

pub fn model_part(part: HfPart) -> HfKind {
    match part {
        HfPart::Header => HfKind::Header,
        HfPart::Footer => HfKind::Footer,
    }
}

pub fn model_variant(which: HfWhich) -> HfVariant {
    match which {
        HfWhich::Default => HfVariant::Default,
        HfWhich::First => HfVariant::First,
        HfWhich::Even => HfVariant::Even,
    }
}

pub fn header_footer_edit(patch: &HeaderFooterPatch) -> libertum_editor::HeaderFooterEdit {
    libertum_editor::HeaderFooterEdit {
        text: patch.text.clone(),
        align: patch.align.map(model_align),
        enabled: patch.enabled,
        different_first: patch.different_first,
        different_even_odd: patch.different_even_odd,
    }
}

/// `current` with the patch laid over it.
pub fn page_setup(current: PageSetup, patch: &PagePatch) -> PageSetup {
    let mut setup = current;
    if let Some(paper) = patch.paper {
        setup.paper = match paper {
            Paper::A4 => PaperSize::A4,
            Paper::Letter => PaperSize::Letter,
            Paper::A5 => PaperSize::A5,
            Paper::Legal => PaperSize::Legal,
        };
    }
    if let Some(orientation) = patch.orientation {
        setup.orientation = match orientation {
            Orient::Portrait => Orientation::Portrait,
            Orient::Landscape => Orientation::Landscape,
        };
    }
    let margins = &mut setup.margins;
    for (slot, value) in [
        (&mut margins.top, patch.margin_top_pt),
        (&mut margins.right, patch.margin_right_pt),
        (&mut margins.bottom, patch.margin_bottom_pt),
        (&mut margins.left, patch.margin_left_pt),
    ] {
        if let Some(value) = value {
            *slot = value;
        }
    }
    setup
}

fn run_json(text: &str, run: &libertum_model::Run) -> Value {
    let f = &run.format;
    let mut out = serde_json::Map::new();
    out.insert("start".into(), json!(run.range.start));
    out.insert("end".into(), json!(run.range.end));
    out.insert(
        "text".into(),
        json!(text.get(run.range.clone()).unwrap_or_default()),
    );
    if let Some(weight) = f.weight {
        out.insert("bold".into(), json!(weight >= 600));
    }
    if let Some(on) = f.italic {
        out.insert("italic".into(), json!(on));
    }
    if let Some(on) = f.underline {
        out.insert("underline".into(), json!(on));
    }
    if let Some(on) = f.strikethrough {
        out.insert("strikethrough".into(), json!(on));
    }
    if let Some(family) = &f.family {
        out.insert("font_family".into(), json!(family.as_ref()));
    }
    if let Some(size) = f.size_pt {
        out.insert("font_size_pt".into(), json!(size));
    }
    if let Some(colour) = f.colour {
        out.insert("colour".into(), json!(hex(colour)));
    }
    if let Some(Some(colour)) = f.highlight {
        out.insert("highlight".into(), json!(hex(colour)));
    }
    match f.vertical {
        Some(VerticalAlign::Superscript) => {
            out.insert("vertical".into(), json!("superscript"));
        }
        Some(VerticalAlign::Subscript) => {
            out.insert("vertical".into(), json!("subscript"));
        }
        _ => {}
    }
    if let Some(spacing) = f.letter_spacing_pt {
        out.insert("letter_spacing_pt".into(), json!(spacing));
    }
    Value::Object(out)
}

/// How `count` paragraphs from `start` are formatted.
pub fn get_format(document: &Document, id: u64, start: usize, count: usize) -> Reply {
    let total = document.paragraph_count();
    let start = start.min(total);
    let end = start.saturating_add(count).min(total);
    let paragraphs: Vec<Value> = (start..end)
        .filter_map(|index| document.paragraph_at(index).map(|p| (index, p)))
        .map(|(index, p)| {
            let resolved = document.styles.resolve_props(&p.props);
            let style = document
                .styles
                .get(p.props.style)
                .map_or_else(String::new, |s| s.name.clone());
            let runs: Vec<Value> = p
                .runs()
                .iter()
                .take(MAX_RUNS)
                .map(|run| run_json(p.text(), run))
                .collect();
            let links: Vec<Value> = p
                .links()
                .iter()
                .map(|l| json!({ "start": l.range.start, "end": l.range.end, "url": l.url }))
                .collect();
            let mut item = json!({
                "paragraph": index,
                "style": style,
                "heading_level": p.props.outline_level,
                "align": align_name(resolved.align),
                "indent_left_pt": resolved.indent_left_pt,
                "indent_right_pt": resolved.indent_right_pt,
                "first_line_indent_pt": resolved.indent_first_pt,
                "space_before_pt": resolved.space_before_pt,
                "space_after_pt": resolved.space_after_pt,
                "line_spacing": spacing(resolved.line_spacing),
                "keep_with_next": resolved.keep_with_next,
                "keep_together": resolved.keep_together,
                "page_break_before": p.props.page_break_before,
                "runs": runs,
                "runs_truncated": p.runs().len() > MAX_RUNS,
            });
            if let Some(list) = p.props.list {
                item["list"] = json!({ "kind": list_name(list.style), "level": list.level });
            }
            if !links.is_empty() {
                item["links"] = Value::Array(links);
            }
            item
        })
        .collect();
    Reply::Details(json!({
        "document": id,
        "start_paragraph": start,
        "total_paragraphs": total,
        "truncated": end < total,
        "paragraphs": paragraphs,
    }))
}

fn header_footer_json(entry: &Option<HeaderFooter>) -> Value {
    match entry {
        Some(hf) => json!({ "text": hf.text, "align": align_name(hf.align) }),
        None => Value::Null,
    }
}

fn set_json(set: &HeadersFooters) -> Value {
    json!({
        "enabled": set.enabled(),
        "default": header_footer_json(&set.default),
        "first": header_footer_json(&set.first),
        "even": header_footer_json(&set.even),
        "different_first_page": set.different_first,
        "different_odd_even": set.different_even_odd,
    })
}

/// The page setup and every section's headers and footers.
pub fn get_page_layout(document: &Document, id: u64) -> Reply {
    let setup = document.page_setup();
    let paper = match setup.paper {
        PaperSize::A4 => "a4",
        PaperSize::Letter => "letter",
        PaperSize::A5 => "a5",
        PaperSize::Legal => "legal",
    };
    let orientation = match setup.orientation {
        Orientation::Portrait => "portrait",
        Orientation::Landscape => "landscape",
    };
    let default_section;
    let sections: &[libertum_model::Section] = if document.sections.is_empty() {
        default_section = [libertum_model::Section::default()];
        &default_section
    } else {
        &document.sections
    };
    let sections: Vec<Value> = sections
        .iter()
        .enumerate()
        .map(|(index, section)| {
            json!({
                "section": index,
                "header": set_json(&section.headers),
                "footer": set_json(&section.footers),
                "columns": section.columns,
            })
        })
        .collect();
    Reply::Details(json!({
        "document": id,
        "page": {
            "paper": paper,
            "orientation": orientation,
            "margin_top_pt": setup.margins.top,
            "margin_right_pt": setup.margins.right,
            "margin_bottom_pt": setup.margins.bottom,
            "margin_left_pt": setup.margins.left,
        },
        "sections": sections,
    }))
}
