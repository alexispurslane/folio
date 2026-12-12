---
id: fol-jkak
status: closed
deps: []
links: []
created: 2026-12-12T16:15:28Z
type: bug
priority: 1
assignee: Alexis Purslane
parent: fol-dohr
tags: [jade-feedback, spelling, performance]
---
# Run spell Fix All on a background thread with a progress bar

Item 1 from docs/plans/2026-12-12-jade-screenwriting-feedback.md. Fix All in the Spelling drawer runs autocorrect_all_issues synchronously on the UI thread (update_actions.rs:1247) and freezes the interface on long manuscripts.

## Design

Move Fix All suggestion resolution onto SpellWorker using an immutable DocumentSnapshot and version check, mirroring ReplaceAllRequest in search_ops.rs:647-725. Emit throttled progress and completion events over WorkerEvent. Extract a shared compact progress bar in kit.rs for both Fix All and Replace All, paired with a Cancel button. Commit replacements in one atomic undoable apply_text_replacements transaction only if doc.version() still matches.

## Acceptance Criteria

Clicking Fix All never blocks UI frames. The Spelling drawer shows a live progress bar, count, and Cancel button while running. Cancelling or editing mid-run aborts with zero partial edits. Completing applies all confident fixes in one Ctrl+Z step.

