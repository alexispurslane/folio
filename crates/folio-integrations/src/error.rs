//! Shared error type across `oauth`, `firefox_sync`, and `atproto` integration modules.

use std::fmt;

/// Typed integration error covering network, cryptographic, auth, serialization, and I/O failures.
#[derive(Debug)]
pub enum IntegrationError {
    Auth(String),
    Crypto(String),
    Http(String),
    Protocol(String),
    Io(std::io::Error),
}

impl fmt::Display for IntegrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Auth(msg) => write!(f, "authentication error: {msg}"),
            Self::Crypto(msg) => write!(f, "cryptography error: {msg}"),
            Self::Http(msg) => write!(f, "network error: {msg}"),
            Self::Protocol(msg) => write!(f, "protocol error: {msg}"),
            Self::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl std::error::Error for IntegrationError {}

impl From<std::io::Error> for IntegrationError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}
