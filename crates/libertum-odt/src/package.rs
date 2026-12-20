//! The ODF package: every zip entry, kept in its original order (PLAN §6.1, §6.3).
//!
//! Parts the importer does not understand are never dropped: they stay in this list and are
//! written back on save, byte for byte. Only `content.xml` and `styles.xml` are replaced.
//!
//! ODF packaging adds one hard rule: the `mimetype` entry is the first entry in the zip and
//! is stored without compression. [`Package::write_odf`] enforces it on every save, even for
//! a package that arrived with the entry compressed or in the wrong place.

use libertum_formats_common::package::ZipPackage;

use crate::{MIME_TEXT, OdtError};

#[derive(Clone, Debug, Default)]
pub(crate) struct Package(ZipPackage);

impl Package {
    pub fn read(bytes: &[u8]) -> Result<Self, OdtError> {
        Ok(Self(ZipPackage::read(bytes)?))
    }

    pub fn get(&self, name: &str) -> Option<&[u8]> {
        self.0.get(name)
    }

    /// The UTF-8 text of a part, with a byte-order mark removed.
    pub fn text(&self, name: &str) -> Option<String> {
        self.0.text(name)
    }

    pub fn contains(&self, name: &str) -> bool {
        self.0.contains(name)
    }

    /// Every part name, in package order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.0.names()
    }

    pub fn set(&mut self, name: &str, bytes: Vec<u8>) {
        self.0.set(name, bytes);
    }

    pub fn remove(&mut self, name: &str) {
        self.0.remove(name);
    }

    pub fn set_text(&mut self, name: &str, text: String) {
        self.0.set_text(name, text);
    }

    /// Writes the package with ODF's packaging rules applied.
    pub fn write_odf(&self) -> Result<Vec<u8>, OdtError> {
        Ok(self.0.write(Some(("mimetype", MIME_TEXT.as_bytes())))?)
    }
}
