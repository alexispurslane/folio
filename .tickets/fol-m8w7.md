---
id: fol-m8w7
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 1
assignee: Alexis Purslane
parent: fol-g6t7
tags: [folio-core, persistence, audit-04]
---
# Harden autosave.rs and doc_sidecar.rs crash safety, bare-path ENOENT, retry backoff, and DocumentKey symlink normalization

Audit 04 F-09, F-10 (docs/audits/2026-12-14/04-core-data-and-persistence.md): Bind .meta to .md content hash, fix sync_parent_dir("") on bare relative paths, add exponential retry backoff on autosave failure, stop silently deleting/overwriting corrupt or unreadable sidecars, and resolve symlinks before lexical ".." collapse in DocumentKey.

