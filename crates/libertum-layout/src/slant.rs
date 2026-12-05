//! The slant a font declares for its italic face.

/// The italic angle of the font at `index` in `data` (a font file or a collection), in degrees
/// leaning right, from the `post` table. `None` for an upright font or one that cannot be read.
pub fn italic_angle(data: &[u8], index: u32) -> Option<f32> {
    let u16_at = |at: usize| -> Option<usize> {
        Some(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?) as usize)
    };
    let u32_at = |at: usize| -> Option<usize> {
        Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?) as usize)
    };
    // A collection starts with 'ttcf' and lists the offset of each font's table directory.
    let directory = if data.get(0..4)? == b"ttcf" {
        u32_at(12 + 4 * index as usize)?
    } else {
        0
    };
    let tables = u16_at(directory + 4)?;
    for i in 0..tables {
        let record = directory + 12 + 16 * i;
        if data.get(record..record + 4)? == b"post" {
            let offset = u32_at(record + 8)?;
            // italicAngle: a signed 16.16 fixed-point number at byte 4, negative when the
            // text leans right.
            let raw = i32::from_be_bytes(data.get(offset + 4..offset + 8)?.try_into().ok()?);
            let degrees = -(raw as f32) / 65536.0;
            return (degrees.abs() >= 0.5 && degrees.abs() <= 45.0).then_some(degrees);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal font file: one table, `post`, with the given italic angle.
    fn font_with_angle(fixed: i32) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&[0, 1, 0, 0]); // sfnt version
        out.extend_from_slice(&1u16.to_be_bytes()); // one table
        out.extend_from_slice(&[0; 6]);
        out.extend_from_slice(b"post");
        out.extend_from_slice(&[0; 4]); // checksum
        out.extend_from_slice(&28u32.to_be_bytes()); // offset
        out.extend_from_slice(&16u32.to_be_bytes()); // length
        out.extend_from_slice(&[0, 3, 0, 0]); // post version 3.0
        out.extend_from_slice(&fixed.to_be_bytes());
        out.extend_from_slice(&[0; 8]);
        out
    }

    #[test]
    fn a_right_leaning_face_reports_its_angle() {
        let data = font_with_angle(-12 * 65536);
        let angle = italic_angle(&data, 0).expect("an angle");
        assert!((angle - 12.0).abs() < 0.01, "got {angle}");
    }

    #[test]
    fn an_upright_face_or_garbage_has_none() {
        assert_eq!(italic_angle(&font_with_angle(0), 0), None);
        assert_eq!(italic_angle(b"nonsense", 0), None);
        assert_eq!(italic_angle(&[], 0), None);
    }
}
