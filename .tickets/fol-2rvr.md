---
id: fol-2rvr
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 1
assignee: Alexis Purslane
parent: fol-g6t7
tags: [security, folio-integrations, folio-cite, audit-05]
---
# Harden ATProto, Firefox Sync, Substack bridge, OAuth loopback, and export_html security boundaries

Audit 05 INT-02..INT-06, INT-08, CITE-04 (docs/audits/2026-12-14/05-integrations-security-and-citations.md): Gate ATProto loopback HTTP under cfg(test), harden did:web and disable auth redirects; enforce bounded HTTP reads & icon limits across integrations; require constant-time OAuth state and validate FxA/Sync URLs; enforce 16-byte JWE GCM tag, KDF apu/apv, redact secret JSON errors, and zeroize credentials on Drop; tighten Substack bridge Origin/custom-domain/FOLIO_EXTENSIONS_DIR; validate Host/target/state in OAuth loopback; validate media URI schemes and escape single quotes in export_html.

