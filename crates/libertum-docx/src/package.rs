//! The OPC package: every zip entry, kept in its original order (PLAN §6.1).
//!
//! Parts the importer does not understand are never dropped: they stay in this list and are
//! written back on save, byte for byte. Only the parts Libertum rewrites (`document.xml`,
//! `styles.xml`, `numbering.xml`, footnotes and endnotes) are replaced. Image parts are only
//! ever added. This module finds the parts through their relationships.

use std::collections::HashMap;

pub(crate) use libertum_formats_common::package::ZipPackage as Package;
use libertum_model::NoteKind;

use crate::names::note_name;
use crate::xml::{self, XmlNode};

/// The part that holds the relationships of `word/document.xml`.
pub(crate) const DOCUMENT_RELS: &str = "word/_rels/document.xml.rels";

/// One relationship of `word/document.xml`.
pub(crate) struct Relationship {
    pub id: String,
    /// The relationship type URI.
    pub kind: String,
    /// The package part it points at. `None` for an external target (a linked file or URL).
    pub part: Option<String>,
    /// The target exactly as written (a URL for an external relationship).
    pub target: String,
}

/// The root of the relationships part that belongs to `part`. `None` when there is none or it
/// cannot be read.
fn relationships(package: &Package, part: &str) -> Option<XmlNode> {
    let name = match part.rsplit_once('/') {
        Some((dir, file)) => format!("{dir}/_rels/{file}.rels"),
        None => format!("_rels/{part}.rels"),
    };
    xml::parse(&package.text(&name)?, &name).ok()
}

/// The part a relationship from `document.xml` of the given type points at, when that part is in
/// the package, falling back to `default` when there is no such relationship.
///
/// Word normally uses `word/footnotes.xml` and `word/endnotes.xml`, but the name is only a
/// convention. Reading and writing it back by relationship keeps unusual packages intact.
pub(crate) fn related_part(package: &Package, type_suffix: &str, default: &str) -> Option<String> {
    relationships(package, "word/document.xml")
        .iter()
        .flat_map(|root| root.children_named("Relationship"))
        .filter(|r| r.attr("Type").is_some_and(|t| t.ends_with(type_suffix)))
        .filter_map(|r| r.attr("Target").map(resolve_target))
        .find(|part| package.contains(part))
        .or_else(|| package.contains(default).then(|| default.to_owned()))
}

/// The footnotes or endnotes part, if the package has one.
pub(crate) fn notes_part(package: &Package, kind: NoteKind) -> Option<String> {
    let name = note_name(kind);
    related_part(package, &format!("/{name}s"), &format!("word/{name}s.xml"))
}

/// The name of the settings part. Word's usual one when the package has none.
pub(crate) fn settings_part(package: &Package) -> String {
    const DEFAULT: &str = "word/settings.xml";
    related_part(package, "settings", DEFAULT).unwrap_or_else(|| DEFAULT.to_owned())
}

/// Every relationship of `word/document.xml`, in file order. An unreadable relationships part
/// gives an empty list.
pub(crate) fn document_relationships(package: &Package) -> Vec<Relationship> {
    relationships(package, "word/document.xml")
        .iter()
        .flat_map(|root| root.children_named("Relationship"))
        .filter_map(|relationship| {
            let external = relationship
                .attr("TargetMode")
                .is_some_and(|mode| mode.eq_ignore_ascii_case("External"));
            let target = relationship.attr("Target");
            Some(Relationship {
                id: relationship.attr("Id")?.to_owned(),
                kind: relationship.attr("Type").unwrap_or_default().to_owned(),
                part: target.filter(|_| !external).map(resolve_target),
                target: target.unwrap_or_default().to_owned(),
            })
        })
        .collect()
}

/// The root of the header or footer part a `headerReference` or `footerReference` points at.
pub(crate) fn referenced_part(
    package: &Package,
    relationships: &[Relationship],
    reference: &XmlNode,
) -> Option<XmlNode> {
    let id = reference.attr("id")?;
    let relationship = relationships.iter().find(|r| r.id == id)?;
    let part = relationship.part.as_deref()?;
    xml::parse(&package.text(part)?, part).ok()
}

/// The external hyperlink relationships of any part, by id. A part with no relationships part
/// gives an empty map.
pub(crate) fn part_hyperlinks(package: &Package, part: &str) -> HashMap<String, String> {
    relationships(package, part)
        .iter()
        .flat_map(|root| root.children_named("Relationship"))
        .filter(|r| r.attr("Type").is_some_and(|t| t.ends_with("/hyperlink")))
        .filter_map(|r| Some((r.attr("Id")?.to_owned(), r.attr("Target")?.to_owned())))
        .collect()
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
