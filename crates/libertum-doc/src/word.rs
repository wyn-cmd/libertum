//! The structures of a Word 97-2003 document: the file information block, the piece table that
//! locates the text, the formatting pages, the style sheet, fonts, sections and the
//! header and footer stories. See [MS-DOC].

use crate::cfb::Cfb;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DocError {
    #[error(transparent)]
    Container(#[from] crate::cfb::CfbError),
    #[error("this is not a Word 97-2003 document")]
    NotWord,
    #[error("the document is protected with a password")]
    Encrypted,
    #[error("the document is damaged: {0}")]
    Damaged(&'static str),
    #[error("this Word file is too old to read (Word 6 or 95)")]
    TooOld,
}

fn u16_at(d: &[u8], at: usize) -> u16 {
    d.get(at..at + 2)
        .map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}

fn u32_at(d: &[u8], at: usize) -> u32 {
    d.get(at..at + 4)
        .map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// Character counts of the document's stories.
#[derive(Debug, Clone, Copy, Default)]
pub struct Counts {
    pub text: u32,
    pub footnotes: u32,
    pub headers: u32,
    pub comments: u32,
    pub endnotes: u32,
    pub textboxes: u32,
    pub header_textboxes: u32,
}

/// A stretch of text and the formatting that applies to it, by character position.
#[derive(Debug, Clone)]
pub struct CpRun {
    pub cp0: u32,
    pub cp1: u32,
    pub grpprl: Vec<u8>,
    /// Paragraph runs: the style.
    pub istd: u16,
}

#[derive(Debug, Clone, Default)]
pub struct Std {
    pub name: String,
    /// 1 paragraph, 2 character, 3 table, 4 list.
    pub kind: u8,
    pub base: Option<u16>,
    pub papx: Vec<u8>,
    pub chpx: Vec<u8>,
}

#[derive(Debug, Clone, Default)]
pub struct SectionRaw {
    pub cp0: u32,
    pub cp1: u32,
    pub grpprl: Vec<u8>,
}

/// A shape's anchor in a story (a PlcfSpa entry), positions in twips.
#[derive(Debug, Clone, Copy)]
pub struct Spa {
    pub cp: u32,
    pub spid: u32,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    /// Bits 1-2: horizontal base (0 margin, 1 page, 2 column); bits 3-4: vertical base
    /// (0 margin, 1 page, 2 paragraph).
    pub flags: u16,
}

/// A drawn shape from the OfficeArt records: its type and its property table.
#[derive(Debug, Clone, Default)]
pub struct Shape {
    pub spid: u32,
    /// 1 rectangle, 20 line, 202 text box.
    pub kind: u16,
    pub props: Vec<(u16, u32)>,
}

impl Shape {
    pub fn prop(&self, id: u16) -> Option<u32> {
        self.props.iter().find(|(p, _)| *p == id).map(|(_, v)| *v)
    }

    /// A boolean property that has a "use" bit (bit 16 + n) and a value bit (n).
    pub fn flag(&self, id: u16, bit: u32) -> Option<bool> {
        let v = self.prop(id)?;
        (v & (1 << (16 + bit)) != 0).then_some(v & (1 << bit) != 0)
    }
}

#[derive(Debug, Default)]
pub struct Raw {
    pub spa_main: Vec<Spa>,
    pub spa_hdr: Vec<Spa>,
    pub shapes: Vec<Shape>,
    /// Character positions (within the header text-box story) where each text box starts.
    pub hdr_textbox_cps: Vec<u32>,
    pub text: Vec<u16>,
    pub counts: Counts,
    pub chpx: Vec<CpRun>,
    pub papx: Vec<CpRun>,
    pub styles: Vec<Std>,
    pub fonts: Vec<String>,
    pub sections: Vec<SectionRaw>,
    /// Character positions, within the header story, where each header or footer starts.
    pub hdd: Vec<u32>,
    pub facing_pages: bool,
    /// The style sheet's default font index (ascii).
    pub default_ftc: u16,
    pub pieces: usize,
}

struct Piece {
    cp0: u32,
    cp1: u32,
    /// Byte offset of the text in the WordDocument stream.
    fc: usize,
    width: usize,
}

struct Fib {
    table_stream: &'static str,
    counts: Counts,
    pairs: Vec<(u32, u32)>,
}

impl Fib {
    fn pair(&self, index: usize) -> (usize, usize) {
        self.pairs
            .get(index)
            .map_or((0, 0), |(fc, lcb)| (*fc as usize, *lcb as usize))
    }
}

const PLCF_SED: usize = 6;
const PLCF_HDD: usize = 11;
const PLCF_BTE_CHPX: usize = 12;
const PLCF_BTE_PAPX: usize = 13;
const STTBF_FFN: usize = 15;
const DOP: usize = 31;
const CLX: usize = 33;
const STSHF: usize = 1;
const PLC_SPA_MOM: usize = 40;
const PLC_SPA_HDR: usize = 41;
const DGG_INFO: usize = 50;
const PLCF_HDR_TXBX_TXT: usize = 58;

fn read_fib(w: &[u8]) -> Result<Fib, DocError> {
    if w.len() < 0x40 {
        return Err(DocError::Damaged("the main stream is too short"));
    }
    if u16_at(w, 0) != 0xA5EC {
        return Err(DocError::NotWord);
    }
    let n_fib = u16_at(w, 2);
    if n_fib < 0x00C1 {
        return Err(DocError::TooOld);
    }
    let flags = u16_at(w, 0x0A);
    if flags & 0x0100 != 0 {
        return Err(DocError::Encrypted);
    }
    let table_stream = if flags & 0x0200 != 0 {
        "1Table"
    } else {
        "0Table"
    };
    let mut at = 32;
    let csw = usize::from(u16_at(w, at));
    at += 2 + csw * 2;
    let cslw = usize::from(u16_at(w, at));
    at += 2;
    let lw: Vec<u32> = (0..cslw).map(|i| u32_at(w, at + i * 4)).collect();
    at += cslw * 4;
    let cb_pairs = usize::from(u16_at(w, at));
    at += 2;
    let pairs = (0..cb_pairs)
        .map(|i| (u32_at(w, at + i * 8), u32_at(w, at + i * 8 + 4)))
        .collect();
    let lw = |i: usize| lw.get(i).copied().unwrap_or(0);
    Ok(Fib {
        table_stream,
        counts: Counts {
            text: lw(3),
            footnotes: lw(4),
            headers: lw(5),
            comments: lw(7),
            endnotes: lw(8),
            textboxes: lw(9),
            header_textboxes: lw(10),
        },
        pairs,
    })
}

fn read_pieces(table: &[u8], fc: usize, lcb: usize) -> Result<Vec<Piece>, DocError> {
    let mut at = fc;
    let end = fc + lcb;
    if end > table.len() {
        return Err(DocError::Damaged("the piece table lies outside its stream"));
    }
    // Skip any property-modifier groups that come before the piece table.
    while table.get(at) == Some(&1) {
        at += 3 + usize::from(u16_at(table, at + 1));
    }
    if table.get(at) != Some(&2) {
        return Err(DocError::Damaged("no piece table"));
    }
    let size = u32_at(table, at + 1) as usize;
    let start = at + 5;
    if size < 4 || start + size > table.len() {
        return Err(DocError::Damaged("the piece table is cut short"));
    }
    let n = (size - 4) / 12;
    let mut pieces = Vec::with_capacity(n);
    for i in 0..n {
        let cp0 = u32_at(table, start + i * 4);
        let cp1 = u32_at(table, start + (i + 1) * 4);
        let pcd = start + (n + 1) * 4 + i * 8;
        let raw = u32_at(table, pcd + 2);
        let (fc, width) = if raw & 0x4000_0000 != 0 {
            (((raw & 0x3FFF_FFFF) / 2) as usize, 1)
        } else {
            (raw as usize, 2)
        };
        pieces.push(Piece {
            cp0,
            cp1,
            fc,
            width,
        });
    }
    Ok(pieces)
}

fn cp1252(byte: u8) -> u16 {
    if (0x80..0xA0).contains(&byte) {
        let bytes = [byte];
        let (text, _, _) = encoding_rs::WINDOWS_1252.decode(&bytes);
        text.encode_utf16().next().unwrap_or(0xFFFD)
    } else {
        u16::from(byte)
    }
}

fn read_text(w: &[u8], pieces: &[Piece]) -> Vec<u16> {
    let total = pieces.iter().map(|p| p.cp1).max().unwrap_or(0) as usize;
    let mut text = vec![0u16; total];
    for p in pieces {
        for cp in p.cp0..p.cp1 {
            let at = p.fc + (cp - p.cp0) as usize * p.width;
            let unit = if p.width == 1 {
                w.get(at).map_or(0xFFFD, |b| cp1252(*b))
            } else {
                match w.get(at..at + 2) {
                    Some(b) => u16::from_le_bytes([b[0], b[1]]),
                    None => 0xFFFD,
                }
            };
            if let Some(slot) = text.get_mut(cp as usize) {
                *slot = unit;
            }
        }
    }
    text
}

/// The character positions a stretch of file offsets covers.
fn cp_ranges(
    index: &[(usize, usize, usize)],
    pieces: &[Piece],
    fa: u32,
    fb: u32,
) -> Vec<(u32, u32)> {
    let (fa, fb) = (fa as usize, fb as usize);
    let mut out = Vec::new();
    let mut i = index.partition_point(|(_, end, _)| *end <= fa);
    while let Some(&(start, end, piece)) = index.get(i) {
        if start >= fb {
            break;
        }
        let p = &pieces[piece];
        let (o0, o1) = (fa.max(start), fb.min(end));
        if o0 < o1 {
            let cp = |o: usize| p.cp0 + ((o - start) / p.width) as u32;
            out.push((cp(o0), cp(o1)));
        }
        i += 1;
    }
    out
}

/// Reads the formatting pages listed in a bin table (character or paragraph).
fn read_fkps(
    w: &[u8],
    table: &[u8],
    (fc, lcb): (usize, usize),
    pieces: &[Piece],
    paragraphs: bool,
) -> Vec<CpRun> {
    let mut index: Vec<(usize, usize, usize)> = pieces
        .iter()
        .enumerate()
        .map(|(i, p)| (p.fc, p.fc + (p.cp1 - p.cp0) as usize * p.width, i))
        .collect();
    index.sort_unstable();
    let n = lcb.saturating_sub(4) / 8;
    let mut out = Vec::new();
    for i in 0..n {
        let pn = (u32_at(table, fc + (n + 1) * 4 + i * 4) & 0x3F_FFFF) as usize;
        let Some(page) = w.get(pn * 512..pn * 512 + 512) else {
            continue;
        };
        let count = usize::from(page[511]);
        let fcs = |k: usize| u32_at(page, k * 4);
        for k in 0..count {
            let (fa, fb) = (fcs(k), fcs(k + 1));
            let (istd, grpprl): (u16, Vec<u8>) = if paragraphs {
                let offset =
                    usize::from(page.get((count + 1) * 4 + k * 13).copied().unwrap_or(0)) * 2;
                if offset == 0 || offset >= 511 {
                    (0, Vec::new())
                } else {
                    let cb = usize::from(page[offset]);
                    let (len, from) = if cb == 0 {
                        (
                            usize::from(page.get(offset + 1).copied().unwrap_or(0)) * 2,
                            offset + 2,
                        )
                    } else {
                        (cb * 2 - 1, offset + 1)
                    };
                    match page.get(from..from + len) {
                        Some(data) if data.len() >= 2 => {
                            (u16::from_le_bytes([data[0], data[1]]), data[2..].to_vec())
                        }
                        _ => (0, Vec::new()),
                    }
                }
            } else {
                let offset = usize::from(page.get((count + 1) * 4 + k).copied().unwrap_or(0)) * 2;
                if offset == 0 || offset >= 511 {
                    (0, Vec::new())
                } else {
                    let cb = usize::from(page[offset]);
                    (
                        0,
                        page.get(offset + 1..offset + 1 + cb)
                            .unwrap_or_default()
                            .to_vec(),
                    )
                }
            };
            for (cp0, cp1) in cp_ranges(&index, pieces, fa, fb) {
                out.push(CpRun {
                    cp0,
                    cp1,
                    grpprl: grpprl.clone(),
                    istd,
                });
            }
        }
    }
    out.sort_by_key(|r| r.cp0);
    out
}

fn read_fonts(table: &[u8], (fc, lcb): (usize, usize)) -> Vec<String> {
    let mut out = Vec::new();
    if lcb < 4 || fc + lcb > table.len() {
        return out;
    }
    let count = usize::from(u16_at(table, fc));
    let mut at = fc + 4;
    for _ in 0..count {
        let Some(&cb) = table.get(at) else { break };
        let end = at + 1 + usize::from(cb);
        let name_at = at + 40;
        let units: Vec<u16> = table
            .get(name_at..end.min(table.len()))
            .unwrap_or_default()
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .take_while(|u| *u != 0)
            .collect();
        out.push(String::from_utf16_lossy(&units));
        at = end;
    }
    out
}

fn read_styles(table: &[u8], (fc, lcb): (usize, usize)) -> (Vec<Std>, u16) {
    let mut styles = Vec::new();
    if lcb < 2 || fc + lcb > table.len() {
        return (styles, 0);
    }
    let cb_stshi = usize::from(u16_at(table, fc));
    let stshi = &table[fc + 2..(fc + 2 + cb_stshi).min(table.len())];
    let count = usize::from(u16_at(stshi, 0));
    let base_size = usize::from(u16_at(stshi, 2));
    let default_ftc = u16_at(stshi, 12);
    let mut at = fc + 2 + cb_stshi;
    let end = fc + lcb;
    for _ in 0..count {
        if at + 2 > end {
            break;
        }
        let cb_std = usize::from(u16_at(table, at));
        at += 2;
        if cb_std == 0 {
            styles.push(Std::default());
            continue;
        }
        let Some(std) = table.get(at..at + cb_std) else {
            break;
        };
        at += cb_std;
        let word1 = u16_at(std, 2);
        let kind = (word1 & 0xF) as u8;
        let base = match word1 >> 4 {
            0xFFF => None,
            b => Some(b),
        };
        let cupx = usize::from(u16_at(std, 4) & 0xF);
        let mut p = base_size.min(std.len());
        let cch = usize::from(u16_at(std, p));
        let name_units: Vec<u16> = std
            .get(p + 2..p + 2 + cch * 2)
            .unwrap_or_default()
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        p += 2 + cch * 2 + 2;
        let mut upx: Vec<&[u8]> = Vec::new();
        for _ in 0..cupx {
            if p % 2 == 1 {
                p += 1;
            }
            let len = usize::from(u16_at(std, p));
            upx.push(std.get(p + 2..p + 2 + len).unwrap_or_default());
            p += 2 + len;
        }
        let (papx, chpx) = match kind {
            1 => (
                upx.first()
                    .map_or(Vec::new(), |u| u.get(2..).unwrap_or_default().to_vec()),
                upx.get(1).map_or(Vec::new(), |u| u.to_vec()),
            ),
            2 => (Vec::new(), upx.first().map_or(Vec::new(), |u| u.to_vec())),
            _ => (Vec::new(), Vec::new()),
        };
        styles.push(Std {
            name: String::from_utf16_lossy(&name_units),
            kind,
            base,
            papx,
            chpx,
        });
    }
    (styles, default_ftc)
}

fn read_sections(w: &[u8], table: &[u8], (fc, lcb): (usize, usize)) -> Vec<SectionRaw> {
    let mut out = Vec::new();
    if lcb < 4 || fc + lcb > table.len() {
        return out;
    }
    let n = (lcb - 4) / 16;
    for i in 0..n {
        let cp0 = u32_at(table, fc + i * 4);
        let cp1 = u32_at(table, fc + (i + 1) * 4);
        let sed = fc + (n + 1) * 4 + i * 12;
        let fc_sepx = u32_at(table, sed + 2);
        let grpprl = if fc_sepx == 0xFFFF_FFFF {
            Vec::new()
        } else {
            let at = fc_sepx as usize;
            let cb = usize::from(u16_at(w, at));
            w.get(at + 2..at + 2 + cb).unwrap_or_default().to_vec()
        };
        out.push(SectionRaw { cp0, cp1, grpprl });
    }
    out
}

pub fn read(bytes: &[u8]) -> Result<Raw, DocError> {
    let cfb = Cfb::parse(bytes)?;
    let word = cfb.stream("WordDocument")?.ok_or(DocError::NotWord)?;
    let fib = read_fib(&word)?;
    let table = cfb
        .stream(fib.table_stream)?
        .ok_or(DocError::Damaged("the table stream is missing"))?;
    let (clx, clx_len) = fib.pair(CLX);
    let pieces = read_pieces(&table, clx, clx_len)?;
    let text = read_text(&word, &pieces);
    let chpx = read_fkps(&word, &table, fib.pair(PLCF_BTE_CHPX), &pieces, false);
    let papx = read_fkps(&word, &table, fib.pair(PLCF_BTE_PAPX), &pieces, true);
    let (styles, default_ftc) = read_styles(&table, fib.pair(STSHF));
    let (hdd_fc, hdd_len) = fib.pair(PLCF_HDD);
    let hdd = (0..hdd_len / 4)
        .map(|i| u32_at(&table, hdd_fc + i * 4))
        .collect();
    let (dop_fc, dop_len) = fib.pair(DOP);
    let facing_pages = dop_len > 0 && table.get(dop_fc).is_some_and(|b| b & 1 != 0);
    Ok(Raw {
        spa_main: read_spa(&table, fib.pair(PLC_SPA_MOM)),
        spa_hdr: read_spa(&table, fib.pair(PLC_SPA_HDR)),
        shapes: read_shapes(&table, fib.pair(DGG_INFO)),
        hdr_textbox_cps: read_cp_list(&table, fib.pair(PLCF_HDR_TXBX_TXT), 22),
        text,
        counts: fib.counts,
        chpx,
        papx,
        styles,
        fonts: read_fonts(&table, fib.pair(STTBF_FFN)),
        sections: read_sections(&word, &table, fib.pair(PLCF_SED)),
        hdd,
        facing_pages,
        default_ftc,
        pieces: pieces.len(),
    })
}

fn i32_at(d: &[u8], at: usize) -> i32 {
    u32_at(d, at) as i32
}

fn read_spa(table: &[u8], (fc, lcb): (usize, usize)) -> Vec<Spa> {
    let mut out = Vec::new();
    if lcb < 4 || fc + lcb > table.len() {
        return out;
    }
    let n = (lcb - 4) / 30;
    for k in 0..n {
        let s = fc + (n + 1) * 4 + k * 26;
        out.push(Spa {
            cp: u32_at(table, fc + k * 4),
            spid: u32_at(table, s),
            left: i32_at(table, s + 4),
            top: i32_at(table, s + 8),
            right: i32_at(table, s + 12),
            bottom: i32_at(table, s + 16),
            flags: u16_at(table, s + 20),
        });
    }
    out
}

fn collect_shapes(
    d: &[u8],
    mut p: usize,
    end: usize,
    out: &mut Vec<Shape>,
    current: &mut Option<Shape>,
) {
    let end = end.min(d.len());
    while p + 8 <= end {
        let version = d[p] & 0xF;
        let inst = (u16::from(d[p]) >> 4) | (u16::from(d[p + 1]) << 4);
        let kind = u16_at(d, p + 2);
        let len = u32_at(d, p + 4) as usize;
        match kind {
            0xF004 => {
                let mut shape = None;
                collect_shapes(d, p + 8, p + 8 + len, out, &mut shape);
                if let Some(s) = shape {
                    out.push(s);
                }
            }
            0xF00A => {
                *current = Some(Shape {
                    spid: u32_at(d, p + 8),
                    kind: inst,
                    props: Vec::new(),
                });
            }
            0xF00B => {
                if let Some(s) = current.as_mut() {
                    for i in 0..usize::from(inst).min(len / 6) {
                        let at = p + 8 + i * 6;
                        s.props.push((u16_at(d, at), u32_at(d, at + 2)));
                    }
                }
            }
            _ if version == 0xF => collect_shapes(d, p + 8, p + 8 + len, out, current),
            _ => {}
        }
        p += 8 + len;
    }
}

fn read_shapes(table: &[u8], (fc, lcb): (usize, usize)) -> Vec<Shape> {
    let mut out = Vec::new();
    if lcb < 8 || fc + lcb > table.len() {
        return out;
    }
    // The drawing group, then each drawing behind a one-byte drawing number.
    let mut p = fc + 8 + u32_at(table, fc + 4) as usize;
    while p + 9 <= fc + lcb {
        p += 1;
        if u16_at(table, p + 2) != 0xF002 {
            break;
        }
        let len = u32_at(table, p + 4) as usize;
        collect_shapes(table, p, p + 8 + len, &mut out, &mut None);
        p += 8 + len;
    }
    out
}

fn read_cp_list(table: &[u8], (fc, lcb): (usize, usize), entry: usize) -> Vec<u32> {
    if lcb < 4 || fc + lcb > table.len() {
        return Vec::new();
    }
    let n = (lcb - 4) / (4 + entry);
    (0..=n).map(|i| u32_at(table, fc + i * 4)).collect()
}
