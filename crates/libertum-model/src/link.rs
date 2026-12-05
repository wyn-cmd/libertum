//! Hyperlinks: a range of a paragraph's text that opens an address.
//!
//! The address is kept as the document gave it (an `https:` URL, a `mailto:` address, a file
//! path, or `#name` for a bookmark in the same document). Whether Libertum opens it is decided
//! by [`Link::is_openable`], never by the format that carried it.

use std::ops::Range;

/// The colour link text is drawn and written in (Word's default hyperlink blue).
pub const LINK_COLOUR: [u8; 4] = [5, 99, 193, 255];

/// A hyperlink over part of a paragraph's text.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Link {
    /// The bytes of the paragraph's text that act as the link.
    pub range: Range<usize>,
    /// Where the link goes. Never empty.
    pub url: String,
    /// The tooltip (Markdown title, Word screen tip). Often empty.
    #[serde(default)]
    pub title: String,
}

impl Link {
    pub fn new(range: Range<usize>, url: impl Into<String>) -> Self {
        Self {
            range,
            url: url.into(),
            title: String::new(),
        }
    }

    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }

    /// The name of the bookmark an internal link (`#name`) points at.
    pub fn bookmark(&self) -> Option<&str> {
        self.url.strip_prefix('#').filter(|name| !name.is_empty())
    }

    /// True for an address the app may hand to the system: `http`, `https` or `mailto`.
    /// Other schemes (`file:`, `javascript:`, custom handlers) are kept in the file but never
    /// opened from a click.
    pub fn is_openable(&self) -> bool {
        let lower = self.url.trim().to_ascii_lowercase();
        lower.starts_with("https://")
            || lower.starts_with("http://")
            || lower.starts_with("mailto:")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_and_mail_addresses_open() {
        assert!(Link::new(0..1, "https://example.org/a").is_openable());
        assert!(Link::new(0..1, " HTTP://example.org").is_openable());
        assert!(Link::new(0..1, "mailto:a@example.org").is_openable());
        assert!(!Link::new(0..1, "file:///etc/passwd").is_openable());
        assert!(!Link::new(0..1, "javascript:alert(1)").is_openable());
        assert!(!Link::new(0..1, "#chapter-2").is_openable());
    }

    #[test]
    fn a_hash_address_names_a_bookmark() {
        assert_eq!(Link::new(0..1, "#chapter-2").bookmark(), Some("chapter-2"));
        assert_eq!(Link::new(0..1, "#").bookmark(), None);
        assert_eq!(Link::new(0..1, "https://x.org").bookmark(), None);
    }
}
