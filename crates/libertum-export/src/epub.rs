//! EPUB 3 packaging: one XHTML file per chapter, a navigation document, the images the
//! chapters use and the package metadata, in the container's required order.

use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::io::Write;

use chrono::Utc;
use libertum_model::Document;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::html::{ImageAsset, chapter_html, escape_attr as escape};
use crate::{Chapter, ChapterLevels, chapters};

#[derive(Debug, thiserror::Error)]
pub enum EpubError {
    #[error("could not write the EPUB package: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("could not write the EPUB package: {0}")]
    Io(#[from] std::io::Error),
}

/// One XHTML document of the book.
struct Part {
    /// File name inside `OEBPS/`.
    name: String,
    title: String,
    body: String,
    /// Its heading level in the contents list. Front matter sits at the top level.
    level: u8,
}

/// Builds an EPUB 3 book. `title` is the book's title (the app passes the file's name when
/// the document has no title of its own). A document without matching headings becomes one
/// chapter.
pub fn build_epub(
    document: &Document,
    levels: ChapterLevels,
    title: &str,
    language: &str,
) -> Result<Vec<u8>, EpubError> {
    let chapters = chapters(document, levels);
    let first = chapters.first();
    let title = match title.trim() {
        "" => first.map_or("Untitled", |chapter| chapter.title.as_str()),
        title => title,
    };

    let mut images: BTreeMap<String, ImageAsset> = BTreeMap::new();
    let mut documents: Vec<Part> = Vec::new();
    // What comes before the first chapter (a title page, a dedication) is still part of the
    // book: it becomes its own first document rather than being dropped.
    let mut parts: Vec<Chapter> = Vec::new();
    if let Some(first) = first.filter(|first| first.start > 0) {
        parts.push(Chapter {
            title: FRONT_MATTER.to_owned(),
            start: 0,
            end: first.start,
            level: None,
        });
    }
    parts.extend(chapters.iter().cloned());
    for chapter in parts {
        let html = chapter_html(document, &chapter, Some("../images/"));
        if chapter.title == FRONT_MATTER
            && chapter.level.is_none()
            && !has_content(&html.body)
            && html.images.is_empty()
        {
            continue;
        }
        images.extend(
            html.images
                .into_iter()
                .map(|image| (image.name.clone(), image)),
        );
        let heading = match chapter.level {
            Some(_) => format!("<h1>{}</h1>\n", escape(&chapter.title)),
            None => String::new(),
        };
        documents.push(Part {
            name: format!("text/chapter-{:04}.xhtml", documents.len() + 1),
            title: chapter.title,
            body: heading + &html.body,
            level: chapter.level.unwrap_or(1),
        });
    }

    // A stable identifier: the same book bytes produce the same EPUB.
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    title.hash(&mut hasher);
    for part in &documents {
        part.body.hash(&mut hasher);
    }
    let identifier = format!("urn:libertum:{:016x}", hasher.finish());
    let modified = Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let language = match language.trim() {
        "" => "en-GB",
        language => language,
    };
    // EPUB 3 cover art: the first image in the book becomes the cover. The package marks
    // it with properties="cover-image" and a legacy meta name="cover" for readers that
    // still look for the EPUB 2 form.
    let cover = images.keys().next();

    let mut manifest = String::from(
        "    <item id=\"nav\" href=\"nav.xhtml\" media-type=\"application/xhtml+xml\" properties=\"nav\"/>\n",
    );
    manifest.push_str("    <item id=\"css\" href=\"style.css\" media-type=\"text/css\"/>\n");
    if cover.is_some() {
        manifest.push_str(
            "    <item id=\"cover\" href=\"text/cover.xhtml\" media-type=\"application/xhtml+xml\"/>\n",
        );
    }
    for (index, part) in documents.iter().enumerate() {
        manifest.push_str(&format!(
            "    <item id=\"text-{}\" href=\"{}\" media-type=\"application/xhtml+xml\"/>\n",
            index + 1,
            escape(&part.name)
        ));
    }
    for (index, (name, image)) in images.iter().enumerate() {
        let properties = match index {
            0 => " properties=\"cover-image\"",
            _ => "",
        };
        manifest.push_str(&format!(
            "    <item id=\"image-{}\" href=\"images/{}\" media-type=\"{}\"{properties}/>\n",
            index + 1,
            escape(name),
            image.mime
        ));
    }
    let mut spine = String::new();
    let mut cover_meta = "";
    if cover.is_some() {
        spine.push_str("    <itemref idref=\"cover\"/>\n");
        cover_meta = "    <meta name=\"cover\" content=\"image-1\"/>\n";
    }
    for number in 1..=documents.len() {
        spine.push_str(&format!("    <itemref idref=\"text-{number}\"/>\n"));
    }
    let package = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
<package xmlns=\"http://www.idpf.org/2007/opf\" version=\"3.0\" unique-identifier=\"bookid\" xml:lang=\"{language}\">\n\
  <metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\n\
    <dc:identifier id=\"bookid\">{identifier}</dc:identifier>\n\
    <dc:title>{title}</dc:title>\n\
    <dc:language>{language}</dc:language>\n\
    <meta property=\"dcterms:modified\">{modified}</meta>\n\
{cover_meta}  </metadata>\n\
  <manifest>\n{manifest}  </manifest>\n\
  <spine>\n{spine}  </spine>\n\
</package>\n",
        title = escape(title),
        language = escape(language),
    );

    let nav_items = nav_list(&documents);
    let nav = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
<!DOCTYPE html>\n\
<html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\" lang=\"{language}\" xml:lang=\"{language}\">\n\
<head><meta charset=\"utf-8\"/><title>{title}</title><link rel=\"stylesheet\" type=\"text/css\" href=\"style.css\"/></head>\n\
<body>\n\
  <nav epub:type=\"toc\" id=\"toc\">\n\
    <h1>Contents</h1>\n\
    {nav_items}\
  </nav>\n\
</body>\n\
</html>\n",
        title = escape(title),
    );

    let page = |title: &str, body: &str| {
        format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
<!DOCTYPE html>\n\
<html xmlns=\"http://www.w3.org/1999/xhtml\" lang=\"{language}\" xml:lang=\"{language}\">\n\
<head><meta charset=\"utf-8\"/><title>{title}</title><link rel=\"stylesheet\" type=\"text/css\" href=\"../style.css\"/></head>\n\
<body>{body}</body>\n\
</html>\n",
            title = escape(title),
        )
    };
    let mut zip = ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let mut add = |name: &str, method: CompressionMethod, bytes: &[u8]| -> Result<(), EpubError> {
        let options = SimpleFileOptions::default()
            .compression_method(method)
            .last_modified_time(zip::DateTime::default());
        zip.start_file(name, options)?;
        Ok(zip.write_all(bytes)?)
    };
    let deflated = CompressionMethod::Deflated;
    // EPUB requires the mimetype entry first, stored, with no extra fields.
    add(
        "mimetype",
        CompressionMethod::Stored,
        b"application/epub+zip",
    )?;
    add("META-INF/container.xml", deflated, CONTAINER.as_bytes())?;
    add("OEBPS/content.opf", deflated, package.as_bytes())?;
    add("OEBPS/nav.xhtml", deflated, nav.as_bytes())?;
    if let Some(cover) = cover {
        let picture = format!("<img src=\"../images/{}\" alt=\"Cover\"/>", escape(cover));
        add(
            "OEBPS/text/cover.xhtml",
            deflated,
            page(title, &picture).as_bytes(),
        )?;
    }
    add("OEBPS/style.css", deflated, STYLE.as_bytes())?;
    for part in &documents {
        let xhtml = page(&part.title, &format!("\n{}", part.body));
        add(&format!("OEBPS/{}", part.name), deflated, xhtml.as_bytes())?;
    }
    for (name, image) in &images {
        add(&format!("OEBPS/images/{name}"), deflated, &image.bytes)?;
    }
    Ok(zip.finish()?.into_inner())
}

const CONTAINER: &str = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
<container version=\"1.0\" xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\">\n\
  <rootfiles>\n\
    <rootfile full-path=\"OEBPS/content.opf\" media-type=\"application/oebps-package+xml\"/>\n\
  </rootfiles>\n\
</container>\n";

const STYLE: &str = "body { font-family: serif; line-height: 1.5; margin: 0 5%; }\n\
h1 { font-size: 1.5em; margin: 1.2em 0 0.8em; }\n\
h2, h3, h4, h5, h6 { font-size: 1.15em; margin: 1em 0 0.6em; }\n\
p { margin: 0 0 0.7em; text-indent: 0; }\n\
blockquote { margin: 0.8em 1.5em; font-style: italic; }\n\
ul, ol { margin: 0.6em 0 0.8em 1.4em; }\n\
table { border-collapse: collapse; margin: 0.8em 0; }\n\
td { border: 1px solid #999; padding: 0.2em 0.4em; vertical-align: top; }\n\
img { max-width: 100%; height: auto; }\n\
hr { border: 0; border-top: 1px solid #999; margin: 1.2em 0; }\n";

/// Whether an XHTML body holds any text, table or picture (empty paragraphs do not count).
fn has_content(body: &str) -> bool {
    if body.contains("<img") || body.contains("<table") {
        return true;
    }
    let mut in_tag = false;
    for character in body.chars() {
        match character {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag && !c.is_whitespace() => return true,
            _ => {}
        }
    }
    false
}

/// Title of the part of the book before its first chapter heading.
const FRONT_MATTER: &str = "Front matter";

/// The navigation list: chapters nested under the heading above them that has a lower level,
/// so a book with parts and chapters shows them as a tree.
fn nav_list(documents: &[Part]) -> String {
    let mut out = String::new();
    // The levels of the lists currently open, innermost last.
    let mut open: Vec<u8> = Vec::new();
    for part in documents {
        while open.last().is_some_and(|top| part.level < *top) {
            out.push_str("</li>\n</ol>\n");
            open.pop();
        }
        match open.last() {
            Some(top) if part.level == *top => out.push_str("</li>\n"),
            top => {
                out.push_str(if top.is_some() { "\n<ol>\n" } else { "<ol>\n" });
                open.push(part.level);
            }
        }
        let (name, title) = (escape(&part.name), escape(&part.title));
        out.push_str(&format!("<li><a href=\"{name}\">{title}</a>"));
    }
    out + &"</li>\n</ol>\n".repeat(open.len())
}
