# Folio UI kit and layout mindset

`crates/folio-ui/src/kit/` provides thin semantic Iced wrappers over `ThemePalette`. Every view in `folio-ui` builds from `crate::kit` instead of styling raw Iced widgets inline, so button weight, contrast, spacing, and surface hierarchy stay uniform across Paper Light, Warm Sepia, Dark Ink, and OLED Black.

## Two-surface layout mindset

Every UI surface in Folio falls into one of two archetypes. Pick the archetype before laying out controls.

| Archetype | Where to use it | Visual goal | Primitives to use | Avoid |
|---|---|---|---|---|
| Embedded utility panel | Left Document panel (`Outline`, `Search`, `Spelling`), Right Sources panel (`Citations`, `Library`), titlebar, floating menus, hover cards | Dense, embedded, utilitarian chrome for one live workflow next to the manuscript | Edge-to-edge `kit::hairline_h`, `kit::tinted_band_surface`, `kit::segmented_control`, `kit::toggle_chip_group`, `kit::match_stepper`, `kit::subtle_button` | `kit::topic_section` headings, nested `kit::grouped_card` boxes |
| Multi-topic page or form | `Settings` modal tabs, `Citation Editor` modal, multi-section configuration or import dialogs | Scannable standalone surface covering several distinct topics or attribute groups | `kit::topic_section`, `kit::grouped_card`, `kit::labeled_row`, `kit::labeled_field`, `motion_widgets::modal_dialog_animated`, bespoke compound cards for tightly coupled instruments (such as the Font workbench) | Flat stacks of unrelated controls, faint 11 px muted text acting as section titles |

### The one-question test

Ask whether the user is driving one continuous workflow beside the manuscript or scanning separate topics on a standalone page.

- One live workflow beside the manuscript uses the embedded utility panel archetype. Hairlines divide sub-steps without turning the sidebar into a stack of white boxes.
- Several distinct topics or record sections on a standalone page use the multi-topic archetype. Semibold 13 px `kit::topic_section` headings create clear landmarks, and `kit::grouped_card` bundles related controls into crisp hairline-divided groups.
- Tightly coupled controls that act on one shared artifact (such as Font family, Font size, Line height, and the live Font preview specimen) merge into a single compound widget under one `kit::topic_section` heading.

## Closed button role grammar

Every clickable text button belongs to one of four explicit roles. Never invent a one-off button style inside a view.

| Role | Constructor | Visual treatment | Use for |
|---|---|---|---|
| Primary | `kit::primary_button` | Solid `p.accent` fill with automatic `kit::on_accent_color(p)` contrast | One main commit action per decision surface (`Replace`, `Fix`, `Save changes`, `Connect`, `Sync Now`) |
| Secondary | `kit::secondary_button`, `kit::icon_label_button` | Bordered `p.paper` surface (`1 px` `p.border`) with `p.ink` text | Document-wide or equal-weight actions (`Replace All`, `Fix All`, `Pause`, `Cancel`, alternate suggestions, `Sign in with Firefox Sync`) |
| Subtle | `kit::subtle_button` | Quiet tinted hover pill with `p.muted_ink` text | Low-stakes inline actions (`Ignore`, `Add`, `Reset`, `Jump`, `Enrich`, `Edit`, `Close`) |
| Accent chip | `kit::accent_chip` | Soft `p.selection` fill with `p.accent` text and soft accent border | Highlighted top recommendation (`philosophy`) or resettable active filter pill (`1 ignored · Clear`) |
| Concentric rail pill | `kit::pill_card`, `kit::concentric_pill_button_style`, `kit::keycap_badge` | Uniform card inset with exact concentric inner radius (`outer_radius - inset_px`), borderless tonal hover/press/highlight washes matching the tab bar, and solid inverted keycaps for active or last-used slots | Floating command rails, keycap action decks, and toolbar pill cards |

Icon controls use `kit::icon_button` (toolbar/header toggles) or `kit::icon_step_button` (24x24 bordered step buttons with even 14 px icons so integer pixel centering avoids nearest-neighbor stroke decimation). Dropdown triggers (`kit::dropdown`) share the same interactive surface fill and crisp border as secondary buttons across all four themes (Paper Light, Warm Sepia, Dark Ink, and OLED Black) so they read as clickable controls rather than disabled chrome boxes.

## Focus ownership

`DocumentWidget` participates directly in Iced's built-in `Focusable` protocol (`Widget::operate` and the standard left-click inside-focuses / outside-blurs rule) through a shared atomic focused-pane ID (`doc-pane-{pane_id}`). Sidebars and modals need no focus wrapper or blur message because clicking any `kit::text_field` blurs the editor on the same frame and `operation::focus` coordinates focus symmetrically across all `DocumentWidget` panes and Iced `TextInput` controls.
