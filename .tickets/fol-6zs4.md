---
id: fol-6zs4
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 0
assignee: Alexis Purslane
parent: fol-g6t7
tags: [testing, pbt, audit-07]
---
# Fix dead Layer 2 proptest actions and strengthen autocorrect, BlockId bijection, and render-cache oracles

Audit 07 P0-1..P0-5 (docs/audits/2026-12-14/07-pbt-and-verification-gaps.md): Wire VerifyAdaptiveMetadataCard, InsertBlockViaEdgeBar, and ConvertBlockToMetadataPopup in layer2.rs dispatch (fixing 11.5% silent no-ops); remove tautological sync_model_after_autocorrect copy-back; assert full BlockId uniqueness/bijection in block_id_oracle; strengthen assert_render_cache_matches beyond counts and cover all mutating actions; eliminate common-mode production helpers in entity/speaker/HUD checks.

