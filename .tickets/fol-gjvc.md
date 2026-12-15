---
id: fol-gjvc
status: closed
deps: []
links: []
created: 2026-12-12T12:31:42Z
type: bug
priority: 3
assignee: Alexis Purslane
---
# Truncate or wrap Focus Filter stepper bar in narrow split panes


## Notes

**2026-12-14T21:53:12Z**

Audit 08 (F-06, P1): Focus Filter stepper bar pairs unbounded Wrapping::None entity text with ~212-242 px of rigid stepper and Clear chrome inside a pane-clipped container, clipping Clear and Next off-screen in narrow splits. InsertPicker (316 px) and UnicodePicker (404 px) share the overflow pattern. See docs/audits/2026-12-14/08-ui-kit-contrast-and-design-debt.md.
