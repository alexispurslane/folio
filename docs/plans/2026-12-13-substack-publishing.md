# Substack Publishing Integration and Unified Multi-Target Publishing

## Summary

Folio adds automated Substack draft publishing alongside ATProto `standard.site` publishing (Offprint, Leaflet, Pckt, GreenGale, Markpub) under one coherent publishing model.

Key architectural decisions:

1. **One shared publishing IR (`folio_integrations::publish`)**: Lift `CommonPublishDoc` out of `crates/folio-integrations/src/atproto/common_doc.rs` into `crates/folio-integrations/src/publish/`, re-exporting from `atproto` so existing callers stay unchanged. Extend `CommonPublishDoc` with structured `CommonBlock::Table`, `CommonBlock::FootnoteDef`, `FacetKind::InlineMath`, and `FacetKind::FootnoteRef` so ATProto drivers keep exact backward-compatible output while Substack converts tables, math, and footnotes natively.
2. **Browser companion WebExtension over a one-shot `127.0.0.1` bridge**: Substack has no public write API and protects its internal web API (`/api/v1/image`, `/api/v1/drafts`) behind Cloudflare TLS, HTTP/2, and browser-clearance checks. Rather than bundling WebKitGTK into Folio's Linux AppImage or fighting Cloudflare from raw `reqwest`, Folio binds a one-shot authenticated `127.0.0.1:0` HTTP job server and opens the Substack tab with `#folio_job=<port>:<token>` in the URL fragment (never transmitted to Substack). A lightweight Manifest V3 companion extension (`extensions/folio-substack-bridge/`, compatible with Zen, Firefox, and Chrome) fetches the job and binary images from `127.0.0.1`, runs same-origin `fetch()` inside the user's logged-in Substack tab, reports `{ draft_id, draft_url }` back to Folio, and leaves the browser focused on the ready draft review screen for the user's final Publish click.
3. **High-DPI CPU PNG rasterization for Substack-unsupported block syntax**: Substack's ProseMirror schema supports native display LaTeX blocks (`latex_block`, capped around 1,000 characters) and block-level images (`captionedImage` + `image2`), while lacking inline images, inline LaTeX, and reliable email-client table rendering. `folio-typo::block_raster` renders Markdown tables and over-limit display math blocks on CPU at 2x Retina scale using Folio's own bundled fonts and `MathLayoutEngine`, then uploads them through `/api/v1/image`. Inline math (`$...$`) converts to clean Unicode symbols/superscripts/subscripts or inline `code` fallback with a quiet pre-publish notice in the Publish dialog.
4. **Unified `DocumentSidecar`, `Settings > Integrations`, and `Publish` dialog**: Extend `DocumentSidecar` (`crates/folio-core/src/doc_sidecar.rs`) with `substack_drafts: BTreeMap<String, SubstackDraftLink>` so re-publishing updates the existing Substack draft (`PUT /api/v1/drafts/{id}`) in place without duplicates. Unify `Publish` dialog (`publish_view.rs`) and `IntegrationSettings::default_publish_publications` across both ATProto (`at://...`) and Substack (`substack:https://...`) targets so Offprint and Substack appear together in one checklist and one Publish click updates both.

---

## Systems Model: Boundaries, Stocks, and Flows

### 1. `folio-core::doc_sidecar` (Durable Remote-Target Links)

- **Stock:** `$XDG_DATA_HOME/folio/documents/<stem>.json` (or `<settings_dir>/documents/<stem>.json` in headless tests), holding:
  - `published_posts: BTreeMap<String, PublishedPostLink>` (ATProto publication AT-URI -> record key, path, format, timestamps).
  - `substack_drafts: BTreeMap<String, SubstackDraftLink>` (normalized Substack publication origin URL -> `draft_id`, `draft_url`, optional `post_url`, `created_at`, `updated_at`).
- **Invariants:**
  - `DocumentSidecar::is_empty()` is true only when both `published_posts` and `substack_drafts` are empty.
  - `Ctrl+S` deletes ephemeral autosaves and never clears `published_posts` or `substack_drafts`.
  - `Save As` migrates both maps atomically from `DocumentKey::Untitled(slot)` to `DocumentKey::Path(normalized)`.
  - Existing version-1 sidecar files without `substack_drafts` deserialize cleanly with an empty map.

### 2. `folio-typo::block_raster` (Pure-CPU Block PNG Rasterizer)

- **Boundary:** Pure stateless typography-to-PNG boundary taking structured table cells or LaTeX text plus `&FontLibrary` and returning `RenderedBlockPng { png_bytes: Vec<u8>, width: u32, height: u32 }`.
- **Flows:**
  - `rasterize_table_png(headers, alignments, rows, fonts, options) -> Result<RenderedBlockPng, String>`
  - `rasterize_math_png(tex, fonts, options) -> Result<RenderedBlockPng, String>`
- **Design rules:**
  - Fixed light-paper palette (`#FFFFFF` paper, `#1A1A1A` ink, `#DCDCDC` rules, `#F5F5F5` header tint) at 2x scale (`680pt` / `1360px` max width) so rendered blocks match Substack's web and email light canvas regardless of Folio's editor theme.
  - Wraps long table cell text across multiple lines and respects `TableAlignment` (`Left`, `Center`, `Right`).
  - Splits multi-line over-limit display math on `\\` / newlines and lays out each line with `MathLayoutEngine` + `GlyphAtlas` (falling back to monospace `ParagraphLayoutEngine` if STIX Two Math is absent in a stripped environment).
  - Kept strictly in `folio-typo` (no dependency from `folio-integrations` on `folio-typo`; callers pass pre-rasterized `BTreeMap<RasterAssetKey, RenderedPng>` into the Substack driver).

### 3. `folio-integrations::publish` (Shared Publishing IR)

- Lifts `CommonPublishDoc`, `CommonBlock`, `CommonFacet`, `FacetKind`, `FacetedText`, `CommonListItem`, `ImageSource`, and `extract_common_publish_doc` out of `atproto/`.
- Additions over existing IR:
  - `CommonBlock::Table { headers: Vec<FacetedText>, alignments: Vec<TableAlignment>, rows: Vec<Vec<FacetedText>> }` (with `table_pipe_fallback()` keeping ATProto drivers bit-for-bit identical).
  - `CommonBlock::FootnoteDef { label: String, body: FacetedText }` (detected when a `BlockData::Text` starts with `[^label]: <body>`; ATProto drivers emit `[label]: body` as a plain paragraph; Substack emits native ProseMirror `footnote` nodes).
  - `FacetKind::InlineMath { tex: String }` (emitted alongside raw `tex` in `plaintext` so ATProto stays unchanged while Substack applies Unicode/code conversion).
  - `FacetKind::FootnoteRef(String)` (emitted alongside `[label]` in `plaintext` so ATProto stays unchanged while Substack replaces the span with a native `footnoteAnchor` inline node).

### 4. `folio-integrations::substack` (ProseMirror Driver, Inline Math, Config, and One-Shot Bridge)

- **Stock:** `$XDG_DATA_HOME/folio/substack_config.json` (`0600` via `oauth::save_secret_json`, isolated to `<settings_dir>/substack_config.json` in tests or overridden by `FOLIO_SUBSTACK_CONFIG_PATH`), storing `SubstackAccountConfig { publications: Vec<SubstackPublication> }`.
- **Target identity:** Canonical string `"substack:<normalized_origin>"` (for example `"substack:https://alexis.substack.com"` or `"substack:https://blog.example.com"`), disjoint from ATProto `"at://..."` URIs.
- **Pure conversion (`prosemirror.rs` and `inline_math.rs`):**
  - `SUBSTACK_LATEX_MAX_CHARS = 950` (conservative safety margin under Substack's ~1,000-character limit).
  - `analyze_substack_conversions(doc: &CommonPublishDoc) -> SubstackConversionNotice` computes deterministic fallback counts before publish (`inline_math_unicode_count`, `inline_math_code_count`, `rasterized_table_count`, `rasterized_math_count`).
  - `build_substack_draft_payload(doc, publication_url, existing_draft_id, rasterized_assets) -> Result<SubstackDraftPayload, IntegrationError>` emits ProseMirror JSON (`{ "type": "doc", "attrs": { "schemaVersion": "v1" }, "content": [...] }`) and ordered `SubstackImagePayload` entries referenced by `folio-upload://<idx>` placeholders.
  - Enforces Substack ProseMirror invariants:
    - `code` mark excludes all other marks (`strong`, `em`, `strikethrough`, `link`).
    - Footnote references matched to `FootnoteDef`s are numbered `1..=N` in first-reference order, with `footnoteAnchor` inline nodes paired 1-to-1 with trailing `footnote` block nodes. Unresolved refs or unreferenced definitions remain readable plain text.
    - All `folio-upload://<idx>` placeholders in the ProseMirror tree match the exact `images` payload list.
- **One-shot loopback bridge (`bridge.rs`):**
  - Binds `127.0.0.1:0` only for the lifetime of one publish or discovery operation, protected by a 32-byte CSPRNG `URL_SAFE_NO_PAD` single-use token compared in constant time (`subtle::ConstantTimeEq`).
  - Rejects any request carrying a web `Origin` header (allows only missing `Origin`, `moz-extension://`, or `chrome-extension://`).
  - Caps request body size (`256 KiB`) and enforces bounded wait timeout (`120s` default, configurable for tests).
  - Endpoints:
    - `GET /v1/job` -> JSON manifest (`publication_url`, `existing_draft_id`, `title`, `subtitle`, `draft_body`, `images` metadata).
    - `GET /v1/image/<placeholder_id>` -> raw binary image bytes (`image/png`, `image/jpeg`, `image/webp`).
    - `POST /v1/result` -> validates returned `draft_url` is `https://` on the target publication host or `*.substack.com`, completes the oneshot channel, and shuts down the listener immediately.
    - `POST /v1/discover` -> accepts discovered Substack publications from `GET /api/v1/user/profile/self` during browser auto-detection.
  - Handoff URL uses `#fragment` (`https://<pub_host>/publish/posts#folio_job=<port>:<token>` and `https://substack.com/publish/home#folio_connect=<port>:<token>`) so the port and token are never transmitted in HTTP requests to Substack.

### 5. Browser Companion WebExtension (`extensions/folio-substack-bridge/`)

- Manifest V3 extension supporting Zen, Firefox (`browser_specific_settings.gecko`), and Chrome/Chromium.
- Host permissions: `https://*.substack.com/*` and `http://127.0.0.1/*`, plus `optional_host_permissions: ["https://*/*"]` for custom Substack domains.
- Core logic split into pure testable `bridge_core.js` (fragment parsing, placeholder replacement in ProseMirror JSON, request builder, URL validation) plus thin `background.js` (localhost fetches), `content.js` (immediate fragment stripping via `history.replaceState`, polite-paced `/api/v1/image`, `PUT /api/v1/drafts/{id}` with `404 -> POST /api/v1/drafts` fallback, result callback, and redirect to `/publish/post/<draft_id>`), and `popup.html`/`popup.js` (status + custom-domain permission grant).
- Packaged via `cargo xtask build-extension` into `.xpi` and `.zip` archives with AMO unlisted signing instructions in `extensions/folio-substack-bridge/README.md`.

### 6. Unified `folio-ui` Integration

- **Settings (`IntegrationSettings`):** Adds `substack_publishing_enabled: bool` (default `true`). Reuses `default_publish_publications: Vec<String>` across both ATProto and Substack target IDs.
- **Single-owner availability (`FolioApp::is_publish_available()`):**
  - True when `is_atproto_publish_available() || is_substack_publish_available()`.
  - Gates `titlebar-publish`, the Command Palette Publish command, and `ActiveOverlay::Publish`.
- **Module split (respecting the 1,500-line compile gate):**
  - `crates/folio-ui/src/app/substack_ops.rs`: Substack state (`SubstackUiState`), config path resolution (`FOLIO_SUBSTACK_CONFIG_PATH` / isolated settings dir), publication add/remove/detect/disconnect actions, and Substack bridge execution.
  - `crates/folio-ui/src/app/settings_integrations_view.rs`: extracted Integrations tab view (local Firefox/Zen, Firefox Sync, ATProto, Substack) keeping `settings_view.rs` compact.
  - `crates/folio-ui/src/app/publish_view.rs`: unified checklist rendering both ATProto and Substack targets, `Update` badges from both `sidecar.published_posts` and `sidecar.substack_drafts`, quiet `publish-substack-notice` banner when Substack fallbacks apply, and per-row publish results (`Published`, `Updated`, `Draft ready`, `Draft updated`, or error).

---

## State Classification and Level 3 Verification Plan

| State piece | Category | Verification layer |
|---|---|---|
| `DocumentSidecar::substack_drafts`, `IntegrationSettings::substack_publishing_enabled`, unified `default_publish_publications`, `SubstackAccountConfig` (`publications`) | **Durable state** | Added to Layer 1 `ReferenceUiModel` (`model.rs`, `actions.rs`, `executor.rs`, `oracles.rs`) + `FolioApp::check_internal_invariants()` + reload persistence checks + Level 1 BDD scenarios |
| Inline Substack add-publication form fields, `detect_in_flight`, `publish-substack-notice` display state, per-session modal selections prior to submit | **Ephemeral UI state** | Kept out of `ReferenceUiModel`; verified by stateless modal-exclusivity and availability invariants in `oracles.rs` and real interactions in Layer 2 `layer2.rs` |
| `CommonPublishDoc` extraction, `SubstackConversionNotice`, inline-math converter, ProseMirror JSON encoder, URL normalizer, CPU PNG block rasterizer, bridge protocol state machine | **Pure stateless / protocol logic** | Level 2 stateless PBTs + Level 1 BDD scenario specs (including real `127.0.0.1` mock-extension integration tests and Node tests for `bridge_core.js`) |

## Ticket Order

1. **Ticket 1:** Lift shared `CommonPublishDoc` IR (`Table`, `FootnoteDef`, `InlineMath`, `FootnoteRef`) and extend `DocumentSidecar` with `substack_drafts` (with Level 3 Layer 1 sidecar RED/GREEN specs and Level 2 IR PBTs).
2. **Ticket 2:** Pure-CPU 2x PNG rasterizer for tables and over-limit display math in `folio-typo::block_raster` (with Level 2 PNG PBTs and Level 1 BDD scenarios).
3. **Ticket 3:** `folio_integrations::substack` ProseMirror JSON driver, inline-math converter, config store, and authenticated one-shot `127.0.0.1` bridge server (with Level 2 PBTs and real-socket BDD scenarios).
4. **Ticket 4:** Browser companion WebExtension (`extensions/folio-substack-bridge/`), `bridge_core.js` test suite, and `xtask build-extension` packaging.
5. **Ticket 5:** Unified `Settings > Integrations` Substack row, unified `Publish` dialog (Offprint + Substack together with pre-publish notice and concurrent dispatch), full Level 3 Layer 1 + Layer 2 verification, Tier 3 Sway visual QA, and final mutation hardening.
