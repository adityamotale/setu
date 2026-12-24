//! Crate-wide error type and `Result` alias.
//!
//! Keeps error variants small and explicit without pulling in extra derive crates.
//! All runtime paths return `SetuError` instead of panicking.

#![allow(dead_code)] // Remove once consumers are wired.

use std::fmt;

/// Unified error returned across IO, parsing, storage, and input validation.
#[derive(Debug)]
pub(crate) enum SetuError {
    Io(std::io::Error),
    Parse { path: String, message: String },
    Storage(String),
    InvalidInput(String),
    Lsp(String),
}

impl fmt::Display for SetuError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "io error: {err}"),
            Self::Parse { path, message } => write!(f, "parse error in {path}: {message}"),
            Self::Storage(msg) => write!(f, "storage error: {msg}"),
            Self::InvalidInput(msg) => write!(f, "invalid input: {msg}"),
            Self::Lsp(msg) => write!(f, "lsp error: {msg}"),
        }
    }
}

impl std::error::Error for SetuError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::Parse { .. } | Self::Storage(_) | Self::InvalidInput(_) | Self::Lsp(_) => None,
        }
    }
}

impl From<std::io::Error> for SetuError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

pub(crate) type Result<T> = std::result::Result<T, SetuError>;
