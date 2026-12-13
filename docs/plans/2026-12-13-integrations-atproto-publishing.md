# Integrations, Shared OAuth Core, and ATProto `standard.site` Publishing

## Summary

Folio adds first-class decentralized publishing to any ATProto `standard.site` publication (Leaflet, Offprint, Pckt, GreenGale, or custom `at.markpub.markdown` sites) while unifying its OAuth 2.0/2.1 plumbing, per-document sidecar persistence, and external integrations UI under one coherent model.

Key architectural decisions:

1. **One shared internal OAuth core, zero new external crates:** `crates/folio-integrations` exposes one small `oauth` core built on Folio's existing `aws-lc-rs`, `reqwest`, `url`, `base64`, `serde_json`, `tokio`, and `std::net::TcpListener`. Two self-contained integration modules (`firefox_sync` and `atproto`) build on that core so `folio-ui` never touches PKCE, JWE, HAWK, PAR, DPoP, or XRPC details.
2. **Hosted native `client-metadata.json` plus legacy fallback:** ATProto OAuth 2.1 defaults to a hosted native client metadata document (`https://alexispurslane.github.io/folio/client-metadata.json`, committed in `docs/oauth-client-metadata.json`, overridable via `FOLIO_ATPROTO_CLIENT_ID`, with `http://localhost` loopback mode available for local development) using `"application_type": "native"` and `"redirect_uris": ["http://127.0.0.1/callback"]`. Folio also supports legacy `com.atproto.server.createSession` (handle plus App Password, or main password with `AuthFactorTokenRequired` email 2FA) for users who prefer password auth or custom PDSes.
3. **Host-agnostic `standard.horse`-style publishing pipeline:** On ATProto sign-in (and on demand via Refresh inside the `Publish` dialog), Folio scans the user's PDS for `site.standard.publication` (and `app.greengale.publication`) records, caches icon bytes and metadata, and infers each publication's expected format (`pub.leaflet.content`, `app.offprint.content`, `blog.pckt.content`, `app.greengale.document`, or `at.markpub.markdown`) and URL path pattern from sibling `site.standard.document` records and base URLs. Publishing converts `DocumentBuffer` once through a shared `CommonPublishDoc` driver (UTF-8 byte-indexed facets, stripped plain-text `textContent`, and deduplicated PDS image blob uploads) into thin secondary format drivers.
4. **Unified `DocumentKey` and durable `DocumentSidecar`:** Generalizes `folio-core`'s existing normalized path hashing and untitled-slot tracking (`autosave.rs`) into one `DocumentKey` shared by both ephemeral crash-recovery autosaves (`$XDG_CACHE_HOME/folio/autosave/<key>.md`) and durable per-document sidecars (`$XDG_DATA_HOME/folio/documents/<key>.json`). Published record links (`publication_at_uri -> PublishedPostLink`) live in `DocumentSidecar`, survive `Ctrl+S` and cache purges, work even on untitled drafts, and migrate atomically on `Save As` without modifying the user's `.md` file.
5. **Unified `Settings > Integrations` and quiet `Publish` flow:** Replaces `Settings > Firefox Sync` with `Settings > Integrations` containing three uniform rows: continuous local Firefox/Zen SQLite reading (checkbox), Firefox Sync cloud (`Sign in` button when signed out; enable/disable checkbox plus account email, `Sync Now`, and `Disconnect` when signed in), and ATProto publishing (`Sign in` button when signed out; enable/disable checkbox plus `@handle`, publication count, and `Disconnect` when signed in). No extra Settings page for publications exists; publications appear only in the `Publish` dialog (opened via the top-right titlebar `Publish` button or Command Palette when ATProto is signed in and enabled), with checked publication defaults remembered in `settings.json` for future essays.

---

## Systems Model: Boundaries, Stocks, and Flows

### 1. `folio-core::autosave` and `folio-core::doc_sidecar` (Unified Document Identity)

- **Stock:**
  - Ephemeral crash-recovery files: `$XDG_CACHE_HOME/folio/autosave/<stem>.md` + `<stem>.meta` (deleted on `Save` or `Don't Save`).
  - Durable per-document metadata sidecar: `$XDG_DATA_HOME/folio/documents/<stem>.json` (survives `Save` and cache purges; isolated to `<settings_dir>/documents/` in headless tests).
- **Identity (`DocumentKey`):**
  - `DocumentKey::Path(PathBuf)` normalized through `normalize_path_for_document_key(path)` (`stem = sha256_hex(normalized_path)`).
  - `DocumentKey::Untitled(String)` (`stem = untitled-<slot>`).
- **Flows:**
  - `load_document_sidecar(dir, key) -> DocumentSidecar`
  - `save_document_sidecar(dir, key, sidecar)` (atomic write via `atomic_write_bytes` + `sync_parent_dir`)
  - `migrate_document_sidecar(dir, from_key, to_key)` (atomically moves `Untitled(slot)` metadata to `Path(normalized)` on `Save As`)
  - `delete_document_sidecar_if_exists(dir, key)` (called only when discarding an untitled draft with `Don't Save`)
- **Invariants:**
  - Re-publishing an already-published document to the same publication updates the existing PDS record (`putRecord` with the saved `rkey` and `path`) instead of creating a duplicate.
  - `Ctrl+S` deletes the autosave cache file and never deletes `DocumentSidecar`.
  - `Save As` migrates `DocumentSidecar` from `Untitled(slot)` to `Path(normalized)` so published links stay attached to the saved file.

### 2. `crates/folio-integrations`

Replaces `crates/folio-cite/src/sync_cloud.rs` and drops `aws-lc-rs`, `base64`, `hex`, and `subtle` from `folio-cite`.

#### `oauth` (Shared OAuth 2.0/2.1 Core)

- `PkceChallenge::generate()` — 32-byte CSPRNG verifier (`URL_SAFE_NO_PAD`), SHA-256 `S256` challenge, 16-byte random `state`.
- `P256PublicJwk` — encodes uncompressed 65-byte SEC1 P-256 public key bytes into `{ "kty": "EC", "crv": "P-256", "x": "...", "y": "..." }`.
- `DpopKeyPair` — wraps `aws_lc_rs::signature::EcdsaKeyPair` (`ECDSA_P256_SHA256_FIXED_SIGNING`), generates fresh PKCS#8 v2 keypairs, persists PKCS#8 bytes inside the `0600` credential JSON, and builds compact ES256 `dpop+jwt` proofs (`typ`, `alg`, `jwk`, `jti`, `htm`, `htu`, `iat`, optional `nonce`, optional `ath` SHA-256 of access token).
- `LoopbackCallbackListener` — binds `std::net::TcpListener` on `127.0.0.1:0`, exposes `redirect_uri("http://127.0.0.1:<port>/callback")`, awaits one GET request with a bounded timeout, parses `code`, `state`, `iss`, and `error`, and replies with a clean HTML confirmation page.
- `parse_oauth_redirect_input(input)` — parses pasted redirect URLs or bare authorization codes (used by Mozilla FxA).
- `load_secret_json` / `save_secret_json` / `delete_secret_json` — atomic `0600` persistence via `folio_core::atomic_write_bytes`.

#### `firefox_sync` (Self-Contained Mozilla Sync 1.5 Module)

- Migrates `sync_cloud.rs` cleanly onto `crate::oauth` (`PkceChallenge`, `P256PublicJwk`, `parse_oauth_redirect_input`, `save_secret_json` / `load_secret_json` / `delete_secret_json`).
- Keeps all FxA `keys_jwe` ECDH-ES A256GCM unwrapping, Sync 1.5 Token Server exchange, HAWK MAC signing, and BSO AES-256-CBC/HMAC-SHA256 decryption intact with existing tests passing unchanged.

#### `atproto` (Self-Contained ATProto & `standard.site` Module)

- **`auth.rs`:**
  - Identity resolution: normalizes handles (`@alice.bsky.social` -> `alice.bsky.social`), resolves handle -> DID (`/.well-known/atproto-did` or PDS `com.atproto.identity.resolveHandle`), resolves DID -> PDS URL (`plc.directory/<did>` for `did:plc`, `https://<host>/.well-known/did.json` for `did:web`).
  - OAuth 2.1 discovery: fetches `<pds>/.well-known/oauth-protected-resource` -> Authorization Server issuer -> `<as>/.well-known/oauth-authorization-server` (`pushed_authorization_request_endpoint`, `authorization_endpoint`, `token_endpoint`, optional `revocation_endpoint`).
  - OAuth 2.1 flow: generates `PkceChallenge` + `DpopKeyPair`, binds `LoopbackCallbackListener` on `127.0.0.1:0`, POSTs PAR request (`client_id`, `redirect_uri`, `response_type=code`, `scope`, `state`, `code_challenge`, `code_challenge_method=S256`, `login_hint`) with ES256 DPoP header (retrying once on `use_dpop_nonce` with server `DPoP-Nonce`), opens browser to `<authorization_endpoint>?client_id=...&request_uri=...`, receives callback (`code`, `state`, `iss`), verifies `state` and `iss` equality, exchanges code at `token_endpoint` with DPoP + PKCE verifier, verifies token `sub == resolved_did` (and verifies DID's PDS matches issuer), stores `AtprotoCredentials::OAuth(...)`.
  - Default OAuth scope: `atproto blob:image/* include:site.standard.authFull repo:app.greengale.document`.
  - Default hosted native `client_id`: `https://alexispurslane.github.io/folio/client-metadata.json` (overridable by `FOLIO_ATPROTO_CLIENT_ID`; loopback mode `http://localhost?redirect_uri=...&scope=...` supported when configured).
  - Legacy session flow: `com.atproto.server.createSession` with handle + password (app password or main password). When the PDS returns HTTP 401 with `error == "AuthFactorTokenRequired"`, returns `AtprotoAuthOutcome::NeedsEmail2Fa` so the UI displays a verification code input and retries `createSession` with `authFactorToken`. Refreshes via `com.atproto.server.refreshSession`.
- **`client.rs`:**
  - `AtprotoClient` wraps `reqwest::Client` and `&mut AtprotoAccountSession`.
  - Executes `list_records`, `get_record`, `create_record`, `put_record`, `upload_blob`, and `get_blob` against the user's PDS, transparently attaching `Authorization: DPoP <access_token>` + `DPoP` proof (with `ath` and `use_dpop_nonce` retry + token refresh) or `Authorization: Bearer <access_jwt>` (with `refreshSession` retry).
- **`scanner.rs`:**
  - `scan_publications(&mut client)` lists all `site.standard.publication` records, all `app.greengale.publication` records, and up to 100 `site.standard.document` records on the user's PDS.
  - Matches documents to each publication by `document.site` (trimmed of trailing slashes, matching either publication AT-URI or publication `url`).
  - Infers `PublicationFormat` per publication:
    1. Most recent sibling `site.standard.document` `content.$type`:
       - `"pub.leaflet.content"` -> `PublicationFormat::Leaflet`
       - `"app.offprint.content"` -> `PublicationFormat::Offprint`
       - `"blog.pckt.content"` -> `PublicationFormat::Pckt`
       - `"app.greengale.document#contentRef"` -> `PublicationFormat::GreenGale`
       - `"at.markpub.markdown"` -> `PublicationFormat::Markpub`
    2. Base `url` host / `app.greengale.publication` hint when the publication has no sibling posts yet:
       - `*.leaflet.pub` or `leaflet.pub` -> `Leaflet`
       - `*.offprint.app` or `offprint.app` -> `Offprint`
       - `*.pckt.blog` or `pckt.blog` -> `Pckt`
       - `greengale.app` or matching `app.greengale.publication` -> `GreenGale`
    3. Fallback -> `Markpub` (`format_inferred_by_fallback: true` so the user can override in the Publish dialog if needed).
  - Infers `PathPattern` from sibling posts (`RkeyOnly` like `/<rkey>`, `PrefixedSlug(prefix)` like `/posts/<slug>`, or `RootSlug` like `/<slug>`), with host defaults (`Leaflet` -> `/<rkey>`, `GreenGale` -> `/<rkey>`, others -> `/<slug>`).
  - Fetches each publication's `icon` blob (if present and `<= 1 MB`) and caches `ScannedPublication` entries inside the local `atproto_account.json` (`0600`).
- **`common_doc.rs` (Shared UTF-8 Byte-Facet & PDS Blob Driver):**
  - `extract_common_publish_doc(snapshot: &DocumentSnapshot, doc_dir: Option<&Path>, fallback_title: &str) -> CommonPublishDoc`.
  - Parses Folio blocks and inline Markdown spans once into:
    - `title`, `description`, `tags`, `markdown`, and stripped plain-text `text_content` (no Markdown syntax).
    - `blocks: Vec<CommonBlock>` (`Paragraph`, `Heading { level, text }`, `Blockquote { paragraphs }`, `BulletList`, `OrderedList`, `TaskList`, `CodeBlock { language, code }`, `MathBlock { tex }`, `HorizontalRule`, `Image { source, alt }`).
    - Every rich-text run carries `FacetedText { plaintext: String, facets: Vec<CommonFacet> }` where every `CommonFacet` has UTF-8 byte offsets `byte_start < byte_end <= plaintext.len()` on valid UTF-8 char boundaries and feature kind (`Bold`, `Italic`, `Code`, `Strikethrough`, `Link(String)`).
  - Resolves local image paths relative to `doc_dir`, computes MIME type and `(width, height)` via `image`, deduplicates by canonical local path, and exposes a shared `upload_unique_images` step so each image is uploaded via `uploadBlob` at most once per publish across multiple checked publications.
- **`drivers.rs` (Thin Secondary Format Drivers):**
  - Pure data conversions from `(&CommonPublishDoc, &UploadedBlobMap)` to wire JSON:
    - `Leaflet` (`pub.leaflet.content` with one `pub.leaflet.pages.linearDocument` page + `pub.leaflet.blocks.*` + `pub.leaflet.richtext.facet` + `aspectRatio` blobs)
    - `Offprint` (`app.offprint.content` with `items` + `app.offprint.block.*` + `app.offprint.richtext.facet`)
    - `Pckt` (`blog.pckt.content` with `items` + `blog.pckt.block.*` + `blog.pckt.richtext.facet`)
    - `GreenGale` (builds both `app.greengale.document` record carrying canonical Markdown + image blob refs and `site.standard.document` with `content: { "$type": "app.greengale.document#contentRef", "uri": ..., "cid": ... }`)
    - `Markpub` (`at.markpub.markdown` with `flavor: "gfm"` and `text: { "$type": "at.markpub.text", "markdown": ... }`)
- **`publisher.rs`:**
  - `generate_tid()` — valid 13-character base32-sortable ATProto TID (`[234567abcdefghijklmnopqrstuvwxyz]`, monotonic microsecond timestamp + clock ID).
  - `publish_to_publications(...)` — uploads deduplicated images once, then for each selected publication computes or reuses `(rkey, path)` from `existing_links`, calls `putRecord` (if updating) or `createRecord` (if new, plus `putRecord` for `app.greengale.document` when targeting GreenGale), and returns per-publication outcomes (`Ok(PublishedPostLink)` or `Err(String)`).

### 3. `folio-ui` (`Settings > Integrations`, Titlebar & Command Palette, `Publish` Dialog)

#### Persistent Settings (`AppSettings::integrations`)

```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IntegrationSettings {
    #[serde(default = "default_true")]
    pub local_firefox_archive_enabled: bool,
    #[serde(default = "default_true")]
    pub firefox_sync_enabled: bool,
    #[serde(default = "default_true")]
    pub atproto_publishing_enabled: bool,
    /// Remembered publication AT-URIs pre-checked in the Publish dialog for future essays.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub default_publish_publications: Vec<String>,
}
```

#### `Settings > Integrations` (replaces `SettingsTab::FirefoxSync`)

- Sidebar item ID `settings-nav-integrations`, label `Integrations`, Command Palette command `Settings: Integrations`.
- One clean `kit::topic_section` / `kit::grouped_card` layout (or two clear topic sections: **Browser Library** and **Publishing**):
  1. **Local Firefox / Zen archive:** Checkbox (`settings-local-firefox-checkbox`) toggling `integrations.local_firefox_archive_enabled`. Turning it off immediately drops `FirefoxSyncWatcher`; turning it on spawns `FirefoxSyncWatcher` live. Displays local bookmark and history counts.
  2. **Firefox Sync:**
     - Signed out: description + `Sign in with Firefox Sync` button (`settings-firefox-signin`) -> inline redirect URL/code flow (`fxa-redirect-input`, `Connect`, `Copy Sign-In URL`, `Cancel`).
     - Signed in: `Sign in` button hidden; checkbox (`settings-firefox-sync-checkbox`) toggling `integrations.firefox_sync_enabled`, account email subtitle, plus `Sync Now` (when enabled) and `Disconnect` (`settings-firefox-disconnect`).
  3. **ATProto publishing (`standard.site`):**
     - Signed out: description + `Sign in with ATProto` button (`settings-atproto-signin`) -> inline compact sign-in panel with handle field (`atproto-handle-input`), primary `Sign in with browser` OAuth button (`atproto-oauth-start`), collapsible/secondary `Use app password` mode (`atproto-password-input` + optional `atproto-2fa-input` when `AuthFactorTokenRequired` triggers), and `Cancel`.
     - Signed in: `Sign in` button hidden; checkbox (`settings-atproto-checkbox`) toggling `integrations.atproto_publishing_enabled`, connected `@handle` and scanned publication count subtitle, plus `Disconnect` (`settings-atproto-disconnect`).

#### Titlebar `Publish` Button, Command Palette, and `Publish` Modal

- **Visibility rule (single invariant):** Both the top-right titlebar `Publish` button (`titlebar-publish`, placed immediately left of `titlebar-toggle-settings`) and the Command Palette `Publish` command (`publish.standard_site`) are enabled/shown ONLY when `atproto.session.is_some() && settings.integrations.atproto_publishing_enabled`.
- **`Publish` modal (`ActiveOverlay::Publish`, ID `publish-dialog`):**
  - Header: `Publish` title, subtle refresh publications icon button (`publish-refresh-publications`), close button (`publish-close`).
  - Document summary strip: editable `Title` field (`publish-title-input`, pre-filled from Document Metadata / H1 / tab title) and optional `Summary` field (`publish-description-input`).
  - Publications checklist: scrollable list of `ScannedPublication` rows (`publish-pub-row-{i}`), each showing:
    - Checkbox (`publish-pub-check-{i}`), pre-checked from `settings.integrations.default_publish_publications` (falling back to all publications when no defaults are saved yet).
    - Publication icon (24x24 rounded `image::Handle` decoded from cached PDS icon blob, or monochrome globe fallback).
    - Publication name, base URL, detected host format badge/label (e.g. `Leaflet`, `Offprint`, `Pckt`, `GreenGale`, `Markdown`), and quiet `Update` badge when `DocumentSidecar` already holds a `PublishedPostLink` for that publication.
    - Compact format selector dropdown ONLY when the format was inferred by fallback (or user expands format override) so empty custom-domain publications remain usable without cluttering normal rows.
  - Empty state: quiet message explaining that no `site.standard.publication` records were found on `@handle`, with a `Refresh` button and hint to create a publication on Leaflet, Offprint, Pckt, or GreenGale first.
  - Footer: status/result line (showing per-publication success links or error detail after publishing), `Cancel`, and primary `Publish` button (`publish-submit`, disabled when zero publications are checked or a publish is in flight).
  - On submit: updates `settings.integrations.default_publish_publications` with the checked publication AT-URIs (persisted to `settings.json`), runs `publish_to_publications` asynchronously, merges returned `PublishedPostLink`s into the active document's `DocumentSidecar`, and displays the outcome cleanly.

---

## State Classification and Level 3 Verification Plan

| State piece | Category | Verification layer |
|---|---|---|
| `DocumentSidecar` (`published_posts`), `IntegrationSettings` (`local_firefox_archive_enabled`, `firefox_sync_enabled`, `atproto_publishing_enabled`, `default_publish_publications`), `AtprotoAccountSession` (signed-in DID/handle + scanned publications), `FirefoxSyncCredentials` (signed-in state) | **Durable state** | Added to Layer 1 `ReferenceUiModel` (`model.rs`, `actions.rs`, `executor.rs`, `oracles.rs`) + `FolioApp::check_internal_invariants()` + reload persistence checks + Level 1 BDD scenarios |
| `ActiveOverlay::Publish`, inline ATProto/FxA sign-in form fields, in-flight auth/scan/publish flags, per-session modal title/description drafts and checkbox selections prior to submit | **Ephemeral UI state** | Kept out of `ReferenceUiModel`; verified by stateless modal-exclusivity & visibility invariants in `oracles.rs` and real clicks/dismissals in Layer 2 `layer2.rs` |
| `CommonPublishDoc` encoder, UTF-8 byte-facet ranges, format driver JSON mapping, publication format/path heuristic detector, TID & PKCE/DPoP JWT encoding | **Pure stateless logic** | Level 2 stateless PBTs + official wire-format fixture BDD scenarios |

## Ticket Order

1. **Ticket 1:** Unified `DocumentKey` and durable `DocumentSidecar` (`folio-core` + `folio-ui` lifecycle + Layer 1 RED/GREEN).
2. **Ticket 2:** `folio-integrations` crate: shared `oauth` core, migrated `firefox_sync`, ATProto OAuth 2.1 + `createSession` + XRPC client + `docs/oauth-client-metadata.json`.
3. **Ticket 3:** ATProto publication scanner, `CommonPublishDoc` UTF-8 facet/blob driver, thin format drivers (`leaflet`, `offprint`, `pckt`, `greengale`, `markpub`), and `publisher`.
4. **Ticket 4:** `Settings > Integrations`, titlebar and Command Palette `Publish`, `Publish` modal, and full Level 3 Layer 1 + Layer 2 verification, followed by Tier 3 Sway visual QA, `test-hardening.md` mutation lock-in, and 3-platform Nix release verification.
