//! External account integrations for Folio built on one shared internal OAuth 2.0/2.1 core:
//!
//! - `oauth`: PKCE S256, P-256 JWK / ES256 DPoP JWT signing, loopback callback listener,
//!   and `0600` atomic credential storage (zero external OAuth crates).
//! - `firefox_sync`: self-contained Mozilla Accounts + Firefox Sync 1.5 cloud client.
//! - `atproto`: self-contained ATProto OAuth 2.1 / legacy `createSession` client, PDS
//!   publication scanner & heuristic format detector, shared UTF-8 byte-facet & blob encoder,
//!   thin format drivers (`leaflet`, `offprint`, `pckt`, `greengale`, `markpub`), and publisher.

pub mod atproto;
pub mod error;
pub mod firefox_sync;
pub mod oauth;
pub mod publish;
pub mod substack;

pub use error::IntegrationError;
