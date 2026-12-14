# Folio audit 05: integrations security and citations

Audit date: 2026-12-14
Scope: `crates/folio-integrations/src/` (all 22 Rust files plus compiled-in WebExtension assets in `extensions/folio-substack-bridge/`) and `crates/folio-cite/src/` (all 14 Rust files).

## Executive summary

This review covers network and cryptographic security in `folio-integrations`, local browser and SQLite safety in `folio-cite`, and scaling, concurrency, and export behavior across the citation pipeline.

| Severity | Security | Reliability (performance, concurrency, correctness) | Total |
|---|---:|---:|---:|
| P0 | 2 | 0 | 2 |
| P1 | 9 | 5 | 14 |
| P2 | 4 | 6 | 10 |
| P3 | 1 | 2 | 3 |
| **Total** | **16** | **13** | **29** |

Highest-risk themes across the two crates:

1. Outbound network code trusts remote URLs and follows HTTP redirects without a shared SSRF guard or response-size cap. This affects the AppImage updater (`INT-01`, `INT-03`), citation metadata and favicon fetchers (`CITE-01`, `CITE-02`), ATProto OAuth and DID resolution (`INT-02`), and Firefox Sync (`INT-04`).
2. Image normalization decodes untrusted network and browser blobs with `image::load_from_memory` before checking pixel dimensions, enabling single-request OOM decompression bombs (`INT-03`, `CITE-02`).
3. Browser SQLite snapshotting copies `-shm` non-atomically alongside `-wal` and loads entire browser history tables without row limits into `/tmp` and RAM (`CITE-03`).
4. Citation indexing breaks its zero-work fixed-point guarantee on `LibraryUpdated` and large bibliographies (`CITE-06`), has a lost-update race between `flush_sync` and the worker thread (`CITE-05`), collides repeated footnote numbers (`CITE-07`), and deep-clones the entire 50,000-entry search index on every edit (`CITE-08`).

### Trust boundaries and primary attack surfaces

```mermaid
flowchart LR
    UserDoc["Document / User URL / Browser DB"]
    Ext["Substack WebExtension"]
    Net["Remote HTTP Servers (GitHub, PDS, FxA, Web, DOI)"]

    subgraph FI["folio-integrations"]
        Updater["updater.rs (AppImage exec)"]
        Atp["atproto/* + oauth.rs"]
        Fx["firefox_sync.rs"]
        Sub["substack/bridge.rs + extension.rs"]
    end

    subgraph FC["folio-cite"]
        Snap["sqlite_snapshot.rs + firefox.rs + chromium.rs"]
        Enrich["enrich.rs + favicon.rs"]
        Store["store.rs + search.rs + worker.rs"]
        Export["csl.rs + export.rs"]
    end

    Net -->|"Unvalidated URLs + redirects + no sig (INT-01, INT-03)"| Updater
    Net -->|"Loopback HTTP + IPv4 did:web + redirects (INT-02)"| Atp
    Net -->|"Unvalidated api_endpoint + state bypass (INT-04, INT-05)"| Fx
    Ext -->|"Custom-domain spoof + Origin: None (INT-06)"| Sub
    UserDoc -->|"Torn -shm copy + unbounded history OOM (CITE-03)"| Snap
    UserDoc -->|"SSRF + unbounded body + image bomb (CITE-01, CITE-02)"| Enrich
    Snap --> Store
    Enrich --> Store
    Store -->|"Race + cache churn + 50k clones (CITE-05..08)"| Export
    Export -->|"Stored XSS + YAML/BibTeX injection (CITE-04, CITE-11)"| UserDoc
```

## Findings table

| ID | Severity | Category | File:Line | Vulnerability / Bug | Concrete Fix |
|---|---|---|---|---|---|
| `INT-01` | P0 | Security | `crates/folio-integrations/src/updater.rs:174-178, 294-315, 418-447, 546-570` | AppImage updater trusts unvalidated `FOLIO_UPDATE_API_URL`, `asset_url`, `checksums_url`, and `html_url`, follows arbitrary HTTP redirects, and verifies `SHA256SUMS.txt` with no cryptographic signature. | Enforce HTTPS-only allowlisted GitHub hosts across initial URLs and redirects, disable `FOLIO_UPDATE_API_URL` in release builds (or require allowlisted HTTPS), validate `html_url` is HTTPS on `github.com`, and verify a pinned Ed25519/minisign signature over `SHA256SUMS.txt`. |
| `CITE-01` | P0 | Security | `crates/folio-cite/src/enrich.rs:28-129, 636-755`, `crates/folio-cite/src/favicon.rs:101-147`, `crates/folio-cite/src/filter.rs:15-36, 95-108` | Unrestricted SSRF in `fetch_citation_metadata`, `fetch_doi_metadata`, and `fetch_domain_favicon`: private, loopback, and cloud-metadata IPs are allowed, `normalize_domain` permits `@`/`?`/`#` injection, and redirects are followed without re-validation. | Add a shared public-IP URL validator and custom `reqwest::redirect::Policy` plus DNS-resolution IP check blocking loopback, RFC1918, link-local (`169.254.0.0/16`, `fe80::/10`), ULA, and IPv4-mapped IPv6 addresses on every hop. |
| `INT-02` | P1 | Security | `crates/folio-integrations/src/atproto/auth.rs:131-161, 185-259, 431, 456, 887-895`, `crates/folio-integrations/src/atproto/client.rs:70-74, 330-337, 424-429, 465-481` | Production ATProto code allows plaintext `http://127.0.0.1` and `http://[::1]`, accepts raw IPv4 addresses and `localhost:<port>` in `did:web`, allows query strings in PDS/issuer base URLs, and follows redirects on password/DPoP requests. | Gate loopback HTTP strictly under `#[cfg(test)]`, forbid raw IP literals, ports, and `localhost` in `did:web`, reject queries/paths on origin URLs, disable redirects on all ATProto auth and XRPC requests, and re-validate persisted `pds_url`/`token_endpoint` on load. |
| `INT-03` | P1 | Security | `crates/folio-integrations/src/updater.rs:376-379, 433-439`, `crates/folio-integrations/src/atproto/auth.rs:275, 286, 335, 501, 605, 897`, `crates/folio-integrations/src/atproto/client.rs:123, 169, 206, 235, 432, 486`, `crates/folio-integrations/src/atproto/scanner.rs:447-464`, `crates/folio-integrations/src/firefox_sync.rs:615, 671, 766, 799, 882` | Unbounded `resp.text().await` / `resp.bytes().await` reads allow OOM DoS (including checking `MAX_CHECKSUMS_BYTES` after buffering), and `normalize_publication_icon_to_png` decodes untrusted blobs without pixel-dimension limits. | Route every HTTP body read through one streaming `read_bounded_body(resp, max_bytes)` helper with per-endpoint caps, and check `into_dimensions()` plus `image::Limits` before decoding publication icons. |
| `INT-04` | P1 | Security | `crates/folio-integrations/src/firefox_sync.rs:48-70, 583-595, 696-710, 758-812`, `crates/folio-integrations/src/oauth.rs:463-499` | Pasting a Firefox Sync redirect URL without `state` bypasses OAuth CSRF validation completely, and `SyncEndpoints` plus Token Server `api_endpoint` accept unvalidated HTTP/internal URLs with redirect following. | Require non-empty constant-time `state` match whenever a URL is pasted (and verify redirect URI origin/path), validate HTTPS public hosts on all `SyncEndpoints` and `sync_tok.api_endpoint`, and disable redirects on FxA/Sync clients. |
| `INT-05` | P1 | Security | `crates/folio-integrations/src/firefox_sync.rs:74-84, 194-213, 357-454, 634-635, 831-840`, `crates/folio-integrations/src/oauth.rs:34-38, 579-588`, `crates/folio-integrations/src/atproto/types.rs:171-212`, `crates/folio-integrations/src/atproto/auth.rs:783-784, 891, 933-934`, `crates/folio-integrations/src/atproto/client.rs:361-362, 451-452` | `decrypt_keys_jwe` fails to enforce 16-byte GCM tag length (ciphertext/tag boundary malleability), ignores non-empty `enc_key` and `apu`/`apv`, `serde_json::Error` can leak plaintext secret values, and secret structs/buffers lack `Drop` zeroization. | Enforce `parts[1].is_empty()` and `tag.len() == 16`, include `apu`/`apv` in Concat KDF, redact `serde_json::Error` details on secret payloads, and implement `Drop` zeroization on `KeyBundle`, `ScopedSyncKey`, `FirefoxSyncCredentials`, `OAuthSessionCredentials`, `LegacySessionCredentials`, `PkceChallenge`, and temp buffers. |
| `INT-06` | P1 | Security | `crates/folio-integrations/src/substack/bridge.rs:61, 78, 201-208, 438-474`, `crates/folio-integrations/src/substack/extension.rs:87-104, 174-225`, `extensions/folio-substack-bridge/bridge_core.js:243-262` | Custom-domain Substack targets accept any `*.substack.com` subdomain as a valid origin/result host, `bridge.rs` permits `Origin: None` and any extension ID, tokens pass via browser argv/URL `#fragment`, and `FOLIO_EXTENSIONS_DIR` copies untrusted JS into Chrome's unpacked extension directory. | Bind custom domains to their known Substack subdomain (or require exact origin match), reject missing `Origin` and pin known extension IDs where possible, stop honoring `FOLIO_EXTENSIONS_DIR` in release builds without integrity checks, and validate `draft_id` and `draft_url` path format. |
| `INT-07` | P1 | Security | `crates/folio-integrations/src/updater.rs:168-173, 265-292, 320-336, 449-468, 519-594` | Path-based `fs::set_permissions` runs after `drop(file)` (TOCTOU and widened `0755` mode), `fs::rename` clobbers symlinks, relative `APPIMAGE` fails `is_appimage_dir_writable`, temp names are predictable, and `download_verify_and_install_appimage` does not re-check version or prerelease tags. | Use `OpenOptionsExt::mode(0o600)` plus `file.set_permissions` (`fchmod`) before `drop`, preserve owner/group mode bits, canonicalize symlinks (or reject symlink targets safely), use CSPRNG temp suffixes, reject `version.prerelease.is_some()` on stable, and re-check `info.version > cfg.current_version` plus `EXDEV` fallback. |
| `INT-08` | P1 | Security | `crates/folio-integrations/src/oauth.rs:305-460`, `crates/folio-integrations/src/atproto/auth.rs:732-746` | OAuth loopback listener skips `Host` header validation, parses `target` via `format!("http://127.0.0.1{target}")` (allowing `@evil.com/callback`), aborts the entire login flow on one stray/forged `/callback` request, and lacks `Cache-Control: no-store`. | Validate `Host == 127.0.0.1:<port>`, require `target.starts_with('/') && !target.starts_with("//")`, verify expected `state` inside `wait_for_callback` in constant time (ignoring forged probes instead of aborting), and send `Cache-Control: no-store` and `Referrer-Policy: no-referrer`. |
| `CITE-02` | P1 | Security | `crates/folio-cite/src/enrich.rs:657, 684, 727-736`, `crates/folio-cite/src/favicon.rs:20-37, 134-141` | `fetch_citation_metadata` calls unbounded `resp.text().await` before slicing to 128 KiB, `fetch_favicon_from_urls` buffers chunked/gzip responses unboundedly, and `normalize_favicon_to_png` runs `image::load_from_memory` with no dimension cap (decompression bomb). | Stream responses with a strict byte cap (`128 KiB` HTML, `2 MiB` DOI JSON, `512 KiB` favicon), reject non-HTML `Content-Type` before reading bodies, and enforce `into_dimensions()` plus `image::Limits` (`<= 2048x2048`, `<= 16 MiB` alloc) before decoding. |
| `CITE-03` | P1 | Reliability | `crates/folio-cite/src/sqlite_snapshot.rs:14-47`, `crates/folio-cite/src/firefox.rs:98, 255-309`, `crates/folio-cite/src/chromium.rs:103, 156-224`, `crates/folio-cite/src/favicon.rs:65-97` | `copy_sqlite_snapshot` copies `-shm` non-atomically and ignores `-wal` copy errors (causing `SQLITE_CORRUPT`), follows symlinks, copies huge DBs into `/tmp` (`tmpfs`) with no cap, and queries every history row with no SQL `LIMIT`. | Stop copying `-shm`, propagate `-wal`/`-journal` copy errors (prefer SQLite online backup when unlocked), reject symlinks (`symlink_metadata`) and enforce a file-size ceiling, put temp dirs under a prefixed folder cleaned on startup, add `LIMIT` + SQL pre-filtering on history queries, and set `PRAGMA trusted_schema = OFF`. |
| `CITE-04` | P1 | Security | `crates/folio-cite/src/export.rs:466-480, 602-607` | `export_html` writes `Image` and `Video` `path` into `src="..."` without scheme validation (allowing `javascript:` and `data:image/svg+xml` XSS), and `escape_html` omits single-quote escaping. | Allow only safe `http://`, `https://`, or relative file paths in `export_html` media `src` attributes, and escape `'` as `&#39;` in `escape_html`. |
| `CITE-05` | P1 | Reliability | `crates/folio-cite/src/worker.rs:213-233, 390-391, 579, 675` | `SharedCitationCache::publish_doc` performs a non-atomic `load` -> clone -> `insert` -> `store` on `ArcSwap`, causing lost updates and stale `has_any_citations` when `flush_sync` (UI thread) races with the `CitationWorker` thread. | Serialize `docs` updates through `ArcSwap::rcu` (or a small write mutex guarding both `docs` and `has_any_citations`) while keeping lock-free reads. |
| `CITE-06` | P1 | Reliability | `crates/folio-cite/src/worker.rs:104, 205-211, 472-482, 528-546, 660, 685-698, 766` | `LibraryUpdated` calls `reformat_tracked(..., force_emit = true)` on every open document (bumping `labels_epoch`, invalidating shaping caches, and writing SQLite every 30s), >256-entry `DerivedBibliography` echoes trigger full parallel scans, and `cited_blocks` never evicts old block generations. | Skip `LibraryUpdated` for docs with zero citations or unchanged cited metadata (pass `force_emit = false`), fast-path `EditOrigin::DerivedBibliography` when `bibliography_matches_snapshot` holds, only fire `on_usages_changed` when cited keys change, and rotate/prune `cited_blocks` epochs periodically and on `CloseDoc`. |
| `CITE-07` | P1 | Reliability | `crates/folio-cite/src/worker.rs:811-836`, `crates/folio-cite/src/csl.rs:195-229` | `build_inline_labels_map` keys inline display labels by `key@loc`, so citing the same source twice in `Footnote` mode overwrites the first superscript number (`¹`) with the last (`³`). | Key occurrence-sensitive inline labels by `(block_idx, byte_start)` (or occurrence index) in addition to signature fallback, so each footnote anchor renders its own superscript number. |
| `CITE-08` | P1 | Reliability | `crates/folio-cite/src/search.rs:126-214, 274-297`, `crates/folio-cite/src/store.rs:185-194, 208-308, 408-498` | At 50k+ archived entries, every `CitationSearchIndex` mutation deep-clones all 50k entries/maps, `search_filtered` allocates a fresh `Matcher` and scans single-threaded per keystroke, and every 30s sync runs 50k unprepared SQL `UPDATE`s plus `O(N * D)` URL parsing against `ignored_domains`. | Wrap entries in `Arc<BookmarkCitation>` (or persistent/delta overlay), reuse `Matcher` and offload/cap search work, skip no-op SQL `UPDATE`s via `prepare_cached`, pre-normalize `ignored_domains` into a `HashSet` suffix lookup, and avoid loading all `cite_key`s unless inserting. |
| `INT-09` | P2 | Security | `crates/folio-integrations/src/atproto/auth.rs:97-104, 394-405, 799-805`, `crates/folio-integrations/src/atproto/drivers.rs:889-896` | `resolve_handle_and_pds` on `did:` accepts unvalidated, unverified `alsoKnownAs` handles (spoofing), `complete_atproto_oauth` allows `tok.scope == None`, and `try_rewrite_image_dest` interpolates raw `did`/`cid` into Markdown image URLs. | Validate and bidirectionally verify `alsoKnownAs` handles (falling back to the DID on mismatch), require `tok.scope` to be `Some` and contain `"atproto"`, and percent-encode `did` and `cid` via `Url::query_pairs_mut` in `try_rewrite_image_dest`. |
| `INT-10` | P2 | Security | `crates/folio-integrations/src/substack/bridge.rs:115-211, 248, 488-496, 604-614`, `crates/folio-integrations/src/substack/extension.rs:236-278`, `extensions/folio-substack-bridge/content.js:123-180, 246-249` | Substack bridge handles TCP streams synchronously (one idle browser preconnect stalls it for 5s), writes `img.mime_type` raw into HTTP headers, passes up to 256 KiB unsanitized error text, writes extension files non-atomically with brittle JSON string replacement, and lacks HTTP 429 backoff in `content.js`. | Handle bridge connections on short-lived worker tasks or non-blocking poll with small concurrency cap, validate `content_type` against CR/LF, cap/sanitize error messages, write extension files atomically using `serde_json` transforms, and add `Retry-After` / exponential backoff on HTTP 429 in `content.js`. |
| `INT-11` | P2 | Reliability | `crates/folio-integrations/src/firefox_sync.rs:711-736, 821-830, 887-889, 900-952` | `fetch_collection_bsos` advances `last_*_modified` even when truncated at 50 pages (permanently losing items past 50k), lacks a `seen_offsets` cycle guard, omits `X-If-Unmodified-Since`, and `hawk_get` turns 404 on `/storage/crypto/keys` into `"[]"`. | Only advance `last_*_modified` when pagination reaches `next_offset.is_none()`, track `seen_offsets`, send `X-If-Unmodified-Since` from page 1's `x-weave-timestamp`, and handle `404` explicitly in `fetch_collection_bsos` instead of inside `hawk_get`. |
| `INT-12` | P2 | Security | `crates/folio-integrations/src/oauth.rs:305-334, 552-561`, `crates/folio-cite/src/store.rs:56-64` | `create_secret_parent_dirs` leaves an already-existing `0755` Folio data directory world-readable, `CitationStore::open` creates `citations.db` with default umask (`0644`), exposing private browsing history, and `LoopbackCallbackListener::wait_for_callback` has no cancellation flag. | Explicitly `chmod 0o700` the Folio data directory on Unix and `0o600` on `citations.db` (and its `-wal`/`-shm` peers via umask/parent dir), and add a shared `Arc<AtomicBool>` cancel flag to `LoopbackCallbackListener::wait_for_callback`. |
| `CITE-09` | P2 | Reliability | `crates/folio-cite/src/local_watcher.rs:36-123, 131-186` | `LocalBrowserWatcher::drop` does not join its thread, the loop wakes every 2s with `thread::sleep` (violating zero-idle-CPU and stalling shutdown), any single-profile or favicon change re-snapshots every profile, and `name.starts_with("History")` matches `History Provider Cache`. | Block on `stop_rx.recv_timeout(...)` with a long fallback interval (for example 30s when `notify` is healthy) or channel select, join `_handle` in `Drop`, track dirty flags per profile and per kind (data vs favicons), and match exact filenames (`History`, `History-wal`, `History-journal`). |
| `CITE-10` | P2 | Reliability | `crates/folio-cite/src/enrich.rs:479, 509-524, 543-560, 774-847` | `decode_html_entities` double-decodes `&amp;lt;` to `<` and omits numeric entities, `extract_meta_tags` breaks on quoted `>` and matches `<metadata>` and commented/script tags, author dedup is `O(K^2)`, and `strip_inline_markup` truncates titles at mathematical `<`. | Decode HTML entities in one pass (including decimal/hex numeric references), scan `<meta` respecting quotes/comments/`<script>`/`<style>` and tag-name boundaries, deduplicate authors with a `HashSet` plus a count cap, and only strip recognized HTML/XML tags in `strip_inline_markup`. |
| `CITE-11` | P2 | Security | `crates/folio-cite/src/export.rs:26-64, 171-225, 563-569` | `escape_yaml` does not escape newlines or control chars and leaves `cite_key`, `date`, and `accessed_at` unquoted/unescaped (YAML injection/breakage). `escape_bibtex` does not escape `\`, `%`, `#`, `&`, or newlines and leaves `cite_key` and `accessed_at` unescaped. | Quote and escape all YAML strings with full JSON/YAML string escaping (or serialize via a YAML emitter) including `date` and `accessed_at`, and sanitize BibTeX keys plus escape `\`, `{`, `}`, `%`, `#`, `&`, and newlines in every BibTeX field. |
| `CITE-12` | P2 | Reliability | `crates/folio-cite/src/export.rs:128-139, 259-264, 397-414, 439-443, 504-517` | `export_markdown` and `export_html` do not skip `block.omitted` blocks, `export_html` emits a separate `<ol>`/`<ul>` per list item (all numbered items render as `1.`), renders alphabetical bibliographies inside `<ol>`, and `export_csl_json` drops ISO timestamps and slash dates. | Skip `block.omitted` in both exporters, group contiguous `BulletItem`/`NumberedItem` blocks into one `<ul>`/`<ol>`, use `<ul>` for alphabetical bibliographies and `<ol>` for footnotes, and reuse flexible date parsing in `export_csl_json`. |
| `CITE-13` | P2 | Reliability | `crates/folio-cite/src/csl.rs:271-277, 375-406, 491-538` | `elem_children_to_markdown` emits invalid Markdown for space-padded italics (`*Nature *`) and URLs containing `)`, `bookmark_to_hayagriva_entry` sets `accessed_at` as publication date when `date` is absent, and `parse_author_person` misclassifies org names, particles, and `Jr.` suffixes. | Trim whitespace outside `*`/`**` markers, percent-encode `(` and `)` in Markdown link URLs and escape text/markup, leave publication `date` unset when unknown (relying on `QualifiedUrl::visit_date`), and construct `hayagriva::types::Person` fields directly instead of round-tripping comma strings. |
| `CITE-14` | P2 | Reliability | `crates/folio-cite/src/store.rs:56-135, 502-550, 963-1004`, `crates/folio-cite/src/search.rs:126-214, 312-338` | `CitationStore` lacks `PRAGMA busy_timeout` and sort/count indexes, `forget_url`/`forget_domain` orphan `document_usages` and subdomain favicons, `generate_unique_cite_key_with` probes linearly (`O(K^2)`), and `CitationSearchIndex` omits `cite_key` from haystacks and breaks sorted order on incremental updates. | Set `PRAGMA busy_timeout = 5000`, add indexes on `(is_bookmark DESC, frecency DESC, id DESC)` and `source`, clean up `document_usages` and subdomain favicons on forget, include `cite_key` in `build_haystack`, and maintain sorted order or re-sort affected rows. |
| `INT-13` | P3 | Reliability | `crates/folio-integrations/src/atproto/publisher.rs:134-180`, `crates/folio-integrations/src/publish/types.rs:43-54`, `crates/folio-integrations/src/publish/common_doc.rs:796-962`, `crates/folio-integrations/src/atproto/scanner.rs:118-186` | GreenGale dual publish orphans `app.greengale.document` if `site.standard.document` fails, `FacetedText::facet_boundaries` skips `is_char_boundary`, `common_doc` scans unclosed delimiters in `O(N^2)`, and `scan_publications` fetches icons sequentially with no count cap. | Record or clean up partial GreenGale writes on failure, check `is_char_boundary` in `facet_boundaries`, memoize failed delimiter positions in `common_doc`, and cap/batch publication icon downloads. |
| `INT-14` | P3 | Security | `crates/folio-integrations/src/atproto/types.rs:177`, `crates/folio-integrations/src/firefox_sync.rs:544-573, 869`, `crates/folio-integrations/src/updater.rs:597-603`, `crates/folio-integrations/src/publish/local_images.rs:241-246` | ATProto stores `revocation_endpoint` without implementing logout revocation, `build_hawk_header` does not reject quotes in `creds.id` or handle clock-skew retries, `relaunch_appimage` inherits stale `LD_LIBRARY_PATH`/`APPDIR`, and SVG validation splits `<!DOCTYPE>` on the first `>`. | Implement ATProto token revocation on disconnect, validate `creds.id` characters and retry once on Hawk `ts` skew, clear stale AppImage loader env vars on relaunch, and handle bracketed internal subsets in `<!DOCTYPE>`. |
| `CITE-15` | P3 | Reliability | `crates/folio-cite/src/firefox.rs:91-106`, `crates/folio-cite/src/chromium.rs:93-100`, `crates/folio-cite/src/csl.rs:133-142, 488, 496`, `crates/folio-cite/src/worker.rs:252-309`, `crates/folio-cite/src/local_watcher.rs:110` | Profile discovery deduplicates lexical paths instead of canonical paths, `csl.rs` forces all locators to `Locator::Page` and replaces `,.` globally, `CitationWorker` does not join its thread on `Drop`, and `LocalBrowserWatcher::spawn_full` panics on thread-spawn failure. | Canonicalize discovered profile dirs before deduplicating, parse locator prefixes (`ch.`, `sec.`, `para.`), join `CitationWorker` on `Drop`, and return `Result` (or log and degrade) if watcher thread spawn fails. |

---

## Detailed findings

### P0: Critical

#### `INT-01` (P0, Security): AppImage updater trusts unvalidated URLs, allows HTTP redirects, and lacks cryptographic signature verification

Files:
- `crates/folio-integrations/src/updater.rs:174-178`
- `crates/folio-integrations/src/updater.rs:294-315`
- `crates/folio-integrations/src/updater.rs:418-447`
- `crates/folio-integrations/src/updater.rs:546-570`

Code:
```rust
let releases_api_url = std::env::var("FOLIO_UPDATE_API_URL")
    .ok()
    .map(|s| s.trim().to_owned())
    .filter(|s| !s.is_empty())
    .unwrap_or_else(|| DEFAULT_GITHUB_RELEASES_API_URL.to_owned());
```
where
- `releases_api_url` = the endpoint queried for release metadata JSON.
- `DEFAULT_GITHUB_RELEASES_API_URL` = `"https://api.github.com/repos/alexispurslane/folio/releases/latest"`.

```rust
let checksums_url = release
    .assets
    .iter()
    .find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS.txt"))
    .map(|a| a.browser_download_url.clone());

let html_url = if release.html_url.trim().is_empty() {
    DEFAULT_GITHUB_RELEASES_HTML_URL.to_owned()
} else {
    release.html_url.clone()
};
```
where
- `checksums_url` = the unvalidated download URL taken from the release JSON for `SHA256SUMS.txt`.
- `html_url` = the unvalidated release page URL opened in the user's browser when the AppImage directory is read-only.

Exploit scenario:
1. `UpdaterConfig::from_current_env` reads `FOLIO_UPDATE_API_URL` with no scheme or host restriction. A desktop shortcut, shell profile, or local script that sets `FOLIO_UPDATE_API_URL=http://attacker.example/latest.json` redirects Folio's auto-updater to an attacker server over plaintext HTTP.
2. `select_release_update` copies `asset.browser_download_url`, `checksums_url`, and `release.html_url` directly from JSON without checking for `https://` or an allowlisted GitHub host. `download_verify_and_install_appimage` fetches `sums_url` and `asset_url` through a default `reqwest::Client` that follows up to 10 redirects across schemes and hosts.
3. Because both `SHA256SUMS.txt` and the AppImage binary come from the same unauthenticated JSON payload, any attacker who can tamper with the API response, redirect an asset download, or hijack the GitHub release supplies a matching SHA-256 digest for a trojanized ELF binary. Folio marks it executable (`0o755`), replaces the AppImage, and executes it via `relaunch_appimage`.
4. If `release.html_url` contains `file:///...` or another non-HTTPS URI, opening it passes an untrusted URI to the OS launcher.

Minimal fix:
1. Validate every updater URL (`releases_api_url`, `asset_url`, `checksums_url`, `html_url`) with an HTTPS-only allowlist (`api.github.com`, `github.com`, `objects.githubusercontent.com`, `release-assets.githubusercontent.com`) and reject credentials, non-HTTPS schemes, and private IPs. Restrict `FOLIO_UPDATE_API_URL` to debug/test builds (`#[cfg(any(test, debug_assertions))]`).
2. Attach a custom `reqwest::redirect::Policy` on the updater client that enforces the same HTTPS host allowlist on every redirect hop.
3. Ship an embedded release Ed25519 (or minisign) public key in the binary, download `SHA256SUMS.txt.sig` alongside `SHA256SUMS.txt`, and verify the cryptographic signature over `SHA256SUMS.txt` before hashing or replacing the AppImage.

---

#### `CITE-01` (P0, Security): Unrestricted SSRF in citation metadata enrichment and favicon fetching

Files:
- `crates/folio-cite/src/enrich.rs:28-129, 636-755`
- `crates/folio-cite/src/favicon.rs:101-147`
- `crates/folio-cite/src/filter.rs:15-36, 95-108`

Code:
```rust
let resp = client
    .get(url)
    .timeout(Duration::from_secs(6))
    .header("User-Agent", "Folio/0.1 (Academic Markdown Writer)")
    .send()
    .await
    .map_err(|e| CiteError::Http(e.to_string()))?;
```
where
- `client` = the caller-supplied `reqwest::Client` built with default redirect following and no IP filter.
- `url` = the citation URL from a pasted manual link, browser bookmark, or document entry.

```rust
let dom = normalize_domain(domain);
if dom.is_empty() {
    return Ok(None);
}
let candidates = [
    format!("https://{dom}/favicon.ico"),
    format!("https://{dom}/favicon.png"),
    format!("https://{dom}/apple-touch-icon.png"),
];
fetch_favicon_from_urls(client, &candidates).await
```
where
- `dom` = the string returned by `normalize_domain`, which strips neither credentials (`user@host`) nor query/fragment characters (`?`, `#`) when no scheme is present (`filter.rs:29-35`), and does not reject IP literals.
- `candidates` = the three HTTPS favicon URLs requested with default redirect following.

Exploit scenario:
1. `parse_manual_citation_url` checks only `host.contains('.')` (`enrich.rs:105`), which passes every IPv4 literal and IPv4-mapped IPv6 literal. A user or shared document citing `http://169.254.169.254/latest/meta-data/` or `http://127.0.0.1:8080/internal` causes `fetch_citation_metadata` to send an outbound HTTP GET to loopback or link-local metadata endpoints and store `<title>` / `<meta>` text in the citation library.
2. Even when the initial URL is a public host (including `https://doi.org/{encoded}` in `fetch_doi_metadata` at `enrich.rs:667` or `https://<domain>/favicon.ico` in `favicon.rs:110`), the default `reqwest::Client` follows `302 Location: http://127.0.0.1:<port>/...` or `http://169.254.169.254/...` redirects into loopback or LAN services.
3. Passing `"evil.com?x=1#"` or `"127.0.0.1"` to `fetch_domain_favicon` injects query/fragment syntax or probes internal IPs directly.
4. `is_noise_auth_or_local_url` (`filter.rs:95-108`) only filters `localhost`, `127.0.0.1`, `::1`, `0.0.0.0`, and `*.local`. It misses `127.0.0.2`, `10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `169.254.0.0/16`, `fc00::/7`, `fe80::/10`, `::ffff:127.0.0.1`, and `*.localhost`.

Minimal fix:
1. Implement a shared `validate_public_http_url(raw: &str)` helper that allows only `http` and `https`, forbids embedded credentials, rejects private/loopback/link-local/multicast/unspecified/ULA/IPv4-mapped-private IP literals, and resolves DNS (via a custom `reqwest::dns::Resolve` wrapper or pre-connect socket check) to block DNS rebinding to non-global IPs.
2. Validate every redirect hop via a custom `reqwest::redirect::Policy` (capped at 5 hops) instead of relying on `reqwest`'s default policy.
3. Harden `normalize_domain` so scheme-less inputs reject `@`, `?`, `#`, whitespace, and non-DNS characters, and reject IP addresses in `fetch_domain_favicon`.

---

### P1: High

#### `INT-02` (P1, Security): ATProto discovery, `did:web`, and XRPC permit production loopback HTTP, IPv4 `did:web`, query-injected base URLs, and credential-forwarding redirects

Files:
- `crates/folio-integrations/src/atproto/auth.rs:131-161, 185-259, 431, 456, 887-895`
- `crates/folio-integrations/src/atproto/client.rs:70-74, 330-337, 424-429, 465-481`

Code:
```rust
let scheme_ok = match parsed.scheme() {
    "https" => parsed.host().is_some(),
    "http" => matches!(
        parsed.host(),
        Some(Host::Ipv4(ip)) if ip == Ipv4Addr::LOCALHOST
    ) || matches!(
        parsed.host(),
        Some(Host::Ipv6(ip)) if ip == Ipv6Addr::LOCALHOST
    ),
    _ => false,
};
```
where
- `parsed` = a remote `serviceEndpoint`, `authorization_servers`, `token_endpoint`, `pushed_authorization_request_endpoint`, or `authorization_endpoint` URL from an untrusted DID document or `.well-known` JSON response.

```rust
let host_ok = is_valid_domain_labels(raw_host, false)
    || (opt_port.is_some() && raw_host.eq_ignore_ascii_case("localhost"));
```
where
- `raw_host` = the host portion extracted from `did:web:<host_part>`.
- `is_valid_domain_labels(raw_host, false)` = domain label validator with `require_alpha_tld = false`, which accepts numeric-only labels such as `127.0.0.1` and `169.254.169.254`.

Exploit scenario:
1. A malicious DID document advertises `serviceEndpoint: "http://127.0.0.1:9222"` or a PDS advertises `pushed_authorization_request_endpoint: "http://127.0.0.1:PORT/admin"`. Because loopback HTTP is accepted outside `#[cfg(test)]`, Folio sends `GET` and `POST` requests to arbitrary local ports.
2. `did:web:127.0.0.1%3A8443` and `did:web:169.254.169.254` pass `is_valid_domain_labels(..., false)` because all four IPv4 octets are ASCII alphanumeric, and `did:web:localhost%3A8080` is explicitly allowed in production.
3. `validate_https_or_loopback_url` does not reject `parsed.query().is_some()`. A PDS URL like `"https://pds.example?x=1"` turns `format!("{pds}/.well-known/oauth-protected-resource")` (`auth.rs:431`) and `AtprotoClient::xrpc_url` (`client.rs:72`) into query-injected URLs targeting `/`.
4. All ATProto `reqwest` calls follow redirects by default. A `307`/`308` redirect on `create_legacy_session` (`auth.rs:888-892`) forwards the JSON request body containing the user's plaintext password to another origin or plaintext HTTP, and `AtprotoClient` forwards custom `DPoP` headers across redirects.
5. `AtprotoClient` never re-validates persisted `session.pds_url` or `oauth.token_endpoint` loaded from disk before attaching `DPoP` or `Bearer` credentials.

Minimal fix:
1. Restrict loopback `http://`, `localhost`, and custom `did:web` ports strictly to `#[cfg(test)]` (or an explicit test-only flag on `AtprotoClientConfig`).
2. Require `require_alpha_tld = true` and reject `IpAddr::from_str(raw_host).is_ok()` in `parse_did_web_host`.
3. Reject `parsed.query().is_some()` and non-empty paths on origin-only URLs (`pds_url`, `issuer`), and enforce global-IP validation on all remote ATProto endpoints.
4. Use `reqwest::redirect::Policy::none()` for all ATProto discovery, OAuth, legacy auth, and XRPC requests, and re-validate `pds_url` and `token_endpoint` inside `AtprotoClient::new` or before sending requests.

---

#### `INT-03` (P1, Security): Unbounded HTTP response reads and publication icon decompression bombs

Files:
- `crates/folio-integrations/src/updater.rs:376-379, 433-439`
- `crates/folio-integrations/src/atproto/auth.rs:275, 286, 335, 501, 605, 897`
- `crates/folio-integrations/src/atproto/client.rs:123, 169, 206, 235, 432, 486`
- `crates/folio-integrations/src/atproto/scanner.rs:447-464`
- `crates/folio-integrations/src/firefox_sync.rs:615, 671, 766, 799, 882`

Code:
```rust
let bytes = resp
    .bytes()
    .await
    .map_err(|e| format!("failed to read SHA256SUMS.txt: {e}"))?;
if bytes.len() > MAX_CHECKSUMS_BYTES {
    return Err("SHA256SUMS.txt exceeds maximum allowed size".into());
}
```
where
- `resp` = HTTP response for `SHA256SUMS.txt`.
- `MAX_CHECKSUMS_BYTES` = `256 * 1024` bytes, checked only after `resp.bytes().await` buffers the entire response into RAM.

```rust
fn normalize_publication_icon_to_png(raw: &[u8]) -> Option<Vec<u8>> {
    if raw.is_empty() || raw.len() > MAX_ICON_BYTES {
        return None;
    }
    let decoded = image::load_from_memory(raw).ok()?;
```
where
- `raw` = compressed image bytes up to `MAX_ICON_BYTES` (`1_048_576` bytes).
- `image::load_from_memory` = full raster decoder with default limits (up to 512 MiB per image).

Exploit scenario:
1. An attacker-controlled handle domain (`https://<handle>/.well-known/atproto-did`), `did:web` server, PDS, OAuth AS, Sync server, or misconfigured update server streams gigabytes of data on any of the unbounded `resp.text().await` or `resp.bytes().await` calls, exhausting RAM and crashing Folio.
2. In `atproto/client.rs`, only `get_blob` passes `max_response_bytes: Some(MAX_ICON_BYTES)`. Every other XRPC method (`list_records`, `upload_blob`, `create_record`, `put_record`, `refresh_legacy_session`) passes `None` and reads unboundedly.
3. A 20 KiB crafted PNG or WebP icon with dimensions `16384 x 8192` passes `raw.len() <= MAX_ICON_BYTES` in `scanner.rs:448` and forces `image::load_from_memory` to allocate ~512 MiB of RGBA pixels on the worker thread.

Minimal fix:
1. Extract `read_bounded_body` (currently private in `atproto/client.rs:495-520`) into a shared crate helper and call it on every HTTP response across `updater.rs`, `atproto/auth.rs`, `atproto/client.rs`, and `firefox_sync.rs` (for example: 256 KiB for metadata/checksums/tokens, 4 MiB for `listRecords` JSON, 16 MiB per Sync storage page).
2. Also reject `resp.content_length() > Some(MAX_APPIMAGE_BYTES)` upfront in `stream_and_hash_appimage` before writing to disk.
3. In `normalize_publication_icon_to_png`, read header dimensions via `image::ImageReader::new(Cursor::new(raw)).with_guessed_format()` with explicit `image::Limits` (`max_image_width = Some(2048)`, `max_image_height = Some(2048)`, `max_alloc = Some(16 * 1024 * 1024)`) before decoding.

---

#### `INT-04` (P1, Security): Firefox Sync OAuth CSRF `state` bypass and unvalidated `SyncEndpoints` / `api_endpoint`

Files:
- `crates/folio-integrations/src/firefox_sync.rs:48-70, 583-595, 696-710, 758-812`
- `crates/folio-integrations/src/oauth.rs:463-499`

Code:
```rust
let (code, returned_state) = parse_oauth_redirect_input(redirect_or_code)?;
if let Some(ref st) = returned_state
    && st != &pending.state
{
    return Err(IntegrationError::Auth(
        "OAuth state mismatch; start sign-in again".into(),
    ));
}
```
where
- `redirect_or_code` = user-pasted redirect URL or bare authorization code.
- `returned_state` = `Option<String>` parsed from the `state` query parameter, which is `None` if `state` is missing or empty (`oauth.rs:481`).
- `pending.state` = the CSRF token generated at sign-in start.

Exploit scenario:
1. An attacker gives the user a redirect URL `https://accounts.firefox.com/oauth/success/a2270f727f45f648?code=<attacker_code>` with the `state` parameter removed (or set to `&state=`). `parse_oauth_redirect_input` returns `(code, None)`, so `if let Some(ref st) = returned_state` skips CSRF validation completely and binds the victim's Folio instance to an attacker-controlled Firefox Sync account (login CSRF).
2. In `sync_cloud_collections` (`firefox_sync.rs:701-709`), `sync_tok.api_endpoint` comes from the Token Server JSON and is passed straight to `Url::parse(&format!("{api_base}/storage/..."))` with zero validation. If `api_endpoint` (or a persisted `SyncEndpoints` URL in `firefox_sync_account.json`) uses `http://`, points to `127.0.0.1` or `169.254.169.254`, or redirects via `307`/`308`, Folio leaks HAWK tokens, `X-KeyID`, `refresh_token`, or `code_verifier` or performs SSRF.

Minimal fix:
1. Distinguish URL input from bare-code input in `parse_oauth_redirect_input`: when the input is an HTTP(S) URL, require `state` to be present, verify it in constant time (`ct_eq`) against `pending.state`, and verify that the URL matches `pending.endpoints.redirect_uri` (origin and path).
2. Validate `SyncEndpoints` URLs and `sync_tok.api_endpoint` against HTTPS-only public host rules (gating loopback HTTP strictly under `#[cfg(test)]`) with no query, fragment, or embedded credentials.
3. Disable HTTP redirects on the FxA/Sync HTTP client so `307`/`308` responses cannot forward `refresh_token`, `code_verifier`, or `X-KeyID`.

---

#### `INT-05` (P1, Security): JWE tag-length malleability, missing `ECDH-ES` checks, secret leaks in `serde_json` errors, and unzeroized key material

Files:
- `crates/folio-integrations/src/firefox_sync.rs:74-84, 194-213, 357-454, 634-635, 831-840`
- `crates/folio-integrations/src/oauth.rs:34-38, 579-588`
- `crates/folio-integrations/src/atproto/types.rs:171-212`
- `crates/folio-integrations/src/atproto/auth.rs:783-784, 891, 933-934`
- `crates/folio-integrations/src/atproto/client.rs:361-362, 451-452`

Code:
```rust
let (protected_b64, _enc_key_b64, iv_b64, ct_b64, tag_b64) =
    (parts[0], parts[1], parts[2], parts[3], parts[4]);
...
let mut ct_and_tag = B64_URL.decode(ct_b64)...?;
let tag = B64_URL.decode(tag_b64)...?;
ct_and_tag.extend_from_slice(&tag);
```
where
- `_enc_key_b64` = the JWE Encrypted Key segment (`parts[1]`), which RFC 7518 §4.6 requires to be empty for `alg: "ECDH-ES"`, but is never checked.
- `ct_and_tag` = concatenation of ciphertext and tag passed to `open_in_place` without checking `tag.len() == 16`.

Exploit and failure scenarios:
1. Because `tag.len() == 16` is not checked before `ct_and_tag.extend_from_slice(&tag)`, moving bytes between `parts[3]` (`ct_b64`) and `parts[4]` (`tag_b64`) produces the same `ct_and_tag` buffer and passes AES-GCM verification, violating RFC 7516 compact JWE validation.
2. `concat_kdf_a256gcm` hardcodes `0u32` for both `PartyUInfo` (`apu`) and `PartyVInfo` (`apv`) without checking whether the JWE header contains `apu` or `apv`, violating RFC 7518 §4.6.2 and failing decryption if FxA includes either field.
3. Secret-bearing JSON deserialization errors (`firefox_sync.rs:437, 635, 840`, `oauth.rs:586`, `atproto/auth.rs:784, 934`, `atproto/client.rs:362, 452`) interpolate `{e}` from `serde_json::Error` directly into `IntegrationError`. On type mismatches, `serde_json` formats `invalid type: string "<actual_secret_value>"`, leaking plaintext `kSync`, bulk keys, `access_token`, `refresh_token`, or PKCS#8 keys into UI toasts and logs.
4. While `DpopKeyPair` zeroizes its private key on `Drop`, `KeyBundle` (`enc_key`, `hmac_key`), `ScopedSyncKey`, `FirefoxSyncCredentials`, `OAuthSessionCredentials` (`dpop_pkcs8_b64`, `access_token`, `refresh_token`), `LegacySessionCredentials`, `PkceChallenge`, `load_secret_json`'s `raw: String`, `create_legacy_session`'s password JSON `String`, and `decrypt_keys_jwe`'s `cek` and `ct_and_tag` buffers remain in heap/stack memory unzeroized after drop.

Minimal fix:
1. In `decrypt_keys_jwe`, reject `!parts[1].is_empty()` and `tag.len() != AES_256_GCM.tag_len()`, and parse optional base64url `apu`/`apv` fields from `JweHeader` into `concat_kdf_a256gcm`.
2. For all secret-bearing JSON parses, map `serde_json::Error` to a fixed message with `err.line()` and `err.column()` (never `{err}` Display output).
3. Implement `Drop` calling `zeroize_bytes` on `KeyBundle`, `ScopedSyncKey`, `FirefoxSyncCredentials`, `OAuthSessionCredentials`, `LegacySessionCredentials`, `PkceChallenge`, and zeroize temporary decrypted byte buffers (`cek`, `ct_and_tag`, `keys_plain`, `raw`, and legacy password request body) before drop.

---

#### `INT-06` (P1, Security): Substack custom-domain spoofing, permissive bridge `Origin` checks, URL-fragment token exposure, and `FOLIO_EXTENSIONS_DIR` JS injection

Files:
- `crates/folio-integrations/src/substack/bridge.rs:61, 78, 201-208, 438-474`
- `crates/folio-integrations/src/substack/extension.rs:87-104, 174-225`
- `extensions/folio-substack-bridge/bridge_core.js:243-262`

Code:
```rust
fn is_allowed_origin(origin: Option<&str>) -> bool {
    match origin {
        None => true,
        Some(raw) => {
            let lower = raw.trim().to_ascii_lowercase();
            lower.starts_with("moz-extension://") || lower.starts_with("chrome-extension://")
        }
    }
}
```
where
- `origin` = the HTTP `Origin` header on requests to `SubstackBridgeServer`.

```rust
if host == expected_host {
    return true;
}
!is_substack_subdomain_host(expected_host) && is_substack_subdomain_host(&host)
```
where
- `expected_host` = the target publication's domain (for example `blog.alice.com`).
- `host` = the host of `draft_url` or `post_url` returned by the extension (mirrored in `bridge_core.js:258`).

Exploit scenario:
1. When publishing to a custom Substack domain (`blog.alice.com`), `!is_substack_subdomain_host(expected_host)` is `true`, so both `bridge_core.js:258` and `bridge.rs:473` accept **any** `<anything>.substack.com` subdomain (such as `evil.substack.com` or an unrelated publication). If the custom domain redirects unexpectedly or another Substack tab receives the handoff, private draft text and local images are uploaded to the wrong Substack publication and the spoofed `draft_url` is accepted as verified.
2. Folio passes `#folio_job={port}:{token}` via the OS URL opener (`argv`, visible in `/proc/<pid>/cmdline` on systems without `hidepid`, and persisted in browser history before `content.js` runs `history.replaceState`). On any custom domain not yet registered with the extension (or if the extension is disabled), `content.js` never runs, leaving the live port and token readable in `window.location.hash` by third-party analytics and page scripts on that site.
3. `is_allowed_origin` accepts `Origin: None` (any local process) and any arbitrary `moz-extension://` or `chrome-extension://` ID.
4. `resolve_bundled_extension_dir` honors `FOLIO_EXTENSIONS_DIR` (`extension.rs:91-95`) and copies its JS files into the user's persistent unpacked Chrome extension folder (`chrome/`). Any local script or launcher that sets `FOLIO_EXTENSIONS_DIR` installs persistent arbitrary JavaScript into the user's browser with host permissions for `https://*.substack.com/*` and `http://127.0.0.1/*`.

Minimal fix:
1. Store the publication's canonical `<slug>.substack.com` subdomain alongside any custom domain during discovery, and allow only `{custom_domain, paired_substack_subdomain}` in `isOriginAllowedForPublication` and `is_verified_substack_result_url`. Also validate `draft_url` path starts with `/publish/post/` and `draft_id` matches `^[A-Za-z0-9_-]{1,128}$`.
2. Require a present `Origin` header matching `moz-extension://` or `chrome-extension://` (and allow `None` only under `#[cfg(test)]`), and expire `GET /v1/job` after a single successful fetch.
3. Restrict `FOLIO_EXTENSIONS_DIR` to debug/test builds (or verify SHA-256 hashes of every copied JS/manifest file against the compiled-in assets before materializing).

---

#### `INT-07` (P1, Security): AppImage updater `chmod` TOCTOU, symlink clobbering, relative-path failure, and missing downgrade/prerelease checks

Files:
- `crates/folio-integrations/src/updater.rs:168-173, 265-292, 320-336, 449-468, 519-594`

Code:
```rust
file.sync_all()
    .map_err(|e| format!("failed to sync staged AppImage: {e}"))?;
drop(file);

#[cfg(unix)]
{
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("failed to mark AppImage executable: {e}"))?;
}

fs::rename(&tmp_path, &cfg.appimage_path)
    .map_err(|e| format!("failed to replace AppImage atomically: {e}"))?;
```
where
- `file` = the staged AppImage temp file opened with default permissions (`0o666 & ~umask`, which is group-writable `0o664` under common `0002` umasks).
- `tmp_path` = a predictable sibling filename `.folio-update-<safe_tag>-<pid>-<nonce>.tmp`.
- `cfg.appimage_path` = the uncanonicalized `APPIMAGE` path from the environment.

Exploit and failure scenarios:
1. `fs::set_permissions(&tmp_path, ...)` calls path-based `chmod` after `drop(file)` instead of `file.set_permissions(...)` (`fchmod`) on the open file descriptor. It also forces `0o755`, widening permissions on a private `0o700` AppImage to world-readable/executable.
2. Predictable temp and probe names (`.folio-update-probe-<pid>-<nonce>` at line 328, `.folio-update-<tag>-<pid>-<nonce>.tmp` at line 465) allow a local user in a shared directory like `/tmp` to pre-create those filenames and DoS update checks and installs (`EEXIST`).
3. If `APPIMAGE` is a symlink (for example `~/bin/Folio.AppImage -> ~/Applications/Folio-0.4.0.AppImage`), `fs::rename` overwrites the symlink itself instead of updating the target or refusing symlinks cleanly. If `APPIMAGE` is a relative filename like `"Folio.AppImage"`, `parent()` returns `""`, so `Path::new("").is_dir()` returns `false` and `is_appimage_dir_writable` always fails.
4. `select_release_update` checks `release.prerelease` (GitHub checkbox), not `version.prerelease.is_some()` (line 265). A misflagged GitHub tag like `v0.6.0-rc.1` upgrades stable users to a prerelease. Its fallback asset search (`a.name.starts_with("Folio-") && a.name.ends_with(&suffix)`, line 288) can pick an older-version asset in the same release. `download_verify_and_install_appimage` never re-verifies `info.version > cfg.current_version`, so a stale or replayed `ReleaseUpdateInfo` can downgrade the binary.

Minimal fix:
1. Open `tmp_path` with `OpenOptionsExt::mode(0o600)` and 16 bytes of CSPRNG hex in the filename. Call `file.set_permissions(...)` before `drop(file)`, preserving the existing file's mode masked with `| 0o700` (defaulting to `0o755` only if unavailable).
2. Normalize `appimage_path` with `fs::canonicalize` (resolving relative paths and symlinks intentionally, or rejecting symlinks that cross ownership/filesystem boundaries) and handle `EXDEV` explicitly with a clear error message.
3. Reject `version.prerelease.is_some()` for stable channels in `select_release_update`, remove the wildcard version-agnostic asset fallback (or verify the asset filename embeds `release.tag_name`), and assert `info.version > cfg.current_version` at the start of `download_verify_and_install_appimage`.

---

#### `INT-08` (P1, Security): OAuth loopback listener lacks `Host` validation, allows `@evil.com` target confusion, and aborts sign-in on one forged request

Files:
- `crates/folio-integrations/src/oauth.rs:305-460`
- `crates/folio-integrations/src/atproto/auth.rs:732-746`

Code:
```rust
let Ok(parsed) = Url::parse(&format!("http://127.0.0.1{target}")) else {
    ...
    return Some(Err(IntegrationError::Protocol(
        "malformed OAuth callback URL".into(),
    )));
};
if parsed.path() != expected_path {
    ...
    return None;
}
Some(parse_loopback_callback_query(&mut stream, &parsed))
```
where
- `target` = the raw HTTP request target from the first line of the incoming TCP stream.
- `Some(...)` = any return value that immediately terminates `LoopbackCallbackListener::wait_for_callback`.

Exploit and failure scenarios:
1. `handle_loopback_stream` never validates the HTTP `Host` header against `127.0.0.1:<port>`, leaving the loopback callback server open to DNS rebinding.
2. Because `target` is concatenated directly after `"http://127.0.0.1"`, a request `GET @evil.com/callback?code=x HTTP/1.1` parses as `http://127.0.0.1@evil.com/callback?code=x` (`127.0.0.1` becomes the username, `evil.com` the host, and `parsed.path() == "/callback"` succeeds). Conversely, a valid RFC 9112 absolute-form target `GET http://127.0.0.1:PORT/callback?...` fails to parse and aborts the listener.
3. `wait_for_callback` terminates on the **first** request to `/callback` without checking `state`. Any malicious webpage sending `<img src="http://127.0.0.1:PORT/callback?error=denied">` or `<img src="http://127.0.0.1:PORT/callback?code=junk&state=bad">` (or a browser speculative prefetch) kills the listener and permanently aborts the user's legitimate OAuth sign-in.
4. `write_http_response` omits `Cache-Control: no-store` and `Referrer-Policy: no-referrer`, and `parse_loopback_callback_query` copies raw, uncapped `error_description` into `IntegrationError::Auth` without sanitization (`oauth.rs:433-437`).

Minimal fix:
1. Validate `Host` equals `127.0.0.1:<port>`, accept only origin-form targets where `target.starts_with('/') && !target.starts_with("//")`, and return `None` (keep listening) on malformed HTTP requests.
2. Pass `expected_state: &str` into `wait_for_callback` and compare `state` in constant time (`ct_eq`). If a request to `/callback` has a missing or mismatched `state`, reply `400 Bad Request` and continue waiting for the real callback until timeout.
3. Add `Cache-Control: no-store` and `Referrer-Policy: no-referrer` headers to all callback responses, and sanitize/cap `error` and `error_description` using the bounded sanitizer from `error.rs`.

---

#### `CITE-02` (P1, Security): Unbounded HTTP reads before 128 KiB slice and favicon decompression bombs in `folio-cite`

Files:
- `crates/folio-cite/src/enrich.rs:657, 684, 727-736`
- `crates/folio-cite/src/favicon.rs:20-37, 134-141`

Code:
```rust
// 2. Fetch HTML `<head>` (first 128 KB) for standard web pages and non-DOI URLs.
...
let body = resp
    .text()
    .await
    .map_err(|e| CiteError::Http(e.to_string()))?;

let mut cut = body.len().min(131_072);
```
where
- `resp.text().await` = unbounded full-body download that runs **before** the 128 KiB slice.

```rust
if let Some(len) = resp.content_length()
    && len as usize > MAX_FAVICON_RAW_BYTES
{
    continue;
}
let Ok(bytes) = resp.bytes().await else {
    continue;
};
if let Some(png) = normalize_favicon_to_png(&bytes) {
```
where
- `resp.content_length()` = `None` for chunked transfer encoding and reflects compressed size when gzip/deflate is active.
- `normalize_favicon_to_png` = calls `image::load_from_memory(raw)` with default 512 MiB allocation limits.

Exploit and failure scenarios:
1. Citing a URL that serves a 500 MiB PDF, video, or malicious infinite stream causes `fetch_citation_metadata` (`enrich.rs:727`) to buffer the entire response into RAM before truncating to 128 KiB (OOM crash). `fetch_doi_metadata` (`enrich.rs:657, 684`) has the same unbounded `resp.text().await`.
2. In `fetch_favicon_from_urls` (`favicon.rs:134-141`), a server using `Transfer-Encoding: chunked` or a gzip bomb bypasses the `content_length()` check completely and OOMs `resp.bytes().await`. Also, `len as usize` truncates on 32-bit platforms.
3. A crafted 10 KiB PNG or ICO favicon with header dimensions `16384 x 8192` passes `raw.len() <= 512 KiB` and allocates 512 MiB inside `image::load_from_memory` (affecting both network fetches and local browser `favicons.sqlite` / `Favicons` reads!).

Minimal fix:
1. Check `Content-Type` in `fetch_citation_metadata` (proceed only for `text/html` or `application/xhtml+xml`, or absent header) and stream chunks with `resp.chunk().await` up to `131_072` bytes (stopping once `</head>` is reached or the byte cap is hit). Apply a `2 MiB` streaming cap in `fetch_doi_metadata` and a `512 KiB` streaming cap (`len > MAX_FAVICON_RAW_BYTES as u64`) in `fetch_favicon_from_urls`.
2. In `normalize_favicon_to_png`, configure `image::Limits` (`max_image_width = Some(1024)`, `max_image_height = Some(1024)`, `max_alloc = Some(8 * 1024 * 1024)`) via `ImageReader::with_guessed_format()` and inspect dimensions before decoding.

---

#### `CITE-03` (P1, Reliability): Unsafe SQLite WAL/`-shm` snapshot copying, symlink following, and unbounded startup OOM on large browser profiles

Files:
- `crates/folio-cite/src/sqlite_snapshot.rs:14-47`
- `crates/folio-cite/src/firefox.rs:98, 255-309`
- `crates/folio-cite/src/chromium.rs:103, 156-224`
- `crates/folio-cite/src/favicon.rs:65-97`

Code:
```rust
fs::copy(db_path, &dst_db)?;

for suffix in ["-wal", "-shm", "-journal"] {
    let mut src_os = db_path.as_os_str().to_os_string();
    src_os.push(suffix);
    let src_aux = PathBuf::from(src_os);
    if src_aux.is_file() {
        let mut dst_os = dst_db.as_os_str().to_os_string();
        dst_os.push(suffix);
        let _ = fs::copy(&src_aux, PathBuf::from(dst_os));
    }
}
```
where
- `db_path` = live browser SQLite file (`places.sqlite`, `History`, `favicons.sqlite`, `Favicons`).
- `"-shm"` = SQLite's live shared-memory WAL index, which must never be copied from a live database.
- `let _ = fs::copy(...)` = silently discards copy errors for `-wal` and `-journal`.

Failure and exploit scenarios:
1. Copying `places.sqlite`, `-wal`, and `-shm` in three separate `fs::copy` calls while Firefox or Chrome checkpoints produces a torn snapshot where `-shm` points to frames that do not match the copied `-wal` or main DB, triggering `SQLITE_CORRUPT`. Ignoring `-wal` copy failures (`let _ =`) silently reads a stale or half-copied WAL.
2. `TempDir::new()` places copies in `/tmp` (typically RAM-backed `tmpfs` on Linux) with no file-size ceiling and no startup cleanup prefix if Folio is `SIGKILL`'d mid-copy. On a large Firefox/Chrome profile (`places.sqlite` + `favicons.sqlite` = 200 to 800 MiB), every 30-second resync copies hundreds of megabytes into RAM-backed `/tmp`.
3. `query_history` (`firefox.rs:288-308`) and `read_chromium_history_wal_safe` (`chromium.rs:191-217`) have no `LIMIT` clause and no SQL-level filtering (not even `hidden = 0` or `http%` scheme filter!). A browser profile with 500,000+ URLs loads all rows into `Vec<RawHistoryEntry>` at startup and again every 30 seconds, causing severe memory spikes or OOM. `read_chromium_bookmarks` (`chromium.rs:222`) also reads `Bookmarks` JSON unboundedly.
4. `is_file()` and `fs::copy` follow symlinks. A symlinked profile DB pointing to a huge file exhausts `/tmp` (`tmpfs`), and `open_sqlite_snapshot` opens the copied DB read-write without `PRAGMA trusted_schema = OFF`.

Minimal fix:
1. Never copy `-shm`. Copy only the main DB plus `-wal` and `-journal` (propagating errors other than `NotFound`), or prefer SQLite's online backup API (`rusqlite::backup::Backup`) on a read-only connection with short `busy_timeout` before falling back to file copy.
2. Check `fs::symlink_metadata` (reject symlinks and non-regular files) and enforce a reasonable file-size cap (for example 512 MiB for SQLite snapshots, 32 MiB for Chromium `Bookmarks` JSON). Use a dedicated temp prefix (`folio-cite-snap-`) and sweep stale directories on startup.
3. Run `PRAGMA trusted_schema = OFF;` on every opened browser snapshot connection.
4. Filter in SQL (`hidden = 0`, `url LIKE 'http%'`, non-empty title) and cap history reads (for example `LIMIT 50000` ordered by `frecency DESC, last_visit_date DESC`, or use incremental `last_visit_date > ?` watermarks per profile).

---

#### `CITE-04` (P1, Security): Stored XSS via unvalidated `Image` and `Video` `src` URI schemes in `export_html`

Files:
- `crates/folio-cite/src/export.rs:466-480, 602-607`

Code:
```rust
BlockData::Image { alt, path, .. } => {
    body.push_str(&format!(
        "<figure><img src=\"{}\" alt=\"{}\" /><figcaption>{}</figcaption></figure>\n",
        escape_html(path),
        escape_html(alt),
        escape_html(alt)
    ));
}
BlockData::Video { caption, path, .. } => {
    body.push_str(&format!(
        "<figure><video controls src=\"{}\"></video><figcaption>{}</figcaption></figure>\n",
        escape_html(path),
        escape_html(caption)
    ));
}
```
where
- `path` = raw media path or URL from the Markdown document, escaped only for `&`, `<`, `>`, and `"`, with no URI scheme allowlist.

Exploit scenario:
A Markdown document containing an image or video block whose `path` is `javascript:alert(1)`, `data:image/svg+xml;base64,...`, or `file:///etc/passwd` exports verbatim into `<img src="...">` or `<video controls src="...">`. Opening the exported HTML5 essay in a browser or hosting it on a static site introduces stored XSS or local-file exfiltration primitives. In addition, `escape_html` (`export.rs:602-607`) does not escape `'`.

Minimal fix:
Validate `path` before writing `src`: allow only `http://`, `https://`, or safe relative paths (rejecting any scheme with `:` before `/` other than `http`/`https`, and rejecting protocol-relative `//` URLs). Escape `'` to `&#39;` in `escape_html`.

---

#### `CITE-05` (P1, Reliability): Lost-update data race in `SharedCitationCache::publish_doc` between `flush_sync` and `CitationWorker`

Files:
- `crates/folio-cite/src/worker.rs:213-233, 390-391, 579, 675`

Code:
```rust
fn publish_doc(&self, doc_id: u64, output: Arc<CitationDocOutput>, labels_changed: bool) {
    let mut next = (**self.docs.load()).clone();
    next.insert(doc_id, output);
    let any_cited = next.values().any(|o| !o.occurrences.is_empty());
    self.has_any_citations.store(any_cited, Ordering::Release);
    self.docs.store(Arc::new(next));
    if labels_changed {
        self.labels_epoch.fetch_add(1, Ordering::AcqRel);
    }
    self.revision.fetch_add(1, Ordering::Release);
}
```
where
- `self.docs` = `ArcSwap<HashMap<u64, Arc<CitationDocOutput>>>` mutated concurrently by the `folio-citations` background thread (`worker.rs:485, 579, 675`) and the UI thread inside `CitationWorker::flush_sync` (`worker.rs:390`).

Failure scenario:
1. Thread A (`flush_sync` on Save/Export for doc 1) loads `docs = {doc 1: v1}`.
2. Thread B (`folio-citations` worker processing doc 2 or closing doc 3) loads `docs = {doc 1: v1}`, inserts doc 2, and calls `self.docs.store({doc 1: v1, doc 2: v1})`.
3. Thread A calls `self.docs.store({doc 1: v2})`, silently wiping doc 2's published citation output and potentially setting `has_any_citations = false` even though doc 2 has citations!
4. Subsequent `block_has_citations` calls for doc 2 fall back permanently or return stale empty output until another edit arrives.

Minimal fix:
Serialize mutations to `self.docs` and `self.has_any_citations` using a lightweight `Mutex<()>` write lock around `rcu`/clone-and-store (keeping readers completely wait-free on `self.docs.load()`), or use `self.docs.rcu(...)` and derive `has_any_citations` inside the same serialized section.

---

#### `CITE-06` (P1, Reliability): Zero-work fixed-point violations, 30-second cache thrashing on `LibraryUpdated`, and unbounded `cited_blocks` memory leak

Files:
- `crates/folio-cite/src/worker.rs:104, 205-211, 472-482, 528-546, 660, 685-698, 766`

Code:
```rust
CitationCmd::LibraryUpdated => {
    let ids: Vec<(u64, DocumentSnapshot)> = self
        .docs
        .iter()
        .filter(|(_, d)| d.buffer_id != 0)
        .map(|(&id, d)| (id, d.snapshot.clone()))
        .collect();
    for (doc_id, snap) in ids {
        self.reformat_tracked(doc_id, &snap, true, false);
    }
}
```
where
- `force_emit = true` = forces `labels_changed = true` in `reformat_tracked` (`worker.rs:660`), even when `tracked.occurrences.is_empty()` or when no cited `BookmarkCitation` changed.

```rust
match snap.composed_delta_since(prev.doc_version) {
    Some(None) => (prev.occurrences.clone(), true),
    Some(Some(delta)) if delta.new_len <= INCREMENTAL_PATCH_MAX_BLOCKS => {
        ...
    }
    _ => {
        let scanned = self.full_scan_snapshot(&snap);
        (scanned, true)
    }
}
```
where
- `INCREMENTAL_PATCH_MAX_BLOCKS` = `256` blocks.
- `full_scan_snapshot` = parallel scan across all blocks in the document.

Failure scenarios:
1. Every time `LocalBrowserWatcher` or Firefox Sync refreshes bookmarks or history, `notify_library_updated()` sends `CitationCmd::LibraryUpdated`. `CitationWorker` then runs `reformat_tracked(..., force_emit = true)` on every open document, including documents with zero citations. That unconditionally bumps `labels_epoch` (invalidating shaping and layout caches), fires `on_labels_changed` (waking `HeightConvergenceWorker`), fires `on_published` (waking the UI), and fires `on_usages_changed` (running SQLite write transactions for every open tab).
2. When a manuscript cites more than 256 unique works, `CitationWorker` emits a `DerivedBibliography` writeback inserting more than 256 blocks. The resulting `DocumentEvent` echo arrives with `delta.new_len > 256`, misses the incremental branch, and forces a full parallel `BlockEvalPool` scan of all `B` blocks just to process its own writeback.
3. `SharedCitationCache::cited_blocks` stays pinned to epoch `0u64` forever (`worker.rs:104, 209`). Every keystroke inside a paragraph containing a citation allocates a new `block.generation` and inserts `(block_gen, Arc<[CitationOccurrence]>)` into `cited_blocks`. Entries are never evicted on edit or on `CloseDoc`, so the cache grows monotonically for the lifetime of the process.

Minimal fix:
1. On `LibraryUpdated`, skip documents with `occurrences.is_empty()`, pass `force_emit = false`, and publish/notify only when `formatted`, `inline_labels`, or `cited_authors` actually changed. Fire `on_usages_changed` only when the cited key multiset changed.
2. In `process_doc_event`, when `event.origin == EditOrigin::DerivedBibliography` and `prev_had_state` is true (with matching `buffer_id`), skip scanning the bibliography blocks (since `BibliographyEntry` does not support inline Markdown) and check `bibliography_matches_snapshot` directly for a true O(1)/O(bib) zero-work fixed point.
3. Rotate the `cited_blocks` epoch (re-inserting only live cited block generations across open `self.docs`) when stale insertions exceed a threshold (for example 4,096) and on `CloseDoc`.

---

#### `CITE-07` (P1, Reliability): `build_inline_labels_map` collides repeated citations in Footnote mode

Files:
- `crates/folio-cite/src/worker.rs:811-836`
- `crates/folio-cite/src/csl.rs:195-229`

Code:
```rust
for (occ, label) in occs.iter().zip(labels.iter()) {
    let full_sig: String = occ
        .items
        .iter()
        .map(|i| match &i.locator {
            Some(loc) => format!("{}@{loc}", i.key),
            None => i.key.clone(),
        })
        .collect::<Vec<_>>()
        .join(";");
    map.insert(full_sig, label.clone());
```
where
- `occs` = all citation occurrences in document order.
- `labels` = rendered inline labels (`"¹"`, `"²"`, `"³"`, ... in `BibliographyPlacement::Footnote`).
- `full_sig` = key string derived only from `(key, locator)`, ignoring occurrence position.

Failure scenario:
In `BibliographyPlacement::Footnote` mode, suppose paragraph 1 cites `[@smith]` (footnote `¹`), paragraph 2 cites `[@jones]` (footnote `²`), and paragraph 3 cites `[@smith]` again (footnote `³`). `build_inline_labels_map` inserts `"smith" -> "¹"`, then overwrites it with `"smith" -> "³"`. Every inline occurrence of `[@smith]` renders as `³` in the editor instead of `¹` and `³`. The same collision occurs for Chicago/MLA styles that shorten or disambiguate subsequent citations of the same key.

Minimal fix:
Store per-occurrence labels keyed by occurrence identity (for example `(block_idx, byte_range.start)` or parallel `Vec<String>` aligned with `CitationDocOutput::occurrences`, resolved during projection by occurrence span), keeping `full_sig` only as a fallback while an edit is in flight.

---

#### `CITE-08` (P1, Reliability): 50,000+ archive scaling bottlenecks in `CitationSearchIndex` and `CitationStore`

Files:
- `crates/folio-cite/src/search.rs:126-214, 274-297`
- `crates/folio-cite/src/store.rs:185-194, 208-308, 408-498`

Code:
```rust
pub fn with_updated_doc_usages(&self, doc_tag: &str, cited_keys: &HashSet<String>) -> Self {
    let mut next = self.clone();
    let now_secs = Utc::now().timestamp();
    for (idx, e) in next.entries.iter_mut().enumerate() {
        ...
    }
    next
}
```
where
- `self.clone()` = deep-clones `entries: Vec<BookmarkCitation>`, `by_key`, `by_url`, `haystacks: Vec<String>`, and `boosts` (roughly 500,000 heap allocations and 40 to 60 MiB at 50,000 entries).

```rust
let mut matcher = Matcher::new(Config::DEFAULT);
let pattern = Pattern::parse(trimmed, CaseMatching::Ignore, Normalization::Smart);
...
for (idx, hay) in self.haystacks.iter().enumerate() {
```
where
- `matcher` = freshly allocated `nucleo_matcher::Matcher` created on every keystroke.

Failure scenarios:
1. `with_added_entry`, `with_patched_key`, `with_updated_doc_usages`, `with_removed_url`, and `with_removed_domain` all deep-clone the entire `CitationSearchIndex` (50k+ `BookmarkCitation` structs, haystacks, and hash maps) on every single citation edit, enrichment, or manual URL add, causing 50 to 200 ms stalls and high memory churn.
2. `search_filtered` allocates a new `Matcher` on every call and runs a single-threaded fuzzy scan over all 50,000+ haystacks. On the UI thread, typing in `[@` autocomplete or the library drawer exceeds the sub-millisecond frame budget.
3. In `CitationStore::upsert_firefox_bookmarks` and `upsert_history_entries` (`store.rs:233-308, 408-498`), every 30-second background browser sync:
   - Loads all 50,000+ `cite_key` values into a `HashSet<String>` upfront (`store.rs:213`).
   - Re-prepares SQL `SELECT` and `UPDATE` statements inside the loop instead of using `prepare_cached`.
   - Executes an `UPDATE` statement on **every unchanged row** (50,000+ unnecessary SQLite WAL writes every 30 seconds).
   - Evaluates `is_ignored` linearly over `ignored_domains: Vec<String>` while calling `domain_matches` (which runs `Url::parse` twice and allocates `format!(".{ig}")` per check): 50 ignored domains x 100,000 history rows = 5,000,000 `Url::parse` calls per sync.

Minimal fix:
1. Store `Arc<BookmarkCitation>` (or separate immutable base snapshot plus a small delta map for usage tags and manual/patched overrides) in `CitationSearchIndex` so incremental updates touch only affected entries in `O(K)`.
2. Reuse a thread-local or caller-owned `Matcher` (and run queries above 10,000 entries off the UI thread or in parallel chunks).
3. In `CitationStore`: use `tx.prepare_cached(...)`, compare existing column values before executing `UPDATE` (skip unchanged rows), store pre-normalized `ignored_domains` in a `HashSet<String>` and walk dot-separated suffixes of `normalize_domain(url)` once (`O(labels)` instead of `O(D)`), and load `existing_keys` lazily only when an insert actually occurs.

---

### P2: Medium

#### `INT-09` (P2, Security): ATProto `did:` handle spoofing, optional `scope` bypass, and raw Markdown URL interpolation

Files:
- `crates/folio-integrations/src/atproto/auth.rs:97-104, 394-405, 799-805`
- `crates/folio-integrations/src/atproto/drivers.rs:889-896`

Details:
1. When `resolve_handle_and_pds` receives a `did:` input (`auth.rs:97-104`), `extract_handle_from_did_doc` returns the first `at://` entry from `alsoKnownAs` without calling `validate_atproto_handle` or verifying that the handle resolves back to `did`. A malicious DID document can spoof any victim handle (for example `at://victim.bsky.social`) in UI labels and OAuth `login_hint`.
2. In `complete_atproto_oauth` (`auth.rs:799-805`), `if let Some(ref granted_scope) = tok.scope` silently accepts `tok.scope == None`, violating the ATProto OAuth 2.1 requirement that the token response explicitly grant `"atproto"`.
3. In `try_rewrite_image_dest` (`drivers.rs:889-896`), `format!("{pds_base}/xrpc/com.atproto.sync.getBlob?did={did}&cid={}", uploaded.blob.link.cid)` interpolates server-returned `cid` and `did` directly into `![alt](...)` without percent-encoding or validation. A malicious PDS returning a `cid` containing `)` or whitespace breaks out of the Markdown image syntax in Markpub and GreenGale posts.

Minimal fix:
1. Validate `alsoKnownAs` with `validate_atproto_handle` and verify forward resolution to `did` (falling back to `did` as display handle if unverified).
2. Require `tok.scope.as_deref()` to be `Some` and contain `"atproto"`.
3. Construct the `getBlob` URL with `Url::parse` and `query_pairs_mut()` and validate that `cid` contains only `[A-Za-z0-9]`.

---

#### `INT-10` (P2, Security): Substack bridge connection starvation, header injection, non-atomic extension writes, and missing 429 retries

Files:
- `crates/folio-integrations/src/substack/bridge.rs:115-211, 248, 488-496, 604-614`
- `crates/folio-integrations/src/substack/extension.rs:236-278`
- `extensions/folio-substack-bridge/content.js:123-180, 246-249`

Details:
1. `SubstackBridgeServer` handles connections synchronously one at a time (`bridge.rs:131-137, 180-211`). Modern browsers open idle speculative preconnect TCP sockets to `127.0.0.1:port`. Each idle socket blocks the accept loop for `STREAM_IO_TIMEOUT` (5 seconds) before returning `400`, stalling legitimate extension requests.
2. `write_binary_response` (`bridge.rs:606-609`) formats `img.mime_type` (a `pub String` on `SubstackImagePayload`) directly into `Content-Type: {content_type}\r\n` without stripping or rejecting `\r`/`\n` (HTTP response splitting).
3. `parse_bridge_ok_json` (`bridge.rs:488-496`) forwards up to 256 KiB of raw, unsanitized `error` text (including control characters) into `IntegrationError::Protocol`.
4. `write_if_changed` (`extension.rs:236-247`) writes extension files non-atomically via `fs::write` (truncation race across concurrent startups or crashes). `build_gecko_manifest` and `build_chrome_manifest` (`extension.rs:257-278`) rely on brittle literal multi-line string replacement of `manifest.json` instead of `serde_json` manipulation.
5. `content.js` sleeps a fixed 250 ms between image uploads and has no HTTP `429 Too Many Requests` / `Retry-After` backoff (`content.js:123-180, 246-249`). A single rate-limit response aborts multi-image publishing and orphans earlier uploaded images on Substack's CDN.

Minimal fix:
1. Handle accepted bridge streams concurrently (bounded thread pool or Tokio `TcpListener` with max 8 concurrent connections and a 2-second header timeout).
2. Validate `content_type` against `^image/[a-z0-9.+-]+$` (or reject CR/LF) in `write_binary_response`, and pass bridge error strings through the 256-char sanitizer in `error.rs`.
3. Write extension files atomically via temp file plus rename, and transform `manifest.json` with `serde_json::Value`.
4. Add bounded exponential backoff (respecting `Retry-After`) for HTTP 429 and transient 5xx responses in `content.js`.

---

#### `INT-11` (P2, Reliability): Firefox Sync pagination data loss past 50 pages, missing offset cycle guard, and 404 handling bug

Files:
- `crates/folio-integrations/src/firefox_sync.rs:711-736, 821-830, 887-889, 900-952`

Details:
1. `fetch_collection_bsos` stops after 50 pages (`50 * 1000 = 50,000` BSOs) at line 911, yet still returns `latest_ts = Some(x-weave-timestamp)`. `sync_cloud_collections` (`firefox_sync.rs:720-722, 733-735`) then saves `creds.last_*_modified = latest_ts`, permanently skipping all items beyond page 50 on every future incremental sync.
2. `fetch_collection_bsos` does not track `seen_offsets` (so a repeating `x-weave-next-offset` header loops 50 times duplicating 50,000 BSOs in RAM) and does not send `X-If-Unmodified-Since` (using page 1's `x-weave-timestamp`) to guarantee consistent pagination across concurrent writes.
3. `hawk_get` (`firefox_sync.rs:887-889`) converts every HTTP `404` into `Ok(("[]", headers))`. When `fetch_collection_key_bundles` queries `/storage/crypto/keys` on an uninitialized Sync account, `hawk_get` returns `"[]"` and fails with a confusing `"invalid crypto/keys BSO JSON"` error instead of reporting missing Sync keys.

Minimal fix:
1. Only advance `last_*_modified` when pagination completes naturally (`next_offset.is_none()`), and guard pagination with a `HashSet<String>` of seen offsets plus `X-If-Unmodified-Since` from page 1.
2. Return a distinct `NotFound` outcome from `hawk_get` so `fetch_collection_bsos` treats 404 as empty while `fetch_collection_key_bundles` returns a clear authentication/setup error.

---

#### `INT-12` (P2, Security): Permissive parent directory and SQLite history DB permissions, plus non-cancellable OAuth listener

Files:
- `crates/folio-integrations/src/oauth.rs:305-334, 552-561`
- `crates/folio-cite/src/store.rs:56-64`

Details:
1. `CitationStore::open` (`store.rs:57-60`) calls `fs::create_dir_all(parent)` and `Connection::open(path)` with default umask (`0755` directory, `0644` database file), making the user's private browsing history and bookmarks readable by other local users on shared Linux/macOS hosts.
2. When `oauth::create_secret_parent_dirs` (`oauth.rs:552-561`) later runs on the same `~/.local/share/folio` directory, `DirBuilder::mode(0o700)` is a no-op on an existing directory, leaving it `0755`.
3. `LoopbackCallbackListener::wait_for_callback` (`oauth.rs:305-334`) has no cancellation flag (unlike `SubstackBridgeServer`), so cancelling sign-in or closing the modal leaves a Tokio blocking thread and bound socket alive until the full timeout elapses.

Minimal fix:
1. Explicitly set `0o700` on the Folio local data directory in both `oauth::create_secret_parent_dirs` and `CitationStore::open` (and `0o600` on `citations.db` on Unix).
2. Add `cancel: Arc<AtomicBool>` support to `LoopbackCallbackListener::wait_for_callback` matching `SubstackBridgeServer::with_cancel_flag`.

---

#### `CITE-09` (P2, Reliability): `LocalBrowserWatcher` thread detachment on `Drop`, 2-second idle polling, and redundant full-profile resyncs

Files:
- `crates/folio-cite/src/local_watcher.rs:36-123, 131-186`

Details:
1. `LocalBrowserWatcher::drop` sends `()` on `stop_tx` without joining `_handle`. If dropped during `read_all_profiles`, the detached thread keeps copying large SQLite DBs into `/tmp`, invokes `on_snapshot` after drop, and can leak `/tmp` snapshot directories on process exit.
2. The watcher loop calls `thread::sleep(Duration::from_secs(2))` (`local_watcher.rs:107`) and runs `fs::metadata` on every profile every 2 seconds forever, violating Folio's zero-idle-CPU architecture and adding up to 2 seconds of shutdown lag. It also checks `stop_rx.try_recv().is_ok()` instead of handling `Disconnected`.
3. Any change to a single profile or to favicons alone triggers `read_all_profiles` across **every** configured Firefox and Chromium profile, re-copying and re-reading unchanged `places.sqlite`, `History`, and `Bookmarks` files.
4. `drain_fs_events` checks `name.starts_with("History")` (`local_watcher.rs:177`), which matches Chromium's unrelated `History Provider Cache` file and triggers false-positive resyncs.

Minimal fix:
1. Replace `thread::sleep(2s)` with `stop_rx.recv_timeout(...)` (breaking on `Ok(())` and `Disconnected`), using a long fallback interval (for example 30 seconds) when `notify` is active, and join `_handle` in `Drop`.
2. Track `pending_data` and `pending_favs` per profile, and read only dirty profiles and dirty kinds (skipping `places.sqlite`/`History` when only favicons changed).
3. Match exact SQLite companion names (`History`, `History-wal`, `History-journal`) instead of `starts_with("History")`.

---

#### `CITE-10` (P2, Reliability): HTML metadata parser entity double-decoding, comment/script leaks, and `O(K^2)` author deduplication

Files:
- `crates/folio-cite/src/enrich.rs:479, 509-524, 543-560, 774-847`

Details:
1. `decode_html_entities` (`enrich.rs:839-847`) replaces `&amp;` **first**, so `&amp;lt;` becomes `&lt;` and then `<` (double-decoding). It also ignores numeric HTML entities (`&#8217;`, `&#x2019;`, `&mdash;`, `&nbsp;`), leaving raw entity codes in scholarly titles.
2. `extract_meta_tags` (`enrich.rs:779-791`) matches `<metadata>` as `<meta`, truncates tags at the first `>` inside quoted attribute values (for example `content="a > b"`), ignores spaces around `=`, and extracts fake `<meta>`/`<title>` tags inside HTML comments (`<!-- ... -->`) and `<script>` blocks.
3. `all_of` (`enrich.rs:551`) and `extract_work_authors` (`enrich.rs:479`) deduplicate via `Vec::contains` (`O(K^2)`). A real high-energy physics paper with 3,000+ Crossref authors or a malicious HTML page with 3,000 `<meta name="author">` tags performs ~4.5 million string comparisons.
4. `strip_inline_markup` (`enrich.rs:509-524`) drops everything after an unclosed `<`, so a Crossref title containing `"Complexity of n < 2^k algorithms"` is silently truncated to `"Complexity of n"`.

Minimal fix:
1. Replace `decode_html_entities` with a single-pass decoder supporting named and numeric (`&#...;`, `&#x...;`) entities.
2. Advance past `<!-- ... -->`, `<script>`, and `<style>` blocks, check whitespace after `<meta`, and honor quotes when scanning for `>`.
3. Deduplicate authors with a `HashSet<String>` and cap extracted authors (for example 256).
4. In `strip_inline_markup`, strip `<...>` only when `<` is followed by `/` or an ASCII letter and has a matching `>` within a bounded length.

---

#### `CITE-11` (P2, Security): BibTeX and Hayagriva YAML injection and syntax corruption on untrusted metadata

Files:
- `crates/folio-cite/src/export.rs:26-64, 171-225, 563-569`

Details:
1. `escape_yaml` (`export.rs:567-569`) escapes only `\` and `"`, leaving `\n`, `\r`, and control characters raw inside double-quoted YAML values. A scraped `<title>` containing a newline corrupts YAML indentation or injects arbitrary YAML keys.
2. `export_hayagriva_yaml` emits `cite.cite_key` (line 171), `cite.date` (line 186), and `cite.accessed_at` (line 216) completely unquoted and unescaped. A scraped date like `"March 15, 2024: updated"` breaks YAML parsing, and a newline in `date` injects sibling keys.
3. `escape_bibtex` (`export.rs:563-565`) replaces `{` and `}` without escaping `\`, `%`, `#`, `&`, or newlines. A field containing `\}` turns into `\\}`, where `}` closes the BibTeX field early and injects arbitrary BibTeX syntax. `cite.cite_key` (line 26) and `cite.accessed_at` (line 63) are not escaped at all, and organizational authors containing `" and "` (such as `"Barnes and Noble"`) are split into two authors by BibTeX.

Minimal fix:
1. Escape `\`, `"`, `\n`, `\r`, `\t`, and control chars in `escape_yaml`, and quote `date`, `accessed_at`, and non-alphanumeric `cite_key` values.
2. Sanitize BibTeX `cite_key` to `[A-Za-z0-9:_-]`, escape `\` first (or map to `\textbackslash{}`), then `{`, `}`, `%`, `#`, `&`, replace newlines with spaces, and escape `accessed_at`.

---

#### `CITE-12` (P2, Reliability): `export_html`, `export_markdown`, and `export_csl_json` correctness bugs

Files:
- `crates/folio-cite/src/export.rs:128-139, 259-264, 397-414, 439-443, 504-517`

Details:
1. Both `export_markdown` (`export.rs:259`) and `export_html` (`export.rs:439`) iterate all blocks without skipping `block.omitted == true` (unlike `common_doc.rs:31`), leaking omitted/hidden draft blocks into exported files.
2. `export_html` (`export.rs:504-517`) wraps every `BulletItem` in its own `<ul><li>...</li></ul>` and every `NumberedItem` in its own `<ol><li>...</li></ol>`, causing every numbered list item to render as `1.`.
3. `append_bibliography_html_section` (`export.rs:403-413`) always emits `<ol>` even for alphabetical MLA Works Cited and Chicago Bibliography modes, and prints `formatted_text` instead of preserving italicized titles and links.
4. `export_csl_json` (`export.rs:128-139`) parses `cite.date` via `date.split('-')` and `parse::<i32>()`, silently dropping the day on ISO timestamps (`"2024-03-15T10:00:00Z"`) and dropping the entire date on slash dates (`"2024/03/15"`).

Minimal fix:
1. Add `if block.omitted { continue; }` to `export_markdown` and `export_html` (aligned with citation extraction).
2. Group adjacent `BulletItem` and `NumberedItem` blocks into a single `<ul>` or `<ol>` in `export_html`.
3. Use `<ul>` (styled unnumbered) for `BibliographyPlacement::Bibliography` and `<ol>` for `BibliographyPlacement::Footnote`.
4. Normalize `T` and `/` in `export_csl_json` date parsing (matching `csl.rs:446-467`).

---

#### `CITE-13` (P2, Reliability): CSL Markdown escaping, fabricated publication years, and author name parsing errors

Files:
- `crates/folio-cite/src/csl.rs:271-277, 375-406, 491-538`

Details:
1. `elem_children_to_markdown` (`csl.rs:501-532`) wraps `formatted.text` directly in `*...*` / `**...**` without moving leading/trailing spaces outside the delimiters (producing broken CommonMark like `*Nature *` or empty `**`), does not escape Markdown metacharacters in titles/markup, and formats links as `[text](url)` without encoding `)` (breaking Wikipedia URLs such as `https://en.wikipedia.org/wiki/Rust_(programming_language)`).
2. `bookmark_to_hayagriva_entry` (`csl.rs:271-277`) executes `if let Some(d) = pub_date.or(accessed) { entry.set_date(d); }`. When an undated webpage has no publication date, this prints the bookmark's access date as the **publication year** in MLA and Chicago citations, fabricating incorrect bibliographic metadata even though `QualifiedUrl::visit_date` already carries `accessed`.
3. `parse_author_person` (`csl.rs:375-406`) flips common 2-to-4-word organizations absent from `ORG_WORDS` (for example `"New York Times"` -> `"Times, New York"`, `"Google DeepMind"` -> `"DeepMind, Google"`), strips particles like `"van"` into the given name (`"Ludwig van Beethoven"` -> `"Beethoven, Ludwig van"`), and formats suffixes as `"{family}, {given}, {suf}"` (`csl.rs:397`), which reverses Hayagriva/BibTeX's 3-part `Family, Suffix, Given` order.

Minimal fix:
1. Move boundary whitespace outside `*`/`**`, skip empty formatted runs, escape `*`/`_`/`[`/`]` in text nodes, and percent-encode `(` and `)` in `ElemChild::Link` URLs.
2. Set `entry.set_date(d)` only when `pub_date` is `Some(d)` (letting CSL emit `n.d.` plus the URL's `visit_date`).
3. Construct `hayagriva::types::Person` fields directly (`name`, `given_name`, `prefix`, `suffix`) instead of formatting comma strings through `Person::from_str`.

---

#### `CITE-14` (P2, Reliability): SQLite locking/indexing/orphan gaps and `CitationSearchIndex` invariant mismatches

Files:
- `crates/folio-cite/src/store.rs:56-135, 502-550, 963-1004`
- `crates/folio-cite/src/search.rs:126-214, 312-338`

Details:
1. `CitationStore::open` does not set `PRAGMA busy_timeout`, so concurrent access from a second Folio window or background task immediately fails with `SQLITE_BUSY`.
2. `citations` lacks indexes for `list_all_with_usage`'s `ORDER BY is_bookmark DESC, frecency DESC, id DESC` and `archive_counts`'s `source`/`is_bookmark` counts.
3. `forget_url` (`store.rs:502-515`) and `forget_domain` (`store.rs:519-550`) delete rows from `citations` without removing orphaned rows from `document_usages`. `forget_url` matches only exact `url` (missing trailing-slash variants), and `forget_domain` deletes only exact `domain = ?1` from `domain_favicons` (leaving subdomain favicons cached).
4. `generate_unique_cite_key_with` (`store.rs:996-1003`) probes `base-2`, `base-3`, ... linearly, degrading to `O(K^2)` when a batch imports many URLs sharing a base slug.
5. `CitationSearchIndex::build_haystack` (`search.rs:312-338`) omits `cite_key`, so typing an exact `cite_key` in `[@` autocomplete can miss the entry. `with_added_entry` appends to the tail of `entries` and `with_updated_doc_usages` updates `boosts` without re-sorting, so newly added or newly cited items do not move to the top of empty-query lists.

Minimal fix:
1. Add `PRAGMA busy_timeout = 5000;` and indexes on `citations(is_bookmark DESC, frecency DESC, id DESC)` and `citations(source)`.
2. Delete matching `document_usages` rows inside `forget_url` (for both `url` and trailing-slash variant) and `forget_domain`, and delete subdomain entries (`domain = ?1 OR domain LIKE '%.' || ?1`) from `domain_favicons`.
3. Include `e.cite_key` in `build_haystack`, and maintain a per-base counter during batch key generation (`SyncBatchContext`).

---

### P3: Low

#### `INT-13` (P3, Reliability): Non-atomic GreenGale dual publish, missing UTF-8 boundary check in `facet_boundaries`, `O(N^2)` inline scan, and unbounded icon scan

Files:
- `crates/folio-integrations/src/atproto/publisher.rs:134-180`
- `crates/folio-integrations/src/publish/types.rs:43-54`
- `crates/folio-integrations/src/publish/common_doc.rs:796-962`
- `crates/folio-integrations/src/atproto/scanner.rs:118-186`

Details:
1. `publish_one_publication` creates `app.greengale.document` before `site.standard.document`. If the second RPC fails, the first record is orphaned on the PDS and retrying allocates a new TID and duplicates it.
2. `FacetedText::facet_boundaries` (`publish/types.rs:43-54`) does not check `self.plaintext.is_char_boundary(f.byte_start)` or `is_char_boundary(f.byte_end)`. Invalid offsets on a caller-constructed `FacetedText` panic at `prosemirror.rs:399`.
3. `common_doc.rs` scans forward to end-of-block on every unclosed `*`, `_`, `~~`, `[`, or `` ` `` (`O(N^2)` on pathological blocks).
4. `scan_publications` (`scanner.rs:118-186`) allows up to 5,000 publications and fetches each icon sequentially (`rpc.get_blob`), storing every base64 PNG inside `atproto_account.json`.

Minimal fix:
Check `is_char_boundary` in `facet_boundaries`, record failed-delimiter high-water marks in `FacetBuilder`, cap icon downloads (for example first 100 publications) in `scan_publications`, and surface partial `greengale_uri` or reuse `rkey` on retry.

---

#### `INT-14` (P3, Security): Unused ATProto revocation endpoint, HAWK `creds.id` quoting and clock-skew retry, AppImage relaunch env, and SVG `<!DOCTYPE>` scan

Files:
- `crates/folio-integrations/src/atproto/types.rs:177`
- `crates/folio-integrations/src/firefox_sync.rs:544-573, 869`
- `crates/folio-integrations/src/updater.rs:597-603`
- `crates/folio-integrations/src/publish/local_images.rs:241-246`

Details:
1. `OAuthSessionCredentials` persists `revocation_endpoint`, but `folio-integrations` has no revocation call to invalidate OAuth tokens on sign-out.
2. `build_hawk_header` interpolates `creds.id` into `Hawk id="..."` without rejecting `"` or control chars, and `hawk_get` does not retry once with server time when a host has clock skew >60 seconds.
3. `relaunch_appimage` spawns the new AppImage inheriting `LD_LIBRARY_PATH` and `APPDIR` from the old mounted AppImage runtime, which can load stale shared libraries if `AppRun` modified `LD_LIBRARY_PATH`.
4. `validate_svg_bytes` skips `<!DOCTYPE` to the first `>` (`local_images.rs:241-246`), which misparses `<!DOCTYPE svg [ <!ENTITY ...> ]>`.

Minimal fix:
Add `revoke_atproto_session` using `post_form_with_dpop`, reject quotes/controls in `creds.id` and add single-retry Hawk clock-skew handling, scrub `APPDIR`/`APPIMAGE` and old `$APPDIR` entries from `LD_LIBRARY_PATH` in `relaunch_appimage`, and reject internal DTD subsets (`<!ENTITY`) in `validate_svg_bytes`.

---

#### `CITE-15` (P3, Reliability): Lexical profile dedup, forced `Locator::Page`, detached `CitationWorker` thread, and watcher spawn panic

Files:
- `crates/folio-cite/src/firefox.rs:91-106`
- `crates/folio-cite/src/chromium.rs:93-100`
- `crates/folio-cite/src/csl.rs:133-142, 488, 496`
- `crates/folio-cite/src/worker.rs:252-309`
- `crates/folio-cite/src/local_watcher.rs:110`

Details:
1. `discover_firefox_profiles_in_home` and `discover_chromium_profiles_in_home` deduplicate only lexical paths, so symlinked profile directories (common between `.mozilla`, `.config`, Flatpak, and Snap) are watched and snapshotted twice.
2. `csl.rs:133-142` tags every citation locator as `Locator::Page` even for chapters or sections (`ch. 3`, `sec. 2`), and lines 488 and 496 run `.replace(",.", ".")` across the full formatted string.
3. `CitationWorker` drops `cmd_tx` without joining `_handle`, allowing in-flight callbacks to fire after drop, and `LocalBrowserWatcher::spawn_full` calls `.expect(...)` on `thread::Builder::spawn`.

Minimal fix:
Canonicalize discovered profile directories before deduplicating, infer locator taxonomy from standard prefixes (`ch.`, `sec.`, `para.`, `fig.`), implement `Drop` on `CitationWorker` to drop `cmd_tx` and join `_handle`, and handle thread-spawn failure gracefully without panicking.
