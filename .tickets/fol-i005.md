---
id: fol-i005
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 1
assignee: Alexis Purslane
parent: fol-g6t7
tags: [folio-cite, perf, concurrency, audit-05]
---
# Fix folio-cite SQLite WAL/SHM snapshot safety, publish_doc lost-update race, 30s LibraryUpdated churn, repeated footnote labels, and 50k scaling

Audit 05 CITE-03, CITE-05..CITE-08 (docs/audits/2026-12-14/05-integrations-security-and-citations.md): Stop non-atomic -shm copy, propagate -wal errors, reject symlinks, cap snapshot size and SQL history rows; serialize SharedCitationCache::publish_doc; avoid redundant 30s LibraryUpdated reformat/SQLite churn and prune cited_blocks; key Footnote inline labels per occurrence; stop 50k deep-clones and no-op SQLite UPDATEs.

