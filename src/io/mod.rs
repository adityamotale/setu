//! Repository discovery, language classification, and safe file reading.

mod lang;
mod reader;
mod walker;

#[allow(unused_imports)]
pub(crate) use lang::detect_language;
#[allow(unused_imports)]
pub(crate) use reader::hash_content;
pub(crate) use reader::{MAX_FILE_BYTES, read_source_file};
#[allow(unused_imports)]
pub(crate) use walker::DiscoveredFile;
pub(crate) use walker::walk_repo;
