//! HTML to the document model.
//!
//! The tree from [`Dom`] is walked once. Block elements (`p`, `div`, headings, list items,
//! block quotes) close the paragraph being filled and open a new one. Inline elements change
//! the character formatting of the text inside them. Whitespace is collapsed as a browser
//! does, except inside `pre`. Images come from `data:` URIs or local files. A remote image is
//! never downloaded.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use libertum_formats_common::media::media_from_bytes;
use libertum_model::{
    Align, BOLD, Block, BlockId, Bookmark, CharFormat, Document, InlineImage, Link, ListItem,
    ListStyle, MAX_LIST_LEVEL, Margins, Note, NoteKind, Orientation, PageSetup, PaperSize,
    ParaProps, Paragraph, Ruby, Run, StyleId, StyleSheet, Table, TableBorders, TableCell, TableRow,
    VerticalAlign,
};

use crate::css;
use crate::dom::{Dom, NodeId, NodeKind};
use crate::style::{self, Baseline};
use crate::util::{percent_decode, percent_decode_bytes};

/// Fetches an image's bytes by the `src` it was written with (relative to the file being
/// read), refusing one over [`MAX_IMAGE_BYTES`]. Never used for remote URLs.
pub type Resolve<'a> = &'a dyn Fn(&str) -> Result<Vec<u8>, String>;

/// Largest image read, bytes.
pub const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;

/// What reading produced.
pub struct ReadResult {
    pub document: Document,
    pub warnings: Vec<String>,
    pub ao3: bool,
}

/// Reads a parsed tree. `ao3_rules` applies the AO3 download rules when the tree looks like
/// one.
pub fn read(dom: &Dom, resolve: Option<Resolve<'_>>, ao3_rules: bool) -> ReadResult {
    let defaults = document_defaults(dom);
    let baseline = Baseline::new(&defaults.family, defaults.size_pt, defaults.colour);
    let mut reader = Reader::new(dom, resolve, baseline);
    reader.collect_footnotes();

    let ao3 = ao3_rules && crate::ao3::is_download(dom);
    if ao3 {
        crate::ao3::read(&mut reader);
    } else {
        reader.walk_children(dom.body(), &Ctx::default());
        reader.flush();
    }
    reader.finish(defaults, ao3)
}

/// What a `<style>` block or the `body` element says about the whole document.
pub struct Defaults {
    pub family: String,
    pub size_pt: f32,
    pub colour: [u8; 4],
    pub page_colour: Option<[u8; 4]>,
    pub page: Option<PageSetup>,
    /// The `lang` (or `xml:lang`) of the `html` element, else of `body`, as a normalised tag.
    pub language: Option<String>,
    pub language2: Option<String>,
}

fn document_defaults(dom: &Dom) -> Defaults {
    let mut decls: Vec<(String, String)> = Vec::new();
    let mut page_decls: Vec<(String, String)> = Vec::new();
    for sheet in dom.named(Dom::ROOT, "style") {
        let text = dom.text(sheet);
        decls.extend(css::rules_for(&text, "html"));
        decls.extend(css::rules_for(&text, "body"));
        page_decls.extend(css::rules_for(&text, "@page"));
    }
    let html = dom.named(Dom::ROOT, "html").next();
    let roots: Vec<NodeId> = html.into_iter().chain([dom.body()]).collect();
    for &root in &roots {
        decls.extend(dom.css(root));
        if let Some(bg) = dom.attr(root, "bgcolor") {
            decls.push(("background-color".into(), bg.to_owned()));
        }
    }
    let base = StyleSheet::default();
    let mut out = Defaults {
        family: base.defaults.family.to_string(),
        size_pt: base.defaults.size_pt,
        colour: base.defaults.colour,
        page_colour: None,
        page: None,
        language2: dom
            .named(Dom::ROOT, "meta")
            .find(|&meta| dom.attr(meta, "name") == Some("libertum-language-2"))
            .and_then(|meta| dom.attr(meta, "content"))
            .and_then(libertum_model::language_tag),
        language: roots.iter().find_map(|&root| {
            dom.attr(root, "lang")
                .or_else(|| dom.attr(root, "xml:lang"))
                .and_then(libertum_model::language_tag)
        }),
    };
    for (key, value) in &decls {
        match key.as_str() {
            "background" | "background-color" => {
                // White paper is the default: no colour to store.
                out.page_colour = css::background_colour(value)
                    .filter(|c| c[3] > 0)
                    .map(|[r, g, b, _]| [r, g, b, 255])
                    .filter(|c| *c != [255, 255, 255, 255]);
            }
            "font-family" => out.family = css::font_family(value).unwrap_or(out.family),
            "font-size" => out.size_pt = css::font_size(value, 12.0).unwrap_or(out.size_pt),
            "color" => out.colour = css::colour(value).unwrap_or(out.colour),
            _ => {}
        }
    }
    for (key, value) in &page_decls {
        match key.as_str() {
            "size" => {
                if let Some((w, h)) = css::page_size(value)
                    && let Some(paper) = paper_sized(w.min(h), w.max(h))
                {
                    let page = out.page.get_or_insert_default();
                    page.paper = paper;
                    page.orientation = if w > h {
                        Orientation::Landscape
                    } else {
                        Orientation::Portrait
                    };
                }
            }
            "margin" => {
                if let Some([top, right, bottom, left]) = css::box_lengths(value, 12.0) {
                    out.page.get_or_insert_default().margins = Margins {
                        top,
                        right,
                        bottom,
                        left,
                    };
                }
            }
            _ => {}
        }
    }
    out
}

/// The paper size that measures `short` by `long` points, give or take a rounding.
fn paper_sized(short: f32, long: f32) -> Option<PaperSize> {
    PaperSize::ALL.into_iter().find(|paper| {
        let (width, height) = paper.points();
        (width - short).abs() < 3.0 && (height - long).abs() < 3.0
    })
}

/// The formatting context while walking: what an enclosing element imposes.
#[derive(Clone, Default)]
pub struct Ctx {
    /// Character formatting from enclosing inline (and block) elements.
    pub char: CharFormat,
    /// Paragraph style for new paragraphs (`None` is Body).
    pub style: Option<StyleId>,
    pub outline_level: Option<u8>,
    /// Inherited alignment (`text-align` inherits in CSS).
    pub align: Option<Align>,
    pub quote_depth: u8,
    /// Open lists, innermost last: their style and the top-level list's group.
    pub lists: Vec<ListStyle>,
    pub list_group: u64,
    pub in_list_item: bool,
    pub pre: bool,
}

impl Ctx {
    /// The properties of a paragraph opened here.
    fn para_props(&self) -> ParaProps {
        let mut props = ParaProps::default();
        if let Some(style) = self.style {
            props.style = style;
        }
        props.outline_level = self.outline_level;
        if self.quote_depth > 0 && self.style.is_none() {
            props.style = StyleId::QUOTE;
            if self.quote_depth > 1 {
                props.format.indent_left_pt = Some(36.0 + f32::from(self.quote_depth - 1) * 18.0);
            }
        }
        if self.in_list_item
            && let Some(&style) = self.lists.last()
        {
            let level = (self.lists.len() - 1).min(usize::from(MAX_LIST_LEVEL)) as u8;
            props.list = Some(ListItem {
                style,
                level,
                group: self.list_group,
            });
        }
        props.format.align = self.align;
        props
    }
}

/// A paragraph being filled.
#[derive(Default)]
struct Pending {
    text: String,
    runs: Vec<Run>,
    images: Vec<InlineImage>,
    bookmarks: Vec<Bookmark>,
    /// Ruby: the base's byte range and its reading.
    ruby: Vec<Ruby>,
    /// Hyperlinks (`a href`): the linked text's byte range and the address.
    links: Vec<Link>,
    /// Footnote references: offset and the id of the note's text.
    note_refs: Vec<(usize, String)>,
    props: ParaProps,
    /// Collapsed whitespace waiting for the next text, so trailing space is dropped.
    space: Option<CharFormat>,
    /// Made by an element that always produces a paragraph (`p`, a heading, `li`), so it is
    /// kept even when empty.
    explicit: bool,
}

pub struct Reader<'a> {
    pub dom: &'a Dom,
    resolve: Option<Resolve<'a>>,
    pub baseline: Baseline,
    blocks: Vec<Block>,
    next_id: u64,
    next_group: u64,
    warnings: Vec<String>,
    pending: Option<Pending>,
    /// Footnotes by element id, gathered before the walk. Each still needs its offset.
    notes: HashMap<String, Note>,
    /// Elements not to walk (footnote lists, collected separately).
    skip: Vec<NodeId>,
}

impl<'a> Reader<'a> {
    fn new(dom: &'a Dom, resolve: Option<Resolve<'a>>, baseline: Baseline) -> Self {
        Self {
            dom,
            resolve,
            baseline,
            blocks: Vec::new(),
            next_id: 1,
            next_group: 1,
            warnings: Vec::new(),
            pending: None,
            notes: HashMap::new(),
            skip: Vec::new(),
        }
    }

    fn alloc(&mut self) -> BlockId {
        let id = BlockId(self.next_id);
        self.next_id += 1;
        id
    }

    pub fn warn(&mut self, message: impl Into<String>) {
        if self.warnings.len() < 100 {
            self.warnings.push(message.into());
        }
    }

    /// Footnote lists (`section.footnotes`, `div.footnotes`, `aside.footnotes`, as written
    /// by Libertum and by Pandoc): each `li` with an id is a note's text.
    fn collect_footnotes(&mut self) {
        let dom = self.dom;
        let mut stack = vec![Dom::ROOT];
        while let Some(at) = stack.pop() {
            if dom.is_element(at) && dom.has_class(at, "footnotes") {
                self.skip.push(at);
                for li in dom.named(at, "li") {
                    if let Some(id) = dom.attr(li, "id") {
                        let note = self.note(li);
                        self.notes.insert(id.to_owned(), note);
                    }
                }
                continue;
            }
            stack.extend(dom.children(at).iter().rev());
        }
    }

    /// A footnote whose body is read like any other content: the paragraphs inside the list
    /// item, minus the back-link, joined by line breaks, with their formatting and links.
    fn note(&mut self, li: NodeId) -> Note {
        let dom = self.dom;
        let backlinks = dom.named(li, "a").filter(|&a| {
            dom.has_class(a, "footnote-back")
                || dom.has_class(a, "footnote-backref")
                || dom.attr(a, "role") == Some("doc-backlink")
        });
        let skipped = self.skip.len();
        self.skip.extend(backlinks);
        let blocks = std::mem::take(&mut self.blocks);
        let pending = self.pending.take();
        let next_id = self.next_id;
        self.walk_children(li, &Ctx::default());
        self.flush();
        let read = std::mem::replace(&mut self.blocks, blocks);
        self.pending = pending;
        self.next_id = next_id;
        self.skip.truncate(skipped);

        let kind = if dom.attr(li, "data-kind") == Some("endnote") {
            NoteKind::Endnote
        } else {
            NoteKind::Footnote
        };
        let mut note = Note::plain(kind, 0, String::new());
        for block in &read {
            let Block::Paragraph(paragraph) = block else {
                continue;
            };
            let body = paragraph.text().trim_end();
            if body.trim().is_empty() {
                continue;
            }
            if !note.text.is_empty() {
                note.text.push('\n');
            }
            let shift = note.text.len();
            note.text.push_str(body);
            // Where a range of the paragraph lies in the note, unless the trimming removed it.
            let moved = |range: &Range<usize>| {
                let end = range.end.min(body.len());
                (range.start < end).then(|| range.start + shift..end + shift)
            };
            note.runs.extend(paragraph.runs().iter().filter_map(|run| {
                Some(Run {
                    range: moved(&run.range)?,
                    format: run.format.clone(),
                })
            }));
            note.links
                .extend(paragraph.links().iter().filter_map(|link| {
                    Some(Link {
                        range: moved(&link.range)?,
                        ..link.clone()
                    })
                }));
        }
        note
    }

    pub fn walk_children(&mut self, id: NodeId, ctx: &Ctx) {
        for &child in self.dom.children(id) {
            self.walk(child, ctx);
        }
    }

    pub fn walk(&mut self, id: NodeId, ctx: &Ctx) {
        if self.skip.contains(&id) {
            return;
        }
        let dom = self.dom;
        match &dom.nodes[id].kind {
            NodeKind::Text(text) => self.text(text, ctx),
            NodeKind::Element { .. } => self.element(id, ctx),
            NodeKind::Document | NodeKind::Other => {}
        }
    }

    fn element(&mut self, id: NodeId, ctx: &Ctx) {
        let dom = self.dom;
        let name = dom.name(id);
        if dom.has_class(id, "landmark") {
            // AO3's "Chapter Text" and similar screen-reader headings are page furniture.
            return;
        }
        match name {
            "head" | "script" | "style" | "title" | "template" | "noscript" | "meta" | "link"
            | "iframe" | "object" | "embed" | "svg" | "math" | "select" | "button" | "input"
            | "textarea" | "canvas" | "audio" | "video" | "source" | "track" | "map" => {}
            "br" => self.line_break(ctx),
            "img" => self.image(id, ctx),
            "hr" => {
                self.flush();
                let props = ParaProps {
                    style: self.baseline.rule,
                    ..ParaProps::default()
                };
                let paragraph = Paragraph::new(self.alloc(), "").with_props(props);
                self.blocks.push(Block::Paragraph(paragraph));
            }
            "table" => {
                self.flush();
                let table = self.table(id, ctx);
                self.blocks.push(Block::Table(table));
            }
            "ul" | "ol" | "menu" | "dir" => {
                let mut inner = ctx.clone();
                inner.char = self.block_char_from(id, &ctx.char);
                self.open_list(&mut inner, list_style(dom, id, name));
                inner.in_list_item = false;
                self.block(id, &inner);
            }
            "li" => {
                let mut inner = self.block_ctx(id, ctx);
                if inner.lists.is_empty() {
                    // A stray item outside any list: a bulleted list of its own.
                    self.open_list(&mut inner, ListStyle::Bullet);
                }
                inner.in_list_item = true;
                self.paragraph(id, &inner);
            }
            "blockquote" => {
                let mut inner = self.block_ctx(id, ctx);
                inner.quote_depth = inner.quote_depth.saturating_add(1);
                self.block(id, &inner);
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let level = name.as_bytes()[1] - b'0';
                let mut inner = self.block_ctx(id, ctx);
                inner.style = Some(style::heading_style(level));
                inner.outline_level = Some(level);
                self.paragraph(id, &inner);
            }
            "pre" | "listing" | "xmp" | "plaintext" => {
                let mut inner = self.block_ctx(id, ctx);
                inner.pre = true;
                if inner.char.family.is_none() {
                    inner.char.family = Some(Arc::from(style::MONOSPACE));
                }
                self.paragraph(id, &inner);
            }
            "p" | "dt" | "dd" | "figcaption" | "caption" | "address" | "summary" => {
                let inner = self.block_ctx(id, ctx);
                self.paragraph(id, &inner);
            }
            "div" | "section" | "article" | "header" | "footer" | "main" | "nav" | "aside"
            | "figure" | "center" | "dl" | "details" | "fieldset" | "form" | "hgroup" | "body"
            | "html" | "legend" | "tbody" | "thead" | "tfoot" | "tr" | "td" | "th" => {
                let mut inner = self.block_ctx(id, ctx);
                if name == "center" {
                    inner.align = Some(Align::Centre);
                }
                self.block(id, &inner);
            }
            _ => self.inline(id, name, ctx),
        }
    }

    /// Reads a block element's content apart from the paragraphs around it.
    fn block(&mut self, id: NodeId, ctx: &Ctx) {
        self.flush();
        self.walk_children(id, ctx);
        self.flush();
    }

    /// Enters a list of `style`. One that is not inside another starts a new group.
    fn open_list(&mut self, ctx: &mut Ctx, style: ListStyle) {
        if ctx.lists.is_empty() {
            ctx.list_group = self.next_group;
            self.next_group += 1;
        }
        ctx.lists.push(style);
    }

    fn inline(&mut self, id: NodeId, name: &str, ctx: &Ctx) {
        let dom = self.dom;
        // A footnote reference: remember where it sits; its number is not text.
        if dom.has_class(id, "footnote-ref") || dom.has_class(id, "footnote-reference") {
            let target = dom
                .named(id, "a")
                .find_map(|a| dom.attr(a, "href"))
                .and_then(|href| href.strip_prefix('#'))
                .filter(|&target| self.notes.contains_key(target));
            if let Some(target) = target {
                let p = self.ensure_settled(ctx);
                p.note_refs.push((p.text.len(), target.to_owned()));
                return;
            }
        }
        if name == "a"
            && dom.children(id).is_empty()
            && let Some(anchor) = dom.attr(id, "id").or_else(|| dom.attr(id, "name"))
        {
            // An empty named anchor is a bookmark.
            let p = self.ensure_settled(ctx);
            p.bookmarks.push(Bookmark {
                name: anchor.to_owned(),
                offset: p.text.len(),
            });
            return;
        }
        if name == "ruby" {
            // The base is the element's own text, the reading is in `rt` (`rp` is the
            // fallback parentheses for browsers without ruby).
            let mut inner = ctx.clone();
            inner.char = self.char_from(id, &inner.char);
            let start = self.ensure_settled(ctx).text.len();
            let mut reading = String::new();
            for &child in dom.children(id) {
                match dom.name(child) {
                    "rt" => reading.push_str(&dom.text(child)),
                    "rp" | "rtc" => {}
                    _ => self.walk(child, &inner),
                }
            }
            let reading = reading.trim();
            if let Some(p) = &mut self.pending
                && p.text.len() > start
                && !reading.is_empty()
            {
                p.ruby.push(Ruby::new(start..p.text.len(), reading));
            }
            return;
        }
        if name == "a"
            && let Some(href) = dom
                .attr(id, "href")
                .map(str::trim)
                .filter(|h| !h.is_empty())
        {
            let title = dom.attr(id, "title").unwrap_or_default();
            let mut inner = ctx.clone();
            inner.char = self.char_from(id, &inner.char);
            let start = self.ensure(ctx).text.len();
            self.walk_children(id, &inner);
            if let Some(p) = &mut self.pending
                && p.text.len() > start
                && p.text.is_char_boundary(start)
            {
                // Whitespace collapsed in front of the first word is not part of the link.
                let lead = p.text[start..].len() - p.text[start..].trim_start().len();
                let (start, end) = (start + lead, p.text.trim_end().len());
                if start < end {
                    p.links.push(Link::new(start..end, href).with_title(title));
                }
            }
            return;
        }
        let mut inner = ctx.clone();
        let format = &mut inner.char;
        match name {
            "b" | "strong" => format.weight = Some(BOLD),
            "i" | "em" | "cite" | "dfn" | "var" | "address" => format.italic = Some(true),
            "u" | "ins" => format.underline = Some(true),
            "s" | "strike" | "del" => format.strikethrough = Some(true),
            "sup" => format.vertical = Some(VerticalAlign::Superscript),
            "sub" => format.vertical = Some(VerticalAlign::Subscript),
            "code" | "kbd" | "samp" | "tt" => {
                format.family = Some(Arc::from(style::MONOSPACE));
            }
            "mark" => format.highlight = Some(Some([255, 255, 0, 255])),
            "font" => {
                if let Some(face) = dom.attr(id, "face").and_then(css::font_family) {
                    format.family = Some(Arc::from(face));
                }
                if let Some(c) = dom.attr(id, "color").and_then(css::colour) {
                    format.colour = Some(c);
                }
            }
            _ => {}
        }
        inner.char = self.char_from(id, &inner.char);
        if name == "q" {
            self.text("\u{201C}", &inner);
            self.walk_children(id, &inner);
            self.text("\u{201D}", &inner);
            return;
        }
        self.walk_children(id, &inner);
    }

    /// The context for a block element's content: its own CSS, `align` and the Libertum
    /// style name it may carry.
    fn block_ctx(&self, id: NodeId, ctx: &Ctx) -> Ctx {
        let dom = self.dom;
        let mut inner = ctx.clone();
        inner.char = self.block_char_from(id, &ctx.char);
        if let Some(align) = dom.attr(id, "align").and_then(align_value) {
            inner.align = Some(align);
        }
        for (key, value) in dom.css(id) {
            match key.as_str() {
                "text-align" => inner.align = align_value(&value).or(inner.align),
                "white-space" => {
                    let v = value.trim().to_ascii_lowercase();
                    inner.pre = v.starts_with("pre") || v == "break-spaces";
                }
                _ => {}
            }
        }
        if let Some(name) = dom.attr(id, "data-libertum-style")
            && let Some(style) = self.baseline.style_named(name)
        {
            inner.style = Some(style);
            inner.outline_level = None;
        }
        inner
    }

    /// Character formatting from an element's `style`, over `base`.
    fn char_from(&self, id: NodeId, base: &CharFormat) -> CharFormat {
        self.char_css(id, base, false)
    }

    /// Like [`char_from`](Self::char_from) for a block element, whose background paints its
    /// box (a table cell's shading), not a highlight behind the text.
    fn block_char_from(&self, id: NodeId, base: &CharFormat) -> CharFormat {
        self.char_css(id, base, true)
    }

    fn char_css(&self, id: NodeId, base: &CharFormat, block: bool) -> CharFormat {
        let mut format = base.clone();
        let size_now = format
            .size_pt
            .unwrap_or(self.baseline.sheet.defaults.size_pt);
        for (key, value) in self.dom.css(id) {
            if block && key.starts_with("background") {
                continue;
            }
            style::apply_char_css(&mut format, &key, &value, size_now);
        }
        format
    }

    /// Reads block element `id` as a paragraph (its paragraph CSS applies).
    fn paragraph(&mut self, id: NodeId, ctx: &Ctx) {
        self.flush();
        let mut props = ctx.para_props();
        let size = ctx
            .char
            .size_pt
            .unwrap_or(self.baseline.sheet.defaults.size_pt);
        for (key, value) in self.dom.css(id) {
            style::apply_para_css(&mut props, &key, &value, size);
        }
        self.pending = Some(Pending {
            props,
            explicit: true,
            ..Pending::default()
        });
        self.walk_children(id, ctx);
        self.flush();
    }

    /// The open paragraph for inline content. Opens one when there is none.
    fn ensure(&mut self, ctx: &Ctx) -> &mut Pending {
        self.pending.get_or_insert_with(|| Pending {
            props: ctx.para_props(),
            ..Pending::default()
        })
    }

    /// Like [`ensure`](Self::ensure), with the collapsed space that was waiting written.
    fn ensure_settled(&mut self, ctx: &Ctx) -> &mut Pending {
        let p = self.ensure(ctx);
        if let Some(format) = p.space.take() {
            push_run(p, " ", &format);
        }
        p
    }

    pub fn text(&mut self, text: &str, ctx: &Ctx) {
        if ctx.pre {
            if text.is_empty() {
                return;
            }
            let p = self.ensure_settled(ctx);
            // A newline straight after <pre> is not content.
            let text = if p.text.is_empty() {
                text.strip_prefix('\n').unwrap_or(text)
            } else {
                text
            };
            let text = text.replace("\r\n", "\n").replace('\r', "\n");
            push_run(p, &text, &ctx.char);
            return;
        }
        if text.chars().all(is_html_space) {
            // Whitespace only: at most one space, and only inside a paragraph.
            if let Some(p) = &mut self.pending
                && takes_space(p)
            {
                p.space.get_or_insert_with(|| ctx.char.clone());
            }
            return;
        }
        let p = self.ensure(ctx);
        let mut spaced = text.starts_with(is_html_space);
        for word in text.split(is_html_space).filter(|word| !word.is_empty()) {
            if spaced {
                p.space.get_or_insert_with(|| ctx.char.clone());
            }
            spaced = true;
            if let Some(format) = p.space.take()
                && takes_space(p)
            {
                push_run(p, " ", &format);
            }
            push_run(p, word, &ctx.char);
        }
        if text.ends_with(is_html_space) {
            p.space = Some(ctx.char.clone());
        }
    }

    fn line_break(&mut self, ctx: &Ctx) {
        let p = self.ensure(ctx);
        p.space = None;
        push_run(p, "\n", &ctx.char);
    }

    fn image(&mut self, id: NodeId, ctx: &Ctx) {
        let dom = self.dom;
        let alt = dom.attr(id, "alt").unwrap_or("");
        let src = dom.attr(id, "src").unwrap_or("").trim();
        let bytes = if let Some(data) = src.strip_prefix("data:") {
            decode_data_uri(data)
        } else if is_remote(src) {
            Err("remote images are not downloaded".to_owned())
        } else if src.is_empty() {
            Err("it has no source".to_owned())
        } else if let Some(resolve) = self.resolve {
            // An EPUB's files are joined into one tree; each remembers its folder.
            let folder = std::iter::successors(Some(id), |&at| dom.nodes[at].parent)
                .find_map(|at| dom.attr(at, "data-libertum-base"));
            match folder {
                Some(folder) => resolve(&crate::epub::join(folder, &percent_decode(src))),
                None => resolve(src),
            }
        } else {
            Err("there is no folder to look in".to_owned())
        };
        let media = bytes.and_then(|bytes| media_from_bytes(bytes).map_err(|e| e.to_string()));
        let media = match media {
            Ok(media) => media,
            Err(why) => {
                let shown = if src.starts_with("data:") {
                    "an embedded image".to_owned()
                } else {
                    format!("the image \"{src}\"")
                };
                self.warn(format!("{shown} was not loaded: {why}"));
                if !alt.is_empty() {
                    self.text(alt, ctx);
                }
                return;
            }
        };
        let width_limit = self.baseline.content_width_pt;
        let p = self.ensure_settled(ctx);
        let mut image = InlineImage::fitted(p.text.len(), media, width_limit);
        let (natural_w, natural_h) = image.media.natural_size_pt();
        let declared = dom.css(id);
        // The last declaration wins, then the attribute (in pixels).
        let side = |key: &str| {
            let css_length = declared.iter().rfind(|(k, _)| k == key);
            css_length
                .and_then(|(_, value)| css::length(value, 12.0))
                .or_else(|| {
                    let pixels = dom.attr(id, key)?.trim().trim_end_matches("px");
                    let pixels = pixels.parse::<f32>().ok()?;
                    (pixels.is_finite() && pixels > 0.0).then_some(pixels * 0.75)
                })
        };
        match (side("width"), side("height")) {
            (Some(w), Some(h)) => {
                image.width_pt = w;
                image.height_pt = h;
            }
            (Some(w), None) if natural_w > 0.0 => {
                image.width_pt = w;
                image.height_pt = w * natural_h / natural_w;
            }
            (None, Some(h)) if natural_h > 0.0 => {
                image.height_pt = h;
                image.width_pt = h * natural_w / natural_h;
            }
            _ => {}
        }
        image.clamp_size();
        image.alt = alt.to_owned();
        if !src.starts_with("data:") {
            image.name = src.to_owned();
        }
        p.images.push(image);
    }

    /// Closes the open paragraph and adds it to the blocks.
    pub fn flush(&mut self) {
        let Some(mut p) = self.pending.take() else {
            return;
        };
        // A final line break is not shown by a browser (`<p>text<br></p>`).
        if p.text.ends_with('\n') {
            p.text.pop();
            for run in &mut p.runs {
                run.range.end = run.range.end.min(p.text.len());
            }
            p.runs.retain(|r| !r.range.is_empty());
        }
        if !p.explicit
            && p.text.trim().is_empty()
            && p.images.is_empty()
            && p.bookmarks.is_empty()
            && p.note_refs.is_empty()
        {
            return;
        }
        let id = self.alloc();
        let mut paragraph = Paragraph::with_runs(id, p.text, p.runs).with_props(p.props);
        if !p.images.is_empty() {
            paragraph.set_images(p.images);
        }
        if !p.bookmarks.is_empty() {
            paragraph.set_bookmarks(p.bookmarks);
        }
        if !p.ruby.is_empty() {
            paragraph.set_ruby(p.ruby);
        }
        if !p.links.is_empty() {
            paragraph.set_links(p.links);
        }
        if !p.note_refs.is_empty() {
            let notes = p
                .note_refs
                .into_iter()
                .filter_map(|(offset, target)| {
                    let note = self.notes.get(&target)?.clone();
                    Some(Note { offset, ..note })
                })
                .collect();
            paragraph.set_notes(notes);
        }
        self.blocks.push(Block::Paragraph(paragraph));
    }

    /// Adds a paragraph as it is (used by the AO3 rules for their labels).
    pub fn push_paragraph(&mut self, text: &str, props: ParaProps, format: CharFormat) {
        self.flush();
        let id = self.alloc();
        let runs = vec![Run {
            range: 0..text.len(),
            format,
        }];
        self.blocks.push(Block::Paragraph(
            Paragraph::with_runs(id, text, runs).with_props(props),
        ));
    }

    fn table(&mut self, id: NodeId, ctx: &Ctx) -> Table {
        let dom = self.dom;
        // Rows in order, from the table itself and its row groups (not nested tables).
        let mut rows: Vec<(NodeId, bool)> = Vec::new();
        for &child in dom.children(id) {
            match dom.name(child) {
                "tr" => rows.push((child, false)),
                "thead" | "tbody" | "tfoot" => {
                    let head = dom.name(child) == "thead";
                    for &row in dom.children(child) {
                        if dom.name(row) == "tr" {
                            rows.push((row, head));
                        }
                    }
                }
                _ => {}
            }
        }
        let table_border = dom
            .css(id)
            .iter()
            .find(|(k, _)| k == "border")
            .and_then(|(_, v)| css::border(v));
        let border_attr = dom.number::<f32>(id, "border").filter(|v| *v > 0.0);
        let mut inner_border: Option<(f32, [u8; 4])> = None;

        let mut out_rows: Vec<TableRow> = Vec::new();
        let mut header_rows = 0u8;
        let mut counting_header = true;
        // Columns still covered from a row above: (columns spanned, rows still to cover).
        let mut carry: Vec<Option<(u8, u32)>> = Vec::new();
        let saved_blocks = std::mem::take(&mut self.blocks);
        let saved_pending = self.pending.take();
        for (row, in_head) in rows {
            let mut cells: Vec<TableCell> = Vec::new();
            let mut col = 0usize;
            let mut all_th = true;
            let mut html_cells = dom
                .children(row)
                .iter()
                .copied()
                .filter(|&c| matches!(dom.name(c), "td" | "th"));
            loop {
                if let Some(Some((span, left))) = carry.get_mut(col).map(|c| c.as_mut()) {
                    let span = *span;
                    *left -= 1;
                    if *left == 0 {
                        carry[col] = None;
                    }
                    cells.push(TableCell {
                        col_span: span,
                        merged_into_above: true,
                        ..self.empty_cell()
                    });
                    col += usize::from(span);
                    continue;
                }
                let Some(cell_node) = html_cells.next() else {
                    // Columns covered from above after the last cell of this row.
                    if carry.iter().skip(col).any(Option::is_some) {
                        col += 1;
                        continue;
                    }
                    break;
                };
                let heading = dom.name(cell_node) == "th";
                all_th &= heading;
                let span = dom.number(cell_node, "colspan").unwrap_or(1u8).clamp(1, 63);
                let rowspan = dom.number(cell_node, "rowspan").unwrap_or(1u32);
                let rowspan = rowspan.clamp(1, 1000);
                let mut fill = None;
                for (key, value) in dom.css(cell_node) {
                    match key.as_str() {
                        "background" | "background-color" => fill = css::background_colour(&value),
                        "border" if inner_border.is_none() => inner_border = css::border(&value),
                        _ => {}
                    }
                }
                if fill.is_none() {
                    fill = dom.attr(cell_node, "bgcolor").and_then(css::colour);
                }
                let mut cell_ctx = Ctx {
                    char: ctx.char.clone(),
                    ..Ctx::default()
                };
                if heading {
                    cell_ctx.char.weight.get_or_insert(BOLD);
                }
                let cell_ctx = self.block_ctx(cell_node, &cell_ctx);
                self.walk_children(cell_node, &cell_ctx);
                self.flush();
                let mut paragraphs: Vec<Paragraph> = Vec::new();
                for block in std::mem::take(&mut self.blocks) {
                    match block {
                        Block::Paragraph(p) => paragraphs.push(p),
                        // A table inside a cell: its text, paragraph by paragraph.
                        Block::Table(t) => {
                            let cells = t.rows.into_iter().flat_map(|row| row.cells);
                            paragraphs.extend(cells.flat_map(|cell| cell.paragraphs));
                        }
                    }
                }
                if paragraphs.is_empty() {
                    paragraphs.push(Paragraph::new(self.alloc(), ""));
                }
                cells.push(TableCell {
                    col_span: span,
                    merged_into_above: false,
                    paragraphs,
                    fill,
                });
                if rowspan > 1 {
                    if carry.len() <= col {
                        carry.resize(col + 1, None);
                    }
                    carry[col] = Some((span, rowspan - 1));
                }
                col += usize::from(span);
            }
            if counting_header && (in_head || (all_th && !cells.is_empty())) {
                header_rows = header_rows.saturating_add(1);
            } else {
                counting_header = false;
            }
            out_rows.push(TableRow {
                cells,
                min_height_pt: 0.0,
                keep_together: true,
            });
        }
        self.blocks = saved_blocks;
        self.pending = saved_pending;

        let span_of = |row: &TableRow| row.cells.iter().map(|c| usize::from(c.col_span)).sum();
        let columns: usize = out_rows.iter().map(span_of).max().unwrap_or(0).max(1);
        if out_rows.is_empty() {
            out_rows.push(TableRow {
                cells: Vec::new(),
                min_height_pt: 0.0,
                keep_together: true,
            });
        }
        for row in &mut out_rows {
            for _ in span_of(row)..columns {
                row.cells.push(self.empty_cell());
            }
        }
        // Column widths from <col> elements, when every column has one.
        let mut widths: Vec<f32> = Vec::new();
        for col in dom.named(id, "col") {
            let span = dom
                .attr(col, "span")
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(1)
                .clamp(1, 63);
            let width = dom
                .css(col)
                .iter()
                .find(|(k, _)| k == "width")
                .and_then(|(_, v)| css::length(v, 12.0))
                .or_else(|| {
                    let pixels = dom.attr(col, "width")?.trim_end_matches("px");
                    Some(pixels.parse::<f32>().ok()? * 0.75)
                });
            widths.extend(std::iter::repeat_n(width.unwrap_or(0.0), span));
        }
        if widths.len() != columns || widths.iter().any(|w| *w <= 0.0) {
            let each = (self.baseline.content_width_pt / columns as f32)
                .max(libertum_model::MIN_TABLE_COLUMN_PT);
            widths = vec![each; columns];
        }
        let borders = match (table_border, inner_border, border_attr) {
            (None, None, None) => TableBorders::none(),
            (outer, inner, attr) => {
                let line = outer
                    .or(inner)
                    .unwrap_or((attr.unwrap_or(0.75), [0, 0, 0, 255]));
                TableBorders {
                    width_pt: line.0,
                    colour: line.1,
                    outer: outer.is_some() || attr.is_some(),
                    inner: inner.is_some() || attr.is_some(),
                }
            }
        };
        let mut table = Table {
            id: self.alloc(),
            widths_pt: widths,
            rows: out_rows,
            header_rows,
            borders,
            style: None,
        };
        table.normalise();
        table
    }

    fn empty_cell(&mut self) -> TableCell {
        TableCell::new(Paragraph::new(self.alloc(), ""))
    }

    fn finish(mut self, defaults: Defaults, ao3: bool) -> ReadResult {
        self.flush();
        if self.blocks.is_empty() {
            let id = self.alloc();
            self.blocks.push(Block::Paragraph(Paragraph::new(id, "")));
        }
        let mut document = Document::from_blocks(self.blocks);
        document.styles = self.baseline.sheet;
        if let Some(section) = document.sections.first_mut() {
            if let Some(page) = defaults.page {
                section.page = page;
            }
            section.page_colour = defaults.page_colour;
            section.language = defaults.language;
            section.language2 = defaults.language2;
        }
        ReadResult {
            document,
            warnings: self.warnings,
            ao3,
        }
    }
}

/// Whether a space is kept here: not at the start of a paragraph or of a line.
fn takes_space(p: &Pending) -> bool {
    !p.text.is_empty() && !p.text.ends_with('\n')
}

fn push_run(p: &mut Pending, text: &str, format: &CharFormat) {
    let start = p.text.len();
    p.text.push_str(text);
    if !format.is_empty() {
        p.runs.push(Run {
            range: start..p.text.len(),
            format: format.clone(),
        });
    }
}

fn is_html_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}')
}

fn align_value(value: &str) -> Option<Align> {
    match value.trim().to_ascii_lowercase().as_str() {
        "left" | "start" => Some(Align::Start),
        "center" | "centre" => Some(Align::Centre),
        "right" | "end" => Some(Align::End),
        "justify" => Some(Align::Justify),
        _ => None,
    }
}

fn list_style(dom: &Dom, id: NodeId, name: &str) -> ListStyle {
    if name != "ol" {
        return ListStyle::Bullet;
    }
    match dom.attr(id, "type").map(str::trim) {
        Some("A" | "a") => ListStyle::Lettered,
        Some("I" | "i") => ListStyle::Harvard,
        _ => {
            let kind = dom
                .css(id)
                .into_iter()
                .find(|(k, _)| k == "list-style-type" || k == "list-style")
                .map(|(_, v)| v.to_ascii_lowercase())
                .unwrap_or_default();
            if kind.contains("alpha") || kind.contains("latin") {
                ListStyle::Lettered
            } else if kind.contains("roman") {
                ListStyle::Harvard
            } else {
                ListStyle::Numbered
            }
        }
    }
}

fn is_remote(src: &str) -> bool {
    if src.starts_with("//") {
        return true;
    }
    let Some((scheme, _)) = src.split_once(':') else {
        return false;
    };
    if scheme.eq_ignore_ascii_case("file") {
        return false;
    }
    // A Windows drive letter (C:\) is a local path.
    scheme.len() >= 2
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// The bytes of a `data:` URI (the part after `data:`).
fn decode_data_uri(data: &str) -> Result<Vec<u8>, String> {
    let (meta, payload) = data
        .split_once(',')
        .ok_or_else(|| "the embedded data is malformed".to_owned())?;
    if meta.to_ascii_lowercase().ends_with(";base64") {
        crate::base64::decode(payload).ok_or_else(|| "the embedded data is not base64".to_owned())
    } else {
        Ok(percent_decode_bytes(payload))
    }
}
