//! Persistent storage layer backed by TurboFox.
//!
//! Exposes `TurboStore`, implementing `StorageEngine` with a deterministic little-endian binary
//! codec, chunked value support for payloads exceeding TurboFox's 64 KiB cap, and single-file
//! invalidation.

mod codec;
mod turbo;

pub(crate) use turbo::TurboStore;
