---
id: fol-xyks
status: closed
deps: [fol-oyyq, fol-0kzk, fol-qiem]
links: []
created: 2026-12-11T20:35:26Z
type: feature
priority: 2
assignee: Alexis Purslane
---
# Add singleton DocumentMetadata interactive form block with YAML frontmatter

Add singleton BlockData::DocumentMetadata with fixed core fields (title, subtitle, author, affiliation, email, orcid, website, date, abstract, keywords). Seed from Author settings, first H1, filename, and current date/time; render as an inline interactive form pinned to the block rect; round-trip as standard YAML frontmatter at the top of Markdown files and in .folio JSON.

