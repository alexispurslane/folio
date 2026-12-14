---
id: fol-tpez
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 0
assignee: Alexis Purslane
parent: fol-g6t7
tags: [security, folio-cite, audit-05]
---
# Block SSRF (private/loopback/metadata IPs & redirects) and bound HTTP/image decoding in folio-cite enrich and favicon

Audit 05 CITE-01, CITE-02 (docs/audits/2026-12-14/05-integrations-security-and-citations.md): Add shared public-IP URL validator + DNS resolution IP check + redirect policy blocking loopback, RFC1918, link-local, ULA, and IPv4-mapped IPv6 on every hop; reject @/?/# in scheme-less domains; enforce streaming body byte caps and image::Limits before decoding favicons.

