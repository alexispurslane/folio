---
id: fol-c6i7
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 0
assignee: Alexis Purslane
parent: fol-g6t7
tags: [folio-core, audit-04]
---
# Fix folio-core panics in comment author normalization, single-* inline format peel, and bare $$ Latex edits

Audit 04 F-01, F-02, F-03 (docs/audits/2026-12-14/04-core-data-and-persistence.md): (1) normalize_comment_author leaves leading "@" on "@ @alice" and panics release assert! in BlockAnnotations::check_invariants; (2) try_peel_inward omits len > 2 guard on single "*", panicking on reversed slice range; (3) replace_single_block_range and apply_text_replacements allow editing "$a$" into bare "$$" inside BlockData::Latex, violating DocumentBuffer::check_invariants and corrupting saved Markdown.

