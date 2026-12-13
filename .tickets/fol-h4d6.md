---
id: fol-h4d6
status: in_progress
deps: [fol-bbyi]
links: []
created: 2026-12-13T21:52:21Z
type: feature
priority: 1
assignee: Alexis Purslane
parent: fol-xm8p
---
# Add folio-integrations crate with shared OAuth core, Firefox Sync, and ATProto auth/XRPC

Create crates/folio-integrations on existing workspace deps (zero new crates): shared oauth core (PKCE, P-256 JWK, ES256 DPoP, loopback listener, 0600 JSON store), migrated firefox_sync module, ATProto OAuth 2.1 (hosted native client-metadata.json + PAR + DPoP nonce retry + loopback) and legacy createSession (email 2FA), plus XRPC PDS client and docs/oauth-client-metadata.json.

