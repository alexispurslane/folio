---
id: fol-a3qv
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 0
assignee: Alexis Purslane
parent: fol-g6t7
tags: [folio-ui, folio-core, keyboard, audit-08, audit-04]
---
# Fix UnicodePicker unreachable keyboard columns, hex word hijack, and GlobalShortcutOverlay closing PopoverDropdown

Audit 08 F-02, F-03 & Audit 04 F-19: UnicodePicker hardcodes dx=0 and omits ArrowLeft/ArrowRight (7 of 8 columns unreachable), bare 4-6 hex parsing hijacks face/cafe at rank 0 and ignores category filter; GlobalShortcutOverlay intercepts ArrowUp/ArrowDown before PopoverDropdownOverlay and sends synthetic Escape closing open Heading/Alert/Script dropdowns.

