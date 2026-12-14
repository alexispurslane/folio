---
id: fol-yvqw
status: closed
deps: []
links: []
created: 2026-12-14T21:53:54Z
type: bug
priority: 0
assignee: Alexis Purslane
parent: fol-g6t7
tags: [folio-ui, a11y, theme, audit-08]
---
# Fix WCAG AA contrast failures across all 4 themes, gamma luminance math, and disabled kit styles

Audit 08 F-01, F-04, F-05 (docs/audits/2026-12-14/08-ui-kit-contrast-and-design-debt.md): Active search focus text fails WCAG AA on Dark Ink (2.59:1) and OLED Black (2.77:1); Inspector count badges paint Color::WHITE over bright amber/coral; Warm Sepia muted labels, spell_badge_bg, Paper Light danger button, 4 callouts, and interactive borders fail AA; four luminance checks skip sRGB linearization; kit.rs ignores Status::Disabled.

