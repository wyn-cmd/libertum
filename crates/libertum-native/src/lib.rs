//! The native Libertum document format (`.lbtd`), as specified in
//! `docs/format-libertum-native.md`.
//!
//! A ZIP container:
//!
//! ```text
//! mimetype                 stored, first entry
//! manifest.json            format, version, generator, feature list, part list
//! document.json            the model, one-to-one
//! view.json                pageless and zoom (the interchange formats have nowhere for it)
//! checklist.json           the story checklist. Only written when it has items
//! characters.json          the saved characters and the story's fandoms. Only written when there are some
//! audio.json               the story's music and audio links. Only written when there are some
//! audio/<hash>.<ext>       one entry per distinct audio copy the writer chose to keep
//! media/<hash>.<ext>       one entry per distinct image, named by the model's media hash
//! extensions/<name>        opaque entries a newer build wrote, kept byte for byte
//! ```
//!
//! Saving is deterministic: a fixed entry order, a zeroed timestamp on every entry and maps
//! written in key order, so the same document always saves to the same bytes and a fixture
//! can be compared by hash. Image bytes stay out of `document.json`: the model stores an
//! image's hash there and the bytes live in `media/`, so an edit never rewrites image data.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::{Cursor, Read, Write};
use std::path::Path;
use std::sync::Arc;

use libertum_model::{
    AudioCopy, AudioFormat, Characters, Checklist, Document, Media, Paragraph, Soundtrack,
};
use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipArchive, ZipWriter};

/// What the `mimetype` entry says.
pub const MIMETYPE: &str = "application/vnd.libertum.document";
/// The manifest's `format` field.
pub const FORMAT: &str = "libertum-document";
/// The container version this build writes and the newest it reads.
pub const VERSION: u32 = 1;
/// What the writer lists in the manifest: the features this build actually carries.
pub const FEATURES: [&str; 10] = [
    "pageless",
    "images",
    "notes",
    "bookmarks",
    "cross-references",
    "table-styles",
    "view-state",
    "checklist",
    "characters",
    "audio",
];

#[derive(Debug, thiserror::Error)]
pub enum NativeError {
    #[error("this is not a Libertum document")]
    NotNative,
    #[error(
        "this document was written by a newer Libertum (format {found}, this build reads {VERSION})"
    )]
    TooNew { found: u32 },
    #[error("the document is damaged: {0}")]
    Damaged(String),
    #[error("the image {hash:016x} is missing from the document")]
    MissingMedia { hash: u64 },
    #[error("could not read or write the document: {0}")]
    Io(#[from] std::io::Error),
    #[error("could not read the package: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("could not read the document's content: {0}")]
    Json(#[from] serde_json::Error),
}

/// The view state a document remembers. Optional in the container: a build that does not
/// understand a key keeps the rest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewState {
    /// The document was last read as one endless column.
    pub pageless: bool,
    /// Last zoom, as a percentage (100 is actual size).
    pub zoom_percent: u16,
    /// Where the caret was, so the writer can carry on from there. `None` for a file from before
    /// this was kept, or one whose position no longer exists.
    pub caret: Option<Caret>,
}

/// A caret position: a paragraph's id and a byte offset into its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Caret {
    pub block: u64,
    pub offset: usize,
}

impl Default for ViewState {
    fn default() -> Self {
        Self {
            pageless: false,
            zoom_percent: 100,
            caret: None,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Manifest {
    format: String,
    version: u32,
    generator: String,
    #[serde(default)]
    features: Vec<String>,
    #[serde(default)]
    parts: Vec<String>,
}

/// An open native document: the model, its view state, and anything a newer build added.
#[derive(Debug, Clone)]
pub struct Native {
    document: Document,
    view: ViewState,
    /// The story checklist. Empty for a document that has none, and then not written.
    checklist: Checklist,
    /// The saved characters. Empty for a document that has none, and then not written.
    characters: Characters,
    /// The music and audio links, with any copies kept. Empty for a document with none.
    audio: Soundtrack,
    /// Entries under `extensions/`, kept byte for byte so a save never drops them.
    extensions: BTreeMap<String, Vec<u8>>,
}

impl Native {
    /// A document with the default view state.
    pub fn new(document: Document) -> Self {
        Self::with_view(document, ViewState::default())
    }

    pub fn with_view(document: Document, view: ViewState) -> Self {
        Self {
            document,
            view,
            checklist: Checklist::default(),
            characters: Characters::default(),
            audio: Soundtrack::default(),
            extensions: BTreeMap::new(),
        }
    }

    pub fn document(&self) -> &Document {
        &self.document
    }

    pub fn document_mut(&mut self) -> &mut Document {
        &mut self.document
    }

    pub fn view(&self) -> &ViewState {
        &self.view
    }

    pub fn set_view(&mut self, view: ViewState) {
        self.view = view;
    }

    pub fn checklist(&self) -> &Checklist {
        &self.checklist
    }

    pub fn set_checklist(&mut self, checklist: Checklist) {
        self.checklist = checklist;
    }

    pub fn characters(&self) -> &Characters {
        &self.characters
    }

    pub fn set_characters(&mut self, characters: Characters) {
        self.characters = characters;
    }

    pub fn audio(&self) -> &Soundtrack {
        &self.audio
    }

    pub fn set_audio(&mut self, audio: Soundtrack) {
        self.audio = audio;
    }

    /// Keeps an opaque entry a newer build wrote (also the hook a test uses).
    pub fn insert_extension(&mut self, name: impl Into<String>, bytes: Vec<u8>) {
        self.extensions.insert(name.into(), bytes);
    }

    pub fn extensions(&self) -> impl Iterator<Item = (&str, &[u8])> {
        self.extensions
            .iter()
            .map(|(name, bytes)| (name.as_str(), bytes.as_slice()))
    }

    pub fn open(path: impl AsRef<Path>) -> Result<Self, NativeError> {
        Self::parse(&std::fs::read(path)?)
    }

    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), NativeError> {
        std::fs::write(path, self.to_bytes()?)?;
        Ok(())
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>, NativeError> {
        self.package(false)
    }

    /// Serialises the package for crash recovery: large documents use fast Deflate (level 1)
    /// and pictures, compressed already, are stored as they are, to cut background autosave
    /// CPU/battery without changing saved `.lbtd` files.
    pub fn to_recovery_bytes(&self) -> Result<Vec<u8>, NativeError> {
        self.package(true)
    }

    /// The package `bytes` with `view` as the view it records. Every other part is copied as it
    /// is, still compressed, so this costs little however long the document is.
    pub fn replace_view(bytes: &[u8], view: &ViewState) -> Result<Vec<u8>, NativeError> {
        let mut archive = ZipArchive::new(Cursor::new(bytes))?;
        check_format(&mut archive)?;
        if matches!(
            archive.by_name("view.json"),
            Err(zip::result::ZipError::FileNotFound)
        ) {
            let mut native = Self::parse(bytes)?;
            native.set_view(view.clone());
            return native.to_bytes();
        }
        let options = SimpleFileOptions::default().last_modified_time(DateTime::default());
        let mut zip = ZipWriter::new(Cursor::new(Vec::with_capacity(bytes.len())));
        for index in 0..archive.len() {
            let part = archive.by_index_raw(index)?;
            if part.name()? == "view.json" {
                zip.start_file("view.json", options)?;
                zip.write_all(&serde_json::to_vec(view)?)?;
            } else {
                zip.raw_copy_file(part)?;
            }
        }
        Ok(zip.finish()?.into_inner())
    }

    fn package(&self, recovery: bool) -> Result<Vec<u8>, NativeError> {
        let fast = recovery && self.document.paragraph_count() >= 2_500;
        // One entry per distinct image, in hash order.
        let mut media: BTreeMap<u64, Arc<Media>> = BTreeMap::new();
        for image in self.document.paragraphs().flat_map(Paragraph::images) {
            media
                .entry(image.media.hash())
                .or_insert_with(|| image.media.clone());
        }
        // A zeroed timestamp and fixed order make the archive byte-identical each save.
        let stored = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .last_modified_time(DateTime::default());
        let deflated = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .compression_level(fast.then_some(1))
            .last_modified_time(DateTime::default());

        // Everything after the parts every document has.
        let mut extras: Vec<(String, Cow<'_, [u8]>, SimpleFileOptions)> = Vec::new();
        if !self.checklist.is_empty() {
            let json = serde_json::to_vec(&self.checklist)?;
            extras.push(("checklist.json".to_owned(), json.into(), deflated));
        }
        if !self.characters.is_empty() {
            let json = serde_json::to_vec(&self.characters)?;
            extras.push(("characters.json".to_owned(), json.into(), deflated));
        }
        let copies = self.audio.copies();
        if !self.audio.is_empty() {
            let json = self.audio.to_json();
            extras.push(("audio.json".to_owned(), json.into(), deflated));
        }
        for copy in copies.values() {
            // Already compressed audio gains nothing from deflate.
            let name = format!("audio/{:016x}.{}", copy.hash(), copy.format.extension());
            extras.push((name, copy.bytes.as_slice().into(), stored));
        }
        for media in media.values() {
            let name = format!("media/{:016x}.{}", media.hash(), media.format().extension());
            let options = if recovery { stored } else { deflated };
            extras.push((name, media.bytes().into(), options));
        }
        for (name, bytes) in &self.extensions {
            extras.push((format!("extensions/{name}"), bytes.into(), deflated));
        }

        let mut parts = ["document.json", "view.json", "manifest.json"]
            .map(str::to_owned)
            .to_vec();
        parts.extend(extras.iter().map(|(name, ..)| name.clone()));
        let manifest = Manifest {
            format: FORMAT.to_owned(),
            version: VERSION,
            generator: format!("libertum {}", env!("CARGO_PKG_VERSION")),
            features: FEATURES.map(str::to_owned).to_vec(),
            parts,
        };

        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("mimetype", stored)?;
        zip.write_all(MIMETYPE.as_bytes())?;
        zip.start_file("manifest.json", deflated)?;
        zip.write_all(&serde_json::to_vec_pretty(&manifest)?)?;
        zip.start_file("document.json", deflated)?;
        zip.write_all(&serde_json::to_vec(&self.document)?)?;
        zip.start_file("view.json", deflated)?;
        zip.write_all(&serde_json::to_vec(&self.view)?)?;
        for (name, bytes, options) in extras {
            zip.start_file(name, options)?;
            zip.write_all(&bytes)?;
        }
        Ok(zip.finish()?.into_inner())
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, NativeError> {
        let mut archive = ZipArchive::new(Cursor::new(bytes))?;
        check_format(&mut archive)?;
        let mut document: Document =
            serde_json::from_slice(&read_entry(&mut archive, "document.json")?)?;
        let view = match read_entry(&mut archive, "view.json") {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            // Optional: the document is still perfectly readable without it.
            Err(NativeError::Zip(zip::result::ZipError::FileNotFound)) => ViewState::default(),
            Err(error) => return Err(error),
        };

        // Optional too, and a damaged list never costs the writer the document.
        let checklist = read_entry(&mut archive, "checklist.json")
            .and_then(|bytes| Ok(serde_json::from_slice(&bytes)?))
            .unwrap_or_default();
        let characters = read_entry(&mut archive, "characters.json")
            .and_then(|bytes| Ok(serde_json::from_slice(&bytes)?))
            .unwrap_or_default();

        let audio_json = read_entry(&mut archive, "audio.json").ok();
        let mut audio_copies: BTreeMap<u64, AudioCopy> = BTreeMap::new();
        let mut media: BTreeMap<u64, Arc<Media>> = BTreeMap::new();
        let mut extensions: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        for index in 0..archive.len() {
            let mut file = archive.by_index(index)?;
            let name = file.name()?.to_string();
            if let Some(rest) = name.strip_prefix("audio/") {
                // A copy that cannot be read is skipped: the track keeps its link.
                let mut parts = rest.split('.');
                let hash = parts
                    .next()
                    .and_then(|hex| u64::from_str_radix(hex, 16).ok());
                let format = parts.next().and_then(AudioFormat::from_extension);
                let mut bytes = Vec::new();
                if let (Some(hash), Some(_)) = (hash, format)
                    && file.read_to_end(&mut bytes).is_ok()
                    && let Ok(copy) = AudioCopy::new(bytes)
                    && copy.hash() == hash
                {
                    audio_copies.insert(hash, copy);
                }
            } else if let Some(rest) = name.strip_prefix("media/") {
                let hash = rest
                    .split('.')
                    .next()
                    .and_then(|hex| u64::from_str_radix(hex, 16).ok())
                    .ok_or_else(|| NativeError::Damaged(format!("bad media name {name}")))?;
                let mut bytes = Vec::new();
                file.read_to_end(&mut bytes)?;
                let image = Media::new(bytes)
                    .map_err(|error| NativeError::Damaged(format!("image {hash:016x}: {error}")))?;
                if image.hash() != hash {
                    return Err(NativeError::Damaged(format!(
                        "image {hash:016x} does not match its name"
                    )));
                }
                media.insert(hash, Arc::new(image));
            } else if let Some(rest) = name.strip_prefix("extensions/") {
                let mut bytes = Vec::new();
                file.read_to_end(&mut bytes)?;
                extensions.insert(rest.to_owned(), bytes);
            }
        }

        // The model holds image references by hash; the bytes are here.
        document
            .resolve_media(|placeholder| media.get(&placeholder.hash()).cloned())
            .map_err(|error| match error {
                libertum_model::ModelError::MissingMedia { hash } => {
                    NativeError::MissingMedia { hash }
                }
                other => NativeError::Damaged(other.to_string()),
            })?;

        let audio = audio_json
            .map(|json| Soundtrack::from_json(&json, |hash| audio_copies.get(&hash).cloned()))
            .unwrap_or_default();

        Ok(Self {
            document,
            view,
            checklist,
            characters,
            audio,
            extensions,
        })
    }
}

/// Refuses a package that is not a Libertum document, or one this build is too old for.
fn check_format(archive: &mut ZipArchive<Cursor<&[u8]>>) -> Result<(), NativeError> {
    if read_entry(archive, "mimetype")?.as_slice() != MIMETYPE.as_bytes() {
        return Err(NativeError::NotNative);
    }
    let manifest: Manifest = serde_json::from_slice(&read_entry(archive, "manifest.json")?)?;
    if manifest.format != FORMAT {
        return Err(NativeError::NotNative);
    }
    if manifest.version > VERSION {
        return Err(NativeError::TooNew {
            found: manifest.version,
        });
    }
    Ok(())
}

fn read_entry(archive: &mut ZipArchive<Cursor<&[u8]>>, name: &str) -> Result<Vec<u8>, NativeError> {
    let mut file = archive.by_name(name)?;
    let mut bytes = Vec::with_capacity(file.size() as usize);
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests;
