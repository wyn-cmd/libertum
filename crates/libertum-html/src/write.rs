//! The document model to HTML.
//!
//! [`HtmlFlavour::Full`] writes a standalone page that a browser shows much as Libertum
//! does and that Libertum reads back with little loss: for every paragraph and run, only the
//! CSS needed to get from the reader's baseline (see [`crate::style`]) to the document's own
//! resolved formatting. A `<style>` block repeats the baseline for browsers. The reader takes
//! nothing from it but the `body`, `html` and `@page` rules.
//!
//! [`HtmlFlavour::Plain`] writes semantic tags only: headings, paragraphs, emphasis, lists,
//! block quotes, tables, images and notes, with no styles or colours.

use std::fmt::Write as _;

use libertum_model::{
    Align, BOLD, Block, BlockId, Borders, Document, InlineImage, Ligatures, LineSpacing, ListStyle,
    Note, NoteKind, ParaProps, Paragraph, ResolvedChar, ResolvedPara, StyleId, Table,
    VerticalAlign,
};

use crate::HtmlFlavour;
use crate::css::{hex, pt};
use crate::style::{self, Baseline, RULE_STYLE};
use crate::util::{escape_attr, escape_text};

pub fn write(document: &Document, flavour: HtmlFlavour) -> String {
    let defaults = &document.styles.defaults;
    let baseline = Baseline::new(&defaults.family, defaults.size_pt, defaults.colour);
    let mut w = Writer {
        document,
        baseline,
        full: flavour == HtmlFlavour::Full,
        out: String::new(),
        notes: Vec::new(),
    };
    w.document();
    w.out
}

struct Writer<'a> {
    document: &'a Document,
    baseline: Baseline,
    full: bool,
    out: String,
    /// Notes in document order: kind is endnote, body as HTML.
    notes: Vec<(bool, String)>,
}

/// Floats closer than this are the same value (a format round trip, not a real change).
fn same(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.001
}

impl Writer<'_> {
    fn document(&mut self) {
        let title = self
            .document
            .paragraphs()
            .find(|p| p.props.outline_level.is_some() && !p.text().trim().is_empty())
            .map_or("Untitled".to_owned(), |p| p.text().replace('\n', " "));
        let section = self.document.sections.first();
        // The tags came through `libertum_model::language_tag`: letters, digits and hyphens.
        let language = section
            .and_then(|section| section.language.as_deref())
            .map(|tag| format!(" lang=\"{tag}\""))
            .unwrap_or_default();
        let _ = write!(
            self.out,
            "<!DOCTYPE html>\n<html{language}>\n<head>\n<meta charset=\"utf-8\">\n\
             <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
             <meta name=\"generator\" content=\"Libertum\">\n"
        );
        // A second language, which `lang` cannot hold.
        if let Some(second) = section.and_then(|section| section.language2.as_deref()) {
            let _ = writeln!(
                self.out,
                "<meta name=\"libertum-language-2\" content=\"{second}\">"
            );
        }
        let _ = writeln!(self.out, "<title>{}</title>", escape_text(title.trim()));
        if self.full {
            self.stylesheet();
        }
        self.out.push_str("</head>\n<body>\n");
        let blocks: Vec<&Block> = self.document.body().iter().collect();
        self.blocks(&blocks);
        self.footnotes();
        self.out.push_str("</body>\n</html>\n");
    }

    /// The `<style>` block: page size, document defaults and page colour (read back), then
    /// the baseline look of each tag (for browsers only).
    fn stylesheet(&mut self) {
        let doc = self.document;
        let section = doc.sections.first();
        let page = section.map(|s| s.page).unwrap_or_default();
        let d = &doc.styles.defaults;
        let mut s = String::from("<style>\n");
        let _ = writeln!(
            s,
            "@page {{ size: {} {}; margin: {} {} {} {}; }}",
            pt(page.width_pt()),
            pt(page.height_pt()),
            pt(page.margins.top),
            pt(page.margins.right),
            pt(page.margins.bottom),
            pt(page.margins.left)
        );
        let _ = write!(
            s,
            "body {{ font-family: '{}', serif; font-size: {}; color: {};",
            css_string(&d.family),
            pt(d.size_pt),
            hex(d.colour)
        );
        if let Some(colour) = section.and_then(|s| s.page_colour) {
            let _ = write!(s, " background-color: {};", hex(colour));
        }
        // Pageless: one column as wide as the page's text.
        let _ = writeln!(
            s,
            " max-width: {}; margin: 2em auto; padding: 0 1em; }}",
            pt(page.content_width_pt())
        );
        let b = &self.baseline.sheet;
        let mut rule = |selector: &str, id: StyleId, with_font: bool| {
            let para = b.resolve_para(id);
            let _ = write!(
                s,
                "{selector} {{ margin: {} {} {} {}; text-indent: {};",
                pt(para.space_before_pt),
                pt(para.indent_right_pt),
                pt(para.space_after_pt),
                pt(para.indent_left_pt),
                pt(para.indent_first_pt)
            );
            if with_font {
                let c = b.resolve_char(id);
                let _ = write!(
                    s,
                    " font-size: {}; font-weight: {}; font-style: {};",
                    pt(c.size_pt),
                    c.weight,
                    if c.italic { "italic" } else { "normal" }
                );
            }
            if para.align == Align::Centre {
                s.push_str(" text-align: center;");
            }
            s.push_str(" }\n");
        };
        rule("p", StyleId::BODY, false);
        for level in 1..=6 {
            rule(&format!("h{level}"), style::heading_style(level), true);
        }
        rule("blockquote p", StyleId::QUOTE, true);
        if let Some(title) = self.baseline.style_named("Title") {
            rule("p[data-libertum-style=\"Title\"]", title, true);
        }
        s.push_str(
            "blockquote { margin: 0; }\nul, ol { margin: 0; padding-left: 36pt; }\n\
             li { margin: 0 0 6pt; }\n\
             hr { border: 0; border-bottom: 0.75pt solid #969696; margin: 2pt 0 10pt; }\n\
             table { border-collapse: collapse; }\ntd p { margin: 0; }\n\
             img { vertical-align: baseline; }\n</style>\n",
        );
        self.out.push_str(&s);
    }

    fn blocks(&mut self, blocks: &[&Block]) {
        let mut i = 0;
        while i < blocks.len() {
            match blocks[i] {
                Block::Table(table) => {
                    self.table(table);
                    i += 1;
                }
                Block::Paragraph(p) if p.props.toc_target.is_some() => i += 1,
                Block::Paragraph(p) if p.props.list.is_some() => {
                    let group = |q: &Paragraph| q.props.list.map(|l| l.group);
                    let items: Vec<&Paragraph> = blocks[i..]
                        .iter()
                        .map_while(|block| block.as_paragraph())
                        .take_while(|q| group(q) == group(p))
                        .collect();
                    i += items.len();
                    self.list(&items);
                }
                Block::Paragraph(p) if self.is_quote(p) => {
                    self.out.push_str("<blockquote>\n");
                    while i < blocks.len()
                        && let Some(q) = blocks[i].as_paragraph()
                        && self.is_quote(q)
                        && q.props.toc_target.is_none()
                    {
                        self.paragraph(q, "p", StyleId::QUOTE, None);
                        i += 1;
                    }
                    self.out.push_str("</blockquote>\n");
                }
                Block::Paragraph(p) => {
                    self.top_paragraph(p);
                    i += 1;
                }
            }
        }
    }

    fn style_name(&self, p: &Paragraph) -> &str {
        self.document
            .styles
            .get(p.props.style)
            .map_or("", |s| &s.name)
    }

    fn is_quote(&self, p: &Paragraph) -> bool {
        p.props.outline_level.is_none()
            && p.props.list.is_none()
            && self.style_name(p).eq_ignore_ascii_case("Quote")
    }

    fn is_rule(&self, p: &Paragraph) -> bool {
        p.text().is_empty()
            && p.images().is_empty()
            && matches!(self.style_name(p), RULE_STYLE | "Markdown Rule")
    }

    /// A paragraph outside lists and quotes: a heading, a rule or a `p`.
    fn top_paragraph(&mut self, p: &Paragraph) {
        if self.is_rule(p) {
            self.out.push_str("<hr>\n");
            return;
        }
        if let Some(level) = p.props.outline_level {
            let level = level.clamp(1, 6);
            let tag = format!("h{level}");
            self.paragraph(p, &tag, style::heading_style(level), None);
            return;
        }
        let name = self.style_name(p).to_owned();
        match self.baseline.style_named(&name) {
            Some(id) if id != StyleId::BODY && id != StyleId::QUOTE => {
                self.paragraph(p, "p", id, Some(&name));
            }
            _ => self.paragraph(p, "p", StyleId::BODY, None),
        }
    }

    /// Writes `<tag ...>content</tag>` for a paragraph read back with style `base`.
    fn paragraph(&mut self, p: &Paragraph, tag: &str, base: StyleId, named: Option<&str>) {
        self.open_paragraph(p, tag, base, named);
        self.inline(p, base);
        let _ = writeln!(self.out, "</{tag}>");
    }

    /// Writes ` key="value"`.
    fn attr(&mut self, key: &str, value: &str) {
        let _ = write!(self.out, " {key}=\"{}\"", escape_attr(value));
    }

    fn open_paragraph(&mut self, p: &Paragraph, tag: &str, base: StyleId, named: Option<&str>) {
        let _ = write!(self.out, "<{tag}");
        if !self.full {
            // Plain keeps no styles, but alignment travels as the `align` attribute, which the
            // reader understands and AO3 accepts.
            let align = self.document.styles.resolve_props(&p.props).align;
            if let Some(value) = align.html_value() {
                self.attr("align", value);
            }
            self.out.push('>');
            return;
        }
        if let Some(name) = named {
            self.attr("data-libertum-style", name);
        }
        let baseline_props = ParaProps {
            style: base,
            list: p.props.list,
            ..ParaProps::default()
        };
        let from = self.baseline.sheet.resolve_props(&baseline_props);
        let to = self.document.styles.resolve_props(&p.props);
        let mut css = para_css(&from, &to);
        if p.props.page_break_before || p.props.section_start {
            css.push("break-before: page".to_owned());
        }
        if needs_pre_wrap(p.text()) {
            css.push("white-space: pre-wrap".to_owned());
        }
        if !css.is_empty() {
            self.attr("style", &css.join("; "));
        }
        self.out.push('>');
    }

    /// A paragraph's text, formatting, images, bookmarks and note references.
    fn inline(&mut self, p: &Paragraph, base: StyleId) {
        let text = p.text();
        if text.is_empty() && p.images().is_empty() && p.notes().is_empty() {
            // An empty paragraph needs content to keep its height in a browser; the reader
            // drops a final line break.
            self.bookmarks_at(p, 0);
            self.out.push_str("<br>");
            return;
        }
        let from = self.baseline.sheet.resolve_char(base);
        let style_char = self.document.styles.resolve_char(p.props.style);
        let runs = p.runs().iter().map(|r| &r.range);
        let ruby = p.ruby().iter().map(|r| &r.range);
        let links = p.links().iter().map(|l| &l.range);
        let mut cuts: Vec<usize> = vec![0, text.len()];
        cuts.extend(runs.chain(ruby).chain(links).flat_map(|r| [r.start, r.end]));
        cuts.extend(p.images().iter().map(|i| i.offset));
        cuts.extend(p.bookmarks().iter().map(|b| b.offset));
        cuts.extend(p.notes().iter().map(|n| n.offset));
        cuts.retain(|&c| c <= text.len() && text.is_char_boundary(c));
        cuts.sort_unstable();
        cuts.dedup();
        for (index, &at) in cuts.iter().enumerate() {
            self.bookmarks_at(p, at);
            for image in p.images().iter().filter(|i| i.offset == at) {
                self.image(image);
            }
            for note in p.notes().iter().filter(|n| n.offset == at) {
                let body = self.note_body(note, base);
                self.notes.push((note.kind == NoteKind::Endnote, body));
                let n = self.notes.len();
                let _ = write!(
                    self.out,
                    "<sup class=\"footnote-ref\"><a href=\"#fn-{n}\" id=\"fnref-{n}\">{n}</a></sup>"
                );
            }
            let Some(&next) = cuts.get(index + 1) else {
                break;
            };
            let format = p
                .runs()
                .iter()
                .find(|r| r.range.start <= at && at < r.range.end)
                .map_or_else(|| style_char.clone(), |r| style_char.apply(&r.format));
            for l in p
                .links()
                .iter()
                .filter(|l| l.range.start == at && l.range.end > at)
            {
                self.out.push_str("<a");
                self.attr("href", &l.url);
                if !l.title.is_empty() {
                    self.attr("title", &l.title);
                }
                self.out.push('>');
            }
            // A reading goes in `ruby` around its base; `rp` holds the brackets a browser
            // without ruby support shows.
            for _ in p.ruby().iter().filter(|r| r.range.start == at) {
                self.out.push_str("<ruby>");
            }
            self.text(&text[at..next], &from, &format);
            for r in p.ruby().iter().filter(|r| r.range.end == next) {
                let reading = escape_text(&r.text);
                let _ = write!(self.out, "<rp>(</rp><rt>{reading}</rt><rp>)</rp></ruby>");
            }
            for _ in p
                .links()
                .iter()
                .filter(|l| l.range.end == next && l.range.start < next)
            {
                self.out.push_str("</a>");
            }
        }
    }

    /// A note's body as HTML: plain text escaped, or formatted text and links written the way a
    /// paragraph's are.
    fn note_body(&mut self, note: &Note, base: StyleId) -> String {
        if !note.is_rich() {
            return escape_lines(&note.text);
        }
        let mut body = Paragraph::with_runs(BlockId(0), note.text.clone(), note.runs.clone());
        body.set_links(note.links.clone());
        let saved = std::mem::take(&mut self.out);
        self.inline(&body, base);
        std::mem::replace(&mut self.out, saved)
    }

    fn bookmarks_at(&mut self, p: &Paragraph, at: usize) {
        for bookmark in p.bookmarks().iter().filter(|b| b.offset == at) {
            self.out.push_str("<a");
            self.attr("id", &bookmark.name);
            self.out.push_str("></a>");
        }
    }

    fn text(&mut self, text: &str, from: &ResolvedChar, to: &ResolvedChar) {
        let (tags, css) = char_diff(from, to, self.full);
        if !css.is_empty() {
            self.out.push_str("<span");
            self.attr("style", &css.join("; "));
            self.out.push('>');
        }
        for tag in &tags {
            let _ = write!(self.out, "<{tag}>");
        }
        self.out.push_str(&escape_lines(text));
        for tag in tags.iter().rev() {
            let _ = write!(self.out, "</{tag}>");
        }
        if !css.is_empty() {
            self.out.push_str("</span>");
        }
    }

    fn image(&mut self, image: &InlineImage) {
        let media = &image.media;
        let _ = write!(
            self.out,
            "<img src=\"data:{};base64,{}\"",
            media.format().mime(),
            crate::base64::encode(media.bytes())
        );
        self.attr("alt", &image.alt);
        if self.full {
            let _ = write!(
                self.out,
                " style=\"width: {}; height: {}\"",
                pt(image.width_pt),
                pt(image.height_pt)
            );
        } else {
            let _ = write!(
                self.out,
                " width=\"{}\" height=\"{}\"",
                (image.width_pt / 0.75).round() as u32,
                (image.height_pt / 0.75).round() as u32
            );
        }
        self.out.push('>');
    }

    /// Consecutive items of one list, nested by level.
    fn list(&mut self, items: &[&Paragraph]) {
        // Open lists: (level, tag).
        let mut open: Vec<(u8, &'static str)> = Vec::new();
        for item in items {
            let Some(list) = item.props.list else {
                continue;
            };
            let tag = if list.style == ListStyle::Bullet {
                "ul"
            } else {
                "ol"
            };
            // Close deeper lists, and the previous item at this level.
            while let Some(&(level, open_tag)) = open.last() {
                if level > list.level || (level == list.level && open_tag != tag) {
                    let _ = write!(self.out, "</li>\n</{open_tag}>\n");
                    open.pop();
                } else {
                    break;
                }
            }
            match open.last() {
                Some(&(level, _)) if level == list.level => self.out.push_str("</li>\n"),
                _ => {
                    let numbering = match list.style {
                        ListStyle::Lettered => " type=\"A\"",
                        ListStyle::Harvard => " type=\"I\"",
                        _ => "",
                    };
                    let _ = writeln!(self.out, "<{tag}{numbering}>");
                    open.push((list.level, tag));
                }
            }
            self.open_paragraph(item, "li", StyleId::BODY, None);
            self.inline(item, StyleId::BODY);
        }
        while let Some((_, tag)) = open.pop() {
            let _ = write!(self.out, "</li>\n</{tag}>\n");
        }
    }

    fn table(&mut self, table: &Table) {
        let b = table.borders;
        let visible = b.is_visible();
        let line = format!("{} solid {}", pt(b.width_pt), hex(b.colour));
        if self.full {
            self.out
                .push_str("<table style=\"border-collapse: collapse");
            if visible && b.outer {
                let _ = write!(self.out, "; border: {line}");
            }
            self.out.push_str("\">\n<colgroup>");
            for width in &table.widths_pt {
                let _ = write!(self.out, "<col style=\"width: {}\">", pt(*width));
            }
            self.out.push_str("</colgroup>\n");
        } else if visible {
            self.out.push_str("<table border=\"1\">\n");
        } else {
            self.out.push_str("<table>\n");
        }
        let header_rows = usize::from(table.header_rows).min(table.rows.len());
        for (r, row) in table.rows.iter().enumerate() {
            if r == 0 && header_rows > 0 {
                self.out.push_str("<thead>\n");
            }
            if r == header_rows {
                self.out.push_str("<tbody>\n");
            }
            self.out.push_str("<tr>\n");
            for (c, cell) in row.cells.iter().enumerate() {
                if cell.merged_into_above {
                    continue;
                }
                self.out.push_str("<td");
                if cell.col_span > 1 {
                    let _ = write!(self.out, " colspan=\"{}\"", cell.col_span);
                }
                let rowspan = rowspan(table, r, c);
                if rowspan > 1 {
                    let _ = write!(self.out, " rowspan=\"{rowspan}\"");
                }
                if self.full {
                    let mut css = Vec::new();
                    if let Some(fill) = table.resolved_fill(r, cell) {
                        css.push(format!("background-color: {}", hex(fill)));
                    }
                    if visible && b.inner {
                        css.push(format!("border: {line}"));
                    }
                    if !css.is_empty() {
                        let _ = write!(self.out, " style=\"{}\"", css.join("; "));
                    }
                }
                self.out.push('>');
                for p in &cell.paragraphs {
                    if p.props.toc_target.is_none() {
                        self.paragraph(p, "p", StyleId::BODY, None);
                    }
                }
                self.out.push_str("</td>\n");
            }
            self.out.push_str("</tr>\n");
            if r + 1 == header_rows {
                self.out.push_str("</thead>\n");
            }
        }
        if header_rows < table.rows.len() {
            self.out.push_str("</tbody>\n");
        }
        self.out.push_str("</table>\n");
    }

    fn footnotes(&mut self) {
        if self.notes.is_empty() {
            return;
        }
        self.out
            .push_str("<section class=\"footnotes\">\n<hr>\n<ol>\n");
        let notes = std::mem::take(&mut self.notes);
        for (index, (endnote, body)) in notes.iter().enumerate() {
            let n = index + 1;
            let kind = if *endnote {
                " data-kind=\"endnote\""
            } else {
                ""
            };
            let _ = writeln!(
                self.out,
                "<li id=\"fn-{n}\"{kind}><p>{body} \
                 <a href=\"#fnref-{n}\" class=\"footnote-back\">\u{21a9}</a></p></li>"
            );
        }
        self.out.push_str("</ol>\n</section>\n");
    }
}

/// Text for an HTML text node, its line breaks as `<br>`.
fn escape_lines(text: &str) -> String {
    escape_text(text).replace('\n', "<br>")
}

/// How many rows the cell at (`row`, `cell`) covers: itself and the merged cells below it in
/// the same grid column.
fn rowspan(table: &Table, row: usize, cell: usize) -> usize {
    let Some(col) = table.column_of(row, cell) else {
        return 1;
    };
    let merged = |below: &usize| {
        table
            .cell_at_column(*below, col)
            .is_some_and(|(_, c)| c.merged_into_above)
    };
    1 + (row + 1..table.rows.len()).take_while(merged).count()
}

/// Text whose spaces a browser would collapse.
fn needs_pre_wrap(text: &str) -> bool {
    text.starts_with(' ')
        || text.ends_with(' ')
        || ["  ", "\t", " \n", "\n "].iter().any(|s| text.contains(s))
}

/// Text for a single-quoted CSS string inside a double-quoted attribute.
fn css_string(text: &str) -> String {
    text.replace(['\'', '"', '\\', ';', '<', '>'], "")
}

/// The CSS that turns paragraph formatting `from` into `to`.
fn para_css(from: &ResolvedPara, to: &ResolvedPara) -> Vec<String> {
    let mut css = Vec::new();
    if from.align != to.align {
        let value = to.align.html_value().unwrap_or("left");
        css.push(format!("text-align: {value}"));
    }
    let lengths = [
        ("margin-top", from.space_before_pt, to.space_before_pt),
        ("margin-bottom", from.space_after_pt, to.space_after_pt),
        ("margin-left", from.indent_left_pt, to.indent_left_pt),
        ("margin-right", from.indent_right_pt, to.indent_right_pt),
        ("text-indent", from.indent_first_pt, to.indent_first_pt),
    ];
    for (key, a, b) in lengths {
        if !same(a, b) {
            css.push(format!("{key}: {}", pt(b)));
        }
    }
    if from.line_spacing != to.line_spacing {
        match to.line_spacing {
            LineSpacing::Multiple(m) => css.push(format!("line-height: {m}")),
            LineSpacing::Exactly(v) => css.push(format!("line-height: {}", pt(v))),
            LineSpacing::AtLeast(v) => {
                css.push(format!("line-height: {}", pt(v)));
                css.push(format!("--libertum-line: at-least {}", pt(v)));
            }
            LineSpacing::Leading(v) => {
                css.push(format!("line-height: calc(1.15em + {})", pt(v)));
                css.push(format!("--libertum-line: leading {}", pt(v)));
            }
        }
    }
    let flags = [
        (
            from.keep_with_next,
            to.keep_with_next,
            ["break-after: auto", "break-after: avoid"],
        ),
        (
            from.keep_together,
            to.keep_together,
            ["break-inside: auto", "break-inside: avoid"],
        ),
        (
            from.widow_control,
            to.widow_control,
            ["widows: 1; orphans: 1", "widows: 2; orphans: 2"],
        ),
        (
            from.hyphenate,
            to.hyphenate,
            ["hyphens: manual", "hyphens: auto"],
        ),
    ];
    for (a, b, off_on) in flags {
        if a != b {
            css.push(off_on[usize::from(b)].to_owned());
        }
    }
    if from.borders != to.borders {
        css.push("border: none".to_owned());
        if let Some(b) = to.borders {
            border_sides(&b, &mut css);
        }
    }
    css
}

fn border_sides(b: &Borders, css: &mut Vec<String>) {
    let line = format!("{} solid {}", pt(b.width_pt), hex(b.colour));
    for (on, side) in [
        (b.sides.top, "top"),
        (b.sides.right, "right"),
        (b.sides.bottom, "bottom"),
        (b.sides.left, "left"),
    ] {
        if on {
            css.push(format!("border-{side}: {line}"));
        }
    }
    css.push(format!("padding: {}", pt(b.space_pt)));
}

/// The tags and CSS that turn character formatting `from` into `to`. The span with the CSS
/// goes outside the tags, so a tag that turns something on wins over a `none` in the CSS.
fn char_diff(
    from: &ResolvedChar,
    to: &ResolvedChar,
    full: bool,
) -> (Vec<&'static str>, Vec<String>) {
    let mut tags = Vec::new();
    let mut css = Vec::new();
    let bold = |w: u16| w >= 600;
    if to.weight != from.weight {
        if bold(to.weight) && !bold(from.weight) && (to.weight == BOLD || !full) {
            tags.push("strong");
        } else if full {
            css.push(format!("font-weight: {}", to.weight));
        }
    }
    if to.italic && !from.italic {
        tags.push("em");
    } else if !to.italic && from.italic && full {
        css.push("font-style: normal".to_owned());
    }
    // CSS takes both lines off at once, so one that stays has to be put back.
    let cleared = (from.underline && !to.underline) || (from.strikethrough && !to.strikethrough);
    if cleared && full {
        css.push("text-decoration: none".to_owned());
    }
    if to.underline && (cleared || !from.underline) {
        tags.push("u");
    }
    if to.strikethrough && (cleared || !from.strikethrough) {
        tags.push("s");
    }
    if to.vertical != from.vertical {
        match to.vertical {
            VerticalAlign::Superscript => tags.push("sup"),
            VerticalAlign::Subscript => tags.push("sub"),
            VerticalAlign::Baseline if full => css.push("vertical-align: baseline".to_owned()),
            VerticalAlign::Baseline => {}
        }
    }
    if !full {
        return (tags, css);
    }
    if to.family != from.family {
        css.push(format!("font-family: '{}'", css_string(&to.family)));
    }
    if !same(to.size_pt, from.size_pt) {
        css.push(format!("font-size: {}", pt(to.size_pt)));
    }
    if to.colour[..3] != from.colour[..3] {
        css.push(format!("color: {}", hex(to.colour)));
    }
    if to.highlight != from.highlight {
        let colour = to.highlight.map_or("transparent".to_owned(), hex);
        css.push(format!("background-color: {colour}"));
    }
    if !same(to.letter_spacing_pt, from.letter_spacing_pt) {
        css.push(format!("letter-spacing: {}", pt(to.letter_spacing_pt)));
    }
    if to.ligatures != from.ligatures {
        let value = match to.ligatures {
            Ligatures::None => "none",
            Ligatures::Standard => "normal",
            Ligatures::All => "common-ligatures discretionary-ligatures",
        };
        css.push(format!("font-variant-ligatures: {value}"));
    }
    (tags, css)
}
