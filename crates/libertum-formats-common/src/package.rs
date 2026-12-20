//! Shared ordered ZIP package container for OPC (DOCX) and ODF (ODT) documents.
//!
//! Entries stay in their original order so parts an importer does not understand are written
//! back byte for byte.

use std::io::{Cursor, Read, Write};

#[derive(Clone, Debug, Default)]
pub struct ZipPackage {
    entries: Vec<(String, Vec<u8>)>,
}

impl ZipPackage {
    pub fn read(bytes: &[u8]) -> Result<Self, zip::result::ZipError> {
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
        let names: Vec<String> = archive
            .file_names()
            .filter_map(|name| name.ok().map(|name| name.into_owned()))
            .filter(|name| !name.ends_with('/'))
            .collect();
        let mut entries = Vec::with_capacity(names.len());
        for name in names {
            let mut file = archive.by_name(&name)?;
            let mut buf = Vec::new();
            file.read_to_end(&mut buf)?;
            entries.push((name, buf));
        }
        Ok(Self { entries })
    }

    pub fn get(&self, name: &str) -> Option<&[u8]> {
        self.entries
            .iter()
            .find(|(entry, _)| entry == name)
            .map(|(_, bytes)| bytes.as_slice())
    }

    /// The UTF-8 text of a part, with a byte-order mark removed.
    pub fn text(&self, name: &str) -> Option<String> {
        let bytes = self.get(name)?;
        let text = String::from_utf8_lossy(bytes);
        Some(text.trim_start_matches('\u{feff}').to_owned())
    }

    pub fn contains(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    /// Every part name, in package order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|(name, _)| name.as_str())
    }

    pub fn set(&mut self, name: &str, bytes: Vec<u8>) {
        match self.entries.iter_mut().find(|(entry, _)| entry == name) {
            Some(entry) => entry.1 = bytes,
            None => self.entries.push((name.to_owned(), bytes)),
        }
    }

    pub fn set_text(&mut self, name: &str, text: String) {
        self.set(name, text.into_bytes());
    }

    pub fn remove(&mut self, name: &str) {
        self.entries.retain(|(entry, _)| entry != name);
    }

    /// Drops every entry whose name starts with `prefix`.
    pub fn remove_prefix(&mut self, prefix: &str) {
        self.entries.retain(|(name, _)| !name.starts_with(prefix));
    }

    /// Writes the package as deflated entries, optionally prepending an uncompressed
    /// `prefix_stored` entry (such as ODF's `mimetype`).
    pub fn write(
        &self,
        prefix_stored: Option<(&str, &[u8])>,
    ) -> Result<Vec<u8>, zip::result::ZipError> {
        let mut buffer = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut buffer);
            if let Some((stored_name, stored_bytes)) = prefix_stored {
                let stored = zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Stored);
                writer.start_file(stored_name, stored)?;
                writer.write_all(stored_bytes)?;
            }
            let deflated = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            for (name, bytes) in &self.entries {
                if prefix_stored.is_some_and(|(stored_name, _)| name == stored_name) {
                    continue;
                }
                writer.start_file(name.as_str(), deflated)?;
                writer.write_all(bytes)?;
            }
            writer.finish()?;
        }
        Ok(buffer.into_inner())
    }
}
