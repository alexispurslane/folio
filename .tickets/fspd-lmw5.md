---
id: fspd-lmw5
status: in_progress
deps: [fspd-hdzi]
links: []
created: 2026-12-14T01:16:43Z
type: feature
priority: 1
assignee: Alexis Purslane
parent: fspd-gd5u
tags: [typo, publishing, substack]
---
# Add pure-CPU high-DPI PNG block rasterizer for tables and over-limit display math in folio-typo

Implement folio_typo::block_raster (RenderedBlockPng, BlockRasterOptions, rasterize_table_png, rasterize_math_png) rendering GFM tables and display LaTeX blocks onto a crisp 2x light-paper PNG using FontLibrary, ParagraphLayoutEngine, MathLayoutEngine, GlyphAtlas, and image::RgbaImage. Lead with Level 2 stateless PNG PBTs and Level 1 BDD scenarios.

