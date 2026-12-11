---
id: fol-oyyq
status: closed
deps: []
links: []
created: 2026-12-11T20:35:26Z
type: bug
priority: 1
assignee: Alexis Purslane
---
# Store per-block flags and comments in a durable BlockId side store

Move BlockAnnotations off BlockSumTree nodes into an Arc<BTreeMap<u64, BlockAnnotations>> side store on DocumentBuffer keyed by durable BlockId. Preserve BlockId across move_blocks, in-place block transforms, and undo; emit annotations in selected_blocks_to_markdown for Cut/Paste; track BlockId in margin comment UI state.

