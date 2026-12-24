//! F2 lazy LSP primitives: coordinate mapping, project-root discovery, and server configs.
//!
//! Task 9a provides pure, host-independent building blocks with zero child-process spawning.
//! Process transport, lifecycle pooling, and MCP enrichment build on top of these modules.

pub(crate) mod client;
pub(crate) mod config;
pub(crate) mod coords;
pub(crate) mod pool;
pub(crate) mod roots;
pub(crate) mod transport;

pub(crate) use pool::{LspPool, LspPoolConfig};
