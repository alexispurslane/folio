---
id: fol-xgyx
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 0
assignee: Alexis Purslane
parent: fol-g6t7
tags: [folio-typo, folio-ui, rendering, audit-06, audit-03]
---
# Fix GlyphAtlas::clear stale GPU VRAM, oversized glyph wipe loop, and GPU/CPU sRGB + HiDPI parity

Audit 06 TYPO-09 & Audit 03 R-04, R-05, R-06: GlyphAtlas::clear empties dirty regions without queuing full-texture upload and wgpu_doc ignores atlas.epoch(); pack_rendered_mask lacks size guard and wipes atlas every frame on oversized glyphs; GPU vs CPU diverge on linear vs sRGB blending and fractional HiDPI viewport uniforms.

