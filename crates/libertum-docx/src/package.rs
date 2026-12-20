//! The OPC package: every zip entry, kept in its original order (PLAN §6.1).
//!
//! Parts the importer does not understand are never dropped: they stay in this list and are
//! written back on save, byte for byte. Only the parts Libertum rewrites (`document.xml`,
//! `styles.xml`, `numbering.xml`, footnotes and endnotes) are replaced; image parts are only
//! ever added.

use libertum_formats_common::package::ZipPackage;

use crate::DocxError;

/// One relationship of `word/document.xml`.
#[derive(Clone, Debug)]
pub(crate) struct Relationship {
    pub id: String,
    /// The relationship type URI.
    pub kind: String,
    /// The package part it points at; `None` for an external target (a linked file or URL).
    pub part: Option<String>,
    /// The target exactly as written (a URL for an external relationship).
    pub target: String,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Package(ZipPackage);

impl Package {
    pub fn read(bytes: &[u8]) -> Result<Self, DocxError> {
        Ok(Self(ZipPackage::read(bytes)?))
    }

    pub fn get(&self, name: &str) -> Option<&[u8]> {
        self.0.get(name)
    }

    /// The UTF-8 text of a part, with a byte-order mark removed.
    pub fn text(&self, name: &str) -> Option<String> {
        self.0.text(name)
    }

    pub fn contains(&self, name: &str) -> bool {
        self.0.contains(name)
    }

    /// The part a relationship from `document.xml` of the given type points at, when that part
    /// is in the package, falling back to `default` when there is no such relationship.
    ///
    /// Word normally uses `word/footnotes.xml` and `word/endnotes.xml`, but the name is only a
    /// convention; reading and writing it back by relationship keeps unusual packages intact.
    pub fn related_part(&self, type_suffix: &str, default: &str) -> Option<String> {
        if let Some(rels) = self.text("word/_rels/document.xml.rels")
            && let Ok(root) = crate::xml::parse(&rels, "word/_rels/document.xml.rels")
        {
            for relationship in root.children_named("Relationship") {
                let matches = relationship
                    .attr("Type")
                    .is_some_and(|relationship_type| relationship_type.ends_with(type_suffix));
                if !matches {
                    continue;
                }
                if let Some(target) = relationship.attr("Target") {
                    let part = resolve_target(target);
                    if self.contains(&part) {
                        return Some(part);
                    }
                }
            }
        }
        self.contains(default).then(|| default.to_owned())
    }

    /// Every relationship of `word/document.xml`, in file order. An unreadable relationships
    /// part gives an empty list.
    pub fn document_relationships(&self) -> Vec<Relationship> {
        const PART: &str = "word/_rels/document.xml.rels";
        let Some(rels) = self.text(PART) else {
            return Vec::new();
        };
        let Ok(root) = crate::xml::parse(&rels, PART) else {
            return Vec::new();
        };
        root.children_named("Relationship")
            .filter_map(|relationship| {
                let external = relationship
                    .attr("TargetMode")
                    .is_some_and(|mode| mode.eq_ignore_ascii_case("External"));
                Some(Relationship {
                    id: relationship.attr("Id")?.to_owned(),
                    kind: relationship.attr("Type").unwrap_or_default().to_owned(),
                    target: relationship.attr("Target").unwrap_or_default().to_owned(),
                    part: match external {
                        true => None,
                        false => relationship.attr("Target").map(resolve_target),
                    },
                })
            })
            .collect()
    }

    /// The external hyperlink relationships of any part, by id. A part with no relationships
    /// part gives an empty map.
    pub fn part_hyperlinks(&self, part: &str) -> std::collections::HashMap<String, String> {
        let (dir, file) = part.rsplit_once('/').unwrap_or(("", part));
        let name = if dir.is_empty() {
            format!("_rels/{file}.rels")
        } else {
            format!("{dir}/_rels/{file}.rels")
        };
        let Some(rels) = self.text(&name) else {
            return Default::default();
        };
        let Ok(root) = crate::xml::parse(&rels, &name) else {
            return Default::default();
        };
        root.children_named("Relationship")
            .filter(|r| r.attr("Type").is_some_and(|t| t.ends_with("/hyperlink")))
            .filter_map(|r| Some((r.attr("Id")?.to_owned(), r.attr("Target")?.to_owned())))
            .collect()
    }

    pub fn set(&mut self, name: &str, bytes: Vec<u8>) {
        self.0.set(name, bytes);
    }

    /// Drops every entry whose name starts with `prefix`.
    pub fn remove_prefix(&mut self, prefix: &str) {
        self.0.remove_prefix(prefix);
    }

    pub fn set_text(&mut self, name: &str, text: String) {
        self.0.set_text(name, text);
    }

    pub fn write(&self) -> Result<Vec<u8>, DocxError> {
        Ok(self.0.write(None)?)
    }
}

/// Resolves a relationship target against the document part's directory (`word/`).
fn resolve_target(target: &str) -> String {
    let target = target.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    if !target.starts_with('/') {
        parts.push("word");
    }
    for segment in target.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}
