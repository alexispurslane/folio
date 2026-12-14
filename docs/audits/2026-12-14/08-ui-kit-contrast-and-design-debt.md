# Audit 08: UI kit, WCAG contrast, widget ergonomics, and design debt

Audit date: 2026-12-14
Scope: `crates/folio-ui/src/kit.rs`, `theme.rs`, `icons.rs`, `block_picker.rs`, `font_preview.rs`, `popover_dropdown.rs`, `spell_minimap.rs`, `unicode_picker.rs`, `build.rs`, `lib.rs`, `main.rs`, plus direct call sites needed to verify live widget behavior and open ticket `fol-gjvc`.

## Executive summary

This review audited Folio's theme contrast math, UI kit primitives, interactive popovers and pickers, icon and font specimen rasterizers, build-time code-quality gate, and module design across 11 core files and their callers. The audit identified 17 findings across four severity levels.

| Severity | Count | Key themes |
|---|---:|---|
| Critical | 3 | Dark-theme active search text and badge contrast failures (down to 1.90:1), 87.5% of the Unicode picker grid unreachable by keyboard plus hex-word hijacking, and `GlobalShortcutOverlay` killing open `PopoverDropdown` menus on arrow keys |
| High | 7 | Warm Sepia muted-text and callout AA failures, non-linear luminance bug, non-text border contrast failures and missing `Status::Disabled` styles, `fol-gjvc` narrow split-pane overflow, `PopoverDropdown` keyboard scroll/clip/detachment bugs, `BlockPicker` empty-query and submit-index bugs, minimap hit-test apron overlap, and `build.rs` lexer corruption on `br#"..."#` |
| Medium | 5 | Fixed 2x icon supersampling and dark-theme bilinear edge fringing, 4 MiB per-miss `GlyphAtlas` churn in `font_preview.rs`, workspace-wide `build.rs` rebuild storms, parallel styling mechanisms outside `kit.rs`, and shallow/dead public modules |
| Low | 2 | CLI `--` and unknown-flag handling in `main.rs`, plus doc drift and minor Unicode picker scroll/font issues |
| **Total** | **17** | |

## Full WCAG 2.1 contrast audit across all four themes

Every contrast ratio below uses the exact W3C WCAG 2.1 relative luminance formula:

- Linearization: for each sRGB channel `c` in `[0.0, 1.0]`, `c_lin = c / 12.92` if `c <= 0.04045`, else `((c + 0.055) / 1.055)^2.4`.
- Relative luminance: `L = 0.2126 * R_lin + 0.7152 * G_lin + 0.0722 * B_lin`.
- Alpha compositing: any translucent foreground `(r, g, b, a)` with `a < 1.0` composites over its actual runtime backdrop `bg` in sRGB (`fg * a + bg * (1 - a)`) before computing `L`.
- Contrast ratio: `(max(L1, L2) + 0.05) / (min(L1, L2) + 0.05)`.
- Thresholds: WCAG 2.1 AA requires at least `4.5:1` for normal text (SC 1.4.3) and at least `3.0:1` for non-text UI components and graphical indicators (SC 1.4.11).

### Exact palette token values (`crates/folio-ui/src/theme.rs:34-109`)

| Token | Paper Light | Warm Sepia | Dark Ink | OLED Black |
|---|---|---|---|---|
| `paper` | `#FBF9F6` `(251,249,246, a=1.00)` | `#F6F0E2` `(246,240,226, a=1.00)` | `#17181B` `(23,24,27, a=1.00)` | `#000000` `(0,0,0, a=1.00)` |
| `paper_recessed` | `#F4F2EC` `(244,242,236, a=1.00)` | `#EFE8D9` `(239,232,217, a=1.00)` | `#121316` `(18,19,22, a=1.00)` | `#060607` `(6,6,7, a=1.00)` |
| `chrome_bg` | `#F2F0EB` `(242,240,235, a=1.00)` | `#EDE5D4` `(237,229,212, a=1.00)` | `#1E2024` `(30,32,36, a=1.00)` | `#0B0B0C` `(11,11,12, a=1.00)` |
| `ink` | `#1C1917` `(28,25,23, a=1.00)` | `#2A2017` `(42,32,23, a=1.00)` | `#E9E7E2` `(233,231,226, a=1.00)` | `#EEEEF0` `(238,238,240, a=1.00)` |
| `muted_ink` | `#6A645D` `(106,100,93, a=1.00)` | `#776857` `(119,104,87, a=1.00)` | `#9A9DA7` `(154,157,167, a=1.00)` | `#9497A1` `(148,151,161, a=1.00)` |
| `dimmed_ink` | `#B7B1A8` `(183,177,168, a=1.00)` | `#BCAF9B` `(188,175,155, a=1.00)` | `#555863` `(85,88,99, a=1.00)` | `#4D5059` `(77,80,89, a=1.00)` |
| `accent` | `#1D4ED8` `(29,78,216, a=1.00)` | `#9A3412` `(154,52,18, a=1.00)` | `#6EADFC` `(110,173,252, a=1.00)` | `#74B4FF` `(116,180,255, a=1.00)` |
| `selection` | `#E0EBFD` `(224,235,253, a=1.00)` | `#EBDAC0` `(235,218,192, a=1.00)` | `#283955` `(40,57,85, a=1.00)` | `#203353` `(32,51,83, a=1.00)` |
| `search_match` | `#FEEE8A` `(254,238,138, a=1.00)` | `#FADF85` `(250,223,133, a=1.00)` | `#785D19` `(120,93,25, a=1.00)` | `#6B5214` `(107,82,20, a=1.00)` |
| `search_focus_match` | `#FCCD41` `(252,205,65, a=1.00)` | `#EEB938` `(238,185,56, a=1.00)` | `#B78820` `(183,136,32, a=1.00)` | `#B78820` `(183,136,32, a=1.00)` |
| `search_minimap_pill` | `#D8860E` `(216,134,14, a=0.96)` | `#C3740E` `(195,116,14, a=0.96)` | `#F1B735` `(241,183,53, a=0.96)` | `#F5BA38` `(245,186,56, a=0.96)` |
| `code_bg` | `#EFECE5` `(239,236,229, a=1.00)` | `#EBE2CE` `(235,226,206, a=1.00)` | `#23252B` `(35,37,43, a=1.00)` | `#111215` `(17,18,21, a=1.00)` |
| `border` | `#E3DFD7` `(227,223,215, a=1.00)` | `#DBD0BA` `(219,208,186, a=1.00)` | `#2F323A` `(47,50,58, a=1.00)` | `#25262A` `(37,38,42, a=1.00)` |
| `caret` | `#1D4ED8` `(29,78,216, a=1.00)` | `#9A3412` `(154,52,18, a=1.00)` | `#6EADFC` `(110,173,252, a=1.00)` | `#74B4FF` `(116,180,255, a=1.00)` |
| `spell_error` | `#D53232` `(213,50,50, a=0.92)` | `#C32E25` `(195,46,37, a=0.92)` | `#F16969` `(241,105,105, a=0.95)` | `#F56969` `(245,105,105, a=0.95)` |
| `spell_focus_bg` | `#FEE0E0` `(254,224,224, a=1.00)` | `#F4D6C9` `(244,214,201, a=1.00)` | `#5D2A2E` `(93,42,46, a=1.00)` | `#542125` `(84,33,37, a=1.00)` |

### Text contrast matrix (WCAG 2.1 AA target: 4.5:1)

| Foreground / background pair | Paper Light | Warm Sepia | Dark Ink | OLED Black | Status |
|---|---|---|---|---|---|
| Body text: `ink / paper` | `16.68:1` (`#1C1917`/`#FBF9F6`) | `14.04:1` (`#2A2017`/`#F6F0E2`) | `14.37:1` (`#E9E7E2`/`#17181B`) | `18.18:1` (`#EEEEF0`/`#000000`) | PASS (4/4) |
| Unfocused split text: `ink / paper_recessed` | `15.62:1` (`#1C1917`/`#F4F2EC`) | `13.08:1` (`#2A2017`/`#EFE8D9`) | `15.02:1` (`#E9E7E2`/`#121316`) | `17.53:1` (`#EEEEF0`/`#060607`) | PASS (4/4) |
| Chrome label: `ink / chrome_bg` | `15.35:1` (`#1C1917`/`#F2F0EB`) | `12.73:1` (`#2A2017`/`#EDE5D4`) | `13.22:1` (`#E9E7E2`/`#1E2024`) | `17.04:1` (`#EEEEF0`/`#0B0B0C`) | PASS (4/4) |
| Code block text: `ink / code_bg` | `14.81:1` (`#1C1917`/`#EFECE5`) | `12.38:1` (`#2A2017`/`#EBE2CE`) | `12.40:1` (`#E9E7E2`/`#23252B`) | `16.21:1` (`#EEEEF0`/`#111215`) | PASS (4/4) |
| Secondary button: `ink / control_button_bg` | `16.68:1` (`#1C1917`/`#FBF9F6`) | `14.04:1` (`#2A2017`/`#F6F0E2`) | `11.51:1` (`#E9E7E2`/`#292B31`) | `15.41:1` (`#EEEEF0`/`#17181B`) | PASS (4/4) |
| Selected text: `ink / selection` | `14.56:1` (`#1C1917`/`#E0EBFD`) | `11.64:1` (`#2A2017`/`#EBDAC0`) | `9.40:1` (`#E9E7E2`/`#283955`) | `10.96:1` (`#EEEEF0`/`#203353`) | PASS (4/4) |
| Active tab/chip/nav: `accent / selection` | `5.58:1` (`#1D4ED8`/`#E0EBFD`) | `5.33:1` (`#9A3412`/`#EBDAC0`) | `5.00:1` (`#6EADFC`/`#283955`) | `5.86:1` (`#74B4FF`/`#203353`) | PASS (4/4) |
| Link / active label: `accent / paper` | `6.39:1` (`#1D4ED8`/`#FBF9F6`) | `6.43:1` (`#9A3412`/`#F6F0E2`) | `7.64:1` (`#6EADFC`/`#17181B`) | `9.72:1` (`#74B4FF`/`#000000`) | PASS (4/4) |
| Accent label on chrome: `accent / chrome_bg` | `5.88:1` (`#1D4ED8`/`#F2F0EB`) | `5.83:1` (`#9A3412`/`#EDE5D4`) | `7.03:1` (`#6EADFC`/`#1E2024`) | `9.10:1` (`#74B4FF`/`#0B0B0C`) | PASS (4/4) |
| Primary button: `on_accent / accent` | `6.70:1` (`#FFFFFF`/`#1D4ED8`) | `7.30:1` (`#FFFFFF`/`#9A3412`) | `7.64:1` (`#17181B`/`#6EADFC`) | `9.72:1` (`#000000`/`#74B4FF`) | PASS (4/4) |
| Primary button hover: `on_accent / accent_hover` | `7.98:1` (`#FFFFFF`/`#1A45BE`) | `8.63:1` (`#FFFFFF`/`#882E10`) | `9.28:1` (`#17181B`/`#7BC2FF`) | `11.81:1` (`#000000`/`#82CAFF`) | PASS (4/4) |
| Search match text: `ink / search_match` | `14.82:1` (`#1C1917`/`#FEEE8A`) | `12.13:1` (`#2A2017`/`#FADF85`) | `5.03:1` (`#E9E7E2`/`#785D19`) | `6.42:1` (`#EEEEF0`/`#6B5214`) | PASS (4/4) |
| **Search focus text: `ink / search_focus_match`** | `11.62:1` (`#1C1917`/`#FCCD41`) | `8.83:1` (`#2A2017`/`#EEB938`) | **`2.59:1` (`#E9E7E2`/`#B78820`) FAIL** | **`2.77:1` (`#EEEEF0`/`#B78820`) FAIL** | **FAIL (2/4)** |
| Spell focus text: `ink / spell_focus_bg` | `14.11:1` (`#1C1917`/`#FEE0E0`) | `11.64:1` (`#2A2017`/`#F4D6C9`) | `9.25:1` (`#E9E7E2`/`#5D2A2E`) | `11.20:1` (`#EEEEF0`/`#542125`) | PASS (4/4) |
| Muted / placeholder: `muted_ink / paper` | `5.57:1` (`#6A645D`/`#FBF9F6`) | `4.73:1` (`#776857`/`#F6F0E2`) | `6.56:1` (`#9A9DA7`/`#17181B`) | `7.19:1` (`#9497A1`/`#000000`) | PASS (4/4) |
| **Muted label on chrome: `muted_ink / chrome_bg`** | `5.13:1` (`#6A645D`/`#F2F0EB`) | **`4.29:1` (`#776857`/`#EDE5D4`) FAIL** | `6.03:1` (`#9A9DA7`/`#1E2024`) | `6.74:1` (`#9497A1`/`#0B0B0C`) | **FAIL (1/4)** |
| **Muted label on code/segment: `muted_ink / code_bg`** | `4.95:1` (`#6A645D`/`#EFECE5`) | **`4.17:1` (`#776857`/`#EBE2CE`) FAIL** | `5.66:1` (`#9A9DA7`/`#23252B`) | `6.41:1` (`#9497A1`/`#111215`) | **FAIL (1/4)** |
| **Subtle button on chrome: `muted_ink / code_bg@55%`** | `5.03:1` (`#6A645D`/`#F0EEE8`) | **`4.23:1` (`#776857`/`#ECE3D1`) FAIL** | `5.83:1` (`#9A9DA7`/`#212328`) | `6.57:1` (`#9497A1`/`#0E0F11`) | **FAIL (1/4)** |
| **Danger primary button: `on_danger / spell_error` (on paper)** | **`4.40:1` (`#FFFFFF`/`#D84242`) FAIL** | `5.05:1` (`#FFFFFF`/`#C73D34`) | `5.43:1` (`#17181B`/`#E66565`) | `6.45:1` (`#000000`/`#E96464`) | **FAIL (1/4)** |
| Danger primary hover: `on_danger / danger_hover` (on paper) | `5.28:1` (`#FFFFFF`/`#C03C3C`) | `6.00:1` (`#FFFFFF`/`#B23830`) | `6.28:1` (`#17181B`/`#F37171`) | `7.33:1` (`#000000`/`#F27070`) | PASS (4/4) |
| **Spell token badge: `spell_error / spell_badge_bg` (on tinted)** | **`3.65:1` (`#D84040`/`#FDE3E2`) FAIL** | **`3.81:1` (`#C73C32`/`#F3D9CC`) FAIL** | **`4.45:1` (`#E86666`/`#3C2327`) FAIL** | `5.39:1` (`#EB6565`/`#2D1316`) | **FAIL (3/4)** |
| **Search count badge: `WHITE / search_minimap_pill` (on chrome)** | **`2.76:1` (`#FFFFFF`/`#D98A17`) FAIL** | **`3.45:1` (`#FFFFFF`/`#C57916`) FAIL** | **`1.95:1` (`#FFFFFF`/`#E9B134`) FAIL** | **`1.90:1` (`#FFFFFF`/`#EBB336`) FAIL** | **FAIL (4/4)** |
| **Spell count badge: `WHITE / spell_error` (on chrome)** | **`4.44:1` (`#FFFFFF`/`#D74141`) FAIL** | `5.10:1` (`#FFFFFF`/`#C63D33`) | **`3.26:1` (`#FFFFFF`/`#E66566`) FAIL** | **`3.24:1` (`#FFFFFF`/`#E96464`) FAIL** | **FAIL (3/4)** |
| **Live check active (`#1F8F4F` hardcoded) / `chrome_bg`** | **`3.62:1` (`#1F8F4F`/`#F2F0EB`) FAIL** | **`3.29:1` (`#1F8F4F`/`#EDE5D4`) FAIL** | **`3.96:1` (`#1F8F4F`/`#1E2024`) FAIL** | `4.77:1` (`#1F8F4F`/`#0B0B0C`) | **FAIL (3/4)** |
| **`to_iced_theme` `success` (`#2E9E61`) / `chrome_bg`** | **`2.98:1` (`#2E9E61`/`#F2F0EB`) FAIL** | **`2.71:1` (`#2E9E61`/`#EDE5D4`) FAIL** | `4.81:1` (`#2E9E61`/`#1E2024`) | `5.80:1` (`#2E9E61`/`#0B0B0C`) | **FAIL (2/4)** |
| **`to_iced_theme` `warning` (`#D98F24`) / `chrome_bg`** | **`2.34:1` (`#D98F24`/`#F2F0EB`) FAIL** | **`2.12:1` (`#D98F24`/`#EDE5D4`) FAIL** | `6.13:1` (`#D98F24`/`#1E2024`) | `7.39:1` (`#D98F24`/`#0B0B0C`) | **FAIL (2/4)** |
| **`to_iced_theme` `danger` (`#CC3D3D`) / `chrome_bg`** | **`4.28:1` (`#CC3D3D`/`#F2F0EB`) FAIL** | **`3.89:1` (`#CC3D3D`/`#EDE5D4`) FAIL** | **`3.35:1` (`#CC3D3D`/`#1E2024`) FAIL** | **`4.04:1` (`#CC3D3D`/`#0B0B0C`) FAIL** | **FAIL (4/4)** |
| **Callout Note: `accent / surface_tint`** | `4.67:1` (`#2563DA`/`#EBEEF4`) | **`4.32:1` (`#2563DA`/`#E6E5E1`) FAIL** | `6.75:1` (`#74B4FC`/`#212934`) | `8.55:1` (`#74B4FC`/`#0D141C`) | **FAIL (1/4)** |
| **Callout Tip: `accent / surface_tint`** | **`4.18:1` (`#1E824E`/`#EAF0E9`) FAIL** | **`3.86:1` (`#1E824E`/`#E6E8D7`) FAIL** | `7.01:1` (`#5AC88B`/`#1E2B27`) | `8.87:1` (`#5AC88B`/`#0A160F`) | **FAIL (2/4)** |
| Callout Important: `accent / surface_tint` | `5.41:1` (`#7A41BE`/`#F1ECF2`) | `5.00:1` (`#7A41BE`/`#EDE3DF`) | `5.80:1` (`#BA8BF8`/`#292533`) | `7.28:1` (`#BA8BF8`/`#140F1B`) | PASS (4/4) |
| **Callout Warning (and ScriptLint badge): `accent / surface_tint`** | **`3.59:1` (`#B06F0E`/`#F5EFE5`) FAIL** | **`3.32:1` (`#B06F0E`/`#F1E6D2`) FAIL** | `7.52:1` (`#EEB041`/`#2F291F`) | `9.55:1` (`#EEB041`/`#1A1307`) | **FAIL (2/4)** |
| **Callout Caution: `accent / surface_tint`** | `4.66:1` (`#C53030`/`#F7EAE7`) | **`4.32:1` (`#C53030`/`#F2E2D5`) FAIL** | `5.36:1` (`#F46F6F`/`#2F2224`) | `6.65:1` (`#F46F6F`/`#1B0C0C`) | **FAIL (1/4)** |
| Entity tag text: `entity_ink / paper` | `13.01:1` (`#1C2B59`/`#FBF9F6`) | `11.27:1` (`#502715`/`#F6F0E2`) | `11.93:1` (`#C4D6EA`/`#17181B`) | `15.15:1` (`#CADDF4`/`#000000`) | PASS (4/4) |
| **Focus-dimmed / disabled text: `dimmed_ink / paper`** | **`2.03:1` (`#B7B1A8`/`#FBF9F6`) FAIL** | **`1.90:1` (`#BCAF9B`/`#F6F0E2`) FAIL** | **`2.50:1` (`#555863`/`#17181B`) FAIL** | **`2.59:1` (`#4D5059`/`#000000`) FAIL** | **FAIL (4/4)** |
| **Disabled text on chrome: `dimmed_ink / chrome_bg`** | **`1.87:1` (`#B7B1A8`/`#F2F0EB`) FAIL** | **`1.72:1` (`#BCAF9B`/`#EDE5D4`) FAIL** | **`2.30:1` (`#555863`/`#1E2024`) FAIL** | **`2.43:1` (`#4D5059`/`#0B0B0C`) FAIL** | **FAIL (4/4)** |
| **Disabled / dimmed text in code: `dimmed_ink / code_bg`** | **`1.80:1` (`#B7B1A8`/`#EFECE5`) FAIL** | **`1.67:1` (`#BCAF9B`/`#EBE2CE`) FAIL** | **`2.16:1` (`#555863`/`#23252B`) FAIL** | **`2.31:1` (`#4D5059`/`#111215`) FAIL** | **FAIL (4/4)** |

### Non-text UI component contrast matrix (WCAG 2.1 AA target: 3.0:1)

| Component / indicator pair | Paper Light | Warm Sepia | Dark Ink | OLED Black | Status |
|---|---|---|---|---|---|
| Spell squiggle: `spell_error / paper` | `4.20:1` (`#D84242`/`#FBF9F6`) | `4.44:1` (`#C73D34`/`#F6F0E2`) | `5.43:1` (`#E66565`/`#17181B`) | `6.45:1` (`#E96464`/`#000000`) | PASS (4/4) |
| Spell squiggle (focused): `spell_error / spell_focus_bg` | `3.58:1` (`#D84040`/`#FEE0E0`) | `3.73:1` (`#C73B32`/`#F4D6C9`) | `3.58:1` (`#EA6666`/`#5D2A2E`) | `4.10:1` (`#ED6566`/`#542125`) | PASS (4/4) |
| Script lint squiggle: `CalloutKind::Warning / paper` | `3.91:1` (`#B06F0E`/`#FBF9F6`) | `3.61:1` (`#B06F0E`/`#F6F0E2`) | `9.23:1` (`#EEB041`/`#17181B`) | `10.92:1` (`#EEB041`/`#000000`) | PASS (4/4) |
| Caret and focus ring (paper): `accent / paper` | `6.39:1` (`#1D4ED8`/`#FBF9F6`) | `6.43:1` (`#9A3412`/`#F6F0E2`) | `7.64:1` (`#6EADFC`/`#17181B`) | `9.72:1` (`#74B4FF`/`#000000`) | PASS (4/4) |
| Focus ring (chrome): `accent / chrome_bg` | `5.88:1` (`#1D4ED8`/`#F2F0EB`) | `5.83:1` (`#9A3412`/`#EDE5D4`) | `7.03:1` (`#6EADFC`/`#1E2024`) | `9.10:1` (`#74B4FF`/`#0B0B0C`) | PASS (4/4) |
| Focus ring (selection): `accent / selection` | `5.58:1` (`#1D4ED8`/`#E0EBFD`) | `5.33:1` (`#9A3412`/`#EBDAC0`) | `5.00:1` (`#6EADFC`/`#283955`) | `5.86:1` (`#74B4FF`/`#203353`) | PASS (4/4) |
| Danger focus ring vs `paper` | `16.68:1` (`#1C1917`/`#FBF9F6`) | `14.04:1` (`#2A2017`/`#F6F0E2`) | `17.76:1` (`#FFFFFF`/`#17181B`) | `21.00:1` (`#FFFFFF`/`#000000`) | PASS (4/4) |
| Dropdown chevron (inactive) vs `control_button_bg` | `10.62:1` (`#3F3B37`/`#FBF9F6`) | `8.78:1` (`#4D4034`/`#F6F0E2`) | `8.31:1` (`#C5C6C7`/`#292B31`) | `10.54:1` (`#C6C7CC`/`#17181B`) | PASS (4/4) |
| Progress fill vs track (`border@75%` on chrome) | `5.25:1` (`#1D4ED8`/`#E7E3DC`) | `5.03:1` (`#9A3412`/`#E0D5C0`) | `5.89:1` (`#6EADFC`/`#2B2D34`) | `7.59:1` (`#74B4FF`/`#1E1F23`) | PASS (4/4) |
| Flag accents: Critique / Synopsis / Alt vs `paper` | `5.17` / `4.43` / `5.66:1` | `4.77` / `4.09` / `5.22:1` | `8.18` / `8.73` / `6.66:1` | `9.68` / `10.32` / `7.88:1` | PASS (4/4) |
| **Search minimap pill & Flag Todo vs `paper`** | **`2.62:1` (`#D98A17`/`#FBF9F6`) FAIL** | `3.02:1` (`#C57917`/`#F6F0E2`) | `9.10:1` (`#E8B134`/`#17181B`) | `11.01:1` (`#EBB336`/`#000000`) | **FAIL (1/4)** |
| **Input & unchecked checkbox border: `border / paper`** | **`1.27:1` (`#E3DFD7`/`#FBF9F6`) FAIL** | **`1.34:1` (`#DBD0BA`/`#F6F0E2`) FAIL** | **`1.38:1` (`#2F323A`/`#17181B`) FAIL** | **`1.39:1` (`#25262A`/`#000000`) FAIL** | **FAIL (4/4)** |
| **Hairline / card border: `border / chrome_bg`** | **`1.17:1` (`#E3DFD7`/`#F2F0EB`) FAIL** | **`1.22:1` (`#DBD0BA`/`#EDE5D4`) FAIL** | **`1.27:1` (`#2F323A`/`#1E2024`) FAIL** | **`1.30:1` (`#25262A`/`#0B0B0C`) FAIL** | **FAIL (4/4)** |
| **Secondary btn / dropdown border vs `control_button_bg`** | **`1.58:1` (`#CCC9C1`/`#FBF9F6`) FAIL** | **`1.67:1` (`#C5BBA7`/`#F6F0E2`) FAIL** | **`1.40:1` (`#3E4149`/`#292B31`) FAIL** | **`1.46:1` (`#343639`/`#17181B`) FAIL** | **FAIL (4/4)** |
| **Secondary btn / dropdown border vs `chrome_bg`** | **`1.45:1` (`#CCC9C1`/`#F2F0EB`) FAIL** | **`1.51:1` (`#C5BBA7`/`#EDE5D4`) FAIL** | **`1.61:1` (`#3E4149`/`#1E2024`) FAIL** | **`1.62:1` (`#343639`/`#0B0B0C`) FAIL** | **FAIL (4/4)** |
| **Selection fill vs `paper`** | **`1.15:1` (`#E0EBFD`/`#FBF9F6`) FAIL** | **`1.21:1` (`#EBDAC0`/`#F6F0E2`) FAIL** | **`1.53:1` (`#283955`/`#17181B`) FAIL** | **`1.66:1` (`#203353`/`#000000`) FAIL** | **FAIL (4/4)** |
| **Search match fill vs `paper`** | **`1.13:1` (`#FEEE8A`/`#FBF9F6`) FAIL** | **`1.16:1` (`#FADF85`/`#F6F0E2`) FAIL** | **`2.86:1` (`#785D19`/`#17181B`) FAIL** | **`2.83:1` (`#6B5214`/`#000000`) FAIL** | **FAIL (4/4)** |
| **Search focus fill vs `paper`** | **`1.44:1` (`#FCCD41`/`#FBF9F6`) FAIL** | **`1.59:1` (`#EEB938`/`#F6F0E2`) FAIL** | `5.54:1` (`#B78820`/`#17181B`) | `6.55:1` (`#B78820`/`#000000`) | **FAIL (2/4)** |
| **Entity dotted underline vs `paper`** | **`2.01:1` (`#9EB1E9`/`#FBF9F6`) FAIL** | **`2.02:1` (`#CFA18B`/`#F6F0E2`) FAIL** | **`2.61:1` (`#3F5C82`/`#17181B`) FAIL** | **`2.64:1` (`#355375`/`#000000`) FAIL** | **FAIL (4/4)** |
| **Active tab pill vs `chrome_bg`** | **`1.11:1` (`#E6E4DF`/`#F2F0EB`) FAIL** | **`1.11:1` (`#E2DACA`/`#EDE5D4`) FAIL** | **`1.25:1` (`#2F3134`/`#1E2024`) FAIL** | **`1.19:1` (`#1E1E20`/`#0B0B0C`) FAIL** | **FAIL (4/4)** |
| **Accent chip border (`accent@35%`) vs `selection`** | **`1.71:1` (`#9CB4F0`/`#E0EBFD`) FAIL** | **`1.70:1` (`#CFA083`/`#EBDAC0`) FAIL** | **`1.85:1` (`#40628F`/`#283955`) FAIL** | **`1.98:1` (`#3D608F`/`#203353`) FAIL** | **FAIL (4/4)** |
| **Callout borders (all 5 kinds) vs `paper`** | **`1.40` to `1.55:1` FAIL** | **`1.38` to `1.53:1` FAIL** | **`1.77` to `2.16:1` FAIL** | **`1.67` to `2.00:1` FAIL** | **FAIL (4/4)** |
| Faint seam (`ink@6%`) vs `paper` (decorative) | `1.13:1` (`#EEECE9`/`#FBF9F6`) | `1.12:1` (`#EAE3D6`/`#F6F0E2`) | `1.15:1` (`#242427`/`#17181B`) | `1.09:1` (`#0E0E0E`/`#000000`) | Below 3.0 (exempt if decorative) |

## Findings summary table

| ID | Severity | Area | File and line | Summary |
|---|---|---|---|---|
| F-01 | Critical | Contrast | `theme.rs:82,100`, `kit.rs:1271`, `inspector_view.rs:52` | Active search focus text fails AA in dark themes (2.59:1 / 2.77:1), and count badges paint white text on bright yellow/coral (down to 1.90:1) |
| F-02 | Critical | Keyboard UX | `unicode_picker.rs:24`, `palette_view.rs:180-189`, `folio-core/src/unicode_picker.rs:87` | 7 of 8 columns in the Unicode grid are unreachable by keyboard (`dx` hardcoded `0`), and bare hex parsing hijacks `"face"`, `"cafe"`, `"fade"`, `"feed"` |
| F-03 | Critical | Keyboard UX | `widgets.rs:260-285`, `overlay_state.rs:271-279`, `popover_dropdown.rs:613-628` | `GlobalShortcutOverlay` intercepts `ArrowUp`/`ArrowDown` before `PopoverDropdownOverlay`, sending synthetic `Escape` and closing grouped block-picker dropdowns |
| F-04 | High | Contrast | `theme.rs:59,120-122,148-169`, `kit.rs:107-132,435-445`, `inspector_view.rs:762` | Warm Sepia muted labels, spell badges, danger button, callouts, `to_iced_theme`, and live-check green fail AA text contrast, and the luminance helper is non-linear |
| F-05 | High | Contrast / Kit | `theme.rs:42,49,60,67,78,85,96,103`, `kit.rs:168-184,1077-1229` | Interactive input/checkbox/button borders fail SC 1.4.11 (`1.27:1` to `1.67:1`), `dimmed_ink` fails on readable Focus Mode prose, and kit styles ignore `Status::Disabled` |
| F-06 | High | Layout (`fol-gjvc`) | `focus_filter.rs:398-446`, `kit.rs:1033-1056`, `overlays.rs:544`, `unicode_picker_ops.rs:258` | Root cause of `fol-gjvc`: unbounded non-wrapping Focus Filter pill clips `Clear` and stepper controls in narrow split panes, with the same fixed-width hazard in `InsertPicker` and `UnicodePicker` |
| F-07 | High | Widget UX | `popover_dropdown.rs:91,329-332,452-484,554,613-681` | `PopoverDropdown` does not scroll on keyboard nav, overflows/clips long labels, detaches on parent scroll, lacks keyboard focusability, and rebuilds closed menus every frame |
| F-08 | High | Keyboard UX | `block_picker.rs:283`, `palette_view.rs:190-219`, `update_actions.rs:475-512`, `overlays.rs:179` | `BlockPicker` ignores keyboard nav on empty query, uses mismatched candidate lists for nav vs submit, and submits item 0 while highlighting the last item on overflow |
| F-09 | High | Click accuracy | `spell_minimap.rs:53-147`, `match_review.rs:98-124,244-275,307-327`, `doc_map/mod.rs:1195-1211` | Overlapping `±3.0 px` pill aprons select Pill N when clicking inside Pill N+1, off-by-one block search creates dead zones, and `convert_minimap_to_doc_map` drops `is_heading` |
| F-10 | High | Build gate | `build.rs:64,138-150,220-291,357-369,421-446` | Hand-rolled lexer breaks on `br#"..."#` (corrupting all 36 icons in `icons.rs`), UTF-8 chars, ranges, and Rust 2024 `use<'a>`, and `strip_trailing_cfg_test` can hide production code |
| F-11 | Medium | Icons / HiDPI | `icons.rs:13-14,39-103,118-217`, `titlebar.rs:326,500`, `palette_view.rs:372` | Fixed 2x supersampling blurs 1.5x/3x displays, `(0,0,0,0)` transparent pixels cause dark bilinear edge fringes, 512-item clear causes frame stalls, and stroke widths vary |
| F-12 | Medium | Performance | `font_preview.rs:131-137,275-280,306-314`, `app/mod.rs:1314-1347`, `unicode_picker_ops.rs:277` | `font_preview` allocates a 4 MiB `GlyphAtlas` per miss under `services.layout.lock()` with a 1-entry cache and 6 `powf` calls per pixel, and pickers re-run fuzzy search on every render frame |
| F-13 | Medium | Build perf | `build.rs:50-57,115-128`, `wgsl_to_rust.rs:34-35` | `folio-ui/build.rs` watches every `.rs` file in every workspace crate and unconditionally rewrites `document_shader_cpu.rs` |
| F-14 | Medium | Design debt | `kit.rs:256,286,1169`, `motion_widgets.rs:107,142`, `overlays.rs:57`, `app/*` | Parallel styling mechanisms, duplicated popover/modal/badge primitives, scattered magic layout numbers, and `kit.rs` at 1,435/1,500 lines |
| F-15 | Medium | Design debt | `spell_minimap.rs:1-159`, `kit.rs:328-365,545,1017`, `lib.rs:1-99` | Shallow pass-through modules with zero production callers, asymmetric sibling signatures, mismatched button heights, and 100+ duplicate crate-root re-exports |
| F-16 | Low | CLI / Boot | `main.rs:1-19`, `app/mod.rs:213-217` | `main.rs` ignores `--` end-of-options and forwards unknown flags as file paths, and `app::run` couples UI and code font registration |
| F-17 | Low | Docs / UX | `theme.rs:175-182,206`, `docs/ui-kit.md:3,33`, `focus_filter.rs:377`, `unicode_picker_ops.rs:34,97-131` | Stale docs omit OLED Black and misstate Focus Filter bar position, and Unicode picker scroll quantization drifts against keyboard `Step` and hardcodes `"Noto Color Emoji"` |

## Detailed findings and recommendations

### F-01 (Critical): Active search focus text and Inspector count badges fail WCAG AA

Locations: `crates/folio-ui/src/theme.rs:82, 100`, `crates/folio-ui/src/kit.rs:1271-1294`, `crates/folio-ui/src/app/inspector_view.rs:51-53, 159, 170`.

In Dark Ink and OLED Black, `render_list/prose.rs:306` and `blocks.rs:120` draw `ink` (`#E9E7E2` / `#EEEEF0`) over `search_focus_match` (`#B78820`). That produces `2.59:1` in Dark Ink and `2.77:1` in OLED Black, far below the `4.5:1` AA floor for body text. The active search hit is the exact text the user navigated to inspect.

Separately, `inspector_view.rs:52` renders Inspector tab counts by passing hardcoded `Color::WHITE` into `kit::count_badge`:

```rust
if badge_count > 0 {
    inner = inner.push(kit::count_badge(badge_count, badge_col, Color::WHITE, None));
}
```

where

- `badge_count` = the number of active search hits or spelling issues in the document.
- `badge_col` = `p.search_minimap_pill` for the Search tab or `p.spell_error` for the Spelling tab.
- `kit::count_badge` = the pill container builder in `crates/folio-ui/src/kit.rs:1271` that accepts a caller-chosen foreground color instead of deriving one from `bg`.

White text on `search_minimap_pill` hits `2.76:1` (Paper Light), `3.45:1` (Warm Sepia), `1.95:1` (Dark Ink), and `1.90:1` (OLED Black). White text on `spell_error` fails in Paper Light (`4.44:1`), Dark Ink (`3.26:1`), and OLED Black (`3.24:1`).

Design source (User, "Make classes of bugs impossible", and Ousterhout, "Pull complexity downward"): `kit::count_badge` leaks foreground contrast selection to every caller.

Recommendation:

1. In Dark Ink and OLED Black, either darken `search_focus_match` so light `ink` reaches at least `5.0:1` (for example `#8A6008` gives `5.6:1` against `#E9E7E2`), or switch focused-match glyph ink to `palette.paper` when `search_focus_match` is bright gold (giving `10.1:1` in Dark Ink and `12.6:1` in OLED Black).
2. Add `ThemePalette::contrasting_ink(self, bg: [f32; 4]) -> [f32; 4]` using true linearized WCAG relative luminance, and make `kit::count_badge` compute its own foreground color from `bg` (removing the raw `fg: Color` parameter).

---

### F-02 (Critical): Unicode picker leaves 7 of 8 columns unreachable by keyboard and hijacks English words as hex codepoints

Locations: `crates/folio-ui/src/unicode_picker.rs:24`, `crates/folio-ui/src/app/palette_view.rs:180-189`, `crates/folio-ui/src/app/widgets.rs:677-706`, `crates/folio-core/src/unicode_picker.rs:78-98, 112-125`.

The picker renders an 8-column grid (`UNICODE_PICKER_GRID_COLS = 8`) and defines `UnicodePickerAction::Step { dx, dy }` plus `step_unicode_grid`. In production, `palette_view.rs:180-189` is the only caller of `UnicodePickerAction::Step`:

```rust
ActiveOverlay::UnicodePicker(_) => {
    let dy = match nav {
        PaletteNavKey::Up => -1,
        PaletteNavKey::Down => 1,
        PaletteNavKey::Cancel => 0,
    };
    return self.update_unicode_picker(
        crate::unicode_picker::UnicodePickerAction::Step { dx: 0, dy },
    );
}
```

where

- `nav` = the `PaletteNavKey` emitted by `map_palette_navigation_key`, which only handles `ArrowUp`, `ArrowDown`, `Ctrl+P`, `Ctrl+N`, and `Ctrl+G`.
- `dx: 0` = the horizontal grid step, hardcoded to zero so selection only moves by `±8` items per keypress.
- `dy` = the vertical grid step (`-1` or `+1` row).

Because `ArrowLeft` and `ArrowRight` are never bound for `UnicodePicker` (they stay trapped in the focused search `text_input`, even when the query is empty), columns 1 through 7 of every row (87.5% of the grid) cannot be selected with the keyboard. Category tabs (`All` through `Symbols`) also have no keyboard cycle binding (`Tab` / `Shift+Tab`).

In addition, `folio-core/src/unicode_picker.rs:87-88` parses any bare 4-to-6-character ASCII hex string as a scalar codepoint and pins it at index `0` with `score: u32::MAX`:

```rust
} else if (4..=6).contains(&trimmed.len()) && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
    trimmed
```

where

- `trimmed` = the trimmed search box text entered by the user.

Common English emoji/symbol queries consisting of letters `a` through `f` match this branch: `"face"` resolves to `U+FACE` (CJK Compatibility Ideograph `龜`), `"cafe"` resolves to `U+CAFE` (Hangul Syllable `쫾`), `"fade"` resolves to `U+FADE`, and `"feed"` resolves to `U+FEED`. Typing `"face"` or `"cafe"` and pressing `Enter` inserts a CJK or Hangul character instead of the matching emoji.

Recommendation:

1. Bind `ArrowLeft` and `ArrowRight` (when the search query is empty, or via `Alt+Left`/`Alt+Right` or `Ctrl+B`/`Ctrl+F` when typing) to `UnicodePickerAction::Step { dx: ±1, dy: 0 }`, and bind `Tab` / `Shift+Tab` to cycle `UnicodeCategory`.
2. In `parse_hex_codepoint`, require either an explicit prefix (`U+`, `u+`, `0x`, `0X`) or at least one ASCII digit (`0..=9`) for bare 4-to-6-character strings so all-letter English words (`"face"`, `"cafe"`, `"bead"`, `"deaf"`, `"fade"`, `"feed"`) never hijack rank 0.

---

### F-03 (Critical): `GlobalShortcutOverlay` closes open `PopoverDropdown` menus on `ArrowUp`/`ArrowDown`

Locations: `crates/folio-ui/src/app/widgets.rs:249-292, 405-417`, `crates/folio-ui/src/app/overlay_state.rs:271-284`, `crates/folio-ui/src/popover_dropdown.rs:604-640`.

When `InsertPicker` or `BlockMenu` is open, `overlay_state.rs:271-279` sets `ctx.command_palette_open = true`, and `is_empty_block_menu()` sets `ctx.block_menu_open = true` when the query is empty. If the user opens one of the three grouped `PopoverDropdown` tiles (`Heading`, `Alert`, `Script`) and presses `ArrowDown` or `ArrowUp`, `GlobalShortcutOverlay::update` runs `map_global_shortcut` before forwarding the key to `PopoverDropdownOverlay`:

```mermaid
sequenceDiagram
    participant User
    participant GSO as GlobalShortcutOverlay::update
    participant Map as map_global_shortcut
    participant Pop as PopoverDropdownOverlay::update

    User->>GSO: Press ArrowDown (BlockMenu + Heading dropdown open)
    GSO->>GSO: is_escape_event == false (skips early child forward)
    GSO->>Map: classify_key_press (ctx.command_palette_open == true)
    Map-->>GSO: ShortcutDispatch::Intercept(Palette::Nav(Down))
    GSO->>Pop: synthetic Escape event
    Pop-->>GSO: closes Heading dropdown (is_open = false)
    GSO-->>User: publishes Palette::Nav(Down) (no-op on empty query)
```

Exact code in `crates/folio-ui/src/app/widgets.rs:260-285`:

```rust
if is_escape_event(event) {
    self.content
        .as_overlay_mut()
        .update(event, layout, cursor, renderer, clipboard, shell);
    if shell.is_event_captured() {
        return;
    }
}
match map_global_shortcut(event, self.ctx) {
    ShortcutDispatch::Intercept(msg) => {
        // Dismiss any open widget overlay before opening another global surface.
        let esc = synthetic_escape_event();
        ...
        self.content.as_overlay_mut().update(&esc, ...);
        shell.publish(msg);
        shell.capture_event();
        return;
    }
```

where

- `self.content` = the active Iced child overlay (here `PopoverDropdownOverlay`).
- `self.ctx` = `ShortcutContext` where `command_palette_open` is `true` for `InsertPicker` and `BlockMenu` and `block_menu_open` is `true` for empty `BlockMenu`.
- `esc` = a synthetic `Escape` key press sent to dismiss the child overlay whenever `map_global_shortcut` intercepts a key.

Result: pressing `ArrowDown` or `ArrowUp` inside `Heading`, `Alert`, or `Script` dropdowns immediately closes the dropdown instead of moving the highlight. Worse, pressing `Backspace` or `Delete` while an empty `BlockMenu` has a grouped dropdown open closes the dropdown and immediately fires `Message::DeleteSelectedBlocks`, deleting the user's selected manuscript blocks.

Recommendation:

In `GlobalShortcutOverlay::update`, give the active widget overlay first crack at navigation and editing keys (`Escape`, `ArrowUp`, `ArrowDown`, `Enter`, `Space`, `Backspace`, `Delete`) whenever an overlay is active, or let `self.content.as_overlay_mut().update(...)` run before non-modifier overlay-scoped shortcuts (`map_palette_navigation_key` and `ctx.block_menu_open` Delete) while keeping global modified chords (`Ctrl+Shift+P`, `Ctrl+S`, `Ctrl+Q`) preemptive.

---

### F-04 (High): Multiple AA text contrast failures and gamma-encoded luminance math

Locations: `crates/folio-ui/src/theme.rs:59, 120-122, 148-169, 173, 214`, `crates/folio-ui/src/kit.rs:107-132, 435-445`, `crates/folio-ui/src/app/inspector_view.rs:762`.

Six distinct text-color paths drop below `4.5:1` AA:

1. Warm Sepia `muted_ink` (`#776857`) passes on `paper` (`4.73:1`) but fails on `chrome_bg` (`4.29:1`, affecting sidebar labels, menu shortcuts, and `labeled_field` captions), on `code_bg` (`4.17:1`, affecting inactive `segmented_control` tabs and code headers), and on `subtle_button` (`4.23:1`).
2. `kit::spell_badge_bg` (`kit.rs:129-132`) claims "readable contrast against `p.spell_error` across all themes", yet `spell_error / spell_badge_bg` fails in three themes: `3.65:1` (Paper Light), `3.81:1` (Warm Sepia), and `4.45:1` (Dark Ink).
3. `kit::danger_primary_button` (`kit.rs:435-482`) uses `rgba(p.spell_error)` directly as the button fill. Because `spell_error` carries `a = 0.92` in Paper Light, `8%` of `#FBF9F6` paper bleeds through (`#D84242`), dropping white text contrast to `4.40:1`.
4. `ThemePalette::callout_colors` (`theme.rs:148-169`) uses one light branch for both Paper Light and Warm Sepia, ignoring Warm Sepia's darker paper (`L = 0.874` vs `0.952`). Four of five callout accents fail over their `surface_tint`: Warning (`3.59:1` Light, `3.32:1` Sepia, also used for `ScriptLint` badges in `inspector_view.rs:640`), Tip (`4.18:1` Light, `3.86:1` Sepia), Note (`4.32:1` Sepia), and Caution (`4.32:1` Sepia).
5. `PaperTheme::to_iced_theme` (`theme.rs:120-122`) hardcodes one `success`, `warning`, and `danger` triple for all four themes. `danger` (`#CC3D3D`) fails against `chrome_bg` in all 4 themes (`3.35:1` to `4.28:1`), while `success` (`2.71:1` to `2.98:1`) and `warning` (`2.12:1` to `2.34:1`) fail in both light themes.
6. `inspector_view.rs:762` hardcodes `Color::from_rgb(0.12, 0.56, 0.31)` (`#1F8F4F`) for `"Live check active"` over `chrome_bg`, failing in Paper Light (`3.62:1`), Warm Sepia (`3.29:1`), and Dark Ink (`3.96:1`).

Underlying math bug in `crates/folio-ui/src/kit.rs:107-125` (and duplicated in `theme.rs:149, 173, 214`):

```rust
fn srgb_luminance(c: [f32; 4]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}
...
pub fn on_accent_color(p: ThemePalette) -> Color {
    if srgb_luminance(p.accent) < 0.42 {
        Color::WHITE
    } else {
        rgba(p.paper)
    }
}
```

where

- `c` = gamma-encoded sRGB `[r, g, b, a]` values in `[0.0, 1.0]`.
- `srgb_luminance` = applies Rec. 709 linear-light coefficients directly to non-linear sRGB channels without inverse gamma (`srgb_to_linear`), inflating dark-channel weights by 2x to 3x (for example Paper Light `accent` has true `L = 0.1067` vs computed `0.3042`, and Dark Ink `spell_error` has true `L = 0.2983` vs computed `0.5253`).

Recommendation:

1. Move one true WCAG `relative_luminance(c: [f32; 4]) -> f32` and `contrast_ratio(fg, bg) -> f32` into `theme.rs`, add `ThemePalette::is_dark(self)` and `ThemePalette::on_surface(self, bg)`, and delete the four duplicated non-linear formulas.
2. Darken Warm Sepia `muted_ink` to approximately `[0.420, 0.360, 0.298, 1.0]` (`#6B5C4C`, `>= 5.0:1` on `code_bg` and `chrome_bg`).
3. Make `danger_primary_button` force `alpha = 1.0` and darken Paper Light `spell_error` slightly (`[0.780, 0.165, 0.165, 0.92]` gives `>= 4.8:1` on `spell_badge_bg` and `>= 5.6:1` opaque on white).
4. Adjust light-mode Callout Tip, Warning, Note, and Caution accents for Warm Sepia's darker paper so all 5 callouts reach `>= 4.5:1` over `surface_tint`, and derive `to_iced_theme` semantic colors and `"Live check active"` from `ThemePalette`.
5. Add a unit test in `theme.rs` asserting exact WCAG 2.1 AA thresholds across all four themes so palette regressions fail CI automatically.

---

### F-05 (High): Non-text UI borders fail SC 1.4.11, Focus-dimmed prose fails AA, and kit controls ignore `Status::Disabled`

Locations: `crates/folio-ui/src/theme.rs:42, 49, 60, 67, 78, 85, 96, 103`, `crates/folio-ui/src/kit.rs:168-184, 395-413, 505-517, 1077-1113, 1149-1166, 1203-1229`.

Every interactive control outline in Folio fails WCAG 2.1 SC 1.4.11 (`3.0:1` minimum for user interface components):

- `text_input_style` (`kit.rs:1080`), `text_editor_style` (`kit.rs:1100`), and unchecked `checkbox_style` (`kit.rs:1222`) draw `p.border` on `p.paper`, yielding `1.27:1` (Paper Light), `1.34:1` (Warm Sepia), `1.38:1` (Dark Ink), and `1.39:1` (OLED Black).
- `control_button_border` (`kit.rs:168-184`) lifts/darkens `p.border` by only `±0.06` or `* 0.90`, yielding `1.40:1` to `1.67:1` against `control_button_bg` and `1.45:1` to `1.62:1` against `chrome_bg`.
- Paper Light `search_minimap_pill` (also reused as `BlockFlagKind::Todo` accent) scores `2.62:1` on `paper`.
- `selection` (`1.15:1` to `1.66:1`), `search_match` (`1.13:1` to `2.86:1`), light-theme `search_focus_match` (`1.44:1` to `1.59:1`), `entity_tag_colors` dotted underlines (`2.01:1` to `2.64:1`), and `active_tab_pill_bg` (`1.11:1` to `1.25:1`) all fall under `3.0:1` against their adjacent canvas or chrome backgrounds.

Meanwhile, `dimmed_ink` (`1.67:1` to `2.59:1` across all surfaces) is used not only for disabled menu items (exempt under SC 1.4.3), but also for readable Focus Mode paragraphs (`render_list/prose.rs:766`, `blocks.rs:86, 235`), autocomplete ghost text (`decorations.rs:507`), and Command Palette unavailability explanations (`palette_view.rs:479`).

Finally, `kit.rs` control styles fail to differentiate `Status::Disabled`:

```rust
pub fn checkbox_style(status: checkbox::Status, p: ThemePalette) -> checkbox::Style {
    let (is_checked, hovered) = match status {
        checkbox::Status::Active { is_checked } => (is_checked, false),
        checkbox::Status::Hovered { is_checked } => (is_checked, true),
        checkbox::Status::Disabled { is_checked } => (is_checked, false),
    };
```

where

- `status` = the Iced widget state passed into the style closure.
- `checkbox::Status::Disabled` = collapsed into `(is_checked, false)`, producing the exact same colors as an enabled checkbox.

The same omission affects `primary_button_style`, `secondary_button_style`, `dropdown_trigger_style`, `text_input_style`, `text_editor_style`, `chrome_toggle_style`, `tab_toggle_style`, `menu_row_style`, and `nav_item_style`.

Recommendation:

1. Separate structural divider tokens (`hairline` / `border`, subtle) from interactive control outline tokens (`control_border`, meeting `>= 3.0:1` against `paper` and `chrome_bg`) and use `control_border` for `text_input_style`, `text_editor_style`, unchecked `checkbox_style`, and `control_button_border`.
2. Darken Paper Light `search_minimap_pill` slightly (for example `[0.765, 0.445, 0.030, 0.96]` achieves `>= 3.2:1` on Paper Light).
3. Handle `Status::Disabled` explicitly across all `kit.rs` button, checkbox, dropdown, and text-field style functions (reduced opacity fill + `dimmed_ink` text).
4. Use `muted_ink` (rather than `dimmed_ink`) for readable Command Palette reason subtitles and offer a higher-contrast Focus Dimming option.

---

### F-06 (High): Root cause of open ticket `fol-gjvc` (Focus Filter stepper bar truncation/wrapping) and sibling narrow-pane overflows

Locations: `crates/folio-ui/src/app/focus_filter.rs:379-447`, `crates/folio-ui/src/kit.rs:594-621, 1033-1056`, `crates/folio-ui/src/app/workspace_view.rs:580-592, 658-674`, `crates/folio-ui/src/app/overlays.rs:544`, `crates/folio-ui/src/app/unicode_picker_ops.rs:258, 296-305, 390`.

Open ticket `fol-gjvc` reports Focus Filter stepper bar truncation/wrapping problems in narrow split panes. Exact construction in `crates/folio-ui/src/app/focus_filter.rs:411-446`:

```rust
let stepper = kit::match_stepper_with_ids(
    (current_1based, total_turns),
    (Message::StepFocusFilter(-1), Message::StepFocusFilter(1)),
    (FOCUS_FILTER_PREV_ID, FOCUS_FILTER_NEXT_ID),
    p,
);
let clear_chip = kit::with_id(
    FOCUS_FILTER_CLEAR_ID,
    kit::accent_chip("Clear", Message::ClearFocusFilter, p),
);

let bar_inner = row![
    text(summary_label)
        .size(12.0)
        .wrapping(text::Wrapping::None)
        .color(kit::rgba(p.ink)),
    stepper,
    clear_chip,
]
.spacing(10)
.align_y(Alignment::Center);

let pill = container(bar_inner)
    .id(Id::new(FOCUS_FILTER_BAR_ID))
    .padding([5, 10])
    .style(move |_| kit::elevated_popover_surface(p));

Some(
    container(opaque(pill))
        .width(Length::Fill)
        .height(Length::Fill)
        .padding([12, 12])
        .align_x(Alignment::Center)
        .align_y(Alignment::End)
        .into(),
)
```

where

- `summary_label` = `format!("{canonical_name} ({count} {unit_label})")` with no length cap, no ellipsis, and `Wrapping::None`.
- `stepper` = `kit::match_stepper_with_ids` (`kit.rs:1033-1056`), containing two fixed `24 px` `icon_step_button`s, `2 px` gaps, `padding([0, 6])`, and non-wrapping `"{current_1based} / {total}"` (`~95` to `130 px` rigid width).
- `clear_chip` = `kit::accent_chip("Clear", ...)` (`kit.rs:594-621`), non-wrapping (`~48 px` rigid width).
- Outer container = mounted inside `view_pane_popups`'s pane-local `stack!` (`workspace_view.rs:658-674`), whose width equals the split pane's width `vp_w`.

Why it breaks in narrow split panes:

1. Fixed overhead (`stepper` ~100 to 130 px + `clear_chip` ~48 px + `spacing(10) * 2` 20 px + `pill.padding` 20 px + outer `padding` 24 px) consumes **212 to 242 px** before a single character of `summary_label` renders.
2. A 30-character entity or scene heading location (`"INT. GRAND CENTRAL STATION - NIGHT (24 mentions)"`) adds ~290 px, pushing the total pill width to **500 to 530 px**.
3. In a 2-way or 3-way split pane on a 1280 px window with sidebars open, `vp_w` is commonly `260` to `380 px`. Because `pill` has no `max_width`, `summary_label` refuses to shrink or wrap, and the outer container centers the overflowing pill inside the pane clip rect, both the left edge of the entity name and the right-hand `Next` / `Clear` controls clip off-screen and become unclickable.

Two sibling narrow-width layout hazards exist in the audited widgets:

- `InsertPicker` (`overlays.rs:544` + `workspace_view.rs:583-587`): hardcodes `.width(Length::Fixed(316.0))` inside raw `pin(opaque(...))` at `px = picker.x.clamp(16.0, (vp_w - 332.0).max(16.0))`. Unlike `BlockMenu` (which adapts via `(vp_w - 16.0).clamp(180.0, 316.0)` and `UnclampedPin::clamped` at `workspace_view.rs:691-702`), any split pane narrower than `332 px` clips `InsertPicker`'s right edge.
- `UnicodePicker` (`unicode_picker_ops.rs:258, 296-305, 390`): hardcodes `popup_w = 404.0` with `Length::Fixed(404.0)` and 8 non-wrapping category chips in `cat_row` inside `388 px`. Windows narrower than `420 px` clip the popup, and slight font-metric growth overflows `cat_row`.

Recommendation:

1. Fix `fol-gjvc` directly in `focus_filter.rs` (and optionally add a responsive `kit::pill_bar` helper): pass `vp_w` into `view_pane_focus_filter_bar`, cap `pill` with `.max_width((vp_w - 24.0).max(180.0))`, truncate `canonical_name` dynamically from the remaining pixel budget (`vp_w - 242.0`) while keeping `({count})` visible (or drop the unit word `"mentions"` below `340 px`), and switch to a compact 2-row stacked layout (`summary_label` over `[stepper, clear_chip]`) when `vp_w < 300.0` so `Prev`, `Next`, and `Clear` never clip.
2. Give `InsertPicker` the same adaptive width `(vp_w - 16.0).clamp(180.0, 316.0)` and `UnclampedPin::clamped` wrapper as `BlockMenu`.
3. Clamp `UnicodePicker`'s `popup_w` against window width (or use `Length::Fill` with `.max_width(404.0)`) and place `cat_row` in a compact horizontal `scrollable` or 2-row wrap when narrow.

---

### F-07 (High): `PopoverDropdown` keyboard scroll, label overflow, parent-scroll detachment, and focusability gaps

Location: `crates/folio-ui/src/popover_dropdown.rs:91, 204-209, 248-253, 329-332, 365-387, 452-484, 554, 604-681`.

Auditing `PopoverDropdown` line by line shows five concrete ergonomic bugs:

1. Keyboard navigation never scrolls `scrollable` (`lines 329-332, 613-628, 651-657`): `rows_col` sits inside `scrollable(rows_col)` with no `Id` and no `scroll_to` update. When options exceed `DEFAULT_MAX_MENU_HEIGHT_PX = 300.0` (such as font lists, CSL styles, or citation kinds), `ArrowDown` moves `state.highlighted` past the visible viewport while `scrollable` stays at `y = 0`. `keyboard_focus_row_rect` computes `target.bounds().intersection(&scroll.bounds())`, which returns `None`, so the focus ring vanishes while navigation continues blindly off-screen.
2. Long labels clip or overflow without ellipsis (`lines 91, 204-209, 248-253, 304-309, 669-674`): `PopoverTriggerConfig::control` sets `min_menu_width = 0.0`, so `card_w = trigger_bounds.width.min(max_w)`. Both trigger labels and option labels set `Wrapping::None` with no clip or truncation container. In narrow columns (Search block-kind dropdown, Citation Editor `Source type`), long labels push the trailing `▾` / `✓` or overflow past the card edge.
3. Parent-scroll detachment (`line 554`): `PopoverDropdown::overlay` ignores `_viewport`. If a user opens a dropdown inside a scrollable panel (Settings modal or Right Inspector) and scrolls the container outside the menu card, the trigger scrolls out of view while the open overlay remains clamped at `y = 8.0` or `window.height - card_h - 8.0`, floating detached from its trigger.
4. No keyboard access when closed (`lines 452-468`): `PopoverDropdown::operate` does not participate in Iced `Focusable`, so keyboard users cannot `Tab` to a dropdown or open it with `Space`/`Enter`. `Home`, `End`, and type-ahead are also absent in `handle_keyboard`.
5. Frozen hover state and brittle tree indexing (`lines 482-484, 651-657`): returning early in `update()` while `state.is_open` freezes `self.trigger` in `Hovered` behind a clamped menu card, and `keyboard_focus_row_rect` relies on hardcoded child index `.nth(2)` inside `build_menu_element`.

Recommendation:

1. Track `scrollable` offset (or assign an internal `Id` and emit a scroll-into-view operation when `handle_keyboard` moves `highlighted` outside the visible scroll window), and style the highlighted row directly inside `build_option_row` instead of indexing `col.children().nth(2)` in `draw()`.
2. Allow `card_w` to grow to the intrinsic width of the widest option (clamped to `[trigger_bounds.width.max(min_menu_width), max_w]`), and clip/ellipsize trigger labels inside an explicit width container so `▾` never gets pushed off-button.
3. Close the dropdown (or return `None` from `overlay()`) when `trigger_bounds.intersection(viewport)` is `None`.
4. Implement `Focusable` in `operate()` and handle `Enter`/`Space` when focused and closed.

---

### F-08 (High): `BlockPicker` empty-query keyboard dead-end and candidate-list mismatch causing wrong-item submission

Locations: `crates/folio-ui/src/block_picker.rs:283-312`, `crates/folio-ui/src/app/palette_view.rs:190-219`, `crates/folio-ui/src/app/update_actions.rs:475-512`, `crates/folio-ui/src/app/overlays.rs:179, 531`.

Two keyboard bugs affect both `+` Insert Picker and the Block Menu ("Turn into"):

1. Empty-query dead-end: `palette_view.rs:191, 206` and `update_actions.rs:478, 495` both return `Task::none()` when `query.trim().is_empty()`. Opening either picker leaves `ArrowUp`, `ArrowDown`, `ArrowLeft`, `ArrowRight`, and `Enter` completely non-functional until the user types a character.
2. Candidate-list divergence and off-by-one wrong-item submission:
   - `palette_view.rs:195` ranks `BlockType::insertable_all()` (always including `DocumentMetadata`), while `view_insert_picker` (`overlays.rs:531`) and `submit_block_picker` (`update_actions.rs:481`) rank `self.insertable_block_types_for_pane(pane_id)` (which excludes `DocumentMetadata` when the document already has one).
   - `palette_view.rs:210` ranks `BlockType::convertible_all()` (always excluding `DocumentMetadata`), while `view_block_menu` and `submit_block_picker` (`update_actions.rs:498`) rank `self.convertible_block_types_for_pane(pane_id)` (which includes `DocumentMetadata` when the document does not have one).
   - When `picker.selected` steps to an index `>= ranked.len()` due to that mismatch, the view highlights the LAST item (`overlays.rs:179`: `selected.min(ranked.len().saturating_sub(1))`), while `submit_block_picker` (`update_actions.rs:488, 505`) submits the FIRST item (`ranked.get(picker.selected).or_else(|| ranked.first())`):

```rust
// overlays.rs:179 (what the user sees highlighted)
let clamped = selected.min(ranked.len().saturating_sub(1));

// update_actions.rs:488 (what Enter actually inserts)
let Some(&bt) = ranked.get(picker.selected).or_else(|| ranked.first()) else {
    return Task::none();
};
```

where

- `selected` / `picker.selected` = the zero-based cursor index stepped by `handle_block_picker_nav` against the wrong candidate slice.
- `ranked` = the filtered `Vec<BlockType>` computed from the pane-specific candidate list.

Recommendation:

1. Extract one shared helper `FolioApp::active_block_picker_candidates(pane_id, is_insert)` and call it from `handle_block_picker_nav`, `submit_block_picker`, and `view_insert_picker` / `view_block_menu` so all three paths read the exact same list (User: one authoritative source).
2. Clamp `selected` identically in `submit_block_picker` (`selected.min(ranked.len().saturating_sub(1))`).
3. Support keyboard navigation across the empty-query 2-column grid (including opening grouped `Heading`/`Alert`/`Script` tiles on `Enter`/`Space` or `ArrowRight`).

---

### F-09 (High): Minimap hit-test apron overlap mis-selects adjacent pills, plus off-by-one block window and dropped headings

Locations: `crates/folio-ui/src/spell_minimap.rs:53-147`, `crates/folio-ui/src/match_review.rs:98-124, 200-275, 307-327`, `crates/folio-ui/src/doc_map/mod.rs:1195-1211`.

Four concrete accuracy bugs affect `spell_minimap.rs` and its underlying `match_review.rs` (with bug 1 also present in `doc_map/mod.rs`):

1. Overlapping `±3.0 px` aprons steal clicks from inside Pill N+1 (`match_review.rs:202, 256-267` and `doc_map/mod.rs:1195-1211`): word pills are separated by `word_gap = 2.5 px` horizontally (`3.0 px` in headings) and `line_step - pill_h = 3.0 px` vertically. `hit_test_match_minimap` adds a `±3.0 px` apron on every side and returns the first match in scan order:

```rust
for b in &layout.blocks[lo..hi] {
    for pill in &layout.pills[b.pill_start..b.pill_end] {
        if let Some(match_idx) = pill.match_idx
            && local_x >= pill.x - 3.0
            && local_x <= pill.x + pill.width + 3.0
            && local_y >= pill.y - 3.0
            && local_y <= pill.y + pill.height + 3.0
        {
            return Some(MatchMinimapHit::Match(match_idx));
        }
    }
}
```

where

- `pill.x + pill.width + 3.0` = the right hit boundary of Pill N, which extends `0.5 px` past Pill N+1's left edge (`pill.x + pill.width + 2.5`).
- `local_x`, `local_y` = pointer coordinates relative to the minimap widget origin.

Clicking inside the left `0.5 px` of Pill N+1 (or the top edge of a pill directly below another error pill) returns Pill N instead of Pill N+1.
2. Off-by-one block search window creates dead click zones (`match_review.rs:252-254`): `let idx = layout.blocks.partition_point(|b| b.y_bot + 4.0 < local_y);` followed by `let hi = (idx + 1).min(layout.blocks.len());` checks only blocks `idx - 1` and `idx`, skipping `idx + 1`. Because inter-block spacing is `6.5 px`, a click at `b_k.y_bot + 3.5` satisfies `b_k.y_bot + 4.0 >= local_y` (`idx = k`) and lies inside block `k + 1`'s `3.0 px` top apron (`b_{k+1}.y_top - 3.0 = b_k.y_bot + 3.5`), yet block `k + 1` is skipped and `hit_test_match_minimap` returns `None`.
3. `convert_minimap_to_doc_map` drops `is_heading` (`match_review.rs:317`): every block is converted to `DocumentMapBlockKind::Paragraph`. Thus `SpellingMinimap` renders headings at `4.5 px` paragraph pill height while `focused_issue_minimap_y` (`spell_minimap.rs:101`) computes scroll offsets using `6.0 px` heading pill height and `+4.0 px` heading gaps.
4. `block_first_issue` indexes by raw document block index into `vec![None; minimap.blocks.len()]` (`match_review.rs:98-105`): if `minimap.blocks` ever omits non-text blocks so `issue.block >= minimap.blocks.len()`, those issues silently lose their `match_idx` and become unclickable.

Recommendation:

1. In both `hit_test_match_minimap` (if kept) and `doc_map/mod.rs::hit_test_item_pills`, check exact pill bounds first, then pick the nearest apron pill by squared Euclidean distance to the pill rect rather than first-in-scan-order.
2. Widen `hi` to `(idx + 2).min(layout.blocks.len())` in `hit_test_match_minimap`.
3. Delete the unused `spell_minimap.rs` adapter and legacy `compute_match_minimap_layout` / `DocumentMatchMinimap` layer once `tests/spell_rendering.rs` migrates to `UnifiedDocumentMap` directly (see F-15).

---

### F-10 (High): `build.rs` quality-gate lexer breaks on `br#"..."#`, UTF-8 chars, Rust 2024 `use<'a>`, and non-trailing `#[cfg(test)]`

Location: `crates/folio-ui/build.rs:64-70, 138-150, 220-291, 357-369, 421-446`.

`crates/folio-ui/build.rs` implements a hand-rolled Rust lexer and `#[cfg(test)]` stripper for the workspace clone and file-length gate. Five concrete edge cases corrupt its output:

1. Raw byte strings `br#"..."#` (and `b"..."`, `c"..."`, `cr#"..."#`) are unhandled (`build.rs:223-246`): `lex_one_token` handles `"` and `r#*"`, not `br#"`. Every icon constant in `crates/folio-ui/src/icons.rs:118-217` uses `br#"<svg xmlns="http://www.w3.org/2000/svg" ...>"#`. The lexer emits `br`, `#`, then enters regular `skip_quoted` at `"`, exits early at the `"` after `xmlns=`, sees `http`, `:`, and then treats `//www.w3.org/2000/svg"...` as a line comment, dropping the rest of the line. A multi-line `br#"..."#` literal with an odd number of internal `"` quotes will swallow subsequent production Rust code across lines until the next quote.
2. `strip_trailing_cfg_test` truncates production code on any non-trailing `#[cfg(test)]` (`build.rs:138-150`):

```rust
fn strip_trailing_cfg_test(src: &str) -> &str {
    for (idx, _) in src.match_indices("#[cfg(test)]") {
        let before = &src[..idx];
        let at_line_start = before
            .rsplit('\n')
            .next()
            .is_some_and(|prefix| prefix.trim().is_empty());
        if at_line_start && src[idx..].contains("mod tests") {
            return &src[..idx];
        }
    }
    src
}
```

where

- `idx` = byte offset of the first `#[cfg(test)]` occurrence at line start.
- `src[idx..].contains("mod tests")` = checks whether `"mod tests"` appears anywhere later in the file, not immediately after this attribute.

If a file puts `#[cfg(test)] pub fn helper()` near the top and `#[cfg(test)] mod tests` at the bottom, `strip_trailing_cfg_test` discards every line of production code between them from clone detection. Conversely, `#[cfg(test)] mod unit_tests` (any name other than `tests`) is never stripped.
3. Line-count check penalizes co-located unit tests (`build.rs:64-70`): `let lines = text.lines().count();` runs on the full file before `strip_trailing_cfg_test`, counting `#[cfg(test)] mod tests` blocks against the 1,500-line production limit.
4. Rust 2024 `use<'a>` precise capturing eats function bodies (`build.rs:421-446`): the workspace uses `edition = "2024"` (`Cargo.toml:23`). Any return-position `impl Trait + use<'a>` matches `is_use_statement_start` (`raw[i].text == "use"`), causing `skip_until_semicolon` to swallow the rest of the function signature and opening statements up to the first `;`.
5. Multi-byte UTF-8 char literals and ranges mis-tokenize (`build.rs:276-283, 357-369`): `try_skip_char_literal` checks byte offset `start + 2 == b'\''`, failing on every multi-byte char literal (`'▾'`, `'✓'`, `'…'`), and numeric scanning consumes `.` greedily so `0..10` and `0..doc.len()` merge into one bogus token.

Recommendation:

1. Support `b"..."`, `br#*"..."#*`, `c"..."`, `cr#*"..."#*`, `b'...'`, multi-byte UTF-8 char literals (advance by `char::len_utf8`), and stop numeric literals before `..`.
2. In `is_use_statement_start`, reject `use` when the next token is `<` (Rust 2024 `use<...>`).
3. In `strip_trailing_cfg_test`, match `#[cfg(test)]` only when immediately followed by optional whitespace/attributes and `mod <ident> {`, or parse item-level `#[cfg(test)]` blocks in the token stream so inline test items neither hide production code nor trigger false clones, and measure `MAX_PRODUCTION_FILE_LINES` on production lines only.

---

### F-11 (Medium): Icon rasterization HiDPI scaling, bilinear edge fringing, cache cliff, and stroke-width drift

Locations: `crates/folio-ui/src/icons.rs:13-14, 23-33, 39-103, 118-217`, `crates/folio-ui/src/app/titlebar.rs:326, 500, 859, 902`, `crates/folio-ui/src/app/palette_view.rs:372`.

1. Hardcoded `ICON_SUPERSAMPLE = 2.0` (`icons.rs:13, 40, 81`): rasterizing at fixed 2x forces 4:3 fractional downscaling on 1.5x HiDPI laptops and 1.5x upscaling blur on 3.0x displays. Callers also pass fractional and odd logical sizes (`13.5` in `titlebar.rs:326, 500, 902`, `15.5` in `palette_view.rs:372`, `13.0` in `kit.rs:824` and `inspector_view.rs:43`, `15.0` in `settings_view.rs:192`). At 2x, `13.5 * 2 = 27 px` and `15.5 * 2 = 31 px` put symmetric 24x24 center strokes on half-pixels, violating the exact integer-grid rule documented in `kit.rs:677-679`.
2. Dark bilinear edge fringing on dark themes (`icons.rs:69-75`):

```rust
for chunk in rgba.as_chunks_mut::<4>().0 {
    if chunk[3] != 0 {
        chunk[0] = r;
        chunk[1] = g;
        chunk[2] = b;
    }
}
```

where

- `rgba` = un-premultiplied RGBA8 buffer passed to `image::Handle::from_rgba`.
- `chunk[3] == 0` = fully transparent pixels left at `(0, 0, 0, 0)`.

When GPU linear filtering samples across a bright stroke pixel `(233, 231, 226, 255)` in Dark Ink or OLED Black and an adjacent `(0, 0, 0, 0)` pixel at 1.5x scale or fractional offset, the interpolated RGB pulls toward black, creating a dark fringe around thin strokes. Writing `(r, g, b)` unconditionally into every pixel (including `chunk[3] == 0`) eliminates straight-alpha bilinear fringing with zero runtime cost and remains safe for premultiplied backends.
3. Cache-cliff eviction and lock-poison degradation (`icons.rs:14, 23, 89, 97-99`): reaching `ICON_HANDLE_CACHE_LIMIT = 512` calls `guard.clear()`, evicting every live icon handle at once and forcing a full frame of synchronous `resvg` re-rasterization and GPU texture uploads. Ignoring `Err` on `map.lock()` also permanently disables caching after any thread panic.
4. Minor API/asset roughness: `rasterize_icon_rgba` silently ignores `color.a` (only `icon_svg` forwards `.opacity(color.a)`), `Transform::from_scale(sx, sy)` distorts non-square SVGs, and Lucide stroke widths drift across `1.75` (24 icons), `1.8` (6 icons: plus/minus/close/chevrons), and `1.9` (3 icons: volume/link).

Recommendation:

1. Fill `(r, g, b)` for all pixels in `rasterize_icon_rgba` (remove the `if chunk[3] != 0` guard) and multiply `chunk[3]` by `color.a` (or accept `[u8; 3]` RGB so callers cannot pass a silently ignored alpha).
2. Replace `guard.clear()` with bounded LRU eviction (or halve oldest entries) and recover poisoned locks with `unwrap_or_else(PoisonError::into_inner)`.
3. Snap icon sizes to even logical pixels (`12`, `14`, `16`) and thread window scale factor (`1.0`, `1.5`, `2.0`, `3.0` quantized) into the handle cache key.
4. Normalize icon `stroke-width` across the Lucide set to `1.75`.

---

### F-12 (Medium): `font_preview.rs` allocates a 4 MiB `GlyphAtlas` per miss on the UI thread, and pickers re-rank on every frame

Locations: `crates/folio-ui/src/font_preview.rs:131-137, 275-280, 306-314`, `crates/folio-ui/src/app/mod.rs:1314-1347`, `crates/folio-ui/src/app/app_state.rs:150`, `crates/folio-ui/src/app/unicode_picker_ops.rs:277`, `crates/folio-ui/src/app/overlays.rs:513`, `crates/folio-ui/src/popover_dropdown.rs:373`.

1. Every cache miss in `render_font_preview_rgba` allocates `GlyphAtlas::new(1024, 1024)` (`4 MiB` zero-filled pixel array) on line 280 just to rasterize ~110 specimen characters, then drops it when the function returns.
2. `ensure_font_preview_fresh` (`app/mod.rs:1333-1345`) runs synchronously on the UI thread while holding `self.services.layout.lock()`, blocking background height convergence, and stores only one cached entry (`Option<(FontPreviewKey, image::Handle, u32)>`). Toggling back and forth between two fonts or two themes re-allocates 4 MiB and re-rasterizes every click.
3. `blit_atlas_glyph` (`font_preview.rs:131-137`) runs 6 `powf` calls per covered pixel (9 for color glyphs) instead of a 256-entry `srgb_to_linear` LUT, and `rgba.extend_from_slice(&bg_u8)` fills up to ~1.5M pixels one 4-byte slice at a time.
4. `ensure_font_preview_fresh` hardcodes `PREVIEW_SCALE = 2.0` (`app/mod.rs:1317`), softening specimen sharpness on 1.5x displays, and `render_font_preview_handle` (`font_preview.rs:306-314`) has zero callers because callers need `logical_height`.
5. Across the pickers, `view_unicode_picker` (`unicode_picker_ops.rs:277`) re-runs `rank_unicode_entries` (allocating a `Matcher` and formatting a `String` for every catalog entry) on every render frame (cursor blink, mouse hover, scroll). `view_block_selector` (`overlays.rs:513`) also re-runs `rank_block_types` on every render frame, and `PopoverDropdown::new` (`popover_dropdown.rs:373`) eagerly builds the entire menu widget tree for every closed dropdown (9+ in Settings) on every frame.

Recommendation:

1. Reuse a small persistent `GlyphAtlas::new(512, 256)` (512 KiB, cleared on overflow) and a small 16-entry LRU cache of `(FontPreviewKey, image::Handle, u32)` in `MediaState`, pass the live display scale factor, and delete unused `render_font_preview_handle`.
2. Replace per-pixel `powf` with a `[f32; 256]` sRGB-to-linear LUT and a fast linear-to-sRGB LUT in `font_preview.rs`.
3. Cache ranked `Vec<UnicodeMatch>` on `UnicodePickerState` (recomputed only in `QueryChanged` and `SelectCategory`) and `Vec<BlockType>` on `InsertPickerState` / `BlockMenuState` (recomputed only in `BlockPickerQueryChanged`).

---

### F-13 (Medium): `folio-ui/build.rs` triggers rebuild storms across unrelated crates

Locations: `crates/folio-ui/build.rs:43, 50-57, 115-128`, `crates/folio-ui/wgsl_to_rust.rs:34-35`.

`folio-ui/build.rs` emits `cargo:rerun-if-changed` for every `.rs` file and every `src/` directory across all workspace crates (`folio-core`, `folio-typo`, `folio-cite`, `folio-integrations`, `folio-spell`, `folio-ui`), and line 43 calls `wgsl_to_rust::generate_document_shader_cpu`, which unconditionally writes `$OUT_DIR/document_shader_cpu.rs` (`wgsl_to_rust.rs:35`). Editing any file in any lower crate re-runs `folio-ui`'s build script, re-runs Naga WGSL compilation and self-checks, and updates `document_shader_cpu.rs`'s modification timestamp, invalidating `folio-ui` compilation artifacts unnecessarily.

Recommendation:

1. In `wgsl_to_rust.rs:34-35`, read existing `$OUT_DIR/document_shader_cpu.rs` and skip `fs::write` when bytes are identical so mtime stays unchanged unless `document.wgsl` changed.
2. Consider running the cross-crate clone/line-count check in a dedicated `xtask` check (invoked in `nix` / CI) or gating it so `folio-ui`'s `build.rs` only re-runs WGSL codegen when `src/document.wgsl` or `wgsl_to_rust.rs` changes.

---

### F-14 (Medium): Parallel styling mechanisms, duplicated layout magic numbers, and `kit.rs` nearing its 1,500-line cap

Locations: `crates/folio-ui/src/kit.rs` (1,435 lines), `crates/folio-ui/src/motion_widgets.rs:107-144`, `crates/folio-ui/src/popover_dropdown.rs:169-188, 268-277`, `crates/folio-ui/src/app/overlays.rs:57-66`, `crates/folio-ui/src/app/margin_comments.rs:282-326, 420-677`, `crates/folio-ui/src/app/workspace_view.rs:471-532`, `crates/folio-ui/src/app/update_ops.rs:505-546, 1033-1050`.

Design assessment under the `software-design` rules:

1. Parallel popover and modal surfaces (User: Parallel mechanism, Ousterhout: Repetition):
   - Three competing floating card styles exist: `kit::elevated_popover_surface` (`radius: 10`, shadow `0.14`, blur `24`, 27 callers), `kit::popover_card_style` (`radius: 8`, shadow `0.22`, blur `18`, 3 callers), and `margin_comments::elevated_comment_card_style` (`radius: 8`, borderless, dark-aware shadow `0.42` / `0.14`). Notice the two `kit.rs` popover styles ignore `is_dark_palette(p)`, leaving dark-theme drop shadows barely visible on OLED Black.
   - `kit::modal_dialog` (`kit.rs:286-307`, 0 callers) and `motion_widgets::modal_dialog_animated` (`motion_widgets.rs:107-139`) duplicate the exact same backdrop-scrim + centered-opaque-card stack.
   - `kit::rgba_alpha` (`kit.rs:103-105`, unclamped) and `motion_widgets::rgba_scaled` (`motion_widgets.rs:142-144`, clamped) duplicate alpha scaling.
2. Scattered widget styling bypassing `kit.rs` (Ousterhout: Information leakage):
   - `popover_dropdown.rs:169-188` (`build_badge_box`) and `overlays.rs:57-66` duplicate the exact 36 px block badge box.
   - `popover_dropdown.rs:268-277` hand-rolls a selected-row `button::Style` instead of using a kit style.
   - `margin_comments.rs`, `workspace_view.rs`, `update_ops.rs`, `inspector_view.rs`, and `substack_wizard_view.rs` construct raw `button::Style`, `container::Style`, and literal RGB colors directly, contradicting `docs/ui-kit.md:24` ("Never invent a one-off button style inside a view"). Changing a border radius, shadow strength, or hover surface now requires editing 7+ files (change amplification).
3. Duplicated layout magic numbers (Ousterhout: Information leakage, Muratori: Unnamed constants):
   - Font preview viewport `505`, `136`, `2.0` duplicated between `app/mod.rs:1315-1317` and `settings_view.rs:313, 323`.
   - Block picker width `316.0` duplicated between `overlays.rs:544` and `workspace_view.rs:691` (with `332.0 = 316 + 16` at `workspace_view.rs:583`).
   - Popover viewport margin `8.0` repeated across 6 files (while `overlays.rs:930` uses `12.0`).
   - `kit.rs` is 1,435 lines (95.7% of the 1,500-line `build.rs` hard gate), so the next feature addition to `kit.rs` will fail compilation unless `kit.rs` is split cleanly by knowledge boundary (for example `kit/mod.rs`, `kit/buttons.rs`, `kit/surfaces.rs`, `kit/forms.rs`).

Recommendation:

1. Consolidate `popover_card_style` and `elevated_comment_card_style` into `kit::elevated_popover_surface` (with dark-theme shadow alpha scaling) and delete unused `kit::modal_dialog` (or delegate it to `modal_dialog_animated(..., 1.0, ...)`).
2. Clamp `kit::rgba_alpha` to `[0.0, 1.0]` and remove `motion_widgets::rgba_scaled`.
3. Extract shared `kit::picker_badge_box` and named layout constants (`FONT_PREVIEW_WIDTH_PX`, `POPOVER_MARGIN_PX`, `BLOCK_PICKER_MAX_WIDTH_PX`), and split `kit.rs` into submodules before it hits 1,500 lines.

---

### F-15 (Medium): Shallow pass-through modules, dead exports, inconsistent kit APIs, and flat `lib.rs` barrel

Locations: `crates/folio-ui/src/spell_minimap.rs:1-159`, `crates/folio-ui/src/kit.rs:310-365, 427, 452, 497, 537, 545-551, 1017-1030`, `crates/folio-ui/src/font_preview.rs:306-314`, `crates/folio-ui/src/lib.rs:1-99`.

Design assessment under the `software-design` rules:

1. Shallow pass-through module with zero production callers (Ousterhout: Shallow module / Pass-through method, Muratori: Premature reuse):
   - `spell_minimap.rs` (159 lines, 9 public exports) has **zero callers in `crates/*/src/`**. Only `tests/spell_rendering.rs` calls 3 functions. `compute_minimap_layout` copies every block and pill from `MatchMinimapLayout` into identical renamed structs while retaining `inner: MatchMinimapLayout` purely to forward `hit_test_minimap`.
   - Zero-caller public helpers in scope: `kit::modal_dialog` (0), `kit::faint_seam_v` (0), `kit::subtle_v_sep` (0), `font_preview::render_font_preview_handle` (0).
2. Pass-through wrappers and sibling API inconsistency (Ousterhout: Pass-through method, Muratori: Sibling conventions):
   - `kit::match_stepper` (`kit.rs:1017-1030`, 1 caller) forwards unchanged to `kit::match_stepper_with_ids` with two string constants.
   - `kit::hairline_h(border_col: [f32; 4])` / `hairline_v(border_col: [f32; 4])` take raw `[f32; 4]`, whereas `kit::faint_seam_h(p: ThemePalette)` / `faint_seam_v(p: ThemePalette)` take `ThemePalette`.
   - Sibling button constructors use mismatched vertical padding (`primary_button` and `icon_label_button` use `[5, 11]`, while `secondary_button` and `danger_primary_button` use `[4, 10]`), creating uneven 2 px height steps when `Cancel` (`secondary_button`) sits beside `Save changes` (`primary_button`) in modal footers (`overlays.rs:219-220`).
3. Flat crate-root re-export sprawl (`crates/folio-ui/src/lib.rs:1-99`, Ousterhout: Overexposure): `lib.rs` marks all 22 submodules `pub mod` and re-exports over 100 internal types at crate root, including obsolete adapters (`SpellingMinimap`, `DocumentMatchMinimap`) and low-level frame structs.

Recommendation:

1. Migrate `tests/spell_rendering.rs` to `UnifiedDocumentMap` / `doc_map` and remove `spell_minimap.rs` plus `DocumentMatchMinimap` and the four zero-caller helpers.
2. Standardize `primary_button`, `danger_primary_button`, `secondary_button`, and `icon_label_button` to one shared vertical padding (`[5, 11]` or `[4, 10]`) so adjacent action buttons align identically.
3. Trim `lib.rs` crate-root re-exports to the real public surface (`FolioApp`, `run`, `PaperTheme`, `ThemePalette`, `AppSettings`, `WorkspaceLayout`, etc.) instead of mirroring every internal submodule.

---

### F-16 (Low): CLI flag handling in `main.rs` and coupled font registration in `app::run`

Locations: `crates/folio-ui/src/main.rs:1-19`, `crates/folio-ui/src/app/mod.rs:213-217`.

`main.rs` scans `std::env::args().skip(1)` for `-V`/`--version` and `-h`/`--help` without stopping at `--` and without rejecting unknown flags:

```rust
for arg in std::env::args().skip(1) {
    match arg.as_str() {
        "-V" | "--version" => { ... return Ok(()); }
        "-h" | "--help" => { ... return Ok(()); }
        _ => {}
    }
}
folio_ui::run()
```

where

- `arg` = each raw CLI argument, including arguments after `--` or misspelled flags such as `--vers` or `-v`.
- `folio_ui::run()` (`app/mod.rs:213`) = collects `std::env::args().skip(1).map(PathBuf::from)` unconditionally, so `folio --unknown` attempts to open a file literally named `--unknown`, while `folio -- -h` prints help instead of opening `-h`.

Also in `app/mod.rs:215-217`, `if !ui_font_faces.is_empty() && !code_font_faces.is_empty()` skips registering `ui_font` if `code_font_faces` happens to be empty.

Recommendation:

1. Stop flag parsing at `--`, exit with a usage error on unrecognized `-*` flags before `--`, and pass the parsed `Vec<PathBuf>` into `folio_ui::run_with_paths(cli_paths)` instead of re-reading `std::env::args()` inside `app::run`.
2. Register UI and code fonts independently (`register_ui_font` and `register_code_font`).

---

### F-17 (Low): Documentation drift, redundant match arms, and Unicode picker scroll/font rough edges

Locations: `crates/folio-ui/src/theme.rs:175-182, 206`, `docs/ui-kit.md:3, 33`, `crates/folio-ui/src/app/focus_filter.rs:377, 444`, `crates/folio-ui/build.rs:81`, `crates/folio-ui/src/app/unicode_picker_ops.rs:34, 44-50, 97-131`.

1. `theme.rs:206` and `docs/ui-kit.md:3, 33` still describe three themes ("Paper Light, Warm Sepia, and Dark Ink") and omit OLED Black.
2. `focus_filter.rs:377` documents the Focus Filter bar as `"top-center"`, while line 444 mounts it at `Alignment::End` (bottom-center).
3. `theme.rs:175-182` repeats identical arms for `(Todo, false)` / `(Todo, true)` and `(Omitted, false)` / `(Omitted, true)`.
4. `build.rs:81` computes `let _total_lines: usize = sources.iter().map(|s| s.lines).sum();` and discards it.
5. `unicode_picker_ops.rs:97-131` mixes exact pixel `picker.scroll_y = (row_bot - GRID_VIEWPORT_H)` during `Step` with 36 px floor-quantized `ScrollY` updates that ignore sub-row scroll deltas, allowing `picker.scroll_y` to drift by up to one row height from the real `scrollable` viewport. Line 34 also hardcodes `"Noto Color Emoji"` on Linux without checking system emoji font availability.

Recommendation:

1. Update the stale comments in `theme.rs`, `docs/ui-kit.md`, and `focus_filter.rs`, collapse the redundant match arms in `theme.rs:175-182`, and delete dead line `build.rs:81`.
2. Store the exact viewport `y` in `UnicodePickerState::scroll_y` (using `scroll_y_first_row` only to decide whether to rebuild virtualized rows) and resolve the system emoji family through `FontLibrary` rather than hardcoding `"Noto Color Emoji"`.
