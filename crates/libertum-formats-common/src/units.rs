//! Lengths as the formats write them. The model stores everything in points.
//!
//! ODF (and CSS) lengths carry a unit suffix: `12pt`, `2.5cm`, `1in`. DOCX uses twips, which
//! its importer converts itself. [`parse`] is lenient about whitespace and accepts a bare
//! number as points. [`format`] always writes points so a round trip is exact.

/// Points per inch, as both formats define it.
pub const PT_PER_IN: f32 = 72.0;
/// Points per centimetre.
pub const PT_PER_CM: f32 = PT_PER_IN / 2.54;
/// Points per millimetre.
pub const PT_PER_MM: f32 = PT_PER_IN / 25.4;
/// Points per pica (1/6 in).
pub const PT_PER_PC: f32 = 12.0;
/// Points per CSS pixel (96 dpi).
pub const PT_PER_PX: f32 = PT_PER_IN / 96.0;

/// Parses an ODF/CSS length into points. Returns `None` for an empty or malformed value, or
/// for a percentage (callers that allow percentages handle them first).
pub fn parse(value: &str) -> Option<f32> {
    let value = value.trim();
    if value.is_empty() || value.ends_with('%') {
        return None;
    }
    let split = value
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+')))
        .unwrap_or(value.len());
    let (number, unit) = value.split_at(split);
    let number: f32 = number.trim().parse().ok()?;
    if !number.is_finite() {
        return None;
    }
    let factor = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "pt" => 1.0,
        "cm" => PT_PER_CM,
        "mm" => PT_PER_MM,
        "in" => PT_PER_IN,
        "pc" => PT_PER_PC,
        "px" => PT_PER_PX,
        // A unit this crate does not know is a failure rather than a silent point value.
        _ => return None,
    };
    Some(number * factor)
}

/// Parses a percentage (`160%` or `1.6`) as a factor (`1.6`). Used for relative font sizes
/// and line heights.
pub fn parse_percent(value: &str) -> Option<f32> {
    let value = value.trim();
    let (number, scale) = match value.strip_suffix('%') {
        Some(percent) => (percent.trim(), 100.0),
        None => (value, 1.0),
    };
    let number: f32 = number.parse().ok()?;
    number.is_finite().then_some(number / scale)
}

/// Formats a number for an attribute. Whole numbers stay short. Other values use the shortest
/// decimal form that parses back to the same `f32`, so a round trip never drifts.
pub fn number(value: f32) -> String {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 1.0e9 {
        (value as i64).to_string()
    } else {
        value.to_string()
    }
}

/// Formats points for an attribute (see [`number`]).
pub fn format(points: f32) -> String {
    number(points) + "pt"
}

/// Finds the closest standard paper size to `(width_pt, height_pt)` (orientation-insensitive)
/// and returns `(paper, L1_delta_pt)`.
pub fn nearest_paper(width_pt: f32, height_pt: f32) -> (libertum_model::PaperSize, f32) {
    let long_short = |w: f32, h: f32| if w >= h { (w, h) } else { (h, w) };
    let (long, short) = long_short(width_pt, height_pt);
    let mut best = (libertum_model::PaperSize::A4, f32::MAX);
    for paper in libertum_model::PaperSize::ALL {
        let (w, h) = paper.points();
        let (paper_long, paper_short) = long_short(w, h);
        let delta = (paper_long - long).abs() + (paper_short - short).abs();
        if delta < best.1 {
            best = (paper, delta);
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_every_supported_unit() {
        assert_eq!(parse("72pt"), Some(72.0));
        assert_eq!(parse("1in"), Some(72.0));
        assert!((parse("2.54cm").unwrap() - 72.0).abs() < 0.01);
        assert!((parse("25.4mm").unwrap() - 72.0).abs() < 0.01);
        assert_eq!(parse("6pc"), Some(72.0));
        assert_eq!(parse("96px"), Some(72.0));
        assert_eq!(parse(" 36 pt "), Some(36.0));
        assert_eq!(parse("36"), Some(36.0), "bare numbers are points");
        assert_eq!(parse("160%"), None, "percentages are not lengths");
        assert_eq!(parse("bad"), None);
        assert_eq!(parse("12zz"), None);
        assert_eq!(parse(""), None);
    }

    #[test]
    fn percent_parsing() {
        assert_eq!(parse_percent("160%"), Some(1.6));
        assert_eq!(parse_percent("1.5"), Some(1.5));
        assert_eq!(parse_percent("x"), None);
    }

    #[test]
    fn formatting_round_trips_through_parse() {
        for value in [0.0, 1.0, 12.0, 35.5, 28.800_001, 595.276, 841.89] {
            let text = format(value);
            let back = parse(&text).expect("parse own output");
            assert_eq!(back, value, "{value} -> {text} -> {back}");
        }
        assert_eq!(format(36.0), "36pt");
        assert_eq!(format(35.5), "35.5pt");
    }
}
