---
id: fol-t6qs
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 2
assignee: Alexis Purslane
parent: fol-g6t7
tags: [folio-integrations, folio-cite, audit-05]
---
# Fix ATProto/Substack/Firefox Sync/CitationStore/Export P2 and P3 security and reliability issues

Audit 05 INT-09..INT-14 & CITE-09..CITE-15 (docs/audits/2026-12-14/05-integrations-security-and-citations.md): Verify ATProto alsoKnownAs and scope; handle Substack bridge connections concurrently with 429 backoff; avoid advancing Firefox Sync modified cursor on truncation; enforce 0700/0600 secret permissions; stop LocalBrowserWatcher 2s wakeups and join on Drop; fix HTML entity/meta parsing, YAML/BibTeX escaping, omitted block exports, CSL Markdown formatting, SQLite busy_timeout/indexes, and P3 hygiene.

