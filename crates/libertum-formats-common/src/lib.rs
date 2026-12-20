//! Code shared by the format crates (PLAN §6.4): XML helpers, lengths and colours.
//!
//! The two document formats both need a small streaming XML reader, the same ODF length
//! syntax (points, centimetres, millimetres, inches, picas, pixels) and straight RGBA colours.
//! Keeping them here stops `libertum-docx` and `libertum-odt` from growing two subtly
//! different copies. It also turns image bytes into the model's `Media` ([`media`]). This crate
//! depends on the model, never on a UI crate.

pub mod colour;
pub mod media;
pub mod package;
pub mod toc;
pub mod units;
pub mod xml;

/// Decodes `%XX` escapes to bytes; malformed escapes are kept as written.
pub fn percent_decode_bytes(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let (Some(h), Some(l)) = (
                (bytes.get(i + 1).copied().unwrap_or(0) as char).to_digit(16),
                (bytes.get(i + 2).copied().unwrap_or(0) as char).to_digit(16),
            )
        {
            out.push((h * 16 + l) as u8);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

/// Decodes `%XX` escapes as UTF-8 text (lossy); malformed escapes are kept as written.
pub fn percent_decode(text: &str) -> String {
    String::from_utf8_lossy(&percent_decode_bytes(text)).into_owned()
}
