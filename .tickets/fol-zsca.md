---
id: fol-zsca
status: closed
deps: []
links: []
created: 2026-12-12T16:15:28Z
type: bug
priority: 1
assignee: Alexis Purslane
parent: fol-dohr
tags: [jade-feedback, screenwriting, dual-dialogue]
---
# Continue Dual Dialogue on Enter at the end of a dialogue row

Item 6 from docs/plans/2026-12-12-jade-screenwriting-feedback.md. smart_enter_dialogue (script_edits.rs:123-143) unconditionally inserts Action at the end of a Dialogue line, which breaks or exits Dual Dialogue pairs.

## Design

Share the pure Dual Dialogue pair detector in folio-core and delegate folio-typo::dual_dialogue_pair_at to it. Inside either column of a Dual Dialogue pair, Enter at the end of a non-empty Dialogue block inserts a fresh Dialogue block at block_idx + 1 in the same column. Enter on an empty trailing right-column Dialogue exits cleanly to Action in place. Enter on an empty left-column Dialogue never injects an Action divider between left and right turns. Single-column Dialogue keeps existing Enter -> Action behavior.

## Acceptance Criteria

Enter at the end of a non-empty Dialogue row in either Dual Dialogue column appends a new Dialogue block in that column while keeping both columns paired. Double-Enter on the trailing right column exits to Action below the pair. Undo and BlockSumTree height attribution invariants hold.

