//! Small text helpers.

pub use libertum_formats_common::xml::escape_attr;
pub use libertum_formats_common::{percent_decode, percent_decode_bytes};

/// Escapes text for an HTML text node.
pub fn escape_text(text: &str) -> String {
    libertum_formats_common::xml::escape_text(text).replace('\u{a0}', "&nbsp;")
}
