---
id: fol-oltv
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 1
assignee: Alexis Purslane
parent: fol-g6t7
tags: [folio-typo, screenplay, pdf, audit-06]
---
# Fix screenplay pagination orphans, PDF Unicode/WinAnsi corruption, (MORE)/(CONT D) splits, and ScreenplayPaginationWorker livelock

Audit 06 TYPO-14..TYPO-17 (docs/audits/2026-12-14/06-typography-fonts-and-pdf.md): Fix next_unit_keep_lines SceneHeading/Transition orphan handling; support full Unicode + all 19 missing WinAnsi chars and guard CFF .otf fonts in screenplay PDF export; fix (MORE)/(CONT D) dialogue splits and A4 margin overflow; handle TryRecvError::Disconnected cleanly in ScreenplayPaginationWorker.

