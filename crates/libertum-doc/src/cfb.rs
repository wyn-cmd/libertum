//! A reader for the OLE compound file container that holds a Word 97-2003 document.
//!
//! Only reading, and only what a `.doc` needs: the header, the sector chains (FAT and mini FAT)
//! and the directory, so a named stream can be pulled out as bytes.

const SIGNATURE: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
const END_OF_CHAIN: u32 = 0xFFFF_FFFE;
const FREE: u32 = 0xFFFF_FFFF;
/// Sector numbers from here up are special (FAT, DIFAT, end of chain, free).
const MAX_REGULAR: u32 = 0xFFFF_FFFA;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CfbError {
    #[error("not an OLE compound file")]
    NotCompound,
    #[error("the compound file is damaged: {0}")]
    Damaged(&'static str),
}

struct Entry {
    name: String,
    kind: u8,
    start: u32,
    size: u64,
}

pub struct Cfb<'a> {
    data: &'a [u8],
    shift: u32,
    mini_shift: u32,
    mini_cutoff: u64,
    fat: Vec<u32>,
    mini_fat: Vec<u32>,
    entries: Vec<Entry>,
    mini_stream: Vec<u8>,
}

fn u16_at(data: &[u8], at: usize) -> u16 {
    data.get(at..at + 2)
        .map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}

fn u32_at(data: &[u8], at: usize) -> u32 {
    data.get(at..at + 4)
        .map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

impl<'a> Cfb<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Self, CfbError> {
        if data.len() < 512 || data[..8] != SIGNATURE {
            return Err(CfbError::NotCompound);
        }
        let shift = u32::from(u16_at(data, 0x1E));
        let mini_shift = u32::from(u16_at(data, 0x20));
        if !(7..=16).contains(&shift) || !(2..=shift).contains(&mini_shift) {
            return Err(CfbError::Damaged("sector size"));
        }
        let mut cfb = Cfb {
            data,
            shift,
            mini_shift,
            mini_cutoff: u64::from(u32_at(data, 0x38)),
            fat: Vec::new(),
            mini_fat: Vec::new(),
            entries: Vec::new(),
            mini_stream: Vec::new(),
        };
        let sector_count = (data.len() >> shift) as u32;
        // The FAT's own sectors: 109 in the header, more through the DIFAT chain.
        let mut fat_sectors: Vec<u32> = (0..109)
            .map(|i| u32_at(data, 0x4C + i * 4))
            .take_while(|s| *s <= MAX_REGULAR)
            .collect();
        let mut difat = u32_at(data, 0x44);
        let per_sector = (1usize << shift) / 4 - 1;
        let mut guard = 0;
        while difat <= MAX_REGULAR && guard < sector_count {
            let base = cfb.sector_offset(difat)?;
            for i in 0..per_sector {
                let s = u32_at(data, base + i * 4);
                if s <= MAX_REGULAR {
                    fat_sectors.push(s);
                }
            }
            difat = u32_at(data, base + per_sector * 4);
            guard += 1;
        }
        for sector in fat_sectors {
            let base = cfb.sector_offset(sector)?;
            let end = base + (1usize << shift);
            let chunk = data.get(base..end).ok_or(CfbError::Damaged("FAT sector"))?;
            cfb.fat.extend(
                chunk
                    .chunks_exact(4)
                    .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])),
            );
        }
        let directory = cfb.chain(u32_at(data, 0x30))?;
        for entry in directory.chunks_exact(128) {
            let name_len = usize::from(u16_at(entry, 0x40)).min(64);
            let units: Vec<u16> = entry[..name_len.saturating_sub(2)]
                .chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect();
            cfb.entries.push(Entry {
                name: String::from_utf16_lossy(&units),
                kind: entry[0x42],
                start: u32_at(entry, 0x74),
                size: u64::from(u32_at(entry, 0x78)) | (u64::from(u32_at(entry, 0x7C)) << 32),
            });
        }
        let root = cfb
            .entries
            .iter()
            .find(|e| e.kind == 5)
            .ok_or(CfbError::Damaged("no root entry"))?;
        let (root_start, root_size) = (root.start, root.size);
        let mut mini_stream = cfb.chain(root_start)?;
        mini_stream.truncate(usize::try_from(root_size).unwrap_or(usize::MAX));
        cfb.mini_stream = mini_stream;
        let mini_fat = cfb.chain(u32_at(data, 0x3C))?;
        cfb.mini_fat = mini_fat
            .chunks_exact(4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect();
        Ok(cfb)
    }

    fn sector_offset(&self, sector: u32) -> Result<usize, CfbError> {
        let offset = (u64::from(sector) + 1) << self.shift;
        usize::try_from(offset).map_err(|_| CfbError::Damaged("sector number"))
    }

    /// The bytes of the sector chain that starts at `start` (whole sectors).
    fn chain(&self, start: u32) -> Result<Vec<u8>, CfbError> {
        let mut out = Vec::new();
        let mut sector = start;
        let mut steps = 0usize;
        let size = 1usize << self.shift;
        while sector <= MAX_REGULAR {
            let base = self.sector_offset(sector)?;
            let chunk = self
                .data
                .get(base..base + size)
                .ok_or(CfbError::Damaged("a sector lies past the end of the file"))?;
            out.extend_from_slice(chunk);
            sector = *self
                .fat
                .get(sector as usize)
                .ok_or(CfbError::Damaged("chain leaves the FAT"))?;
            steps += 1;
            if steps > self.fat.len() + 1 {
                return Err(CfbError::Damaged("a sector chain loops"));
            }
        }
        if sector != END_OF_CHAIN && sector != FREE {
            return Err(CfbError::Damaged("a sector chain ends badly"));
        }
        Ok(out)
    }

    fn mini_chain(&self, start: u32) -> Result<Vec<u8>, CfbError> {
        let mut out = Vec::new();
        let mut sector = start;
        let size = 1usize << self.mini_shift;
        let mut steps = 0usize;
        while sector <= MAX_REGULAR {
            let base = (sector as usize) << self.mini_shift;
            let chunk = self
                .mini_stream
                .get(base..base + size)
                .ok_or(CfbError::Damaged("a mini sector lies past the end"))?;
            out.extend_from_slice(chunk);
            sector = *self
                .mini_fat
                .get(sector as usize)
                .ok_or(CfbError::Damaged("chain leaves the mini FAT"))?;
            steps += 1;
            if steps > self.mini_fat.len() + 1 {
                return Err(CfbError::Damaged("a mini chain loops"));
            }
        }
        Ok(out)
    }

    /// The names and sizes of the streams in the file.
    pub fn streams(&self) -> Vec<(String, u64)> {
        self.entries
            .iter()
            .filter(|e| e.kind == 2)
            .map(|e| (e.name.clone(), e.size))
            .collect()
    }

    /// The stream called `name`, if the file has one.
    pub fn stream(&self, name: &str) -> Result<Option<Vec<u8>>, CfbError> {
        let Some(entry) = self.entries.iter().find(|e| e.kind == 2 && e.name == name) else {
            return Ok(None);
        };
        let mut bytes = if entry.size < self.mini_cutoff {
            self.mini_chain(entry.start)?
        } else {
            self.chain(entry.start)?
        };
        bytes.truncate(usize::try_from(entry.size).unwrap_or(usize::MAX));
        Ok(Some(bytes))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Builds a small compound file (512-byte sectors) holding `streams`, for the tests.
    pub fn build(streams: &[(&str, &[u8])]) -> Vec<u8> {
        const SECTOR: usize = 512;
        const MINI: usize = 64;
        let mut mini_data: Vec<u8> = Vec::new();
        let mut mini_fat: Vec<u32> = Vec::new();
        let mut big: Vec<(usize, &[u8])> = Vec::new();
        // (name, start, size)
        let mut dir: Vec<(String, u32, usize)> = Vec::new();
        for (name, bytes) in streams {
            if bytes.len() < 4096 {
                let start = mini_fat.len() as u32;
                let count = bytes.len().div_ceil(MINI).max(1);
                for i in 0..count {
                    mini_fat.push(if i + 1 == count {
                        END_OF_CHAIN
                    } else {
                        start + i as u32 + 1
                    });
                }
                let mut padded = bytes.to_vec();
                padded.resize(count * MINI, 0);
                mini_data.extend(padded);
                dir.push(((*name).to_owned(), start, bytes.len()));
            } else {
                big.push((dir.len(), bytes));
                dir.push(((*name).to_owned(), 0, bytes.len()));
            }
        }
        // Layout: sector 0 FAT, 1 directory, 2 mini FAT, 3.. mini stream, then big streams.
        let mini_sectors = mini_data.len().div_ceil(SECTOR);
        let mut next = 3 + mini_sectors as u32;
        let mut fat = vec![FREE; 128];
        fat[0] = 0xFFFF_FFFD;
        fat[1] = END_OF_CHAIN;
        fat[2] = END_OF_CHAIN;
        for i in 0..mini_sectors {
            fat[3 + i] = if i + 1 == mini_sectors {
                END_OF_CHAIN
            } else {
                4 + i as u32
            };
        }
        let mut big_data: Vec<u8> = Vec::new();
        for (index, bytes) in &big {
            let count = bytes.len().div_ceil(SECTOR);
            dir[*index].1 = next;
            for i in 0..count {
                fat[next as usize + i] = if i + 1 == count {
                    END_OF_CHAIN
                } else {
                    next + i as u32 + 1
                };
            }
            let mut padded = bytes.to_vec();
            padded.resize(count * SECTOR, 0);
            big_data.extend(padded);
            next += count as u32;
        }
        let mut file = vec![0u8; SECTOR];
        file[..8].copy_from_slice(&SIGNATURE);
        file[0x18..0x1A].copy_from_slice(&0x3Eu16.to_le_bytes());
        file[0x1A..0x1C].copy_from_slice(&3u16.to_le_bytes());
        file[0x1C..0x1E].copy_from_slice(&0xFFFEu16.to_le_bytes());
        file[0x1E..0x20].copy_from_slice(&9u16.to_le_bytes());
        file[0x20..0x22].copy_from_slice(&6u16.to_le_bytes());
        file[0x2C..0x30].copy_from_slice(&1u32.to_le_bytes());
        file[0x30..0x34].copy_from_slice(&1u32.to_le_bytes());
        file[0x38..0x3C].copy_from_slice(&4096u32.to_le_bytes());
        file[0x3C..0x40].copy_from_slice(&2u32.to_le_bytes());
        file[0x40..0x44].copy_from_slice(&1u32.to_le_bytes());
        file[0x44..0x48].copy_from_slice(&END_OF_CHAIN.to_le_bytes());
        for i in 0..109 {
            let value = if i == 0 { 0u32 } else { FREE };
            file[0x4C + i * 4..0x50 + i * 4].copy_from_slice(&value.to_le_bytes());
        }
        file.extend(fat.iter().flat_map(|v| v.to_le_bytes()));
        // Directory: root + streams, 4 entries per sector (this helper keeps it to one sector).
        let mut directory = vec![0u8; SECTOR];
        let mut put = |slot: usize, name: &str, kind: u8, start: u32, size: usize| {
            let at = slot * 128;
            let units: Vec<u16> = name.encode_utf16().collect();
            for (i, unit) in units.iter().enumerate() {
                directory[at + i * 2..at + i * 2 + 2].copy_from_slice(&unit.to_le_bytes());
            }
            directory[at + 0x40..at + 0x42]
                .copy_from_slice(&(((units.len() + 1) * 2) as u16).to_le_bytes());
            directory[at + 0x42] = kind;
            directory[at + 0x74..at + 0x78].copy_from_slice(&start.to_le_bytes());
            directory[at + 0x78..at + 0x7C].copy_from_slice(&(size as u32).to_le_bytes());
        };
        put(
            0,
            "Root Entry",
            5,
            if mini_data.is_empty() {
                END_OF_CHAIN
            } else {
                3
            },
            mini_data.len(),
        );
        assert!(dir.len() <= 3, "the test helper holds three streams");
        for (i, (name, start, size)) in dir.iter().enumerate() {
            put(i + 1, name, 2, *start, *size);
        }
        file.extend(directory);
        let mut mini_fat_sector = vec![FREE; 128];
        mini_fat_sector[..mini_fat.len()].copy_from_slice(&mini_fat);
        file.extend(mini_fat_sector.iter().flat_map(|v| v.to_le_bytes()));
        let mut padded_mini = mini_data;
        padded_mini.resize(mini_sectors * SECTOR, 0);
        file.extend(padded_mini);
        file.extend(big_data);
        file
    }

    #[test]
    fn small_and_large_streams_are_read_back() {
        let small = b"hello from the mini stream".to_vec();
        let large: Vec<u8> = (0..9000u32).map(|i| (i % 251) as u8).collect();
        let file = build(&[("Small", &small), ("Large", &large)]);
        let cfb = Cfb::parse(&file).expect("parse");
        assert_eq!(
            cfb.stream("Small").expect("read").as_deref(),
            Some(&small[..])
        );
        assert_eq!(
            cfb.stream("Large").expect("read").as_deref(),
            Some(&large[..])
        );
        assert_eq!(cfb.stream("Missing").expect("read"), None);
    }

    #[test]
    fn a_file_that_is_not_compound_is_refused() {
        assert_eq!(
            Cfb::parse(b"PK\x03\x04 not it").err(),
            Some(CfbError::NotCompound)
        );
        let mut damaged = build(&[("A", b"x")]);
        damaged.truncate(700);
        assert!(Cfb::parse(&damaged).is_err());
    }
}
