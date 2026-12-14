---
id: fspd-wrsq
status: in_progress
deps: [fspd-hdzi]
links: []
created: 2026-12-14T01:16:43Z
type: feature
priority: 1
assignee: Alexis Purslane
parent: fspd-gd5u
tags: [integrations, substack, publishing]
---
# Implement folio_integrations::substack ProseMirror driver, inline-math converter, config store, and one-shot localhost bridge

Implement SubstackPublication/SubstackAccountConfig (0600 JSON), URL normalizer, inline-math Unicode/code converter, SubstackConversionNotice analyzer, ProseMirror JSON draft_body converter (enforcing code mark exclusion, native footnotes, latex_block <= 950 chars, captionedImage/image2 placeholders), and one-shot authenticated 127.0.0.1:0 bridge server with Origin checks, constant-time token auth, image serving, and result host validation. Lead with Level 2 PBTs and real-socket BDD specs.

