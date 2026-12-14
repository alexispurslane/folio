---
id: fol-qw89
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 0
assignee: Alexis Purslane
parent: fol-g6t7
tags: [security, folio-integrations, audit-05]
---
# Harden AppImage auto-updater URL allowlist, redirects, fchmod, symlink safety, downgrade guard, and signature verification

Audit 05 INT-01, INT-07 (docs/audits/2026-12-14/05-integrations-security-and-citations.md): Enforce HTTPS-only allowlisted GitHub hosts across initial URLs and redirects, restrict FOLIO_UPDATE_API_URL in release builds, validate html_url, verify pinned signature over SHA256SUMS.txt (or explicit trust policy), use fchmod + CSPRNG temp names + safe symlink/EXDEV handling, and enforce prerelease/downgrade checks.

