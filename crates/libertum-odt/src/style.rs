//! ODF styles: common styles (`styles.xml`), automatic styles (`content.xml`), list styles,
//! page layouts and master pages.
//!
//! ODF keeps formatting in named style families and resolves it through
//! `style:parent-style-name` chains, like WordprocessingML's `w:basedOn`. Libertum maps
//! paragraph styles to the model's style sheet. Automatic styles (per-paragraph and per-run
//! formatting) become direct formatting, because the model keeps "set here" apart from
//! "inherited from the style" in exactly that way. Text (character) styles have no model
//! counterpart, so a run using one gets the style's properties as direct formatting.

use std::collections::HashMap;
use std::sync::Arc;

use libertum_formats_common::xml::{self, XmlContent, XmlNode};
use libertum_formats_common::{colour, hex_byte, units};
use libertum_model::{
    Align, BOLD, Bookmark, Borders, CharFormat, CrossRef, CrossRefKind, HeaderFooter, HfKind,
    LineSpacing, Link, ListStyle, Note, NoteKind, Orientation, PageNumberHorizontal, ParaFormat,
    ParagraphStyle, REGULAR, ResolvedChar, Ruby, Run, Section, StyleId, StyleSheet, TabStop,
    TabStopKind, TabStops, TableBorders, VerticalAlign, Watermark, language_tag,
};

use crate::OdtError;

pub(crate) const PART_STYLES: &str = "styles.xml";
pub(crate) const PART_CONTENT: &str = "content.xml";

/// Deepest `style:parent-style-name` chain followed, the same bound the model's style sheet
/// uses.
const MAX_STYLE_DEPTH: usize = 16;

/// A border as an ODF style writes it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BorderLine {
    pub width_pt: f32,
    pub colour: [u8; 4],
    pub visible: bool,
}

/// The character properties a style sets. A size may be relative to the parent style.
#[derive(Clone, Debug, Default)]
pub(crate) struct RawChar {
    format: CharFormat,
    /// The font size as a factor of the parent style's, instead of `format.size_pt`.
    size_factor: Option<f32>,
}

impl RawChar {
    /// The partial formatting this style adds over `base`, with relative sizes resolved.
    pub fn format(&self, base: &ResolvedChar) -> CharFormat {
        let mut format = self.format.clone();
        if let Some(factor) = self.size_factor {
            format.size_pt = Some(base.size_pt * factor);
        }
        format
    }
}

/// One style definition from either part.
#[derive(Clone, Debug, Default)]
pub(crate) struct RawStyle {
    pub name: String,
    pub family: String,
    pub display_name: Option<String>,
    pub parent: Option<String>,
    pub next: Option<String>,
    pub char: RawChar,
    pub para: ParaFormat,
    pub outline: Option<u8>,
    pub master_page: Option<String>,
    pub page_break_before: bool,
    pub automatic: bool,
    /// `style:table-properties`, kept for table import.
    pub table: Option<XmlNode>,
    /// `style:table-cell-properties`, kept for table import.
    pub cell: Option<XmlNode>,
    /// `style:table-column-properties`, kept for table import.
    pub column: Option<XmlNode>,
    /// `style:table-row-properties`, kept for table import.
    pub row: Option<XmlNode>,
}

impl RawStyle {
    fn display(&self) -> String {
        match &self.display_name {
            Some(name) if !name.is_empty() => name.clone(),
            _ => decode_name(&self.name),
        }
    }
}

/// A style's effect on one paragraph.
#[derive(Clone, Debug, Default)]
pub(crate) struct ParagraphRef {
    pub style: StyleId,
    pub format: ParaFormat,
    pub char: CharFormat,
    pub page_break_before: bool,
    pub master_page: Option<String>,
    pub outline: Option<u8>,
}

/// A `style:master-page` plus the raw header and footer blocks read.rs parses into text.
#[derive(Clone, Debug, Default)]
pub(crate) struct MasterPage {
    pub layout: String,
    /// The blocks by element name: `header` and `footer`, alone or with `-first` or `-left`.
    pub blocks: HashMap<String, XmlNode>,
}

/// Marks a shape as a watermark, as LibreOffice names it (and Word, in DOCX).
pub(crate) const WATERMARK_MARKER: &str = "PowerPlusWaterMarkObject";

/// The master page with any watermark shape removed from its headers, and the watermark found
/// there (its text, and whether it is turned).
pub(crate) fn split_watermark(master: &MasterPage) -> (MasterPage, Option<Watermark>) {
    let mut master = master.clone();
    let mut found = None;
    for name in ["header", "header-first", "header-left"] {
        if let Some(block) = master.blocks.get_mut(name) {
            let watermark = take_watermark(block);
            found = found.or(watermark);
        }
    }
    (master, found)
}

/// Removes every watermark shape under `node` and returns the first one's watermark.
fn take_watermark(node: &mut XmlNode) -> Option<Watermark> {
    let mut found = None;
    node.content.retain_mut(|content| {
        let XmlContent::Element(child) = content else {
            return true;
        };
        let is_shape = child.name == "custom-shape"
            && child
                .attr("name")
                .is_some_and(|name| name.contains(WATERMARK_MARKER));
        let watermark = if is_shape {
            shape_watermark(child)
        } else {
            take_watermark(child)
        };
        found = found.take().or(watermark);
        !is_shape
    });
    found
}

/// All the text under a node, spans included.
fn deep_text(node: &XmlNode, out: &mut String) {
    for content in &node.content {
        match content {
            XmlContent::Text(text) => out.push_str(text),
            XmlContent::Element(child) => deep_text(child, out),
        }
    }
}

fn shape_watermark(shape: &XmlNode) -> Option<Watermark> {
    let mut text = String::new();
    for paragraph in shape.children_named("p") {
        deep_text(paragraph, &mut text);
        text.push(' ');
    }
    let turned = shape
        .attr("transform")
        .and_then(|transform| {
            let start = transform.find("rotate")? + "rotate".len();
            let number: String = transform[start..]
                .trim_start_matches([' ', '('])
                .chars()
                .take_while(|ch| ch.is_ascii_digit() || matches!(ch, '-' | '+' | '.' | 'e' | 'E'))
                .collect();
            number.parse::<f32>().ok()
        })
        .is_some_and(|radians| radians.abs() > 0.01);
    Watermark::new(&text, turned)
}

/// Every style in the document, and the model style sheet built from them.
#[derive(Clone, Debug, Default)]
pub(crate) struct Styles {
    pub sheet: StyleSheet,
    /// ODT style name to model paragraph style, for the common paragraph styles.
    pub ids: HashMap<String, StyleId>,
    /// Every style definition by ODT name, common and automatic.
    pub raw: HashMap<String, RawStyle>,
    /// Common paragraph style names in file order (the model's style ids follow it), until
    /// [`Styles::prepare`] takes them.
    pub order: Vec<String>,
    /// The model list nearest to each list style. `None` for one without levels.
    pub list_styles: HashMap<String, Option<ListStyle>>,
    /// The page setup each `style:page-layout` describes, as a section with nothing else set.
    pub layouts: HashMap<String, Section>,
    pub masters: HashMap<String, MasterPage>,
    pub fonts: HashMap<String, Arc<str>>,
    /// The document's language, from the default style's text properties, as a normalised
    /// tag (`fo:language` and `fo:country`, or `style:rfc-language-tag` when present).
    pub language: Option<String>,
}

/// The language a `style:text-properties` element names: the full RFC tag when it has one,
/// else `fo:language` with `fo:country` (and `fo:script`), as LibreOffice writes it. ODF uses
/// `zxx` ("no language") and `none` for text that is not language text. Neither is a tag.
fn language_of(props: &XmlNode) -> Option<String> {
    if let Some(tag) = props.attr("rfc-language-tag").and_then(language_tag) {
        return Some(tag);
    }
    let language = props.attr("language")?;
    if language.eq_ignore_ascii_case("zxx") || language.eq_ignore_ascii_case("none") {
        return None;
    }
    let country = props
        .attr("country")
        .filter(|country| !country.eq_ignore_ascii_case("none"));
    let mut tag = language.to_owned();
    for part in [props.attr("script"), country].into_iter().flatten() {
        tag.push('-');
        tag.push_str(part);
    }
    language_tag(&tag)
}

/// True for the three paragraph styles Libertum writes for header, footer and page-number
/// text. They carry no user formatting, and importing them as model styles would grow the
/// style sheet on every round trip.
fn is_tool_style(style: &RawStyle) -> bool {
    matches!(
        style.name.as_str(),
        "Header" | "Footer" | "Page_20_Number" | "Libertum_20_Page_20_Number"
    ) || style.display().trim().eq_ignore_ascii_case("page number")
}

/// The built-in model style an ODT style's display name stands for.
fn builtin_style(display: &str) -> Option<StyleId> {
    Some(match display.trim().to_ascii_lowercase().as_str() {
        "body"
        | "normal"
        | "standard"
        | "default style"
        | "default paragraph style"
        | "text body"
        | "body text" => StyleId::BODY,
        "title" => StyleId::TITLE,
        "heading 1" => StyleId::HEADING_1,
        "heading 2" => StyleId::HEADING_2,
        "heading 3" => StyleId::HEADING_3,
        "heading 4" => StyleId::HEADING_4,
        "quote" | "quotation" => StyleId::QUOTE,
        _ => return None,
    })
}

/// A font family name without the quotes CSS allows around it.
fn unquoted(family: &str) -> Arc<str> {
    Arc::from(family.trim().trim_matches(['\'', '"']))
}

/// What a chain of styles (nearest first) adds over `base`, relative sizes resolved.
fn chain_format(chain: &[&RawStyle], mut base: ResolvedChar) -> CharFormat {
    let mut format = CharFormat::default();
    for style in chain.iter().rev() {
        let part = style.char.format(&base);
        base = base.apply(&part);
        format = format.overlay(&part);
    }
    format
}

impl Styles {
    /// Reads the parts of `styles.xml` Libertum models: common styles, list styles, page
    /// layouts, master pages and font faces.
    pub fn read_styles_part(
        &mut self,
        text: &str,
        warnings: &mut Vec<String>,
    ) -> Result<(), OdtError> {
        for child in xml::parse(text, PART_STYLES)?.elements() {
            match child.name.as_str() {
                "styles" => self.read_styles(child, false, warnings),
                "master-styles" => self.read_master_styles(child),
                _ => self.read_content_styles(child, warnings),
            }
        }
        Ok(())
    }

    /// Reads a style block that comes before the body in `content.xml`. `styles.xml` has the
    /// same two.
    pub fn read_content_styles(&mut self, node: &XmlNode, warnings: &mut Vec<String>) {
        match node.name.as_str() {
            "font-face-decls" => self.read_fonts(node),
            "automatic-styles" => self.read_styles(node, true, warnings),
            _ => {}
        }
    }

    fn read_fonts(&mut self, node: &XmlNode) {
        for face in node.children_named("font-face") {
            let family = face
                .attr("font-family")
                .or_else(|| face.attr("font-adornments"));
            if let (Some(name), Some(family)) = (face.attr("name"), family) {
                self.fonts.insert(name.to_owned(), unquoted(family));
            }
        }
    }

    /// Reads the common or the automatic styles of a part.
    fn read_styles(&mut self, node: &XmlNode, automatic: bool, warnings: &mut Vec<String>) {
        for child in node.elements() {
            match child.name.as_str() {
                "default-style" if !automatic => self.read_default_style(child),
                "style" => {
                    let style = self.parse_style(child, automatic);
                    self.insert_style(style, warnings);
                }
                "list-style" => {
                    if let Some(name) = child.attr("name") {
                        self.list_styles
                            .insert(name.to_owned(), parse_list_style(child));
                    }
                }
                "page-layout" if automatic => {
                    if let Some(name) = child.attr("name") {
                        self.layouts
                            .insert(name.to_owned(), parse_page_layout(child));
                    }
                }
                _ => {}
            }
        }
    }

    fn read_default_style(&mut self, node: &XmlNode) {
        let family = node.attr("family").unwrap_or("paragraph");
        if !matches!(family, "paragraph" | "text") {
            return;
        }
        if let Some(props) = node.child("text-properties") {
            if self.language.is_none() {
                self.language = language_of(props);
            }
            let part = self.parse_char(props).format(&self.sheet.defaults);
            self.sheet.defaults = self.sheet.defaults.apply(&part);
        }
        if family == "paragraph"
            && let Some(props) = node.child("paragraph-properties")
        {
            let defaults = self.sheet.para_defaults;
            self.sheet.para_defaults = defaults.apply(&parse_para_format(props));
        }
    }

    fn read_master_styles(&mut self, node: &XmlNode) {
        for child in node.children_named("master-page") {
            let Some(name) = child.attr("name") else {
                continue;
            };
            let layout = child.attr("page-layout-name").unwrap_or_default();
            let blocks = child
                .elements()
                .map(|block| (block.name.clone(), block.clone()));
            let master = MasterPage {
                layout: layout.to_owned(),
                blocks: blocks.collect(),
            };
            self.masters.insert(name.to_owned(), master);
        }
    }

    fn insert_style(&mut self, style: RawStyle, warnings: &mut Vec<String>) {
        if style.name.is_empty() {
            return;
        }
        if !style.automatic && style.family == "paragraph" && !is_tool_style(&style) {
            self.order.push(style.name.clone());
        }
        if let Some(previous) = self.raw.get(&style.name)
            && previous.automatic != style.automatic
        {
            warnings.push(format!(
                "style {:?} is defined in both styles.xml and content.xml; the later one wins",
                style.name
            ));
        }
        self.raw.insert(style.name.clone(), style);
    }

    fn parse_style(&self, node: &XmlNode, automatic: bool) -> RawStyle {
        let para = node.child("paragraph-properties");
        let owned = |name: &str| node.attr(name).map(str::to_owned);
        RawStyle {
            name: owned("name").unwrap_or_default(),
            family: node.attr("family").unwrap_or("paragraph").to_owned(),
            display_name: owned("display-name"),
            parent: owned("parent-style-name"),
            next: owned("next-style-name"),
            char: node
                .child("text-properties")
                .map(|props| self.parse_char(props))
                .unwrap_or_default(),
            para: para.map(parse_para_format).unwrap_or_default(),
            outline: node
                .attr_u32("default-outline-level")
                .map(|level| (level as u8).clamp(1, 9)),
            master_page: owned("master-page-name"),
            page_break_before: para
                .and_then(|props| props.attr("break-before"))
                .is_some_and(|value| value.eq_ignore_ascii_case("page")),
            automatic,
            table: node.child("table-properties").cloned(),
            cell: node.child("table-cell-properties").cloned(),
            column: node.child("table-column-properties").cloned(),
            row: node.child("table-row-properties").cloned(),
        }
    }

    fn parse_char(&self, node: &XmlNode) -> RawChar {
        let lower = |name: &str| node.attr(name).map(|v| v.trim().to_ascii_lowercase());
        // A line is on when its style, or failing that its type, is anything but `none`.
        let line = |style: &str, kind: &str| {
            node.attr(style)
                .or_else(|| node.attr(kind))
                .map(|value| !value.trim().eq_ignore_ascii_case("none"))
        };
        let size = node.attr("font-size");
        let relative = size.is_some_and(|size| size.trim().ends_with('%'));
        let format = CharFormat {
            family: node
                .attr("font-name")
                .and_then(|name| self.fonts.get(name).cloned())
                .or_else(|| node.attr("font-family").map(unquoted)),
            // No length ends in a per cent sign, so a relative size is left out here.
            size_pt: size.and_then(units::parse),
            weight: lower("font-weight").and_then(|weight| match weight.as_str() {
                "bold" => Some(BOLD),
                "normal" => Some(REGULAR),
                other => other.parse::<u16>().ok().map(|w| w.clamp(100, 900)),
            }),
            italic: lower("font-style").map(|style| matches!(style.as_str(), "italic" | "oblique")),
            underline: line("text-underline-style", "text-underline-type"),
            strikethrough: line("text-line-through-style", "text-line-through-type"),
            // `auto`, `transparent` and the like are not colours, so they read as unset here
            // and as an explicitly removed highlight below.
            colour: node.attr("color").and_then(colour::parse),
            highlight: node.attr("background-color").map(colour::parse),
            vertical: lower("text-position").and_then(|position| {
                [
                    ("super", VerticalAlign::Superscript),
                    ("sub", VerticalAlign::Subscript),
                    ("0", VerticalAlign::Baseline),
                    ("baseline", VerticalAlign::Baseline),
                ]
                .into_iter()
                .find(|(prefix, _)| position.starts_with(prefix))
                .map(|(_, vertical)| vertical)
            }),
            letter_spacing_pt: node.attr("letter-spacing").and_then(units::parse),
            ligatures: None,
        };
        RawChar {
            format,
            size_factor: size.filter(|_| relative).and_then(units::parse_percent),
        }
    }

    // ---------------------------------------------------------------- resolution

    /// Builds the model style sheet from the common paragraph styles and resolves relative
    /// sizes through the parent chain. Call after every style block has been read and before
    /// the body is parsed. It takes the names it works on, so a second call does nothing.
    pub fn prepare(&mut self) {
        let order = std::mem::take(&mut self.order);

        // First pass: give every common paragraph style a model id, in file order. Built-in
        // names keep their slots.
        for name in &order {
            let Some(style) = self.raw.get(name) else {
                continue;
            };
            let display = style.display();
            let id = builtin_style(&display).unwrap_or_else(|| {
                self.sheet.paragraph.push(ParagraphStyle {
                    name: display,
                    base: None,
                    char: CharFormat::default(),
                    para: ParaFormat::default(),
                    next: None,
                    outline_level: None,
                });
                StyleId(self.sheet.paragraph.len() as u32 - 1)
            });
            self.ids.insert(name.clone(), id);
        }

        // Second pass: fill in the definitions now that every id exists.
        for name in &order {
            let (Some(style), Some(&id)) = (self.raw.get(name), self.ids.get(name)) else {
                continue;
            };
            let id_of = |name: &Option<String>| self.ids.get(name.as_deref()?).copied();
            if let Some(slot) = self.sheet.paragraph.get_mut(id.0 as usize) {
                let display = style.display();
                if !display.is_empty() {
                    slot.name = display;
                }
                slot.para = style.para;
                slot.outline_level = style.outline;
                slot.base = id_of(&style.parent).filter(|base| *base != id);
                slot.next = id_of(&style.next);
            }
        }

        // A parent may appear after its child in the file, so resolve recursively.
        let mut resolved: HashMap<String, ResolvedChar> = HashMap::new();
        for name in &order {
            self.resolve_common_char(name, &mut resolved, 0);
        }
    }

    fn resolve_common_char(
        &mut self,
        name: &str,
        resolved: &mut HashMap<String, ResolvedChar>,
        depth: usize,
    ) -> ResolvedChar {
        if let Some(base) = resolved.get(name) {
            return base.clone();
        }
        let Some(style) = self.raw.get(name).cloned() else {
            return self.sheet.defaults.clone();
        };
        let base = match style.parent.as_deref() {
            Some(parent) if depth < MAX_STYLE_DEPTH && self.ids.contains_key(parent) => {
                self.resolve_common_char(parent, resolved, depth + 1)
            }
            _ => self.sheet.defaults.clone(),
        };
        let part = style.char.format(&base);
        if let Some(&id) = self.ids.get(name)
            && let Some(slot) = self.sheet.paragraph.get_mut(id.0 as usize)
        {
            slot.char = part.clone();
        }
        let next = base.apply(&part);
        resolved.insert(name.to_owned(), next.clone());
        next
    }

    /// The styles from `name` up its parent chain, nearest first.
    fn chain(&self, name: Option<&str>) -> Vec<&RawStyle> {
        std::iter::successors(name.and_then(|name| self.raw.get(name)), |style| {
            self.raw.get(style.parent.as_deref()?)
        })
        .take(MAX_STYLE_DEPTH)
        .collect()
    }

    /// What a paragraph style name does to a paragraph: the model style it belongs to and the
    /// direct formatting its automatic styles add.
    pub fn paragraph(&self, name: Option<&str>) -> ParagraphRef {
        let chain = self.chain(name);
        let common = chain
            .iter()
            .position(|style| !style.automatic && style.family == "paragraph");
        let style = common
            .and_then(|index| self.ids.get(&chain[index].name).copied())
            .unwrap_or(StyleId::BODY);
        let direct = &chain[..common.unwrap_or(chain.len())];
        ParagraphRef {
            style,
            format: direct
                .iter()
                .rev()
                .fold(ParaFormat::default(), |format, style| {
                    format.overlay(&style.para)
                }),
            char: chain_format(direct, self.sheet.resolve_char(style)),
            page_break_before: chain.iter().any(|style| style.page_break_before),
            master_page: chain.iter().find_map(|style| style.master_page.clone()),
            outline: chain.iter().find_map(|style| style.outline),
        }
    }

    /// The direct formatting a text (character) style adds over a run's inherited formatting.
    /// `base` is the fully resolved formatting the run sits under, so relative font sizes in
    /// the style resolve against the paragraph style's size, not the document default.
    pub fn run_format(&self, name: Option<&str>, base: &ResolvedChar) -> CharFormat {
        chain_format(&self.chain(name), base.clone())
    }

    /// True for the paragraph style Libertum writes around a page-number field, so a saved
    /// file distinguishes it from header text that happens to be `{page}`.
    pub fn is_page_number_style(&self, name: Option<&str>) -> bool {
        self.chain(name).iter().any(|style| {
            style.display().trim().eq_ignore_ascii_case("page number")
                || style.name == "Page_20_Number"
        })
    }

    /// The model section a master page describes, without its header/footer text (read.rs
    /// fills that in from the raw blocks).
    pub fn section_for(&self, master_name: &str) -> Section {
        self.masters
            .get(master_name)
            .and_then(|master| self.layouts.get(&master.layout).cloned())
            .unwrap_or_default()
    }

    /// The master page name a document starts with. ODF documents almost always call it
    /// "Standard". A file that does not use it falls back to the first master page.
    pub fn default_master_name(&self) -> String {
        if self.masters.contains_key("Standard") {
            return "Standard".to_owned();
        }
        self.masters.keys().min().cloned().unwrap_or_default()
    }

    pub fn list_style(&self, name: Option<&str>) -> Option<ListStyle> {
        self.list_styles.get(name?).copied().flatten()
    }

    // ---------------------------------------------------------------- table styles

    pub fn cell_fill(&self, name: Option<&str>) -> Option<[u8; 4]> {
        let props = self.raw.get(name?)?.cell.as_ref()?;
        colour::parse(props.attr("background-color")?)
    }

    pub fn column_width(&self, name: Option<&str>) -> Option<f32> {
        let props = self.raw.get(name?)?.column.as_ref()?;
        units::parse(props.attr("column-width")?)
    }

    pub fn row_height(&self, name: Option<&str>) -> Option<f32> {
        let props = self.raw.get(name?)?.row.as_ref()?;
        props
            .attr("row-height")
            .or_else(|| props.attr("min-row-height"))
            .and_then(units::parse)
    }

    /// The table borders a table style sets (outer and inner use the same line, as the model
    /// has one width and colour). ODF draws table lines per cell, so the cell style carries
    /// them. A table style with an explicit border is still honoured for foreign files.
    pub fn table_borders(&self, name: Option<&str>, cell_style: Option<&str>) -> TableBorders {
        let raw = |name: Option<&str>| self.raw.get(name?);
        let table = raw(name).and_then(|style| line_from_props(style.table.as_ref()?));
        let cell = raw(cell_style).and_then(|style| line_from_props(style.cell.as_ref()?));
        let inner = cell.is_some_and(|line| line.visible);
        let outer = inner || table.is_some_and(|line| line.visible);
        if !outer {
            return TableBorders::none();
        }
        let width = |line: Option<BorderLine>| line.map_or(0.0, |line| line.width_pt);
        TableBorders {
            width_pt: width(table).max(width(cell)).max(0.25),
            colour: table.or(cell).map_or([0, 0, 0, 255], |line| line.colour),
            outer,
            inner,
        }
    }
}

// -------------------------------------------------------------------- parsing helpers

/// The page setup a `style:page-layout` describes, as a section with nothing else set.
fn parse_page_layout(node: &XmlNode) -> Section {
    let mut section = Section::default();
    let Some(props) = node.child("page-layout-properties") else {
        return section;
    };
    let length = |name: &str| props.attr(name).and_then(units::parse);
    if let (Some(width), Some(height)) = (length("page-width"), length("page-height")) {
        let orientation = props.attr("print-orientation").unwrap_or_default();
        let landscape = orientation.eq_ignore_ascii_case("landscape")
            || (width > height && !orientation.eq_ignore_ascii_case("portrait"));
        if landscape {
            section.page.orientation = Orientation::Landscape;
        }
        section.page.paper = units::nearest_paper(width, height).0;
    }
    let margins = &mut section.page.margins;
    for (name, margin) in [
        ("margin-top", &mut margins.top),
        ("margin-right", &mut margins.right),
        ("margin-bottom", &mut margins.bottom),
        ("margin-left", &mut margins.left),
    ] {
        *margin = length(name).unwrap_or(*margin);
    }
    section.first_page_number = props.attr_u32("first-page-number");
    // `fo:background-color` (ODF 1.2), or the fill attributes newer LibreOffice also writes.
    let solid_fill = props
        .attr("fill-color")
        .filter(|_| props.attr("fill") == Some("solid"));
    section.page_colour = props
        .attr("background-color")
        .and_then(colour::parse)
        .or_else(|| solid_fill.and_then(colour::parse));
    // `tb-rl` (and its short form `tb`) is vertical text from the right; `tb-lr` is the
    // left-to-right variant and is not modelled.
    section.vertical = matches!(props.attr("writing-mode"), Some("tb-rl" | "tb"));
    if let Some(columns) = props.child("columns") {
        if let Some(count) = columns.attr_u32("column-count") {
            section.set_columns(count as u8);
        }
        if let Some(gap) = columns.attr("column-gap").and_then(units::parse) {
            section.set_column_gutter(gap);
        }
    }
    for (kind, style, margin) in [
        (HfKind::Header, "header-style", "margin-top"),
        (HfKind::Footer, "footer-style", "margin-bottom"),
    ] {
        let distance = node
            .child(style)
            .and_then(|style| style.child("header-footer-properties"))
            .and_then(|props| props.attr(margin))
            .and_then(units::parse);
        if let Some(distance) = distance {
            section.set_header_footer_distance(kind, distance);
        }
    }
    section
}

/// The model list nearest to a `style:list-style`, going by its first level.
fn parse_list_style(node: &XmlNode) -> Option<ListStyle> {
    let mut first: Option<(u32, ListStyle)> = None;
    for level in node.elements() {
        let style = match level.name.as_str() {
            "list-level-style-bullet" => ListStyle::Bullet,
            "list-level-style-number" => match level.attr("num-format").unwrap_or("1") {
                "I" | "i" => ListStyle::Harvard,
                "A" | "a" => ListStyle::Lettered,
                _ => ListStyle::Numbered,
            },
            _ => continue,
        };
        // Levels past the ninth count as the ninth, and a level given twice is the later one.
        let index = level.attr_u32("level").unwrap_or(1).clamp(1, 9);
        if first.is_none_or(|(lowest, _)| index <= lowest) {
            first = Some((index, style));
        }
    }
    first.map(|(_, style)| style)
}

/// Parses `style:paragraph-properties`.
pub(crate) fn parse_para_format(node: &XmlNode) -> ParaFormat {
    let length = |name: &str| node.attr(name).and_then(units::parse);
    let is = |name: &str, word: &str| {
        node.attr(name)
            .map(|value| value.trim().eq_ignore_ascii_case(word))
    };
    let align = node.attr("text-align").unwrap_or_default();
    ParaFormat {
        align: match align.trim().to_ascii_lowercase().as_str() {
            "center" | "centre" => Some(Align::Centre),
            "end" | "right" => Some(Align::End),
            "justify" => Some(Align::Justify),
            "start" | "left" => Some(Align::Start),
            _ => None,
        },
        indent_left_pt: length("margin-left").or_else(|| length("margin")),
        indent_right_pt: length("margin-right"),
        indent_first_pt: length("text-indent"),
        space_before_pt: length("margin-top"),
        space_after_pt: length("margin-bottom"),
        line_spacing: if let Some(value) = node.attr("line-spacing") {
            units::parse(value).map(LineSpacing::Leading)
        } else if let Some(value) = node.attr("line-height-at-least") {
            units::parse(value).map(LineSpacing::AtLeast)
        } else {
            node.attr("line-height").and_then(parse_line_height)
        },
        keep_with_next: is("keep-with-next", "auto").map(|auto| !auto),
        keep_together: is("keep-together", "auto").map(|auto| !auto),
        widow_control: node
            .attr("widows")
            .or_else(|| node.attr("orphans"))
            .and_then(|value| value.trim().parse::<u32>().ok())
            .map(|lines| lines >= 2),
        hyphenate: is("hyphenate", "true"),
        borders: parse_borders(node),
        // An explicit (even empty) tab-stops element clears an inherited set.
        tab_stops: node.child("tab-stops").map(parse_tab_stops),
    }
}

fn parse_tab_stops(node: &XmlNode) -> TabStops {
    let mut stops = TabStops::new();
    for tab in node.children_named("tab-stop") {
        let Some(position_pt) = tab.attr("position").and_then(units::parse) else {
            continue;
        };
        let kind = tab.attr("type").unwrap_or_default();
        let kind = match kind.trim().to_ascii_lowercase().as_str() {
            "center" | "centre" => TabStopKind::Centre,
            "right" => TabStopKind::Right,
            "char" if tab.attr("char") == Some(".") => TabStopKind::Decimal,
            _ => TabStopKind::Left,
        };
        stops.push(TabStop { position_pt, kind });
    }
    stops
}

fn parse_line_height(value: &str) -> Option<LineSpacing> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("normal") {
        return Some(LineSpacing::Multiple(1.0));
    }
    if value.ends_with('%') || value.parse::<f32>().is_ok() {
        return units::parse_percent(value).map(LineSpacing::Multiple);
    }
    units::parse(value).map(LineSpacing::Exactly)
}

/// Reads a paragraph's border box. `fo:border` is the shorthand. Per-side attributes override
/// it. Returns `Some(Borders::none())` for an explicit `none`, so direct formatting can clear
/// an inherited box.
fn parse_borders(node: &XmlNode) -> Option<Borders> {
    let mut borders = Borders::none();
    let mut found = false;
    for (name, side) in [
        ("border-top", &mut borders.sides.top),
        ("border-right", &mut borders.sides.right),
        ("border-bottom", &mut borders.sides.bottom),
        ("border-left", &mut borders.sides.left),
    ] {
        let Some(value) = node.attr(name).or_else(|| node.attr("border")) else {
            continue;
        };
        found = true;
        if let Some(line) = border_line(value) {
            *side = true;
            borders.width_pt = borders.width_pt.max(line.width_pt);
            borders.colour = line.colour;
        }
    }
    if borders.sides.any() {
        borders.space_pt = [
            "padding",
            "padding-top",
            "padding-right",
            "padding-bottom",
            "padding-left",
        ]
        .into_iter()
        .find_map(|name| node.attr(name))
        .and_then(units::parse)
        .unwrap_or(0.0);
    }
    found.then_some(borders)
}

/// One side's border value (`0.5pt solid #000000`, `thin`, `none`).
fn border_line(value: &str) -> Option<BorderLine> {
    let mut width_pt = 1.0f32;
    let mut colour = [0, 0, 0, 255];
    for token in value.split_whitespace() {
        match token.to_ascii_lowercase().as_str() {
            "none" | "hidden" => return None,
            "thin" => width_pt = 0.5,
            "medium" => width_pt = 1.0,
            "thick" => width_pt = 2.0,
            _ => {
                if let Some(points) = units::parse(token) {
                    width_pt = points;
                } else if let Some(rgba) = colour::parse(token) {
                    colour = rgba;
                }
            }
        }
    }
    Some(BorderLine {
        width_pt: width_pt.max(0.25),
        colour,
        visible: true,
    })
}

/// The border a table or cell style sets, or an explicit invisible one.
fn line_from_props(props: &XmlNode) -> Option<BorderLine> {
    let mut found: Option<BorderLine> = None;
    for name in [
        "border",
        "border-top",
        "border-right",
        "border-bottom",
        "border-left",
    ] {
        let Some(value) = props.attr(name) else {
            continue;
        };
        let line = found.get_or_insert(BorderLine {
            width_pt: 0.0,
            colour: [0, 0, 0, 255],
            visible: false,
        });
        if let Some(side) = border_line(value) {
            line.width_pt = line.width_pt.max(side.width_pt);
            line.colour = side.colour;
            line.visible = true;
        }
    }
    found
}

/// ODF escapes characters in style names as `_XX_` (hex bytes of UTF-8): `Heading_20_1` is
/// `Heading 1`. A multi-byte character becomes several such escapes in a row.
pub(crate) fn decode_name(name: &str) -> String {
    let mut out = Vec::with_capacity(name.len());
    let mut rest = name.as_bytes();
    while let [first, tail @ ..] = rest {
        if let [b'_', high, low, b'_', tail @ ..] = rest
            && let Some(byte) = hex_byte(*high, *low)
        {
            out.push(byte);
            rest = tail;
        } else {
            out.push(*first);
            rest = tail;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Encodes a style or table name the way ODF requires: letters, digits, `-`, `.` and `_` stay,
/// everything else becomes `_XX_` with its UTF-8 bytes in hex.
pub(crate) fn encode_name(name: &str, fallback: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for character in name.chars() {
        if character.is_ascii_alphanumeric() || matches!(character, '-' | '.' | '_') {
            out.push(character);
        } else {
            let mut buffer = [0u8; 4];
            for byte in character.encode_utf8(&mut buffer).as_bytes() {
                out.push_str(&format!("_{byte:02X}_"));
            }
        }
    }
    if out.is_empty() {
        return fallback.to_owned();
    }
    if out.as_bytes()[0].is_ascii_digit() {
        out.insert(0, 'S');
    }
    out
}

/// A paragraph's text, its runs, and how many page-number fields it contains.
#[derive(Clone, Debug, Default)]
pub(crate) struct InlineText {
    pub text: String,
    pub runs: Vec<Run>,
    pub has_page_number: bool,
    /// Notes found inline, with their byte offset in the paragraph and kind.
    pub notes: Vec<Note>,
    /// Named anchors found inline, at their byte offset in the paragraph.
    pub bookmarks: Vec<Bookmark>,
    /// Inline (`as-char`) picture frames, still to be resolved against the package.
    pub frames: Vec<FrameRef>,
    /// Cross-references to bookmarks, as byte ranges of the text read so far.
    pub cross_refs: Vec<CrossRef>,
    /// Ruby (`text:ruby`): the base's byte range and its reading.
    pub ruby: Vec<Ruby>,
    /// Hyperlinks (`text:a`) as byte ranges of the text read so far.
    pub links: Vec<Link>,
}

/// A `draw:frame` anchored as a character that holds a picture. The reader resolves it to an
/// image once it has the package at hand.
#[derive(Clone, Debug)]
pub(crate) struct FrameRef {
    /// Byte offset in the paragraph text.
    pub offset: usize,
    /// The `xlink:href` of each `draw:image` in the frame, in file order (a frame may hold
    /// the same picture in several encodings).
    pub hrefs: Vec<String>,
    pub width_pt: Option<f32>,
    pub height_pt: Option<f32>,
    pub alt: String,
    pub name: String,
}

impl InlineText {
    pub fn append(&mut self, text: &str, format: &CharFormat) {
        if text.is_empty() {
            return;
        }
        let start = self.text.len();
        self.text.push_str(text);
        self.runs.push(Run {
            range: start..self.text.len(),
            format: format.clone(),
        });
    }
}

/// Drawing elements that can stand where text does. None of them has a model counterpart
/// except a picture frame anchored as a character.
pub(crate) fn is_drawing(name: &str) -> bool {
    matches!(
        name,
        "frame"
            | "image"
            | "object"
            | "text-box"
            | "rect"
            | "line"
            | "polyline"
            | "polygon"
            | "regular-polygon"
            | "path"
            | "circle"
            | "ellipse"
            | "g"
            | "page-thumbnail"
            | "measure"
            | "caption"
            | "connector"
            | "control"
            | "custom-shape"
    )
}

/// The side a page number sits on when the page's margins are mirrored.
pub(crate) fn opposite_side(side: PageNumberHorizontal) -> PageNumberHorizontal {
    match side {
        PageNumberHorizontal::Left => PageNumberHorizontal::Right,
        PageNumberHorizontal::Right => PageNumberHorizontal::Left,
        PageNumberHorizontal::Centre => PageNumberHorizontal::Centre,
    }
}

/// True for a paragraph or a heading.
pub(crate) fn is_paragraph(node: &XmlNode) -> bool {
    matches!(node.name.as_str(), "p" | "h")
}

fn contains_drawing(node: &XmlNode) -> bool {
    node.elements()
        .any(|child| is_drawing(&child.name) || contains_drawing(child))
}

/// Body content the model cannot carry. Headers and footers count as part of `content.xml`.
pub(crate) fn unsupported(what: &str) -> OdtError {
    OdtError::Unsupported {
        part: PART_CONTENT.to_owned(),
        what: what.to_owned(),
    }
}

/// True for a picture reference that points outside the package (a linked picture).
fn is_external_href(href: &str) -> bool {
    href.contains(':') || href.starts_with('/') || href.starts_with("..")
}

/// Reads a `draw:frame` found in a paragraph. Only a frame anchored as a character whose
/// content is a picture stored in the package can be modelled. Every other frame is refused,
/// because saving would lose it.
fn read_frame(
    node: &XmlNode,
    offset: usize,
    warnings: &mut Vec<String>,
) -> Result<FrameRef, OdtError> {
    if node.attr("anchor-type") != Some("as-char") {
        return Err(unsupported("a floating picture or frame"));
    }
    let mut hrefs = Vec::new();
    let mut title = None;
    let mut desc = None;
    for child in node.elements() {
        match child.name.as_str() {
            "image" => match child.attr("href") {
                Some(href) if is_external_href(href) => {
                    return Err(unsupported("a linked picture"));
                }
                Some(href) if !href.is_empty() => hrefs.push(href.to_owned()),
                _ => {
                    return Err(unsupported(
                        "a picture stored inside the text rather than in the package",
                    ));
                }
            },
            "title" => title = Some(child.text().trim().to_owned()),
            "desc" => desc = Some(child.text().trim().to_owned()),
            // The wrap contour means nothing for a picture that sits in the line.
            "contour-polygon" | "contour-path" => {}
            _ => {
                return Err(unsupported(
                    "a text box, embedded object or other frame content",
                ));
            }
        }
    }
    if hrefs.is_empty() {
        return Err(unsupported("a frame without a picture"));
    }
    if node.attr("transform").is_some() {
        warnings.push("the rotation of a picture was dropped".to_owned());
    }
    let length = |name: &str| {
        node.attr(name)
            .and_then(units::parse)
            .filter(|value| *value > 0.0)
    };
    Ok(FrameRef {
        offset,
        hrefs,
        width_pt: length("width"),
        height_pt: length("height"),
        // `svg:desc` is the alternative text; some files only have a title.
        alt: desc
            .filter(|text| !text.is_empty())
            .or(title)
            .unwrap_or_default(),
        name: node.attr("name").unwrap_or_default().to_owned(),
    })
}

/// Records a cross-reference over `start..` of the text read so far. A reference the writer
/// had to split (at a formatting change or an anchor inside it) arrives as adjacent pieces
/// with the same target and kind. They are joined back into one.
fn push_cross_ref(out: &mut InlineText, start: usize, target: &str, kind: CrossRefKind) {
    let end = out.text.len();
    if let Some(last) = out.cross_refs.last_mut()
        && last.range.end == start
        && last.kind == kind
        && last.target == target
    {
        last.range.end = end;
        return;
    }
    out.cross_refs.push(CrossRef {
        range: start..end,
        target: target.to_owned(),
        kind,
    });
}

///
/// ODF's whitespace rules are honoured: runs of literal whitespace collapse to one space and
/// leading and trailing literal spaces are dropped, because a file that means several spaces
/// writes `text:s`. `text:span` styles are resolved to direct formatting, and fields that the
/// model has no place for are refused rather than flattened.
pub(crate) fn read_inline(
    node: &XmlNode,
    styles: &Styles,
    base: &CharFormat,
    resolved: &ResolvedChar,
    out: &mut InlineText,
    warnings: &mut Vec<String>,
) -> Result<(), OdtError> {
    for content in &node.content {
        match content {
            XmlContent::Text(raw) => {
                out.append(&collapse_whitespace(raw), base);
            }
            XmlContent::Element(child) => match child.name.as_str() {
                "span" => {
                    let span = styles.run_format(child.attr("style-name"), resolved);
                    let format = base.overlay(&span);
                    let child_resolved = resolved.apply(&span);
                    read_inline(child, styles, &format, &child_resolved, out, warnings)?;
                }
                "s" => {
                    let count = child.attr_u32("c").unwrap_or(1).max(1);
                    out.append(&" ".repeat(count as usize), base);
                }
                "tab" => out.append("\t", base),
                "line-break" => {
                    out.append(" ", base);
                    warnings.push("a line break inside a paragraph became a space".to_owned());
                }
                "soft-page-break" => {}
                "page-number" => {
                    out.has_page_number = true;
                    out.append("{page}", base);
                }
                "page-count" => out.append("{pages}", base),
                "bookmark" | "bookmark-start" => {
                    // LibreOffice writes Word's hidden anchors (`_GoBack`) too.
                    if let Some(name) = child.attr("name")
                        && !name.is_empty()
                        && !name.starts_with('_')
                    {
                        out.bookmarks.push(Bookmark {
                            name: name.to_owned(),
                            offset: out.text.len(),
                        });
                    }
                }
                "bookmark-end"
                | "reference-mark"
                | "reference-mark-start"
                | "reference-mark-end"
                | "note-ref" => {}
                "a" => {
                    let start = out.text.len();
                    read_inline(child, styles, base, resolved, out, warnings)?;
                    // The table of contents links its entries to `_Toc` bookmarks; Libertum
                    // rebuilds that list, so those are not kept as links.
                    let href = child
                        .attr("href")
                        .map(str::trim)
                        .filter(|href| !href.is_empty())
                        .filter(|href| !href.to_ascii_lowercase().starts_with("#_toc"));
                    match href {
                        Some(href) if out.text.len() > start => {
                            let title = child.attr("title").unwrap_or_default();
                            out.links
                                .push(Link::new(start..out.text.len(), href).with_title(title));
                        }
                        Some(_) => {}
                        None => {
                            warnings.push("a hyperlink was flattened to its text".to_owned());
                        }
                    }
                }
                "ruby" => {
                    let start = out.text.len();
                    if let Some(base_node) = child.child("ruby-base") {
                        read_inline(base_node, styles, base, resolved, out, warnings)?;
                    }
                    let reading = child
                        .child("ruby-text")
                        .map(|node| node.text().trim().to_owned())
                        .unwrap_or_default();
                    if out.text.len() > start && !reading.is_empty() {
                        out.ruby.push(Ruby::new(start..out.text.len(), reading));
                    }
                }
                "bookmark-ref" => {
                    let kind = match child.attr("reference-format") {
                        Some("text") => Some(CrossRefKind::Text),
                        Some("page") => Some(CrossRefKind::Page),
                        _ => None,
                    };
                    let target = child.attr("ref-name").filter(|name| !name.is_empty());
                    let start = out.text.len();
                    read_inline(child, styles, base, resolved, out, warnings)?;
                    match (kind, target) {
                        (Some(kind), Some(target)) if out.text.len() > start => {
                            push_cross_ref(out, start, target, kind);
                        }
                        (Some(_), Some(_)) => {
                            warnings.push("a cross-reference with no text was dropped".to_owned());
                        }
                        // Chapter, direction and number references: the text stays, as for
                        // any other inline markup the model has no place for.
                        _ => warnings.push(
                            "a cross-reference of an unsupported kind became plain text".to_owned(),
                        ),
                    }
                }
                "note" => {
                    if contains_drawing(child) {
                        return Err(unsupported("a picture or drawing in a note"));
                    }
                    let kind = match child.attr("note-class") {
                        Some("endnote") => NoteKind::Endnote,
                        _ => NoteKind::Footnote,
                    };
                    let plain = CharFormat::default();
                    let mut body = InlineText::default();
                    let mut paragraphs = 0usize;
                    for paragraph in child
                        .children_named("note-body")
                        .flat_map(XmlNode::elements)
                        .filter(|element| is_paragraph(element))
                    {
                        paragraphs += 1;
                        if paragraphs > 1 {
                            body.append("\n", &plain);
                        }
                        read_inline(paragraph, styles, &plain, resolved, &mut body, warnings)?;
                    }
                    if paragraphs > 1 {
                        warnings
                            .push("a note with several paragraphs was flattened to one".to_owned());
                    }
                    let offset = out.text.len();
                    out.notes
                        .push(Note::rich(kind, offset, body.text, body.runs, body.links));
                }
                "note-body" | "note-citation" => {}
                "annotation" | "annotation-end" => return Err(unsupported("comments")),
                "frame" => {
                    let frame = read_frame(child, out.text.len(), warnings)?;
                    out.frames.push(frame);
                }
                name if is_drawing(name) => return Err(unsupported("a picture or drawing")),
                "tracked-changes" => return Err(unsupported("tracked changes")),
                "index-field" | "table-of-content" | "sequence" | "variable-set"
                | "variable-get" | "user-field-get" => return Err(unsupported("a field")),
                _ => {
                    // Unknown inline markup: keep its text rather than losing it.
                    read_inline(child, styles, base, resolved, out, warnings)?;
                }
            },
        }
    }
    Ok(())
}

/// Collapses ODF's insignificant whitespace: a run of spaces, tabs and newlines is one space.
fn collapse_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        if !character.is_whitespace() {
            out.push(character);
        } else if !out.ends_with(' ') {
            out.push(' ');
        }
    }
    out
}

/// Reads one paragraph: what its style does to it, and its text and anchors.
pub(crate) fn read_paragraph(
    node: &XmlNode,
    styles: &Styles,
    warnings: &mut Vec<String>,
) -> Result<(ParagraphRef, InlineText), OdtError> {
    let style = styles.paragraph(node.attr("style-name"));
    let resolved = styles.sheet.resolve_char(style.style).apply(&style.char);
    let mut inline = InlineText::default();
    read_inline(node, styles, &style.char, &resolved, &mut inline, warnings)?;
    Ok((style, inline))
}

/// Reads the paragraphs of a header or footer block into text and an optional page number.
pub(crate) fn read_header_footer(
    block: &XmlNode,
    styles: &Styles,
    warnings: &mut Vec<String>,
) -> Result<HeaderFooterRead, OdtError> {
    let mut read = HeaderFooterRead::default();
    let mut paragraphs = 0usize;
    for child in block.elements().filter(|element| is_paragraph(element)) {
        let (style, inline) = read_paragraph(child, styles, warnings)?;
        if !inline.frames.is_empty() {
            return Err(unsupported("a picture in a header or footer"));
        }
        if !inline.cross_refs.is_empty() {
            warnings.push("a cross-reference in a header or footer became plain text".to_owned());
        }
        let text = inline.text.trim();
        let align = style.format.align.unwrap_or_default();
        if text == "{page}" && styles.is_page_number_style(child.attr("style-name")) {
            read.page_number = Some(align);
        } else if !text.is_empty() {
            paragraphs += 1;
            if paragraphs == 1 {
                read.content.align = align;
            } else {
                read.content.text.push(' ');
            }
            read.content.text.push_str(text);
        }
    }
    if paragraphs > 1 {
        warnings.push("a header or footer had several paragraphs; they were joined".to_owned());
    }
    Ok(read)
}

/// What a header or footer block contained.
#[derive(Clone, Debug, Default)]
pub(crate) struct HeaderFooterRead {
    pub content: HeaderFooter,
    /// The alignment of the page-number paragraph, when there is one. It may differ from the
    /// text's.
    pub page_number: Option<Align>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use libertum_formats_common::xml::parse as parse_part;
    use libertum_model::BorderSides;

    #[test]
    fn style_names_encode_and_decode() {
        assert_eq!(decode_name("Heading_20_1"), "Heading 1");
        assert_eq!(decode_name("Plain"), "Plain");
        assert_eq!(decode_name("A_5F_B"), "A_B");
        assert_eq!(encode_name("Heading 1", "S"), "Heading_20_1");
        assert_eq!(
            encode_name("Libertum Page Number", "S"),
            "Libertum_20_Page_20_Number"
        );
        assert_eq!(encode_name("", "Fallback"), "Fallback");
        assert_eq!(encode_name("1st", "S"), "S1st");
        assert_eq!(decode_name(&encode_name("Quote — 1", "S")), "Quote — 1");
    }

    #[test]
    fn parses_paragraph_properties() {
        let xml = r#"<p style:text-align="center" fo:margin-left="1.25cm" fo:text-indent="-0.5in" fo:margin-top="6pt" fo:margin-bottom="0pt" fo:line-height="150%" fo:keep-with-next="always" fo:widows="2" fo:border="0.5pt solid #FF0000" fo:padding="2pt"><tab-stops><tab-stop style:position="4cm" style:type="right"/></tab-stops></p>"#;
        let node = parse_part(xml, "test").expect("parse");
        let format = parse_para_format(&node);
        assert_eq!(format.align, Some(Align::Centre));
        assert!((format.indent_left_pt.unwrap() - 35.43).abs() < 0.1);
        assert!((format.indent_first_pt.unwrap() + 36.0).abs() < 0.1);
        assert_eq!(format.space_after_pt, Some(0.0));
        assert_eq!(format.line_spacing, Some(LineSpacing::Multiple(1.5)));
        assert_eq!(format.keep_with_next, Some(true));
        assert_eq!(format.widow_control, Some(true));
        let borders = format.borders.expect("borders");
        assert_eq!(borders.sides, BorderSides::ALL);
        assert_eq!(borders.colour, [255, 0, 0, 255]);
        assert!((borders.space_pt - 2.0).abs() < 0.01);
    }

    #[test]
    fn line_height_forms() {
        assert_eq!(parse_line_height("15pt"), Some(LineSpacing::Exactly(15.0)));
        assert_eq!(parse_line_height("120%"), Some(LineSpacing::Multiple(1.2)));
        assert_eq!(parse_line_height("1.5"), Some(LineSpacing::Multiple(1.5)));
        assert_eq!(
            parse_line_height("normal"),
            Some(LineSpacing::Multiple(1.0))
        );
    }

    #[test]
    fn collapse_whitespace_rules() {
        assert_eq!(collapse_whitespace("a  b\tc\nd"), "a b c d");
        assert_eq!(collapse_whitespace(" plain "), " plain ");
    }
    #[test]
    fn relative_text_sizes_resolve_against_the_paragraph_style() {
        let mut styles = Styles::default();
        let xml = r#"<automatic-styles><style:style style:name="T1" style:family="text"><style:text-properties fo:font-size="150%"/></style:style></automatic-styles>"#;
        let node = parse_part(xml, "test").expect("parse");
        styles.read_content_styles(&node, &mut Vec::new());
        let mut base = styles.sheet.defaults.clone();
        base.size_pt = 18.0;
        let format = styles.run_format(Some("T1"), &base);
        assert_eq!(
            format.size_pt,
            Some(27.0),
            "150% of the paragraph style's 18 pt, not of the 11 pt document default"
        );
        assert!(
            styles.run_format(None, &base).is_empty(),
            "no style means no direct formatting"
        );
    }

    #[test]
    fn border_values() {
        let line = border_line("0.75pt solid #00FF00").expect("line");
        assert!((line.width_pt - 0.75).abs() < 0.01);
        assert_eq!(line.colour, [0, 255, 0, 255]);
        assert!(border_line("none").is_none());
        assert_eq!(border_line("thin solid #000000").unwrap().width_pt, 0.5);
    }
}
