---
id: fspd-iujv
status: in_progress
deps: [fspd-lmw5, fspd-wrsq, fspd-31h0]
links: []
created: 2026-12-14T01:16:43Z
type: feature
priority: 1
assignee: Alexis Purslane
parent: fspd-gd5u
tags: [ui, integrations, substack, publishing]
---
# Unify Settings > Integrations, Publish modal, concurrent dispatch, Level 3 verification, visual QA, and mutation hardening

Add IntegrationSettings::substack_publishing_enabled, SubstackUiState in substack_ops.rs, extract settings_integrations_view.rs with the Substack row (Add URL, Detect via browser, Extension setup, toggle, remove/disconnect), unify FolioApp::is_publish_available() and publish_view.rs across ATProto + Substack with pre-publish conversion notice and concurrent dispatch. Lead RED with Layer 1 model/oracles/actions and Layer 2 iced_test::Simulator checks before UI code, followed by end-to-end mock-PDS + mock-extension test, Tier 3 headless Sway visual QA, and test-hardening mutation verification.

