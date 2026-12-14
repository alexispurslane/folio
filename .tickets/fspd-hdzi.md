---
id: fspd-hdzi
status: closed
deps: []
links: []
created: 2026-12-14T01:16:43Z
type: feature
priority: 1
assignee: Alexis Purslane
parent: fspd-gd5u
tags: [core, integrations, publishing]
---
# Lift shared Publish IR (Table, FootnoteDef, InlineMath, FootnoteRef) and extend DocumentSidecar with substack_drafts

Lift CommonPublishDoc out of atproto into folio_integrations::publish (re-exporting in atproto), add CommonBlock::Table, CommonBlock::FootnoteDef, FacetKind::InlineMath, and FacetKind::FootnoteRef with 100% backward-compatible ATProto driver output. Add SubstackDraftLink and DocumentSidecar::substack_drafts in folio-core plus folio-ui lifecycle recording. Fold Level 3 Layer 1 sidecar persistence RED specs and Level 2 stateless IR PBTs into RED before implementation.

