//! Verify, install and roll back signed model packages (ADR 0155).
//!
//! A package is a directory holding `manifest.json`, `model.onnx` and
//! `tokenizer.json`. The manifest names each artifact's SHA-256 and size and
//! carries an ed25519 signature over its own canonical JSON (RFC 8785) with the
//! `signature` member removed. Trust chain: a pinned root key certifies a
//! short-lived release key, and the release key signs manifests and revocation
//! lists. Every signature is domain separated so one kind of document can never
//! be replayed as another.

pub use ed25519_dalek::VerifyingKey;
pub mod manifest;
pub mod store;
pub mod trust;

use std::fmt;

/// The runtime API this build implements. A manifest asking for more is refused at install.
pub const RUNTIME_API_VERSION: u32 = 1;
/// The highest ONNX opset this build's runtime supports.
pub const MAX_ONNX_OPSET: u32 = 21;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Malformed,
    Signature,
    Expired,
    Hash,
    Compat,
    Revoked,
    Downgrade,
    NoPrevious,
    Io,
}

#[derive(Debug)]
pub struct Error {
    pub kind: Kind,
    pub msg: String,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.msg)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn err<T>(kind: Kind, msg: impl Into<String>) -> Result<T> {
    Err(Error {
        kind,
        msg: msg.into(),
    })
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error {
            kind: Kind::Io,
            msg: e.to_string(),
        }
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error {
            kind: Kind::Malformed,
            msg: e.to_string(),
        }
    }
}
