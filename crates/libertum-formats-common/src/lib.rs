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

/// The byte two hexadecimal digits stand for.
pub fn hex_byte(high: u8, low: u8) -> Option<u8> {
    let digit = |byte: u8| char::from(byte).to_digit(16);
    Some((digit(high)? * 16 + digit(low)?) as u8)
}

/// Decodes `%XX` escapes to bytes. Malformed escapes are kept as written.
pub fn percent_decode_bytes(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, tail @ ..] = rest {
        let escaped = match tail {
            [high, low, after @ ..] if *first == b'%' => hex_byte(*high, *low).zip(Some(after)),
            _ => None,
        };
        let (byte, after) = escaped.unwrap_or((*first, tail));
        out.push(byte);
        rest = after;
    }
    out
}

/// Decodes `%XX` escapes as UTF-8 text (lossy). Malformed escapes are kept as written.
pub fn percent_decode(text: &str) -> String {
    String::from_utf8_lossy(&percent_decode_bytes(text)).into_owned()
}
