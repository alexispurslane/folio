---
id: fol-jsjh
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 1
assignee: Alexis Purslane
parent: fol-g6t7
tags: [folio-core, markdown, screenplay, audit-04]
---
# Fix folio-core multi-image parsing, DocumentMetadata cross-block replace, Video default_data, entity index/tag bugs, and FDX loss

Audit 04 F-11..F-16 (docs/audits/2026-12-14/04-core-data-and-persistence.md): Stop parse_escaped_image_markdown swallowing multi-image paragraphs; preserve replacement text on cross-block replace starting at DocumentMetadata; fix BlockType::Video.default_data(); make entity aggregation deterministic and protect URLs/math/citations on rename; align entity tag parser with parse_inlines; fix FDX underline/underscore/control-char round-trip bugs.

