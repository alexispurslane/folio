---
id: fol-eq33
status: closed
deps: []
links: []
created: 2026-12-12T16:15:28Z
type: feature
priority: 2
assignee: Alexis Purslane
parent: fol-dohr
tags: [jade-feedback, screenwriting, editor]
---
# Promote lowercase 'cut ... to:' action blocks into Transitions on Enter

Item 7 from docs/plans/2026-12-12-jade-screenwriting-feedback.md. is_uppercase_transition (script.rs:126-132) requires all uppercase letters, so typing 'cut to:' or 'smash cut to:' does not promote to Transition.

## Design

Add is_auto_transition in crates/folio-core/src/document/script.rs combining existing is_uppercase_transition with a case-insensitive check: trimmed line ends with 'to:', contains whole-word 'cut' before 'to:', has no sentence-ending punctuation before 'to:', and stays within a short transition phrase length. Uppercase the stored text on promotion in smart_enter_action and insert a fresh SceneHeading below in one undoable splice.

## Acceptance Criteria

Pressing Enter on 'cut to:', 'Cut to:', 'smash cut to:', or 'match cut to:' promotes the block to an uppercased Transition and inserts a SceneHeading below. Existing all-caps TO: transitions still promote. Normal prose sentences like 'He took a shortcut to:' stay Action. Ctrl+Z restores the original Action text.

