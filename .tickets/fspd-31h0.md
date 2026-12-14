---
id: fspd-31h0
status: in_progress
deps: [fspd-wrsq]
links: []
created: 2026-12-14T01:16:43Z
type: feature
priority: 1
assignee: Alexis Purslane
parent: fspd-gd5u
tags: [extension, substack, publishing]
---
# Build Manifest V3 Substack browser companion WebExtension and xtask packaging

Create extensions/folio-substack-bridge/ (manifest.json for Zen/Firefox/Chrome, testable pure bridge_core.js, background.js, content.js with immediate URL fragment stripping and PUT->404->POST fallback, popup UI, SVG icons, README with AMO unlisted signing instructions), automated Node tests for bridge_core.js, and cargo xtask build-extension (.xpi + .zip).

