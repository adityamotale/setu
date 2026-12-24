//! F2 lazy LSP primitives: coordinate mapping, project-root discovery, and server configs.
//!
//! Task 9a provides pure, host-independent building blocks with zero child-process spawning.
//! Process transport, lifecycle pooling, and MCP enrichment build on top of these modules.

#[cfg_attr(not(test), allow(dead_code))] // Staged for Task 10 (`inspect_symbol`)
pub(crate) mod client;
#[cfg_attr(not(test), allow(dead_code))] // Staged for Task 10 (`inspect_symbol`)
pub(crate) mod config;
#[cfg_attr(not(test), allow(dead_code))] // Staged for Task 10 (`inspect_symbol`)
pub(crate) mod coords;
#[cfg_attr(not(test), allow(dead_code))] // Staged for Task 10 (`inspect_symbol`)
pub(crate) mod pool;
#[cfg_attr(not(test), allow(dead_code))] // Staged for Task 10 (`inspect_symbol`)
pub(crate) mod roots;
#[cfg_attr(not(test), allow(dead_code))] // Staged for Task 10 (`inspect_symbol`)
pub(crate) mod transport;

#[allow(unused_imports)] // Re-exported facade staged for Task 10
pub(crate) use client::{
    LspCallHierarchyItem, LspCapabilities, LspIncomingCall, LspLocation, LspOutgoingCall,
};
#[allow(unused_imports)] // Re-exported facade staged for Task 10
pub(crate) use coords::{LineIndex, LspPosition, LspRange, file_uri_to_path, path_to_file_uri};
#[allow(unused_imports)] // Re-exported facade staged for Task 10
pub(crate) use pool::{LspPool, LspPoolConfig};
