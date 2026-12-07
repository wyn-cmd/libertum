//! `libertum-doc` reads Word 97–2003 binary documents (`.doc`) into the model. Import only.
#![allow(clippy::chunks_exact_to_as_chunks)]
pub mod cfb;
pub mod convert;
pub mod sprm;
pub mod word;

pub use convert::{Imported, import};
pub use word::DocError;
