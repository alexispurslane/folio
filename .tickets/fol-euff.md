---
id: fol-euff
status: closed
deps: []
links: []
created: 2026-12-15T16:02:40Z
type: bug
priority: 3
assignee: Alexis Purslane
---
# Fix FDX export-import fixed-point mismatch on nested inline markup (*A _>_>*)

Proptest in crates/folio-core/tests/export_import_fixed_point_pbt.rs:1601 found that FDX export -> import -> export on a SceneHeading with text '*A _>_>*' diverges between pass 1 and pass 2.

