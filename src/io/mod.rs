mod lang;
mod reader;
mod walker;

#[allow(unused_imports)]
pub(crate) use lang::detect_language;
pub(crate) use reader::{MAX_FILE_BYTES, hash_content, read_source_file};
#[allow(unused_imports)]
pub(crate) use walker::{DiscoveredFile, walk_repo};
