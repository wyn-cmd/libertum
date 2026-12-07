//! Single property modifiers (SPRMs): the compact records Word uses for every kind of formatting.

/// One modifier: a 16-bit opcode and its operand bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sprm<'a> {
    pub op: u16,
    pub operand: &'a [u8],
}

impl Sprm<'_> {
    pub fn u8_(&self) -> u8 {
        self.operand.first().copied().unwrap_or(0)
    }

    pub fn u16_(&self) -> u16 {
        match self.operand {
            [a, b, ..] => u16::from_le_bytes([*a, *b]),
            _ => 0,
        }
    }

    pub fn i16_(&self) -> i16 {
        self.u16_() as i16
    }

    pub fn u32_(&self) -> u32 {
        match self.operand {
            [a, b, c, d, ..] => u32::from_le_bytes([*a, *b, *c, *d]),
            _ => 0,
        }
    }

    /// The kind of thing the modifier changes: 1 paragraph, 2 character, 3 picture, 4 section,
    /// 5 table.
    pub fn group(&self) -> u8 {
        ((self.op >> 10) & 7) as u8
    }
}

/// The modifiers in a property list. A truncated list ends at the last whole modifier.
pub fn sprms(mut data: &[u8]) -> Vec<Sprm<'_>> {
    let mut out = Vec::new();
    while data.len() >= 3 {
        let op = u16::from_le_bytes([data[0], data[1]]);
        let rest = &data[2..];
        let size = match op >> 13 {
            0 | 1 => 1,
            2 | 4 | 5 => 2,
            3 => 4,
            7 => 3,
            _ => {
                // Variable length: a table definition has a 16-bit length that counts itself,
                // everything else a one-byte length.
                if op == 0xD608 {
                    if rest.len() < 2 {
                        break;
                    }
                    let n = usize::from(u16::from_le_bytes([rest[0], rest[1]]));
                    out.push(Sprm {
                        op,
                        operand: rest.get(2..1 + n.max(1)).unwrap_or_default(),
                    });
                    data = rest.get(1 + n.max(1)..).unwrap_or_default();
                    continue;
                }
                let n = usize::from(rest[0]);
                let Some(operand) = rest.get(1..1 + n) else {
                    break;
                };
                out.push(Sprm { op, operand });
                data = &rest[1 + n..];
                continue;
            }
        };
        let Some(operand) = rest.get(..size) else {
            break;
        };
        out.push(Sprm { op, operand });
        data = &rest[size..];
    }
    out
}

/// A readable name for the modifiers this reader knows (for diagnostics).
pub fn name(op: u16) -> &'static str {
    match op {
        0x0835 => "CFBold",
        0x0836 => "CFItalic",
        0x0837 => "CFStrike",
        0x0838 => "CFOutline",
        0x0839 => "CFShadow",
        0x083A => "CFSmallCaps",
        0x083B => "CFCaps",
        0x083C => "CFVanish",
        0x2A3E => "CKul",
        0x4A43 => "CHps",
        0x4A4F => "CRgFtc0",
        0x4A50 => "CRgFtc1",
        0x4A51 => "CRgFtc2",
        0x4A5E => "CFtcBi",
        0x2A42 => "CIco",
        0x6870 => "CCv",
        0x2A0C => "CHighlight",
        0x2A48 => "CIss",
        0x8840 => "CDxaSpace",
        0x0855 => "CFSpec",
        0x6A03 => "CPicLocation",
        0x4A30 => "CIstd",
        0x0806 => "CFData",
        0x0802 => "CFRMarkDel",
        0x0801 => "CFRMark",
        0x2403 => "PJc",
        0x2461 => "PJc80",
        0x845E => "PDxaLeft",
        0x840F => "PDxaLeft80",
        0x845D => "PDxaRight",
        0x840E => "PDxaRight80",
        0x8460 => "PDxaLeft1",
        0x8411 => "PDxaLeft180",
        0xA413 => "PDyaBefore",
        0xA414 => "PDyaAfter",
        0x6412 => "PDyaLine",
        0x2405 => "PFKeep",
        0x2406 => "PFKeepFollow",
        0x2407 => "PFPageBreakBefore",
        0x2431 => "PFWidowControl",
        0x260A => "PIlvl",
        0x460B => "PIlfo",
        0x2416 => "PFInTable",
        0x2417 => "PFTtp",
        0xC615 => "PChgTabs",
        0x6424 | 0xC64E => "PBrcTop",
        0x6425 | 0xC64F => "PBrcLeft",
        0x6426 | 0xC650 => "PBrcBottom",
        0x6427 | 0xC651 => "PBrcRight",
        0xC64D => "PShd",
        0x4600 => "PIstd",
        0x303E => "PWr",
        0x2640 => "POutLvl",
        0x301D => "SBOrientation",
        0xB01F => "SXaPage",
        0xB020 => "SYaPage",
        0xB021 => "SDxaLeft",
        0xB022 => "SDxaRight",
        0x9023 => "SDyaTop",
        0x9024 => "SDyaBottom",
        0xB025 => "SDzaGutter",
        0xB017 => "SDyaHdrTop",
        0xB018 => "SDyaHdrBottom",
        0x3009 => "SBkc",
        0x300A => "SFTitlePage",
        0x500B => "SCcolumns",
        0x900C => "SDxaColumns",
        0x7030 => "SPgnStart",
        0x703A => "SPgnStart97",
        0x3228 => "SFBiDi",
        0x3229 => "SFRTLGutter",
        0x702B..=0x702E => "SBrc",
        0x522F => "SPgbProp",
        0x3000 => "SFEvenlySpaced",
        0xD202 => "SBrcTop",
        0xD203 => "SBrcLeft",
        0xD204 => "SBrcBottom",
        0xD205 => "SBrcRight",
        0x5033 => "SBrcTop80",
        0x9031 => "SDmPaperReq",
        0x7031 => "SDmBinFirst",
        0x3005 => "SVjc",
        0x3001 => "SFProtected",
        _ => "?",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operands_follow_their_size_class() {
        // CFBold on (1 byte), CHps 24 half points (2 bytes), PDyaLine (4 bytes), PChgTabs (variable).
        let data = [
            0x35, 0x08, 0x01, 0x43, 0x4A, 24, 0, 0x12, 0x64, 0xF0, 0x00, 0x01, 0x00, 0x15, 0xC6,
            0x03, 0xAA, 0xBB, 0xCC,
        ];
        let list = sprms(&data);
        assert_eq!(list.len(), 4);
        assert_eq!((list[0].op, list[0].u8_()), (0x0835, 1));
        assert_eq!((list[1].op, list[1].u16_()), (0x4A43, 24));
        assert_eq!(
            (list[2].op, list[2].i16_(), list[2].group()),
            (0x6412, 240, 1)
        );
        assert_eq!(list[3].operand, &[0xAA, 0xBB, 0xCC]);
        assert_eq!(list[0].group(), 2);
    }

    #[test]
    fn a_truncated_list_stops_at_the_last_whole_modifier() {
        let data = [0x35, 0x08, 0x01, 0x43, 0x4A, 24];
        assert_eq!(sprms(&data).len(), 1);
    }
}
